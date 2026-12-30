//! Opt-in ingestion: prepare all external inference before any graph mutation.
use crate::{AddEntityOptions, AddMessageOptions, AddRelationshipOptions, LongTermMemory};
use futures::{StreamExt, TryStreamExt};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedRelation, ExtractionMode,
    MentionProvenance,
};
use muninn_core::model::{parse_entity_type, Entity, EntityRef, Metadata};
use muninn_core::ports::{AtomicExtractionBatch, AtomicExtractionEntity, AtomicExtractionRelation};
use muninn_core::resolution::DeduplicationAction;
use muninn_core::{MemoryError, MemoryResult};
use std::collections::HashMap;
use std::sync::Arc;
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

pub(crate) struct IngestionExtraction {
    pub long_term: LongTermMemory,
    pub extractor: Option<Arc<dyn EntityExtractor>>,
}

#[derive(Default)]
pub(crate) struct ExtractionPlan {
    existing: Vec<Uuid>,
    entities: Vec<(ExtractedEntity, Option<Vec<f64>>)>,
    relations: Vec<ExtractedRelation>,
    derived: bool,
}

impl IngestionExtraction {
    pub async fn prepare(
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
        for entity in entities {
            if entity.confidence < 0.85 {
                continue;
            }
            let embedding = self
                .long_term
                .embed(options.generate_embedding, &entity.name)
                .await?;
            plan.entities.push((entity, embedding));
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
            .map(|(extracted, embedding)| {
                let (entity_type, parsed_subtype) = parse_entity_type(&extracted.entity_type);
                let subtype = extracted.subtype.clone().or(parsed_subtype);
                let entity = Entity {
                    id: Uuid::new_v4(),
                    name: extracted.name.clone(),
                    canonical_name: Some(extracted.name.clone()),
                    entity_type,
                    subtype,
                    description: None,
                    confidence: extracted.confidence,
                    aliases: Vec::new(),
                    embedding: embedding.clone(),
                    created_at: chrono::Utc::now(),
                    updated_at: None,
                    metadata: Metadata::new(),
                };
                let provenance = MentionProvenance {
                    confidence: extracted.confidence,
                    start_pos: extracted.start_pos,
                    end_pos: extracted.end_pos,
                    extractor: extracted.extractor.clone(),
                    ..base.clone()
                };
                AtomicExtractionEntity { entity, provenance }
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
        for (entity, embedding) in plan.entities {
            // The declared reference configuration runs ingest extraction with
            // resolution strategy `none`: extracted entities are created, not
            // vector-deduplicated. The all-positive hash vectors would collide
            // every same-type candidate above auto_merge otherwise.
            let options = AddEntityOptions {
                subtype: entity.subtype.clone(),
                generate_embedding: false,
                resolution: None,
                ..Default::default()
            };
            let (stored, deduplication) = self
                .long_term
                .add_entity_prepared(&entity.name, &entity.entity_type, options, embedding)
                .await?;
            if deduplication.action == DeduplicationAction::Merged {
                counts.entities_merged += 1;
            } else {
                counts.entities_created += 1;
            }
            let provenance = MentionProvenance {
                confidence: entity.confidence,
                start_pos: entity.start_pos,
                end_pos: entity.end_pos,
                extractor: entity.extractor,
                ..base.clone()
            };
            self.long_term
                .link_entity_to_message_with_provenance(stored.id, message, &provenance)
                .await?;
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
    /// extractions run at once, then each result is written in input order,
    /// so resolution sees entities in the order a sequential ingest would.
    pub async fn extract_in_order(
        &self,
        messages: &[(Uuid, &str)],
        extract_relations: bool,
        generate_embeddings: bool,
        max_concurrency: usize,
    ) -> MemoryResult<ExtractionCounts> {
        let concurrency = max_concurrency.max(1);
        let options = AddMessageOptions {
            extraction_mode: Some(ExtractionMode::Auto),
            extract_entities: Some(true),
            extract_relations,
            generate_embedding: generate_embeddings,
            ..AddMessageOptions::default()
        };
        let mut counts = ExtractionCounts::default();
        // Upstream bounds the in-flight window to four times the concurrency.
        for window in messages.chunks(concurrency.saturating_mul(4)) {
            let plans: Vec<ExtractionPlan> =
                futures::stream::iter(window.iter().map(|(_, text)| self.prepare(text, &options)))
                    .buffered(concurrency)
                    .try_collect()
                    .await?;
            for ((id, text), plan) in window.iter().zip(plans) {
                counts += self.persist(*id, text, plan).await?;
            }
        }
        Ok(counts)
    }
}
