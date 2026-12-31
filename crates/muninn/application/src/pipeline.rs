//! Multi-stage entity extraction pipeline (agent-memory 0.9.0
//! `extraction/pipeline.py`).
//!
//! The pipeline runs several [`EntityExtractor`] stages (spaCy, GLiNER2.5, an
//! LLM...) in order and merges their results with a [`MergeStrategy`]. It is
//! itself an [`EntityExtractor`], so it can stand wherever one extractor does.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedPreference, ExtractedRelation,
    ExtractionResult, RelationValidationMode,
};
use muninn_core::ontology::OntologyView;
use muninn_core::{MemoryError, MemoryResult};
use serde::{Deserialize, Serialize};

/// Progress callback: `(completed, total)`.
pub type ProgressCallback = Arc<dyn Fn(usize, usize) + Send + Sync>;

/// Whether a [`ConditionalPipeline`] stage runs, given the text and the last
/// successful stage result.
pub type StageCondition = Arc<dyn Fn(&str, Option<&ExtractionResult>) -> bool + Send + Sync>;

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Strategy for merging the results of several stages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    /// Keep every unique entity, the highest-confidence copy of each.
    Union,
    /// Keep only entities more than one copy agrees on, boosted.
    Intersection,
    /// Keep the highest-confidence copy of each entity.
    #[default]
    Confidence,
    /// The first stage's entities, then only new ones from later stages.
    Cascade,
    /// Stop at the first stage that returns entities.
    FirstSuccess,
}

impl MergeStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Union => "union",
            Self::Intersection => "intersection",
            Self::Confidence => "confidence",
            Self::Cascade => "cascade",
            Self::FirstSuccess => "first_success",
        }
    }
}

impl fmt::Display for MergeStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MergeStrategy {
    type Err = MemoryError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "union" => Ok(Self::Union),
            "intersection" => Ok(Self::Intersection),
            "confidence" => Ok(Self::Confidence),
            "cascade" => Ok(Self::Cascade),
            "first_success" => Ok(Self::FirstSuccess),
            other => Err(MemoryError::invalid(format!(
                "unknown merge strategy '{other}'"
            ))),
        }
    }
}

impl From<muninn_core::MergeStrategy> for MergeStrategy {
    fn from(strategy: muninn_core::MergeStrategy) -> Self {
        match strategy {
            muninn_core::MergeStrategy::Union => Self::Union,
            muninn_core::MergeStrategy::Intersection => Self::Intersection,
            muninn_core::MergeStrategy::Confidence => Self::Confidence,
            muninn_core::MergeStrategy::Cascade => Self::Cascade,
        }
    }
}

/// Extractor that does nothing, for when extraction is disabled
/// (`NoOpExtractor`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpExtractor;

#[async_trait]
impl EntityExtractor for NoOpExtractor {
    async fn extract(&self, text: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        Ok(ExtractionResult {
            source_text: Some(text.to_owned()),
            ..ExtractionResult::default()
        })
    }
}

/// A named pipeline stage (`ExtractorStage`).
#[derive(Clone)]
pub struct ExtractorStage {
    pub name: String,
    pub extractor: Arc<dyn EntityExtractor>,
}

impl ExtractorStage {
    pub fn new(name: impl Into<String>, extractor: Arc<dyn EntityExtractor>) -> Self {
        Self {
            name: name.into(),
            extractor,
        }
    }

    /// A stage named after the extractor's type, as upstream names a stage
    /// after the extractor's class.
    pub fn of<E: EntityExtractor + 'static>(extractor: E) -> Self {
        let type_name = std::any::type_name::<E>();
        let short = type_name.rsplit("::").next().unwrap_or(type_name);
        Self::new(short, Arc::new(extractor))
    }
}

impl fmt::Debug for ExtractorStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtractorStage")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The outcome of one stage (`StageResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct StageResult {
    pub stage_name: String,
    pub result: ExtractionResult,
    pub success: bool,
    pub error: Option<String>,
    pub duration_ms: f64,
}

/// The pipeline's merged result with per-stage details (`PipelineResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineResult {
    pub final_result: ExtractionResult,
    pub stage_results: Vec<StageResult>,
    pub merge_strategy: MergeStrategy,
    pub total_duration_ms: f64,
}

impl PipelineResult {
    pub fn stages_run(&self) -> usize {
        self.stage_results.len()
    }

    pub fn successful_stages(&self) -> usize {
        self.stage_results.iter().filter(|s| s.success).count()
    }

    /// Final entities grouped by the stage that produced them, `"unknown"`
    /// when unset, in first-seen order.
    pub fn get_entities_by_extractor(&self) -> Vec<(String, Vec<ExtractedEntity>)> {
        let mut groups: Vec<(String, Vec<ExtractedEntity>)> = Vec::new();
        for entity in &self.final_result.entities {
            let extractor = entity.extractor.as_deref().unwrap_or("unknown");
            match groups.iter_mut().find(|(name, _)| name == extractor) {
                Some((_, members)) => members.push(entity.clone()),
                None => groups.push((extractor.to_owned(), vec![entity.clone()])),
            }
        }
        groups
    }
}

// -- merging ------------------------------------------------------------------

fn entity_key(entity: &ExtractedEntity) -> String {
    format!("{}::{}", entity.normalized_name(), entity.entity_type)
}

/// `(stage list index, entity index)` of a merge survivor.
type Origin = (usize, usize);

/// Keys in first-seen order, each with the origin of its current survivor.
#[derive(Default)]
struct OrderedSurvivors {
    order: Vec<(String, Origin)>,
    index: HashMap<String, usize>,
}

impl OrderedSurvivors {
    fn get(&self, key: &str) -> Option<Origin> {
        self.index.get(key).map(|&i| self.order[i].1)
    }

    /// Insert a new key at the end, or replace the survivor in place.
    fn set(&mut self, key: String, origin: Origin) {
        if let Some(&i) = self.index.get(&key) {
            self.order[i].1 = origin;
        } else {
            self.index.insert(key.clone(), self.order.len());
            self.order.push((key, origin));
        }
    }

    fn origins(self) -> Vec<Origin> {
        self.order.into_iter().map(|(_, origin)| origin).collect()
    }
}

fn at<'a>(lists: &[&'a [ExtractedEntity]], (list, index): Origin) -> &'a ExtractedEntity {
    &lists[list][index]
}

/// `union` and `confidence`: first-seen order, replaced only on strictly
/// higher confidence.
fn merge_highest(lists: &[&[ExtractedEntity]]) -> Vec<Origin> {
    let mut survivors = OrderedSurvivors::default();
    for (li, list) in lists.iter().enumerate() {
        for (ei, entity) in list.iter().enumerate() {
            let key = entity_key(entity);
            match survivors.get(&key) {
                Some(current) if entity.confidence <= at(lists, current).confidence => {}
                _ => survivors.set(key, (li, ei)),
            }
        }
    }
    survivors.origins()
}

fn merge_intersection(lists: &[&[ExtractedEntity]]) -> Vec<Origin> {
    let mut groups: Vec<(String, Vec<Origin>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (li, list) in lists.iter().enumerate() {
        for (ei, entity) in list.iter().enumerate() {
            let key = entity_key(entity);
            match index.get(&key) {
                Some(&i) => groups[i].1.push((li, ei)),
                None => {
                    index.insert(key.clone(), groups.len());
                    groups.push((key, vec![(li, ei)]));
                }
            }
        }
    }
    groups
        .into_iter()
        .filter(|(_, members)| members.len() > 1)
        .filter_map(|(_, members)| {
            // `max` keeps the first of equal maxima.
            members.into_iter().reduce(|best, candidate| {
                if at(lists, candidate).confidence > at(lists, best).confidence {
                    candidate
                } else {
                    best
                }
            })
        })
        .collect()
}

fn merge_cascade(lists: &[&[ExtractedEntity]]) -> Vec<Origin> {
    let mut survivors = OrderedSurvivors::default();
    let Some(first) = lists.first() else {
        return Vec::new();
    };
    // Within the first list a later duplicate replaces the earlier one in
    // place, as a Python dict assignment does.
    for (ei, entity) in first.iter().enumerate() {
        survivors.set(entity_key(entity), (0, ei));
    }
    for (li, list) in lists.iter().enumerate().skip(1) {
        for (ei, entity) in list.iter().enumerate() {
            let key = entity_key(entity);
            if survivors.get(&key).is_none() {
                survivors.set(key, (li, ei));
            }
        }
    }
    survivors.origins()
}

/// Keep the mention ids of copies the merge replaced (`_carry_mention_ids`).
///
/// A survivor without an id adopts the first replaced copy's id; every other
/// replaced id maps onto the survivor's, so relations keep resolving.
fn carry_mention_ids(
    lists: &[&[ExtractedEntity]],
    origins: &[Origin],
    merged: &mut [ExtractedEntity],
) -> HashMap<String, String> {
    let survivors: HashMap<String, usize> = merged
        .iter()
        .enumerate()
        .map(|(i, entity)| (entity_key(entity), i))
        .collect();
    let mut id_map = HashMap::new();
    for (li, list) in lists.iter().enumerate() {
        for (ei, entity) in list.iter().enumerate() {
            let Some(id) = entity.id.as_ref() else {
                continue;
            };
            let Some(&index) = survivors.get(&entity_key(entity)) else {
                continue;
            };
            if origins[index] == (li, ei) {
                continue;
            }
            match merged[index].id.as_ref() {
                None => merged[index].id = Some(id.clone()),
                Some(survivor) if survivor != id => {
                    id_map.insert(id.clone(), survivor.clone());
                }
                Some(_) => {}
            }
        }
    }
    id_map
}

fn remap_relation_ids(
    relation: &ExtractedRelation,
    id_map: &HashMap<String, String>,
) -> ExtractedRelation {
    let remap = |id: &Option<String>| {
        id.as_ref()
            .map(|id| id_map.get(id).cloned().unwrap_or_else(|| id.clone()))
    };
    ExtractedRelation {
        source_id: remap(&relation.source_id),
        target_id: remap(&relation.target_id),
        ..relation.clone()
    }
}

/// Merge the results of several stages (`merge_extraction_results`).
///
/// Entities are keyed by `normalized_name::type` (type compared
/// case-sensitively, subtype ignored). Stage lists without entities are
/// ignored, zero inputs give an empty result and one input is returned
/// unchanged. Relations deduplicate by exact `(source, relation_type,
/// target)`, preferences by `category::preference`, first wins; `source_text`
/// is the first non-empty one.
pub fn merge_extraction_results(
    results: &[ExtractionResult],
    strategy: MergeStrategy,
) -> ExtractionResult {
    match results {
        [] => return ExtractionResult::default(),
        [single] => return single.clone(),
        _ => {}
    }

    let lists: Vec<&[ExtractedEntity]> = results
        .iter()
        .filter(|r| !r.entities.is_empty())
        .map(|r| r.entities.as_slice())
        .collect();

    let origins: Vec<Origin> = match strategy {
        MergeStrategy::Union | MergeStrategy::Confidence => merge_highest(&lists),
        MergeStrategy::Intersection => merge_intersection(&lists),
        MergeStrategy::Cascade => merge_cascade(&lists),
        MergeStrategy::FirstSuccess => lists
            .first()
            .map(|list| (0..list.len()).map(|ei| (0, ei)).collect())
            .unwrap_or_default(),
    };
    let mut merged: Vec<ExtractedEntity> = origins
        .iter()
        .map(|&origin| {
            let mut entity = at(&lists, origin).clone();
            if strategy == MergeStrategy::Intersection {
                entity.confidence = (entity.confidence * 1.1).min(1.0);
            }
            entity
        })
        .collect();
    let id_map = carry_mention_ids(&lists, &origins, &mut merged);

    let mut relation_keys: HashSet<(String, String, String)> = HashSet::new();
    let mut relations = Vec::new();
    for relation in results.iter().flat_map(|r| &r.relations) {
        let (source, rel_type, target) = relation.as_triple();
        if relation_keys.insert((source.to_owned(), rel_type.to_owned(), target.to_owned())) {
            relations.push(remap_relation_ids(relation, &id_map));
        }
    }

    let mut preference_keys: HashSet<String> = HashSet::new();
    let preferences: Vec<ExtractedPreference> = results
        .iter()
        .flat_map(|r| &r.preferences)
        .filter(|p| preference_keys.insert(format!("{}::{}", p.category, p.preference)))
        .cloned()
        .collect();

    let source_text = results
        .iter()
        .filter_map(|r| r.source_text.as_ref())
        .find(|text| !text.is_empty())
        .cloned();

    ExtractionResult {
        entities: merged,
        relations,
        preferences,
        source_text,
    }
}

/// Hold a merged result to a confidence floor (`_apply_min_confidence`).
///
/// Entities below the floor are dropped. A relation survives only if its own
/// confidence clears the floor and both endpoints survive: by mention id when
/// the relation names one, otherwise by lowercased, trimmed name.
pub fn apply_min_confidence(result: ExtractionResult, min_confidence: f64) -> ExtractionResult {
    let entities: Vec<ExtractedEntity> = result
        .entities
        .iter()
        .filter(|e| e.confidence >= min_confidence)
        .cloned()
        .collect();
    let kept_ids: HashSet<&str> = entities.iter().filter_map(|e| e.id.as_deref()).collect();
    let kept_names: HashSet<String> = entities
        .iter()
        .map(ExtractedEntity::normalized_name)
        .collect();
    let survives = |id: Option<&str>, name: &str| match id {
        Some(id) => kept_ids.contains(id),
        None => kept_names.contains(name.to_lowercase().trim()),
    };
    let relations: Vec<ExtractedRelation> = result
        .relations
        .iter()
        .filter(|r| {
            r.confidence >= min_confidence
                && survives(r.source_id.as_deref(), &r.source)
                && survives(r.target_id.as_deref(), &r.target)
        })
        .cloned()
        .collect();
    if entities.len() < result.entities.len() || relations.len() < result.relations.len() {
        tracing::debug!(
            floor = min_confidence,
            entities = result.entities.len() - entities.len(),
            relations = result.relations.len() - relations.len(),
            "confidence floor dropped extraction output"
        );
    }
    ExtractionResult {
        entities,
        relations,
        preferences: result.preferences,
        source_text: result.source_text,
    }
}

// -- pipeline -----------------------------------------------------------------

/// Multi-stage extraction pipeline (`ExtractionPipeline`).
#[derive(Clone)]
pub struct ExtractionPipeline {
    stages: Vec<ExtractorStage>,
    pub merge_strategy: MergeStrategy,
    /// Stop after the first stage with at least `min_entities_for_success`
    /// entities.
    pub stop_on_success: bool,
    pub min_entities_for_success: usize,
    /// Record a failing stage and continue; otherwise return its error.
    pub fallback_on_error: bool,
    /// Final step: drop relations the ontology does not permit.
    pub ontology: Option<Arc<dyn OntologyView>>,
    /// Final step: confidence floor for the merged result.
    pub min_confidence: Option<f64>,
}

impl fmt::Debug for ExtractionPipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtractionPipeline")
            .field("stages", &self.stage_names())
            .field("merge_strategy", &self.merge_strategy)
            .field("stop_on_success", &self.stop_on_success)
            .field("min_entities_for_success", &self.min_entities_for_success)
            .field("fallback_on_error", &self.fallback_on_error)
            .field("ontology", &self.ontology.is_some())
            .field("min_confidence", &self.min_confidence)
            .finish()
    }
}

/// Which stage loop runs: the plain pipeline or the conditional one.
enum Mode<'a> {
    Plain,
    Conditional(&'a HashMap<String, StageCondition>),
}

impl ExtractionPipeline {
    /// A pipeline with upstream defaults: `confidence` merging, no early stop,
    /// one entity for success, fallback on error, no ontology and no floor.
    pub fn new(stages: Vec<ExtractorStage>) -> Self {
        Self {
            stages,
            merge_strategy: MergeStrategy::Confidence,
            stop_on_success: false,
            min_entities_for_success: 1,
            fallback_on_error: true,
            ontology: None,
            min_confidence: None,
        }
    }

    pub fn stages(&self) -> &[ExtractorStage] {
        &self.stages
    }

    pub fn add_stage(&mut self, stage: ExtractorStage) {
        self.stages.push(stage);
    }

    /// Remove the first stage with this name; `true` when one was removed.
    pub fn remove_stage(&mut self, name: &str) -> bool {
        match self.stages.iter().position(|stage| stage.name == name) {
            Some(index) => {
                self.stages.remove(index);
                true
            }
            None => false,
        }
    }

    pub fn stage_names(&self) -> Vec<String> {
        self.stages.iter().map(|stage| stage.name.clone()).collect()
    }

    /// Run every stage and return the merged result with stage details.
    ///
    /// # Errors
    ///
    /// The failing stage's error when `fallback_on_error` is false.
    pub async fn extract_with_details(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<PipelineResult> {
        self.run(text, options, Mode::Plain).await
    }

    /// Extract from many texts concurrently; see [`extract_batch`].
    ///
    /// # Errors
    ///
    /// The first extraction error when `fail_fast` is set.
    pub async fn extract_batch(
        &self,
        texts: &[String],
        options: BatchOptions,
    ) -> MemoryResult<BatchExtractionResult> {
        extract_batch(self, texts, options).await
    }

    async fn run(
        &self,
        text: &str,
        options: &ExtractOptions,
        mode: Mode<'_>,
    ) -> MemoryResult<PipelineResult> {
        let start = Instant::now();
        let mut stage_results = Vec::new();
        let mut successful: Vec<ExtractionResult> = Vec::new();
        let stops_early = match mode {
            Mode::Plain => {
                self.stop_on_success || self.merge_strategy == MergeStrategy::FirstSuccess
            }
            Mode::Conditional(_) => self.stop_on_success,
        };

        for stage in &self.stages {
            if let Mode::Conditional(conditions) = mode {
                if let Some(condition) = conditions.get(&stage.name) {
                    if !condition(text, successful.last()) {
                        tracing::debug!(stage = %stage.name, "skipping stage due to condition");
                        continue;
                    }
                }
            }
            let stage_start = Instant::now();
            match stage.extractor.extract(text, options).await {
                Ok(result) => {
                    let entity_count = result.entity_count();
                    tracing::debug!(stage = %stage.name, entity_count, "stage extracted entities");
                    stage_results.push(StageResult {
                        stage_name: stage.name.clone(),
                        result: result.clone(),
                        success: true,
                        error: None,
                        duration_ms: elapsed_ms(stage_start),
                    });
                    successful.push(result);
                    if stops_early && entity_count >= self.min_entities_for_success {
                        tracing::debug!(stage = %stage.name, "stopping pipeline after successful stage");
                        break;
                    }
                }
                Err(error) => {
                    tracing::warn!(stage = %stage.name, error = error.category(), "extraction stage failed");
                    stage_results.push(StageResult {
                        stage_name: stage.name.clone(),
                        result: ExtractionResult {
                            source_text: Some(text.to_owned()),
                            ..ExtractionResult::default()
                        },
                        success: false,
                        error: Some(error.category().to_owned()),
                        duration_ms: elapsed_ms(stage_start),
                    });
                    if !self.fallback_on_error {
                        return Err(error);
                    }
                }
            }
        }

        let mut final_result = match mode {
            Mode::Plain if self.merge_strategy == MergeStrategy::FirstSuccess => successful
                .into_iter()
                .find(|r| r.entity_count() > 0)
                .unwrap_or_else(|| ExtractionResult {
                    source_text: Some(text.to_owned()),
                    ..ExtractionResult::default()
                }),
            _ => merge_extraction_results(&successful, self.merge_strategy),
        };
        if let Some(floor) = self.min_confidence {
            final_result = apply_min_confidence(final_result, floor);
        }
        if let Some(ontology) = &self.ontology {
            let (validated, violations) =
                final_result.validate_relations(ontology.as_ref(), RelationValidationMode::Drop)?;
            if !violations.is_empty() {
                tracing::debug!(
                    dropped = violations.len(),
                    "pipeline dropped relations the ontology does not permit"
                );
            }
            final_result = validated;
        }

        Ok(PipelineResult {
            final_result,
            stage_results,
            merge_strategy: self.merge_strategy,
            total_duration_ms: elapsed_ms(start),
        })
    }
}

#[async_trait]
impl EntityExtractor for ExtractionPipeline {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        Ok(self.extract_with_details(text, options).await?.final_result)
    }
}

/// Pipeline that skips stages whose condition fails (`ConditionalPipeline`).
///
/// A condition receives the text and the last successful stage result. Only
/// `stop_on_success` stops it early, and it always merges with the
/// configured strategy (`first_success` takes the first non-empty list).
#[derive(Clone)]
pub struct ConditionalPipeline {
    pub pipeline: ExtractionPipeline,
    pub conditions: HashMap<String, StageCondition>,
}

impl fmt::Debug for ConditionalPipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut conditions: Vec<&String> = self.conditions.keys().collect();
        conditions.sort();
        f.debug_struct("ConditionalPipeline")
            .field("pipeline", &self.pipeline)
            .field("conditions", &conditions)
            .finish()
    }
}

impl ConditionalPipeline {
    pub const fn new(
        pipeline: ExtractionPipeline,
        conditions: HashMap<String, StageCondition>,
    ) -> Self {
        Self {
            pipeline,
            conditions,
        }
    }

    /// Run the stages whose conditions pass.
    ///
    /// # Errors
    ///
    /// The failing stage's error when `fallback_on_error` is false.
    pub async fn extract_with_details(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<PipelineResult> {
        self.pipeline
            .run(text, options, Mode::Conditional(&self.conditions))
            .await
    }

    /// Extract from many texts concurrently; see [`extract_batch`].
    ///
    /// # Errors
    ///
    /// The first extraction error when `fail_fast` is set.
    pub async fn extract_batch(
        &self,
        texts: &[String],
        options: BatchOptions,
    ) -> MemoryResult<BatchExtractionResult> {
        extract_batch(self, texts, options).await
    }
}

#[async_trait]
impl EntityExtractor for ConditionalPipeline {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        Ok(self.extract_with_details(text, options).await?.final_result)
    }
}

// -- batch --------------------------------------------------------------------

/// Options for [`extract_batch`], with upstream defaults.
#[derive(Clone)]
pub struct BatchOptions {
    /// Texts per slice; each slice completes before the next starts.
    pub batch_size: usize,
    /// Most extractions in flight at once.
    pub max_concurrency: usize,
    pub entity_types: Option<Vec<String>>,
    pub extract_relations: bool,
    pub extract_preferences: bool,
    /// Called once per item, after its slice completes.
    pub on_progress: Option<ProgressCallback>,
    /// Return the first error instead of recording failed items.
    pub fail_fast: bool,
}

impl Default for BatchOptions {
    fn default() -> Self {
        Self {
            batch_size: 10,
            max_concurrency: 5,
            entity_types: None,
            extract_relations: true,
            extract_preferences: true,
            on_progress: None,
            fail_fast: false,
        }
    }
}

impl fmt::Debug for BatchOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchOptions")
            .field("batch_size", &self.batch_size)
            .field("max_concurrency", &self.max_concurrency)
            .field("entity_types", &self.entity_types)
            .field("extract_relations", &self.extract_relations)
            .field("extract_preferences", &self.extract_preferences)
            .field("on_progress", &self.on_progress.is_some())
            .field("fail_fast", &self.fail_fast)
            .finish()
    }
}

/// One item of a batch (`BatchItemResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct BatchItemResult {
    pub index: usize,
    pub result: ExtractionResult,
    pub success: bool,
    pub error: Option<String>,
    pub duration_ms: f64,
}

/// Results of a batch, ordered by index (`BatchExtractionResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatchExtractionResult {
    pub results: Vec<BatchItemResult>,
    pub total_duration_ms: f64,
}

impl BatchExtractionResult {
    pub fn total_items(&self) -> usize {
        self.results.len()
    }

    pub fn successful_items(&self) -> usize {
        self.results.iter().filter(|r| r.success).count()
    }

    pub fn failed_items(&self) -> usize {
        self.results.iter().filter(|r| !r.success).count()
    }

    /// Successful fraction, 0.0 when empty.
    #[allow(clippy::cast_precision_loss)]
    pub fn success_rate(&self) -> f64 {
        if self.results.is_empty() {
            return 0.0;
        }
        self.successful_items() as f64 / self.results.len() as f64
    }

    fn successful(&self) -> impl Iterator<Item = &BatchItemResult> {
        self.results.iter().filter(|r| r.success)
    }

    pub fn total_entities(&self) -> usize {
        self.successful().map(|r| r.result.entity_count()).sum()
    }

    pub fn total_relations(&self) -> usize {
        self.successful().map(|r| r.result.relation_count()).sum()
    }

    pub fn get_extraction_results(&self) -> Vec<&ExtractionResult> {
        self.successful().map(|r| &r.result).collect()
    }

    pub fn get_all_entities(&self) -> Vec<&ExtractedEntity> {
        self.successful().flat_map(|r| &r.result.entities).collect()
    }

    /// `(index, error)` of failed items, `"Unknown error"` when unset.
    pub fn get_errors(&self) -> Vec<(usize, String)> {
        self.results
            .iter()
            .filter(|r| !r.success)
            .map(|r| {
                (
                    r.index,
                    r.error
                        .clone()
                        .unwrap_or_else(|| "Unknown error".to_owned()),
                )
            })
            .collect()
    }
}

/// Extract from many texts with any extractor (`extract_batch`).
///
/// Texts run in slices of `batch_size`, at most `max_concurrency` in flight.
/// Each slice completes before the next starts; its items then report
/// progress once each, in slice order. A failed item is recorded unless
/// `fail_fast` is set. Results are ordered by index.
///
/// # Errors
///
/// The first extraction error, in completion order, when `fail_fast` is set.
pub async fn extract_batch(
    extractor: &(impl EntityExtractor + ?Sized),
    texts: &[String],
    options: BatchOptions,
) -> MemoryResult<BatchExtractionResult> {
    let start = Instant::now();
    let total = texts.len();
    let extract_options = ExtractOptions {
        entity_types: options.entity_types.clone(),
        extract_relations: Some(options.extract_relations),
        extract_preferences: Some(options.extract_preferences),
    };
    let batch_size = options.batch_size.max(1);
    let max_concurrency = options.max_concurrency.max(1);
    let mut items: Vec<BatchItemResult> = Vec::with_capacity(total);

    for (slice_index, slice) in texts.chunks(batch_size).enumerate() {
        let offset = slice_index * batch_size;
        let extract_options = &extract_options;
        let mut outcomes = stream::iter(slice.iter().enumerate())
            .map(|(position, text)| async move {
                let item_start = Instant::now();
                let outcome = extractor.extract(text, extract_options).await;
                (offset + position, text, outcome, elapsed_ms(item_start))
            })
            .buffer_unordered(max_concurrency);

        let mut slice_items = Vec::with_capacity(slice.len());
        while let Some((index, text, outcome, duration_ms)) = outcomes.next().await {
            match outcome {
                Ok(result) => slice_items.push(BatchItemResult {
                    index,
                    result,
                    success: true,
                    error: None,
                    duration_ms,
                }),
                Err(error) => {
                    tracing::warn!(
                        index,
                        error = error.category(),
                        "batch extraction failed for item"
                    );
                    if options.fail_fast {
                        return Err(error);
                    }
                    slice_items.push(BatchItemResult {
                        index,
                        result: ExtractionResult {
                            source_text: Some(text.clone()),
                            ..ExtractionResult::default()
                        },
                        success: false,
                        error: Some(error.category().to_owned()),
                        duration_ms,
                    });
                }
            }
        }
        slice_items.sort_by_key(|item| item.index);
        for item in slice_items {
            items.push(item);
            if let Some(on_progress) = &options.on_progress {
                on_progress(items.len(), total);
            }
        }
    }

    let result = BatchExtractionResult {
        results: items,
        total_duration_ms: elapsed_ms(start),
    };
    tracing::info!(
        completed = result.total_items(),
        total,
        entities = result.total_entities(),
        duration_ms = result.total_duration_ms,
        "batch extraction completed"
    );
    Ok(result)
}
