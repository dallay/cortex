//! Opt-in ingestion: prepare all external inference before any graph mutation.
use crate::ontology_resolver::{
    CandidateScope, EntityResolution, OntologyResolver, ResolutionAction, ResolutionMention,
    MAX_STORED_CONTEXT_CHARS,
};
use crate::{AddMessageOptions, LongTermMemory};
use futures::{StreamExt, TryStreamExt};
use muninn_core::config::{ResolverStrategy, ValidationMode};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedRelation, ExtractionMode,
    ExtractionResult, MentionProvenance, RelationValidationMode,
};
use muninn_core::model::{parse_entity_type, Entity, EntityRef, Metadata};
use muninn_core::ontology::OntologyView;
use muninn_core::ports::{
    AtomicEntityResolution, AtomicEntityTarget, AtomicExtractionBatch, AtomicExtractionEntity,
    AtomicExtractionRelation, ExtractionPersistenceCounts, MessageExtractionBatch, OwnerScope,
};
use muninn_core::{MemoryError, MemoryResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// What one or more extraction writes stored (`extract_entities_from_session` stats).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ExtractionCounts {
    pub entities_extracted: usize,
    pub entities_created: usize,
    pub entities_merged: usize,
    pub relations_extracted: usize,
}

impl From<ExtractionPersistenceCounts> for ExtractionCounts {
    fn from(counts: ExtractionPersistenceCounts) -> Self {
        Self {
            entities_extracted: counts.entities_extracted,
            entities_created: counts.entities_created,
            entities_merged: counts.entities_merged,
            relations_extracted: counts.relations_extracted,
        }
    }
}

impl std::ops::AddAssign for ExtractionCounts {
    fn add_assign(&mut self, other: Self) {
        self.entities_extracted += other.entities_extracted;
        self.entities_created += other.entities_created;
        self.entities_merged += other.entities_merged;
        self.relations_extracted += other.relations_extracted;
    }
}

/// What ontology enforcement dropped since the client was built
/// (upstream `ShortTermMemory.extraction_drops`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ExtractionDrops {
    /// Entities dropped because the ontology does not declare their type
    /// (strict validation mode only).
    pub entities: u64,
    /// Relations dropped because the ontology does not permit them.
    pub relations: u64,
    /// `"{source label} -[{type}]-> {target label}"` and how often it was
    /// dropped, most frequent first (ties keep first-seen order).
    pub relation_patterns: Vec<(String, u64)>,
}

#[derive(Default)]
struct DropCounters {
    entities: u64,
    relations: u64,
    /// First-seen order, so equal counts sort stably like upstream.
    patterns: Vec<(String, u64)>,
}

pub(crate) struct IngestionExtraction {
    pub long_term: LongTermMemory,
    pub extractor: Option<Arc<dyn EntityExtractor>>,
    /// Ingest-time resolution; `None`, `resolve_on_ingest = false` or
    /// strategy `none` store one node per surface form, as before.
    pub resolver: Option<Arc<OntologyResolver>>,
    /// Ontology enforced on every extraction before storage.
    pub ontology: Option<Arc<dyn OntologyView>>,
    pub validation_mode: ValidationMode,
    drops: Mutex<DropCounters>,
}

/// One entity of a plan, with the write its resolution decided.
struct PlannedEntity {
    entity: ExtractedEntity,
    embedding: Option<Vec<f64>>,
    resolution: AtomicEntityResolution,
    canonical_name: Option<String>,
    metadata: Metadata,
}

impl PlannedEntity {
    fn unresolved(entity: ExtractedEntity, embedding: Option<Vec<f64>>) -> Self {
        Self {
            entity,
            embedding,
            resolution: AtomicEntityResolution::Create,
            canonical_name: None,
            metadata: Metadata::new(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ExtractionPlan {
    existing: Vec<Uuid>,
    entities: Vec<PlannedEntity>,
    relations: Vec<ExtractedRelation>,
    derived: bool,
}

/// `(type, subtype)` of an extracted entity, upper-cased type first.
fn kind_of(entity: &ExtractedEntity) -> (String, Option<String>) {
    let (kind, parsed) = parse_entity_type(&entity.entity_type);
    (kind, entity.subtype.clone().or(parsed))
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// Upstream `_entity_metadata`, limited to what resolution adds: the decision
/// and the context window a later resolution compares against.
fn resolution_metadata(entity: &ExtractedEntity, resolution: &EntityResolution) -> Metadata {
    let mut metadata = Metadata::new();
    metadata.insert(
        "resolution".to_owned(),
        json!({
            "action": resolution.action.as_str(),
            "score": round4(resolution.score),
            "match_type": resolution.match_type,
        }),
    );
    if let Some(context) = entity.context.as_deref().filter(|c| !c.is_empty()) {
        let window: String = context.chars().take(MAX_STORED_CONTEXT_CHARS).collect();
        metadata.insert("context".to_owned(), Value::String(window));
    }
    metadata
}

impl IngestionExtraction {
    pub fn new(long_term: LongTermMemory) -> Self {
        Self {
            long_term,
            extractor: None,
            resolver: None,
            ontology: None,
            validation_mode: ValidationMode::Permissive,
            drops: Mutex::new(DropCounters::default()),
        }
    }

    /// A snapshot of the drop counters.
    pub fn extraction_drops(&self) -> ExtractionDrops {
        let counters = self
            .drops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut relation_patterns = counters.patterns.clone();
        relation_patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.1));
        ExtractionDrops {
            entities: counters.entities,
            relations: counters.relations,
            relation_patterns,
        }
    }

    fn active_resolver(&self) -> Option<&OntologyResolver> {
        self.resolver.as_deref().filter(|resolver| {
            resolver.config().resolve_on_ingest
                && resolver.config().strategy != ResolverStrategy::None
        })
    }

    /// Upstream `_apply_ontology`: in strict mode drop entities whose type the
    /// ontology does not declare, then drop the relations it does not permit,
    /// counting both.
    fn apply_ontology(&self, mut result: ExtractionResult) -> ExtractionResult {
        let Some(ontology) = self.ontology.as_deref() else {
            return result;
        };
        let mut dropped_entities = 0;
        if self.validation_mode == ValidationMode::Strict && !result.entities.is_empty() {
            let before = result.entities.len();
            result.entities.retain(|entity| {
                let (kind, subtype) = kind_of(entity);
                ontology.declares(&kind, subtype.as_deref())
            });
            dropped_entities = before - result.entities.len();
            if dropped_entities > 0 {
                tracing::warn!(
                    dropped = dropped_entities,
                    "dropping extracted entities whose types the ontology does not declare"
                );
            }
        }
        let (kept, violations) =
            match result.validate_relations(ontology, RelationValidationMode::Drop) {
                Ok(outcome) => outcome,
                // Drop mode never fails; keep the result unchanged if it did.
                Err(_) => (result, Vec::new()),
            };
        let mut patterns = Vec::with_capacity(violations.len());
        if !violations.is_empty() {
            let by_name: HashMap<String, &ExtractedEntity> = kept
                .entities
                .iter()
                .map(|entity| (entity.name.to_lowercase(), entity))
                .collect();
            let label_of = |name: &str| -> String {
                by_name.get(&name.to_lowercase()).map_or_else(
                    || "?".to_owned(),
                    |entity| {
                        let (kind, subtype) = kind_of(entity);
                        ontology
                            .label_for(&kind, subtype.as_deref())
                            .unwrap_or_else(|| entity.full_type())
                    },
                )
            };
            for relation in &violations {
                patterns.push(format!(
                    "{} -[{}]-> {}",
                    label_of(&relation.source),
                    relation.relation_type,
                    label_of(&relation.target)
                ));
            }
            tracing::debug!(
                dropped = violations.len(),
                "dropping extracted relations the ontology does not permit"
            );
        }
        if dropped_entities > 0 || !patterns.is_empty() {
            let mut counters = self
                .drops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            counters.entities += dropped_entities as u64;
            counters.relations += patterns.len() as u64;
            for pattern in patterns {
                match counters
                    .patterns
                    .iter_mut()
                    .find(|(known, _)| *known == pattern)
                {
                    Some((_, count)) => *count += 1,
                    None => counters.patterns.push((pattern, 1)),
                }
            }
        }
        kept
    }

    /// Resolve the planned mentions as one episode and record the write each
    /// one needs. A resolver failure leaves every mention unresolved.
    async fn resolve(
        &self,
        resolver: &OntologyResolver,
        planned: &mut [PlannedEntity],
        scope: &CandidateScope,
    ) {
        if planned.is_empty() {
            return;
        }
        let mentions: Vec<ResolutionMention> = planned
            .iter()
            .map(|item| {
                let (kind, subtype) = kind_of(&item.entity);
                ResolutionMention {
                    name: item.entity.name.clone(),
                    entity_type: kind,
                    subtype,
                    context: item.entity.context.clone(),
                }
            })
            .collect();
        // The caller's vectors, reused: a disabled embedding never reaches
        // the embedder through resolution either.
        let embeddings: Vec<Option<Vec<f64>>> =
            planned.iter().map(|item| item.embedding.clone()).collect();
        let resolutions = match resolver
            .resolve_episode(&mentions, scope, Some(&embeddings))
            .await
        {
            Ok(resolutions) if resolutions.len() == planned.len() => resolutions,
            Ok(_) | Err(_) => {
                // Resolution is an enhancement, never a gate on storage. The
                // error is not logged: it may carry entity names.
                tracing::warn!("entity resolution failed; storing mentions unresolved");
                return;
            }
        };
        let keys: Vec<(String, String)> = planned
            .iter()
            .map(|item| {
                (
                    item.entity.name.trim().to_lowercase(),
                    kind_of(&item.entity).0,
                )
            })
            .collect();
        for (index, resolution) in resolutions.iter().enumerate() {
            // The node an earlier mention of this message wrote under the
            // matched name, with this mention's type.
            let anchor = || {
                let wanted = resolution
                    .matched_entity_name
                    .as_deref()?
                    .trim()
                    .to_lowercase();
                keys[..index]
                    .iter()
                    .position(|(name, kind)| *name == wanted && *kind == keys[index].1)
                    .map(AtomicEntityTarget::Earlier)
            };
            let target = resolution
                .matched_entity_id
                .map(AtomicEntityTarget::Existing)
                .or_else(anchor);
            let item = &mut planned[index];
            item.resolution = match (resolution.action, target) {
                (ResolutionAction::Merged, Some(target)) => {
                    let surface = item.entity.name.trim();
                    let alias = (!surface.is_empty()
                        && surface.to_lowercase()
                            != resolution.canonical_name.trim().to_lowercase())
                    .then(|| surface.to_owned());
                    AtomicEntityResolution::Merge { target, alias }
                }
                (ResolutionAction::Review, Some(target)) => AtomicEntityResolution::Review {
                    target,
                    confidence: resolution.score,
                    match_type: resolution
                        .match_type
                        .clone()
                        .unwrap_or_else(|| "hybrid".to_owned()),
                },
                // `merged` onto a mention that was never written is created.
                _ => AtomicEntityResolution::Create,
            };
            if !resolution.canonical_name.trim().is_empty() {
                item.canonical_name = Some(resolution.canonical_name.clone());
            }
            item.metadata = resolution_metadata(&item.entity, resolution);
        }
    }

    pub async fn prepare(
        &self,
        text: &str,
        options: &AddMessageOptions,
        scope: &OwnerScope,
    ) -> MemoryResult<ExtractionPlan> {
        let mut plan = self.plan(text, options).await?;
        self.resolve_plan(&mut plan, options, scope).await;
        Ok(plan)
    }

    /// Resolve a plan's mentions against the graph as it stands now. Every
    /// read happens before the plan's writes.
    async fn resolve_plan(
        &self,
        plan: &mut ExtractionPlan,
        options: &AddMessageOptions,
        scope: &OwnerScope,
    ) {
        if let Some(resolver) = self.active_resolver() {
            let scope = CandidateScope::new(scope.clone(), options.user_identifier.clone());
            self.resolve(resolver, &mut plan.entities, &scope).await;
        }
    }

    /// Extract, validate, enforce the ontology and embed: everything but
    /// resolution, which depends on what earlier messages wrote.
    async fn plan(&self, text: &str, options: &AddMessageOptions) -> MemoryResult<ExtractionPlan> {
        let mut plan = self.extract_unembedded(text, options).await?;
        self.embed_plans(options.generate_embedding, std::slice::from_mut(&mut plan))
            .await?;
        Ok(plan)
    }

    /// Extract, validate, enforce the ontology and filter qualifying entities
    /// (`confidence >= 0.85`) without calling the embedding provider yet.
    async fn extract_unembedded(
        &self,
        text: &str,
        options: &AddMessageOptions,
    ) -> MemoryResult<ExtractionPlan> {
        let mut plan = ExtractionPlan::default();
        let mut entities = Vec::new();
        match options.extraction_mode.unwrap_or(ExtractionMode::Auto) {
            ExtractionMode::Skip => return Ok(plan),
            ExtractionMode::Auto
                // Pinned default: `add_message(extract_entities=True)`, so a
                // configured pipeline extracts even when the caller passes no
                // explicit mode. Without an extractor the arm below is a no-op.
                if options.extract_entities.unwrap_or(true) =>
            {
                if let Some(extractor) = &self.extractor {
                    let result = extractor
                        .extract(
                            text,
                            &ExtractOptions {
                                extract_relations: Some(options.extract_relations),
                                extract_preferences: Some(false),
                                ..Default::default()
                            },
                        )
                        .await?;
                    entities = result.entities;
                    if options.extract_relations {
                        plan.relations = result.relations;
                    }
                    plan.derived = true;
                }
            }
            ExtractionMode::Auto => return Ok(plan),
            ExtractionMode::Explicit => {
                for reference in &options.explicit_mentions {
                    // EntityRef is already normalized by the shared boundary parser.
                    match reference {
                        EntityRef::Id(id) => {
                            if let Ok(id) = Uuid::parse_str(id) {
                                if self.long_term.get_entity(id).await?.is_some() {
                                    plan.existing.push(id);
                                }
                            }
                        }
                        EntityRef::Name(name) => {
                            if let Some(id) = self.long_term.unique_mention_entity(name).await? {
                                plan.existing.push(id);
                            }
                        }
                        EntityRef::NameType { name, entity_type } => {
                            entities.push(ExtractedEntity {
                                name: name.clone(),
                                entity_type: entity_type.clone(),
                                subtype: None,
                                start_pos: None,
                                end_pos: None,
                                confidence: 1.0,
                                extractor: None,
                                ..Default::default()
                            })
                        }
                    }
                }
            }
        }
        for entity in &entities {
            if plan.derived {
                entity.validate(text)?;
            } else if entity.name.trim().is_empty()
                || parse_entity_type(&entity.entity_type).0.is_empty()
            {
                return Err(MemoryError::invalid(
                    "explicit mention requires a name and type",
                ));
            }
        }
        for relation in &plan.relations {
            if !relation.confidence.is_finite()
                || !(0.0..=1.0).contains(&relation.confidence)
                || relation.relation_type.trim().is_empty()
            {
                return Err(MemoryError::provider("extraction invalid relation"));
            }
        }
        // Ontology enforcement runs before resolution and storage: derived
        // results are filtered first (stopwords, numbers, type names), as
        // upstream `_extract_and_link_entities`; explicit typed mentions only
        // go through the ontology.
        let mut result = ExtractionResult {
            entities,
            relations: std::mem::take(&mut plan.relations),
            ..ExtractionResult::default()
        };
        if plan.derived {
            result = result.filter_invalid_entities(self.ontology.as_deref());
        }
        let result = self.apply_ontology(result);
        plan.relations = result.relations;
        for entity in result.entities {
            if entity.confidence < 0.85 {
                continue;
            }
            plan.entities.push(PlannedEntity::unresolved(entity, None));
        }
        Ok(plan)
    }

    /// Embed every unique qualifying entity name across `plans` in one
    /// `embed_batch` call, preserving first-seen order.
    async fn embed_plans(&self, enabled: bool, plans: &mut [ExtractionPlan]) -> MemoryResult<()> {
        let mut unique_names: Vec<String> = Vec::new();
        let mut indices: HashMap<String, usize> = HashMap::new();
        for plan in plans.iter() {
            for planned in &plan.entities {
                if !indices.contains_key(&planned.entity.name) {
                    let index = unique_names.len();
                    indices.insert(planned.entity.name.clone(), index);
                    unique_names.push(planned.entity.name.clone());
                }
            }
        }
        if unique_names.is_empty() {
            return Ok(());
        }
        let embeddings = self.long_term.embed_batch(enabled, &unique_names).await?;
        for plan in plans.iter_mut() {
            for planned in &mut plan.entities {
                if let Some(&index) = indices.get(&planned.entity.name) {
                    planned.embedding = embeddings[index].clone();
                }
            }
        }
        Ok(())
    }

    pub fn to_atomic_batch(
        &self,
        message: Uuid,
        text: &str,
        plan: &ExtractionPlan,
    ) -> AtomicExtractionBatch {
        let base = MentionProvenance {
            source_message_ids: vec![message],
            evidence: Some(text.to_owned()),
            derived: plan.derived,
            ..Default::default()
        };
        let existing_mentions = plan.existing.iter().map(|id| (*id, base.clone())).collect();
        let entities = plan
            .entities
            .iter()
            .map(|planned| {
                let extracted = &planned.entity;
                let (entity_type, subtype) = kind_of(extracted);
                let entity = Entity {
                    id: Uuid::new_v4(),
                    name: extracted.name.clone(),
                    canonical_name: Some(
                        planned
                            .canonical_name
                            .clone()
                            .unwrap_or_else(|| extracted.name.clone()),
                    ),
                    entity_type,
                    subtype,
                    description: None,
                    confidence: extracted.confidence,
                    aliases: Vec::new(),
                    embedding: planned.embedding.clone(),
                    created_at: chrono::Utc::now(),
                    updated_at: None,
                    metadata: planned.metadata.clone(),
                };
                let provenance = MentionProvenance {
                    confidence: extracted.confidence,
                    start_pos: extracted.start_pos,
                    end_pos: extracted.end_pos,
                    extractor: extracted.extractor.clone(),
                    ..base.clone()
                };
                AtomicExtractionEntity {
                    entity,
                    provenance,
                    resolution: planned.resolution.clone(),
                }
            })
            .collect();
        let relations = plan
            .relations
            .iter()
            .filter(|r| r.confidence >= 0.85)
            .map(|r| AtomicExtractionRelation {
                source_name: r.source.clone(),
                target_name: r.target.clone(),
                relation_type: r.relation_type.clone(),
                confidence: r.confidence,
            })
            .collect();
        AtomicExtractionBatch {
            existing_mentions,
            entities,
            relations,
        }
    }

    pub async fn persist(
        &self,
        message: Uuid,
        text: &str,
        plan: ExtractionPlan,
    ) -> MemoryResult<ExtractionCounts> {
        // The declared reference configuration runs ingest extraction with
        // the legacy resolution off: extracted entities upsert on `(name, type)`
        // without vector deduplication.
        let batch = MessageExtractionBatch {
            message_id: message,
            extraction: self.to_atomic_batch(message, text, &plan),
        };
        let counts = self
            .long_term
            .persist_extraction_batches(std::slice::from_ref(&batch))
            .await?;
        Ok(ExtractionCounts::from(counts))
    }

    /// Extract from already stored messages: up to `max_concurrency`
    /// extractions run at once, all unique qualifying entity names in the
    /// window are embedded in one `embed_batch` call, and the window is
    /// persisted in input order. When an ingest-time ontology resolver is
    /// active, each message is resolved and written in order so a later
    /// message sees what an earlier one wrote; otherwise the entire window is
    /// persisted in a single batched store call.
    pub async fn extract_in_order(
        &self,
        messages: &[(Uuid, &str)],
        scope: &OwnerScope,
        settings: OrderedExtraction,
    ) -> MemoryResult<ExtractionCounts> {
        let concurrency = settings.max_concurrency.max(1);
        let options = AddMessageOptions {
            extraction_mode: Some(ExtractionMode::Auto),
            extract_entities: Some(true),
            extract_relations: settings.extract_relations,
            generate_embedding: settings.generate_embeddings,
            user_identifier: settings.user_identifier,
            ..AddMessageOptions::default()
        };
        let mut counts = ExtractionCounts::default();
        // Upstream bounds the in-flight window to four times the concurrency.
        for window in messages.chunks(concurrency.saturating_mul(4)) {
            let mut plans: Vec<ExtractionPlan> = futures::stream::iter(
                window
                    .iter()
                    .map(|(_, text)| self.extract_unembedded(text, &options)),
            )
            .buffered(concurrency)
            .try_collect()
            .await?;
            self.embed_plans(options.generate_embedding, &mut plans)
                .await?;
            if self.active_resolver().is_some() {
                for ((id, text), mut plan) in window.iter().zip(plans) {
                    self.resolve_plan(&mut plan, &options, scope).await;
                    counts += self.persist(*id, text, plan).await?;
                }
            } else {
                let batches: Vec<MessageExtractionBatch> = window
                    .iter()
                    .zip(&plans)
                    .map(|((id, text), plan)| MessageExtractionBatch {
                        message_id: *id,
                        extraction: self.to_atomic_batch(*id, text, plan),
                    })
                    .collect();
                counts += ExtractionCounts::from(
                    self.long_term.persist_extraction_batches(&batches).await?,
                );
            }
        }
        Ok(counts)
    }
}

/// Settings of [`IngestionExtraction::extract_in_order`].
pub(crate) struct OrderedExtraction {
    pub extract_relations: bool,
    /// Embed the extracted entity names (`generate_embeddings`).
    pub generate_embeddings: bool,
    pub max_concurrency: usize,
    /// Candidate scope for ingest-time resolution.
    pub user_identifier: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::short_term::{AddMessagesBatchOptions, ExtractSessionOptions};
    use crate::{MemoryClient, MemoryOptions, MemoryPorts};
    use async_trait::async_trait;
    use muninn_core::model::{
        Conversation, EntityGraph, EntityMention, Fact, Message, MessageRole, NewMessage,
        Observation, Preference, ReasoningStep, ReasoningTrace, Relationship, SessionInfo,
    };
    use muninn_core::ports::{
        Embedder, EmbeddingIdentity, EntityUpdate, KeyedMessage, LongTermStore, MessageRecord,
        ReasoningStore, RelatedEntity, Scored, ScoredMessage, ScoredTrace, SessionMessage,
        SessionQuery, ShortTermStore, StepContext, StepRecord, TraceQuery, TraceRecord,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Barrier;

    struct RecordingEmbedder {
        single_inputs: Mutex<Vec<String>>,
        batch_inputs: Mutex<Vec<Vec<String>>>,
        fail_single: AtomicBool,
        mismatch_batch: AtomicBool,
        single_barrier: Option<Arc<Barrier>>,
    }

    impl RecordingEmbedder {
        fn new() -> Self {
            Self {
                single_inputs: Mutex::new(Vec::new()),
                batch_inputs: Mutex::new(Vec::new()),
                fail_single: AtomicBool::new(false),
                mismatch_batch: AtomicBool::new(false),
                single_barrier: None,
            }
        }

        fn with_single_barrier(mut self, barrier: Arc<Barrier>) -> Self {
            self.single_barrier = Some(barrier);
            self
        }

        fn single_inputs(&self) -> Vec<String> {
            self.single_inputs.lock().unwrap().clone()
        }

        fn batch_inputs(&self) -> Vec<Vec<String>> {
            self.batch_inputs.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Embedder for RecordingEmbedder {
        fn dimensions(&self) -> usize {
            4
        }

        fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
            EmbeddingIdentity::new("test", 4)
        }

        async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
            if let Some(barrier) = &self.single_barrier {
                barrier.wait().await;
            }
            self.single_inputs.lock().unwrap().push(text.to_owned());
            if self.fail_single.load(Ordering::SeqCst) {
                return Err(MemoryError::provider("synthetic embed failure"));
            }
            Ok(vec![0.1, 0.2, 0.3, 0.4])
        }

        async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
            self.batch_inputs.lock().unwrap().push(texts.to_vec());
            if self.mismatch_batch.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            Ok(texts
                .iter()
                .enumerate()
                .map(|(i, _)| vec![i as f64, 1.0, 2.0, 3.0])
                .collect())
        }
    }

    struct FixtureExtractor {
        entities_per_message: usize,
        relations_per_message: usize,
        include_low_confidence: bool,
        fail: AtomicBool,
        barrier: Option<Arc<Barrier>>,
    }

    impl FixtureExtractor {
        fn new(entities_per_message: usize, relations_per_message: usize) -> Self {
            Self {
                entities_per_message,
                relations_per_message,
                include_low_confidence: false,
                fail: AtomicBool::new(false),
                barrier: None,
            }
        }
    }

    #[async_trait]
    impl EntityExtractor for FixtureExtractor {
        async fn extract(
            &self,
            text: &str,
            options: &ExtractOptions,
        ) -> MemoryResult<ExtractionResult> {
            if let Some(barrier) = &self.barrier {
                barrier.wait().await;
            }
            if self.fail.load(Ordering::SeqCst) {
                return Err(MemoryError::provider("synthetic extraction failure"));
            }
            let prefix = text.split_whitespace().next().unwrap_or("msg");
            let types = ["PERSON", "ORGANIZATION", "LOCATION", "OBJECT", "EVENT"];
            let mut entities = Vec::new();
            for i in 0..self.entities_per_message {
                let name = if i == 0 {
                    // Shared entity across messages to exercise window-level deduplication.
                    "SharedEntity".to_owned()
                } else {
                    format!("{prefix}_Entity_{i}")
                };
                entities.push(ExtractedEntity {
                    name,
                    entity_type: types[i % types.len()].to_owned(),
                    subtype: None,
                    start_pos: None,
                    end_pos: None,
                    confidence: 0.95,
                    extractor: Some("fixture".to_owned()),
                    ..Default::default()
                });
            }
            if self.include_low_confidence {
                entities.push(ExtractedEntity {
                    name: "LowConfidenceEntity".to_owned(),
                    entity_type: "PERSON".to_owned(),
                    subtype: None,
                    start_pos: None,
                    end_pos: None,
                    confidence: 0.5,
                    extractor: Some("fixture".to_owned()),
                    ..Default::default()
                });
            }
            let mut relations = Vec::new();
            if options.extract_relations.unwrap_or(true) && entities.len() >= 2 {
                for r in 0..self.relations_per_message {
                    let src = r % entities.len();
                    let dst = (r + 1) % entities.len();
                    relations.push(ExtractedRelation {
                        source: entities[src].name.clone(),
                        target: entities[dst].name.clone(),
                        relation_type: format!("REL_{r}"),
                        confidence: 0.92,
                        ..Default::default()
                    });
                }
            }
            Ok(ExtractionResult {
                entities,
                relations,
                preferences: Vec::new(),
                source_text: None,
            })
        }
    }

    struct BatchTestShortTerm {
        messages: Mutex<Vec<Message>>,
        atomic_batches: Mutex<Vec<AtomicExtractionBatch>>,
    }

    impl BatchTestShortTerm {
        fn new() -> Self {
            Self {
                messages: Mutex::new(Vec::new()),
                atomic_batches: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl ShortTermStore for BatchTestShortTerm {
        async fn ensure_conversation(
            &self,
            _: &str,
            _: Option<Uuid>,
            _: &OwnerScope,
        ) -> MemoryResult<Uuid> {
            Ok(Uuid::nil())
        }
        async fn find_by_operation_key(
            &self,
            _: Uuid,
            _: &OwnerScope,
            _: &str,
        ) -> MemoryResult<Option<KeyedMessage>> {
            Ok(None)
        }
        async fn append_message(
            &self,
            conversation_id: Uuid,
            _: &OwnerScope,
            record: &MessageRecord,
        ) -> MemoryResult<Message> {
            let msg = Message {
                id: record.id,
                role: record.role.parse()?,
                content: record.content.clone(),
                conversation_id: Some(conversation_id),
                created_at: chrono::Utc::now(),
                embedding: record.embedding.clone(),
                metadata: record.metadata.clone(),
            };
            self.messages.lock().unwrap().push(msg.clone());
            Ok(msg)
        }
        async fn append_message_atomic(
            &self,
            conversation_id: Uuid,
            _: &OwnerScope,
            record: &MessageRecord,
            extraction: &AtomicExtractionBatch,
        ) -> MemoryResult<Option<Message>> {
            let msg = Message {
                id: record.id,
                role: record.role.parse()?,
                content: record.content.clone(),
                conversation_id: Some(conversation_id),
                created_at: chrono::Utc::now(),
                embedding: record.embedding.clone(),
                metadata: record.metadata.clone(),
            };
            self.messages.lock().unwrap().push(msg.clone());
            self.atomic_batches.lock().unwrap().push(extraction.clone());
            Ok(Some(msg))
        }
        async fn append_messages(
            &self,
            conversation_id: Uuid,
            _: &OwnerScope,
            records: &[MessageRecord],
        ) -> MemoryResult<Vec<Message>> {
            let mut out = Vec::with_capacity(records.len());
            let mut guard = self.messages.lock().unwrap();
            for record in records {
                let msg = Message {
                    id: record.id,
                    role: record.role.parse()?,
                    content: record.content.clone(),
                    conversation_id: Some(conversation_id),
                    created_at: chrono::Utc::now(),
                    embedding: record.embedding.clone(),
                    metadata: record.metadata.clone(),
                };
                guard.push(msg.clone());
                out.push(msg);
            }
            Ok(out)
        }
        async fn get_conversation(
            &self,
            session_id: &str,
            _: Option<Uuid>,
            _: &OwnerScope,
            _: Option<i64>,
        ) -> MemoryResult<Option<Conversation>> {
            Ok(Some(Conversation {
                id: Uuid::nil(),
                ..Conversation::empty(session_id)
            }))
        }
        async fn get_conversation_by_id(
            &self,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<Option<Conversation>> {
            Ok(None)
        }
        async fn append_observation(&self, _: &Observation, _: &OwnerScope) -> MemoryResult<()> {
            Ok(())
        }
        async fn list_observations(
            &self,
            _: Uuid,
            _: &OwnerScope,
            _: i64,
            _: i64,
        ) -> MemoryResult<Vec<Observation>> {
            Ok(Vec::new())
        }
        async fn list_conversations(
            &self,
            _: &OwnerScope,
            _: i64,
        ) -> MemoryResult<Vec<Conversation>> {
            Ok(Vec::new())
        }
        async fn search_messages(
            &self,
            _: &[f64],
            _: Option<&str>,
            _: &OwnerScope,
            _: i64,
            _: f64,
            _: &Metadata,
        ) -> MemoryResult<Vec<ScoredMessage>> {
            Ok(Vec::new())
        }
        async fn list_sessions(
            &self,
            _: &SessionQuery,
            _: &OwnerScope,
        ) -> MemoryResult<Vec<SessionInfo>> {
            Ok(Vec::new())
        }
        async fn delete_message(&self, _: Uuid, _: &OwnerScope, _: bool) -> MemoryResult<bool> {
            Ok(false)
        }
        async fn clear_session(&self, _: &str, _: &OwnerScope) -> MemoryResult<()> {
            Ok(())
        }
        async fn delete_conversation(&self, _: Uuid, _: &OwnerScope) -> MemoryResult<()> {
            Ok(())
        }
        async fn summary_entities(&self, _: &str, _: &OwnerScope) -> MemoryResult<Vec<String>> {
            Ok(Vec::new())
        }
        async fn session_messages_for_extraction(
            &self,
            _: &str,
            _: &OwnerScope,
            _: bool,
        ) -> MemoryResult<Vec<SessionMessage>> {
            Ok(self
                .messages
                .lock()
                .unwrap()
                .iter()
                .map(|m| SessionMessage {
                    id: m.id,
                    content: m.content.clone(),
                })
                .collect())
        }
    }

    struct BatchTestLongTerm {
        batch_calls: AtomicUsize,
        total_batches_received: AtomicUsize,
        upsert_entity_calls: AtomicUsize,
    }

    impl BatchTestLongTerm {
        fn new() -> Self {
            Self {
                batch_calls: AtomicUsize::new(0),
                total_batches_received: AtomicUsize::new(0),
                upsert_entity_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl LongTermStore for BatchTestLongTerm {
        fn supports_atomic_preference_write(&self) -> bool {
            true
        }
        async fn upsert_entity(&self, entity: &Entity) -> MemoryResult<Entity> {
            self.upsert_entity_calls.fetch_add(1, Ordering::SeqCst);
            Ok(entity.clone())
        }
        async fn get_entity(&self, _: Uuid) -> MemoryResult<Option<Entity>> {
            Ok(None)
        }
        async fn get_entity_by_name(&self, _: &str) -> MemoryResult<Option<Entity>> {
            Ok(None)
        }
        async fn search_entities(
            &self,
            _: &[f64],
            _: i64,
            _: f64,
        ) -> MemoryResult<Vec<Scored<Entity>>> {
            Ok(Vec::new())
        }
        async fn list_entities(&self, _: Option<&str>, _: i64) -> MemoryResult<Vec<Entity>> {
            Ok(Vec::new())
        }
        async fn update_entity(&self, _: Uuid, _: &EntityUpdate) -> MemoryResult<Option<Entity>> {
            Ok(None)
        }
        async fn delete_entity(&self, _: Uuid) -> MemoryResult<bool> {
            Ok(false)
        }
        async fn related_entities(&self, _: Uuid, _: u8) -> MemoryResult<Vec<RelatedEntity>> {
            Ok(Vec::new())
        }
        async fn upsert_relationship(
            &self,
            relationship: &Relationship,
        ) -> MemoryResult<Option<Relationship>> {
            Ok(Some(relationship.clone()))
        }
        async fn merge_entities(&self, _: Uuid, _: Uuid) -> MemoryResult<Option<(Entity, Entity)>> {
            Ok(None)
        }
        async fn link_same_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: f64,
            _: &str,
            _: &str,
        ) -> MemoryResult<()> {
            Ok(())
        }
        async fn set_entity_feedback(&self, _: Uuid, _: f64, _: bool) -> MemoryResult<bool> {
            Ok(false)
        }
        async fn link_message_to_entity(&self, _: Uuid, _: Uuid, _: f64) -> MemoryResult<bool> {
            Ok(true)
        }
        async fn link_message_to_entity_with_provenance(
            &self,
            _: Uuid,
            _: Uuid,
            _: &MentionProvenance,
        ) -> MemoryResult<bool> {
            Ok(true)
        }
        async fn persist_extraction_batches(
            &self,
            batches: &[MessageExtractionBatch],
        ) -> MemoryResult<ExtractionPersistenceCounts> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            self.total_batches_received
                .fetch_add(batches.len(), Ordering::SeqCst);
            let mut counts = ExtractionPersistenceCounts::default();
            for batch in batches {
                counts.entities_extracted += batch.extraction.entities.len();
                counts.entities_created += batch.extraction.entities.len();
                let names: std::collections::HashSet<&str> = batch
                    .extraction
                    .entities
                    .iter()
                    .map(|e| e.entity.name.as_str())
                    .collect();
                counts.relations_extracted += batch
                    .extraction
                    .relations
                    .iter()
                    .filter(|r| {
                        names.contains(r.source_name.as_str())
                            && names.contains(r.target_name.as_str())
                    })
                    .count();
            }
            Ok(counts)
        }
        async fn entity_mentions(&self, _: Uuid) -> MemoryResult<Option<Vec<EntityMention>>> {
            Ok(None)
        }
        async fn entity_graph(&self, _: i64) -> MemoryResult<EntityGraph> {
            Ok(EntityGraph::default())
        }
        async fn create_preference(&self, preference: &Preference) -> MemoryResult<Preference> {
            Ok(preference.clone())
        }
        async fn find_duplicate_preference(
            &self,
            _: &[f64],
            _: &str,
            _: f64,
            _: Option<&str>,
        ) -> MemoryResult<Option<Preference>> {
            Ok(None)
        }
        async fn link_user_to_preference(&self, _: &str, _: Uuid) -> MemoryResult<()> {
            Ok(())
        }
        async fn link_preference_to_entity(&self, _: Uuid, _: Uuid) -> MemoryResult<()> {
            Ok(())
        }
        async fn supersede_preference(&self, _: &str, _: Uuid, _: Uuid) -> MemoryResult<()> {
            Ok(())
        }
        async fn preferences_for(&self, _: &str, _: bool) -> MemoryResult<Vec<Preference>> {
            Ok(Vec::new())
        }
        async fn search_preferences(
            &self,
            _: &[f64],
            _: i64,
            _: f64,
            _: Option<&str>,
        ) -> MemoryResult<Vec<Scored<Preference>>> {
            Ok(Vec::new())
        }
        async fn preferences_by_category(
            &self,
            _: &str,
            _: i64,
            _: Option<&str>,
        ) -> MemoryResult<Vec<Preference>> {
            Ok(Vec::new())
        }
        async fn create_fact(&self, fact: &Fact) -> MemoryResult<Fact> {
            Ok(fact.clone())
        }
        async fn find_duplicate_fact(
            &self,
            _: &[f64],
            _: &str,
            _: &str,
            _: f64,
        ) -> MemoryResult<Option<Fact>> {
            Ok(None)
        }
        async fn update_fact_confidence(&self, _: Uuid, _: f64, _: &str) -> MemoryResult<()> {
            Ok(())
        }
        async fn search_facts(&self, _: &[f64], _: i64, _: f64) -> MemoryResult<Vec<Scored<Fact>>> {
            Ok(Vec::new())
        }
        async fn facts_by_subject(&self, _: &str, _: i64) -> MemoryResult<Vec<Fact>> {
            Ok(Vec::new())
        }
    }

    struct DummyReasoningStore;
    #[async_trait]
    impl ReasoningStore for DummyReasoningStore {
        async fn create_trace(
            &self,
            _: &TraceRecord,
            _: &OwnerScope,
            _: Option<Uuid>,
        ) -> MemoryResult<ReasoningTrace> {
            unreachable!()
        }
        async fn validate_message_scope(&self, _: Uuid, _: &OwnerScope) -> MemoryResult<()> {
            unreachable!()
        }
        async fn add_conversation_step(
            &self,
            _: Uuid,
            _: Uuid,
            _: &OwnerScope,
            _: &StepRecord,
        ) -> MemoryResult<ReasoningStep> {
            unreachable!()
        }
        async fn link_user_to_trace(&self, _: &str, _: Uuid) -> MemoryResult<()> {
            unreachable!()
        }
        async fn add_step(&self, _: Uuid, _: &StepRecord) -> MemoryResult<ReasoningStep> {
            unreachable!()
        }
        async fn set_step_observation(&self, _: Uuid, _: &str) -> MemoryResult<()> {
            unreachable!()
        }
        async fn steps_without_embedding(&self, _: Uuid) -> MemoryResult<Vec<ReasoningStep>> {
            unreachable!()
        }
        async fn set_step_embedding(&self, _: Uuid, _: &[f64]) -> MemoryResult<()> {
            unreachable!()
        }
        async fn record_tool_call(
            &self,
            _: &muninn_core::model::ToolCall,
            _: &OwnerScope,
            _: Option<Uuid>,
        ) -> MemoryResult<()> {
            unreachable!()
        }
        async fn complete_trace(
            &self,
            _: Uuid,
            _: Option<&str>,
            _: Option<bool>,
        ) -> MemoryResult<Option<ReasoningTrace>> {
            unreachable!()
        }
        async fn get_trace_with_steps(&self, _: Uuid) -> MemoryResult<Option<ReasoningTrace>> {
            unreachable!()
        }
        async fn list_traces(&self, _: &TraceQuery) -> MemoryResult<Vec<ReasoningTrace>> {
            unreachable!()
        }
        async fn tool_stats(
            &self,
            _: Option<&str>,
        ) -> MemoryResult<Vec<muninn_core::model::ToolStats>> {
            unreachable!()
        }
        async fn search_traces(
            &self,
            _: &[f64],
            _: i64,
            _: f64,
            _: bool,
        ) -> MemoryResult<Vec<ScoredTrace>> {
            unreachable!()
        }
        async fn search_steps(
            &self,
            _: &[f64],
            _: i64,
            _: f64,
            _: bool,
        ) -> MemoryResult<Vec<muninn_core::model::ReasoningStepWithContext>> {
            unreachable!()
        }
        async fn link_trace_to_message(
            &self,
            _: Uuid,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<bool> {
            unreachable!()
        }
        async fn link_conversation_to_trace(
            &self,
            _: Uuid,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<bool> {
            unreachable!()
        }
        async fn link_tool_call_to_message(
            &self,
            _: Uuid,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<bool> {
            unreachable!()
        }
        async fn record_touched(
            &self,
            _: Uuid,
            _: &muninn_core::model::EntityRef,
        ) -> MemoryResult<bool> {
            unreachable!()
        }
        async fn open_conversation_trace(
            &self,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<Option<Uuid>> {
            unreachable!()
        }
        async fn ensure_conversation_trace(
            &self,
            _: Uuid,
            _: &TraceRecord,
            _: &OwnerScope,
        ) -> MemoryResult<Uuid> {
            unreachable!()
        }
        async fn conversation_steps(
            &self,
            _: Uuid,
            _: &OwnerScope,
        ) -> MemoryResult<Option<Vec<ReasoningStep>>> {
            unreachable!()
        }
        async fn step_context(&self, _: Uuid, _: &OwnerScope) -> MemoryResult<Option<StepContext>> {
            unreachable!()
        }
        async fn entity_provenance(
            &self,
            _: &str,
            _: &OwnerScope,
        ) -> MemoryResult<Vec<muninn_core::ports::ConversationStep>> {
            unreachable!()
        }
    }

    fn build_client(
        short_term: Arc<BatchTestShortTerm>,
        long_term: Arc<BatchTestLongTerm>,
        embedder: Arc<RecordingEmbedder>,
        extractor: Arc<FixtureExtractor>,
    ) -> MemoryClient {
        MemoryClient::new(
            MemoryPorts {
                short_term,
                long_term,
                reasoning: Arc::new(DummyReasoningStore),
                embedder: Some(embedder),
                cypher_query: None,
            },
            &MemoryOptions::default(),
        )
        .unwrap()
        .with_extractor(extractor)
    }

    #[tokio::test]
    async fn add_message_batches_qualifying_entity_embeddings_and_skips_low_confidence() {
        let short_term = Arc::new(BatchTestShortTerm::new());
        let long_term = Arc::new(BatchTestLongTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new());
        let mut extractor = FixtureExtractor::new(5, 2);
        extractor.include_low_confidence = true;
        let client = build_client(
            short_term.clone(),
            long_term,
            embedder.clone(),
            Arc::new(extractor),
        );

        let message = client
            .short_term()
            .add_message(
                "sess-1",
                MessageRole::User,
                "m0 mentions five entities",
                AddMessageOptions::default(),
            )
            .await
            .unwrap();

        assert!(message.embedding.is_some());
        // Regression assertion: `embed` is called ONLY for the message content,
        // NEVER for extracted entity names.
        assert_eq!(embedder.single_inputs(), vec!["m0 mentions five entities"]);
        // Qualifying entities (>= 0.85) are embedded in ONE `embed_batch` call.
        let batches = embedder.batch_inputs();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 5);
        assert!(!batches[0].iter().any(|n| n == "LowConfidenceEntity"));
        let committed = short_term.atomic_batches.lock().unwrap();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].entities.len(), 5);
        assert!(committed[0]
            .entities
            .iter()
            .all(|e| e.entity.embedding.is_some()));
    }

    #[tokio::test]
    async fn add_message_overlaps_prepare_and_message_embedding_and_preserves_error_semantics() {
        // 1. Prove concurrency with a 2-party Barrier: sequential execution would deadlock.
        let barrier = Arc::new(Barrier::new(2));
        let short_term = Arc::new(BatchTestShortTerm::new());
        let long_term = Arc::new(BatchTestLongTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new().with_single_barrier(barrier.clone()));
        let mut extractor = FixtureExtractor::new(3, 1);
        extractor.barrier = Some(barrier);
        let client = build_client(
            short_term.clone(),
            long_term.clone(),
            embedder.clone(),
            Arc::new(extractor),
        );

        let msg = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.short_term().add_message(
                "sess-concurrent",
                MessageRole::User,
                "overlap test",
                AddMessageOptions::default(),
            ),
        )
        .await
        .expect("ingestion.prepare and message embedder.embed must run concurrently")
        .unwrap();
        assert!(msg.embedding.is_some());

        // 2. Message embedding failure logs warning and stores None, while extraction still commits.
        let short_term = Arc::new(BatchTestShortTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new());
        embedder.fail_single.store(true, Ordering::SeqCst);
        let client = build_client(
            short_term.clone(),
            long_term.clone(),
            embedder,
            Arc::new(FixtureExtractor::new(2, 1)),
        );
        let msg = client
            .short_term()
            .add_message(
                "sess-embed-fail",
                MessageRole::User,
                "embed fails",
                AddMessageOptions::default(),
            )
            .await
            .unwrap();
        assert!(msg.embedding.is_none());
        assert_eq!(
            short_term.atomic_batches.lock().unwrap()[0].entities.len(),
            2
        );

        // 3. Extraction failure aborts add_message before any store mutation.
        let short_term = Arc::new(BatchTestShortTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new());
        let extractor = Arc::new(FixtureExtractor::new(2, 1));
        extractor.fail.store(true, Ordering::SeqCst);
        let client = build_client(short_term.clone(), long_term, embedder, extractor);
        let err = client
            .short_term()
            .add_message(
                "sess-extract-fail",
                MessageRole::User,
                "extract fails",
                AddMessageOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider error: synthetic extraction failure"
        );
        assert!(short_term.messages.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn embed_batch_rejects_mismatched_vector_count_before_store_mutation() {
        let short_term = Arc::new(BatchTestShortTerm::new());
        let long_term = Arc::new(BatchTestLongTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new());
        embedder.mismatch_batch.store(true, Ordering::SeqCst);
        let client = build_client(
            short_term.clone(),
            long_term,
            embedder,
            Arc::new(FixtureExtractor::new(3, 1)),
        );
        let err = client
            .short_term()
            .add_message(
                "sess-mismatch",
                MessageRole::User,
                "mismatch test",
                AddMessageOptions::default(),
            )
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("embedder returned a different number of vectors"));
        assert!(short_term.messages.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn add_messages_batch_and_extract_session_use_deduplicated_embed_batch_and_batched_persist(
    ) {
        let short_term = Arc::new(BatchTestShortTerm::new());
        let long_term = Arc::new(BatchTestLongTerm::new());
        let embedder = Arc::new(RecordingEmbedder::new());
        let extractor = Arc::new(FixtureExtractor::new(5, 2));
        let client = build_client(
            short_term.clone(),
            long_term.clone(),
            embedder.clone(),
            extractor,
        );

        let messages: Vec<NewMessage> = (0..100)
            .map(|i| NewMessage {
                role: MessageRole::User,
                content: format!("m{i} text"),
                metadata: Metadata::default(),
                timestamp: None,
            })
            .collect();

        // max_concurrency = 25 => window = 100 messages => 1 embed_batch for messages + 1 embed_batch for all entities.
        client
            .short_term()
            .add_messages_batch(
                "sess-100",
                &messages,
                AddMessagesBatchOptions {
                    batch_size: 100,
                    generate_embeddings: true,
                    extract_entities: true,
                    extract_relations: true,
                    max_concurrency: 25,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        // Regression assertion: ZERO per-entity single `embed` calls.
        assert!(embedder.single_inputs().is_empty());
        let batch_calls = embedder.batch_inputs();
        // Call 0: 100 message contents; Call 1: deduplicated entity names (1 shared + 400 unique = 401).
        assert_eq!(batch_calls.len(), 2);
        assert_eq!(batch_calls[0].len(), 100);
        assert_eq!(batch_calls[1].len(), 401);
        assert_eq!(long_term.batch_calls.load(Ordering::SeqCst), 1);
        assert_eq!(long_term.total_batches_received.load(Ordering::SeqCst), 100);
        assert_eq!(long_term.upsert_entity_calls.load(Ordering::SeqCst), 0);

        // Now test extract_entities_from_session over the same 100 stored messages.
        let stats = client
            .short_term()
            .extract_entities_from_session(
                "sess-100",
                ExtractSessionOptions {
                    batch_size: 100,
                    skip_existing: false,
                    extract_relations: true,
                    max_concurrency: 25,
                    generate_embeddings: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert!(embedder.single_inputs().is_empty());
        let batch_calls = embedder.batch_inputs();
        // Only 1 additional embed_batch call for the entire 100-message session extraction window!
        assert_eq!(batch_calls.len(), 3);
        assert_eq!(batch_calls[2].len(), 401);
        assert_eq!(stats.messages_processed, 100);
        assert_eq!(stats.entities_extracted, 500);
        assert_eq!(stats.entities_created, 500);
        assert_eq!(stats.entities_merged, 0);
        assert_eq!(stats.relations_extracted, 200);
        assert_eq!(long_term.batch_calls.load(Ordering::SeqCst), 2);
        assert_eq!(long_term.upsert_entity_calls.load(Ordering::SeqCst), 0);
    }
}
