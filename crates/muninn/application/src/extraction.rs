//! Opt-in ingestion: prepare all external inference before any graph mutation.
use crate::long_term::EntityOverrides;
use crate::ontology_resolver::{
    CandidateScope, EntityResolution, OntologyResolver, ResolutionAction, ResolutionMention,
    MAX_STORED_CONTEXT_CHARS,
};
use crate::{AddEntityOptions, AddMessageOptions, AddRelationshipOptions, LongTermMemory};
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
    AtomicExtractionRelation, OwnerScope,
};
use muninn_core::resolution::DeduplicationAction;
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
            let embedding = self
                .long_term
                .embed(options.generate_embedding, &entity.name)
                .await?;
            plan.entities
                .push(PlannedEntity::unresolved(entity, embedding));
        }
        Ok(plan)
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
        let mut counts = ExtractionCounts {
            entities_extracted: plan.entities.len(),
            ..ExtractionCounts::default()
        };
        let base = MentionProvenance {
            source_message_ids: vec![message],
            evidence: Some(text.to_owned()),
            derived: plan.derived,
            ..Default::default()
        };
        for id in plan.existing {
            self.long_term
                .link_entity_to_message_with_provenance(id, message, &base)
                .await?;
        }
        let mut names = HashMap::new();
        let mut nodes: Vec<Uuid> = Vec::with_capacity(plan.entities.len());
        for planned in plan.entities {
            let PlannedEntity {
                entity,
                embedding,
                resolution,
                canonical_name,
                metadata,
            } = planned;
            let provenance = MentionProvenance {
                confidence: entity.confidence,
                start_pos: entity.start_pos,
                end_pos: entity.end_pos,
                extractor: entity.extractor.clone(),
                ..base.clone()
            };
            let target = match &resolution {
                AtomicEntityResolution::Merge { target, .. }
                | AtomicEntityResolution::Review { target, .. } => match *target {
                    AtomicEntityTarget::Existing(id) => Some(id),
                    AtomicEntityTarget::Earlier(index) => nodes.get(index).copied(),
                },
                AtomicEntityResolution::Create => None,
            };
            if let (AtomicEntityResolution::Merge { alias, .. }, Some(target)) =
                (&resolution, target)
            {
                // No new node: the mention lands on the resolved entity. A
                // target deleted since planning falls through to a create.
                if self
                    .long_term
                    .link_entity_to_message_with_provenance(target, message, &provenance)
                    .await?
                {
                    if let Some(alias) = alias {
                        self.long_term.add_entity_alias(target, alias).await?;
                    }
                    counts.entities_merged += 1;
                    nodes.push(target);
                    names.insert(entity.name, target);
                    continue;
                }
            }
            // The declared reference configuration runs ingest extraction with
            // the legacy resolution off: extracted entities are created, not
            // vector-deduplicated. The all-positive hash vectors would collide
            // every same-type candidate above auto_merge otherwise.
            let options = AddEntityOptions {
                subtype: entity.subtype.clone(),
                generate_embedding: false,
                resolution: None,
                resolve: false,
                metadata,
                ..Default::default()
            };
            let overrides = EntityOverrides {
                canonical_name,
                confidence: None,
            };
            let (stored, deduplication) = self
                .long_term
                .add_entity_prepared(
                    &entity.name,
                    &entity.entity_type,
                    options,
                    embedding,
                    overrides,
                )
                .await?;
            if deduplication.action == DeduplicationAction::Merged {
                counts.entities_merged += 1;
            } else {
                counts.entities_created += 1;
            }
            if let (
                AtomicEntityResolution::Review {
                    confidence,
                    match_type,
                    ..
                },
                Some(target),
            ) = (&resolution, target)
            {
                if target != stored.id {
                    self.long_term
                        .flag_same_as(stored.id, target, *confidence, match_type)
                        .await?;
                }
            }
            self.long_term
                .link_entity_to_message_with_provenance(stored.id, message, &provenance)
                .await?;
            nodes.push(stored.id);
            names.insert(entity.name, stored.id);
        }
        for relation in plan.relations.into_iter().filter(|r| r.confidence >= 0.85) {
            if let (Some(source), Some(target)) =
                (names.get(&relation.source), names.get(&relation.target))
            {
                self.long_term
                    .add_relationship(
                        *source,
                        *target,
                        &relation.relation_type,
                        AddRelationshipOptions {
                            confidence: relation.confidence,
                            ..Default::default()
                        },
                    )
                    .await?;
                counts.relations_extracted += 1;
            }
        }
        Ok(counts)
    }

    /// Extract from already stored messages: up to `max_concurrency`
    /// extractions run at once, then each message is resolved and written in
    /// input order, so a later message resolves onto what an earlier one of
    /// the same window wrote, as a sequential ingest would.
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
            let plans: Vec<ExtractionPlan> =
                futures::stream::iter(window.iter().map(|(_, text)| self.plan(text, &options)))
                    .buffered(concurrency)
                    .try_collect()
                    .await?;
            for ((id, text), mut plan) in window.iter().zip(plans) {
                self.resolve_plan(&mut plan, &options, scope).await;
                counts += self.persist(*id, text, plan).await?;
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
