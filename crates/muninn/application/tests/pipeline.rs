//! Multi-stage extraction pipeline, merge strategies and batch extraction
//! (agent-memory 0.9.0 `extraction/pipeline.py`, `test_extraction_pipeline.py`
//! and `test_batch_extraction.py`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::pipeline::{
    apply_min_confidence, extract_batch, merge_extraction_results, BatchExtractionResult,
    BatchItemResult, BatchOptions, ConditionalPipeline, ExtractionPipeline, ExtractorStage,
    MergeStrategy, NoOpExtractor, StageCondition,
};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedPreference, ExtractedRelation,
    ExtractionResult,
};
use muninn_core::ontology::{OntologyEntityType, OntologyView};
use muninn_core::{MemoryError, MemoryResult};

// -- fakes ------------------------------------------------------------------

fn entity(name: &str, entity_type: &str, confidence: f64) -> ExtractedEntity {
    ExtractedEntity {
        name: name.to_owned(),
        entity_type: entity_type.to_owned(),
        confidence,
        ..ExtractedEntity::default()
    }
}

fn with_id(mut entity: ExtractedEntity, id: &str) -> ExtractedEntity {
    entity.id = Some(id.to_owned());
    entity
}

fn relation(source: &str, target: &str, rel_type: &str, confidence: f64) -> ExtractedRelation {
    ExtractedRelation {
        source: source.to_owned(),
        target: target.to_owned(),
        relation_type: rel_type.to_owned(),
        confidence,
        ..ExtractedRelation::default()
    }
}

fn entities(list: Vec<ExtractedEntity>) -> ExtractionResult {
    ExtractionResult {
        entities: list,
        ..ExtractionResult::default()
    }
}

fn names(result: &ExtractionResult) -> Vec<&str> {
    result.entities.iter().map(|e| e.name.as_str()).collect()
}

/// Returns a fixed result and counts its calls.
struct Fixed {
    result: ExtractionResult,
    calls: AtomicUsize,
}

impl Fixed {
    fn new(result: ExtractionResult) -> Arc<Self> {
        Arc::new(Self {
            result,
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EntityExtractor for Fixed {
    async fn extract(&self, _: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.result.clone())
    }
}

struct Failing;

#[async_trait]
impl EntityExtractor for Failing {
    async fn extract(&self, _: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        Err(MemoryError::provider("stage exploded: SYNTH-SECRET body"))
    }
}

/// Echoes the text: fails on texts containing "fail", otherwise returns
/// `per_text` entities and the text as `source_text`. Tracks concurrency.
struct Echo {
    per_text: usize,
    delay: Duration,
    calls: AtomicUsize,
    in_flight: AtomicUsize,
    peak: AtomicUsize,
}

impl Echo {
    fn new(per_text: usize, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            per_text,
            delay,
            calls: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl EntityExtractor for Echo {
    async fn extract(&self, text: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        if text.contains("fail") {
            return Err(MemoryError::provider(
                "Extraction failed: SYNTH-SECRET body",
            ));
        }
        Ok(ExtractionResult {
            entities: (0..self.per_text)
                .map(|i| entity(&format!("{text} #{i}"), "OBJECT", 0.9))
                .collect(),
            source_text: Some(text.to_owned()),
            ..ExtractionResult::default()
        })
    }
}

fn stage(name: &str, extractor: Arc<dyn EntityExtractor>) -> ExtractorStage {
    ExtractorStage::new(name, extractor)
}

struct Patterns(Vec<(String, String, String)>);

impl OntologyView for Patterns {
    fn label_for(&self, pole_type: &str, _subtype: Option<&str>) -> Option<String> {
        match pole_type {
            "PERSON" => Some("Person".to_owned()),
            "ORGANIZATION" => Some("Company".to_owned()),
            _ => None,
        }
    }
    fn entity_types(&self) -> Vec<OntologyEntityType> {
        Vec::new()
    }
    fn patterns(&self) -> Vec<(String, String, String)> {
        self.0.clone()
    }
}

// -- merge --------------------------------------------------------------------

#[test]
fn merging_zero_inputs_is_empty_and_one_input_is_unchanged() {
    assert_eq!(
        merge_extraction_results(&[], MergeStrategy::Union),
        ExtractionResult::default()
    );
    let single = ExtractionResult {
        entities: vec![entity("Ada", "PERSON", 0.5), entity("ada", "PERSON", 0.9)],
        source_text: Some("x".to_owned()),
        ..ExtractionResult::default()
    };
    assert_eq!(
        merge_extraction_results(std::slice::from_ref(&single), MergeStrategy::Confidence),
        single
    );
}

#[test]
fn union_keeps_all_unique_with_the_highest_confidence() {
    let a = entities(vec![
        entity("John", "PERSON", 0.8),
        entity("Acme", "ORGANIZATION", 0.9),
    ]);
    let b = entities(vec![
        entity("john", "PERSON", 0.7),
        entity("NYC", "LOCATION", 0.8),
    ]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Union);
    assert_eq!(names(&merged), ["John", "Acme", "NYC"]);
    assert!((merged.entities[0].confidence - 0.8).abs() < 1e-9);
}

#[test]
fn confidence_keeps_the_strongest_copy_in_first_seen_order() {
    let a = entities(vec![
        entity("Ada", "PERSON", 0.6),
        entity("Acme", "ORGANIZATION", 0.9),
    ]);
    let b = entities(vec![entity("ada", "PERSON", 0.8)]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Confidence);
    assert_eq!(names(&merged), ["ada", "Acme"]);
    assert!((merged.entities[0].confidence - 0.8).abs() < 1e-9);
    assert!((merged.entities[1].confidence - 0.9).abs() < 1e-9);
}

#[test]
fn ties_keep_the_first_copy_and_the_type_is_case_sensitive() {
    let a = entities(vec![entity("Ada", "PERSON", 0.8)]);
    let b = entities(vec![
        entity("ADA", "PERSON", 0.8),
        entity("Ada", "person", 0.1),
    ]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Confidence);
    assert_eq!(names(&merged), ["Ada", "Ada"]);
    assert_eq!(merged.entities[1].entity_type, "person");
}

#[test]
fn intersection_boosts_agreed_entities() {
    let a = entities(vec![
        entity("Ada", "PERSON", 0.8),
        entity("Acme", "ORGANIZATION", 0.9),
    ]);
    let b = entities(vec![entity("Ada", "PERSON", 0.7)]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Intersection);
    assert_eq!(names(&merged), ["Ada"]);
    assert!((merged.entities[0].confidence - 0.88).abs() < 1e-9);
}

#[test]
fn intersection_counts_duplicates_within_one_stage_and_caps_at_one() {
    let a = entities(vec![
        entity("Ada", "PERSON", 0.95),
        entity("ada", "PERSON", 0.5),
    ]);
    let b = entities(vec![entity("Acme", "ORGANIZATION", 0.9)]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Intersection);
    assert_eq!(names(&merged), ["Ada"]);
    assert!((merged.entities[0].confidence - 1.0).abs() < 1e-9);
}

#[test]
fn cascade_takes_the_first_list_then_only_new_keys() {
    let a = entities(vec![entity("John", "PERSON", 0.8)]);
    let b = entities(vec![
        entity("John", "PERSON", 0.95),
        entity("Acme", "ORGANIZATION", 0.9),
    ]);
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Cascade);
    assert_eq!(names(&merged), ["John", "Acme"]);
    assert!((merged.entities[0].confidence - 0.8).abs() < 1e-9);
}

#[test]
fn first_success_takes_the_first_non_empty_list() {
    let empty = ExtractionResult::default();
    let a = entities(vec![entity("John", "PERSON", 0.5)]);
    let b = entities(vec![entity("Acme", "ORGANIZATION", 0.9)]);
    let merged = merge_extraction_results(&[empty, a, b], MergeStrategy::FirstSuccess);
    assert_eq!(names(&merged), ["John"]);
}

#[test]
fn a_replaced_copy_keeps_its_mention_id_for_relations() {
    let spacy = entities(vec![entity("John Smith", "PERSON", 0.85)]);
    let gliner = ExtractionResult {
        entities: vec![
            with_id(entity("John Smith", "PERSON", 0.7), "e0"),
            with_id(entity("Acme", "ORGANIZATION", 0.8), "e1"),
        ],
        relations: vec![ExtractedRelation {
            source_id: Some("e0".to_owned()),
            target_id: Some("e1".to_owned()),
            ..relation("John Smith", "Acme", "EMPLOYED_BY", 0.9)
        }],
        ..ExtractionResult::default()
    };
    let merged = merge_extraction_results(&[spacy, gliner], MergeStrategy::Confidence);
    let john = &merged.entities[0];
    assert!((john.confidence - 0.85).abs() < 1e-9);
    assert_eq!(john.id.as_deref(), Some("e0"));
    assert_eq!(apply_min_confidence(merged, 0.5).relations.len(), 1);
}

#[test]
fn a_replaced_id_is_remapped_onto_the_survivors_id() {
    let low = ExtractionResult {
        entities: vec![with_id(entity("Acme", "ORGANIZATION", 0.6), "a")],
        relations: vec![ExtractedRelation {
            source_id: Some("a".to_owned()),
            target_id: Some("a".to_owned()),
            ..relation("Acme", "Acme", "X", 1.0)
        }],
        ..ExtractionResult::default()
    };
    let high = entities(vec![with_id(entity("Acme", "ORGANIZATION", 0.9), "b")]);
    let merged = merge_extraction_results(&[low, high], MergeStrategy::Confidence);
    let ids: Vec<_> = merged.entities.iter().map(|e| e.id.as_deref()).collect();
    assert_eq!(ids, [Some("b")]);
    let rel = &merged.relations[0];
    assert_eq!(
        (rel.source_id.as_deref(), rel.target_id.as_deref()),
        (Some("b"), Some("b"))
    );
}

#[test]
fn relations_preferences_and_source_text_deduplicate_first_wins() {
    let pref = |category: &str, preference: &str, confidence: f64| ExtractedPreference {
        category: category.to_owned(),
        preference: preference.to_owned(),
        confidence,
        ..ExtractedPreference::default()
    };
    let a = ExtractionResult {
        entities: vec![entity("John", "PERSON", 0.9)],
        relations: vec![
            relation("John", "Acme", "WORKS_AT", 0.5),
            relation("John", "NYC", "LIVES_IN", 0.5),
        ],
        preferences: vec![pref("food", "pizza", 0.4)],
        source_text: None,
    };
    let b = ExtractionResult {
        entities: vec![entity("Acme", "ORGANIZATION", 0.9)],
        relations: vec![
            relation("John", "Acme", "WORKS_AT", 0.9),
            relation("john", "Acme", "WORKS_AT", 0.9),
        ],
        preferences: vec![pref("food", "pizza", 0.9), pref("music", "jazz", 0.9)],
        source_text: Some("second".to_owned()),
    };
    let merged = merge_extraction_results(&[a, b], MergeStrategy::Union);
    assert_eq!(merged.relations.len(), 3);
    assert!((merged.relations[0].confidence - 0.5).abs() < 1e-9);
    assert_eq!(merged.preferences.len(), 2);
    assert!((merged.preferences[0].confidence - 0.4).abs() < 1e-9);
    assert_eq!(merged.source_text.as_deref(), Some("second"));
}

#[test]
fn min_confidence_drops_weak_entities_and_dangling_relations() {
    let result = ExtractionResult {
        entities: vec![
            with_id(entity("Ada", "PERSON", 0.9), "p"),
            entity("Acme", "ORGANIZATION", 0.9),
            entity("Weak", "OBJECT", 0.2),
        ],
        relations: vec![
            ExtractedRelation {
                source_id: Some("p".to_owned()),
                ..relation("whatever", "acme", "WORKS_AT", 0.9)
            },
            relation("Ada", "Weak", "OWNS", 0.9),
            relation("Ada", "Acme", "LIKES", 0.1),
            ExtractedRelation {
                source_id: Some("missing".to_owned()),
                ..relation("Ada", "Acme", "KNOWS", 0.9)
            },
        ],
        ..ExtractionResult::default()
    };
    let floored = apply_min_confidence(result, 0.5);
    assert_eq!(names(&floored), ["Ada", "Acme"]);
    let kept: Vec<&str> = floored
        .relations
        .iter()
        .map(|r| r.relation_type.as_str())
        .collect();
    assert_eq!(kept, ["WORKS_AT"]);
}

#[test]
fn merge_strategy_round_trips_and_maps_from_config() {
    assert_eq!(MergeStrategy::default(), MergeStrategy::Confidence);
    for (text, strategy) in [
        ("union", MergeStrategy::Union),
        ("intersection", MergeStrategy::Intersection),
        ("confidence", MergeStrategy::Confidence),
        ("cascade", MergeStrategy::Cascade),
        ("first_success", MergeStrategy::FirstSuccess),
    ] {
        assert_eq!(text.parse::<MergeStrategy>().unwrap(), strategy);
        assert_eq!(strategy.as_str(), text);
        assert_eq!(serde_json::to_value(strategy).unwrap(), text);
    }
    assert!("best".parse::<MergeStrategy>().is_err());
    assert_eq!(
        MergeStrategy::from(muninn_core::MergeStrategy::Cascade),
        MergeStrategy::Cascade
    );
}

// -- pipeline -----------------------------------------------------------------

#[tokio::test]
async fn noop_returns_an_empty_result_with_the_source_text() {
    let result = NoOpExtractor
        .extract("Some text", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.is_empty());
    assert_eq!(result.source_text.as_deref(), Some("Some text"));
}

#[test]
fn pipeline_defaults_match_upstream() {
    let pipeline = ExtractionPipeline::new(Vec::new());
    assert_eq!(pipeline.merge_strategy, MergeStrategy::Confidence);
    assert!(!pipeline.stop_on_success);
    assert_eq!(pipeline.min_entities_for_success, 1);
    assert!(pipeline.fallback_on_error);
    assert!(pipeline.ontology.is_none());
    assert!(pipeline.min_confidence.is_none());
}

#[test]
fn stages_can_be_added_removed_and_named() {
    let mut pipeline = ExtractionPipeline::new(vec![stage(
        "spacy",
        Fixed::new(ExtractionResult::default()),
    )]);
    pipeline.add_stage(stage("llm", Arc::new(NoOpExtractor)));
    pipeline.add_stage(ExtractorStage::of(NoOpExtractor));
    assert_eq!(pipeline.stage_names(), ["spacy", "llm", "NoOpExtractor"]);
    assert!(pipeline.remove_stage("spacy"));
    assert!(!pipeline.remove_stage("spacy"));
    assert_eq!(pipeline.stage_names(), ["llm", "NoOpExtractor"]);
}

#[tokio::test]
async fn pipeline_runs_all_stages_and_merges() {
    let first = Fixed::new(entities(vec![entity("John", "PERSON", 0.8)]));
    let second = Fixed::new(entities(vec![entity("Acme", "ORGANIZATION", 0.9)]));
    let pipeline =
        ExtractionPipeline::new(vec![stage("a", first.clone()), stage("b", second.clone())]);
    let details = pipeline
        .extract_with_details("John works at Acme", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(first.calls(), 1);
    assert_eq!(second.calls(), 1);
    assert_eq!(details.final_result.entity_count(), 2);
    assert_eq!(details.stages_run(), 2);
    assert_eq!(details.successful_stages(), 2);
    assert_eq!(details.merge_strategy, MergeStrategy::Confidence);
    assert!(details.total_duration_ms >= 0.0);
    let by_extractor = details.get_entities_by_extractor();
    assert_eq!(by_extractor.len(), 1);
    assert_eq!(by_extractor[0].0, "unknown");
}

#[tokio::test]
async fn stop_on_success_skips_later_stages() {
    let first = Fixed::new(entities(vec![entity("John", "PERSON", 0.8)]));
    let second = Fixed::new(entities(vec![entity("Acme", "ORGANIZATION", 0.9)]));
    let mut pipeline =
        ExtractionPipeline::new(vec![stage("a", first.clone()), stage("b", second.clone())]);
    pipeline.stop_on_success = true;
    let result = pipeline
        .extract("x", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(second.calls(), 0);
    assert_eq!(names(&result), ["John"]);

    pipeline.min_entities_for_success = 2;
    let result = pipeline
        .extract("x", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(second.calls(), 1);
    assert_eq!(result.entity_count(), 2);
}

#[tokio::test]
async fn failing_stage_falls_back() {
    let second = Fixed::new(entities(vec![entity("Ada", "PERSON", 0.9)]));
    let pipeline = ExtractionPipeline::new(vec![
        stage("broken", Arc::new(Failing)),
        stage("ok", second),
    ]);
    let details = pipeline
        .extract_with_details("Ada", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(names(&details.final_result), ["Ada"]);
    let first = &details.stage_results[0];
    assert_eq!(first.stage_name, "broken");
    assert!(!first.success);
    // Provider error text can carry response bodies: only the category is kept.
    assert_eq!(first.error.as_deref(), Some("provider error"));
    assert_eq!(first.result.source_text.as_deref(), Some("Ada"));
    assert!(details.stage_results[1].success);
    assert_eq!(details.successful_stages(), 1);
}

#[tokio::test]
async fn fail_without_fallback_returns_the_stage_error() {
    let second = Fixed::new(entities(vec![entity("Ada", "PERSON", 0.9)]));
    let mut pipeline = ExtractionPipeline::new(vec![
        stage("broken", Arc::new(Failing)),
        stage("ok", second.clone()),
    ]);
    pipeline.fallback_on_error = false;
    let error = pipeline
        .extract("Ada", &ExtractOptions::default())
        .await
        .expect_err("no fallback");
    assert!(error.to_string().contains("stage exploded"));
    assert_eq!(second.calls(), 0);
}

#[tokio::test]
async fn a_pipeline_without_stages_returns_an_empty_result() {
    let result = ExtractionPipeline::new(Vec::new())
        .extract("", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entity_count(), 0);
}

#[tokio::test]
async fn first_success_stops_and_returns_the_first_result_with_entities() {
    let empty = Fixed::new(ExtractionResult {
        source_text: Some("from empty".to_owned()),
        ..ExtractionResult::default()
    });
    let first = Fixed::new(ExtractionResult {
        entities: vec![entity("John", "PERSON", 0.4)],
        relations: vec![relation("John", "John", "IS", 0.9)],
        ..ExtractionResult::default()
    });
    let later = Fixed::new(entities(vec![entity("Acme", "ORGANIZATION", 0.9)]));
    let mut pipeline = ExtractionPipeline::new(vec![
        stage("empty", empty.clone()),
        stage("first", first),
        stage("later", later.clone()),
    ]);
    pipeline.merge_strategy = MergeStrategy::FirstSuccess;
    let details = pipeline
        .extract_with_details("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(later.calls(), 0);
    assert_eq!(details.stages_run(), 2);
    assert_eq!(names(&details.final_result), ["John"]);
    assert_eq!(details.final_result.relations.len(), 1);
    assert_eq!(details.final_result.source_text, None);

    let mut nothing = ExtractionPipeline::new(vec![stage("empty", empty)]);
    nothing.merge_strategy = MergeStrategy::FirstSuccess;
    let result = nothing
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.is_empty());
    assert_eq!(result.source_text.as_deref(), Some("text"));
}

#[tokio::test]
async fn min_confidence_and_ontology_apply_after_merging() {
    let first = Fixed::new(ExtractionResult {
        entities: vec![
            entity("Ada", "PERSON", 0.9),
            entity("Acme", "ORGANIZATION", 0.9),
        ],
        relations: vec![relation("Ada", "Acme", "EMPLOYED_BY", 0.9)],
        ..ExtractionResult::default()
    });
    let second = Fixed::new(ExtractionResult {
        entities: vec![entity("Weak", "OBJECT", 0.3)],
        relations: vec![relation("Ada", "Acme", "FOUNDED", 0.9)],
        ..ExtractionResult::default()
    });
    let mut pipeline = ExtractionPipeline::new(vec![stage("a", first), stage("b", second)]);
    pipeline.min_confidence = Some(0.5);
    pipeline.ontology = Some(Arc::new(Patterns(vec![(
        "Person".to_owned(),
        "EMPLOYED_BY".to_owned(),
        "Company".to_owned(),
    )])));
    let result = pipeline
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(names(&result), ["Ada", "Acme"]);
    let kept: Vec<&str> = result
        .relations
        .iter()
        .map(|r| r.relation_type.as_str())
        .collect();
    assert_eq!(kept, ["EMPLOYED_BY"]);
}

#[tokio::test]
async fn conditional_pipeline_skips_stages_by_condition() {
    let cheap = Fixed::new(entities(vec![entity("John", "PERSON", 0.8)]));
    let expensive = Fixed::new(entities(vec![entity("Acme", "ORGANIZATION", 0.9)]));
    let seen: Arc<Mutex<Vec<Option<usize>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_in_condition = seen.clone();
    let condition: StageCondition =
        Arc::new(move |text: &str, previous: Option<&ExtractionResult>| {
            seen_in_condition
                .lock()
                .unwrap()
                .push(previous.map(ExtractionResult::entity_count));
            previous.is_none_or(|p| p.entity_count() < 2) && !text.is_empty()
        });
    let mut conditions = HashMap::new();
    conditions.insert("expensive".to_owned(), condition);
    let pipeline = ConditionalPipeline::new(
        ExtractionPipeline::new(vec![
            stage("cheap", cheap.clone()),
            stage("broken", Arc::new(Failing)),
            stage("expensive", expensive.clone()),
        ]),
        conditions.clone(),
    );
    let details = pipeline
        .extract_with_details("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(expensive.calls(), 1);
    assert_eq!(*seen.lock().unwrap(), [Some(1)]);
    assert_eq!(details.final_result.entity_count(), 2);
    assert_eq!(details.stages_run(), 3);

    let skipping = ConditionalPipeline::new(
        ExtractionPipeline::new(vec![
            stage("cheap", cheap),
            stage("expensive", expensive.clone()),
        ]),
        conditions,
    );
    let result = skipping
        .extract("", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(expensive.calls(), 1);
    assert_eq!(names(&result), ["John"]);
}

#[tokio::test]
async fn conditional_pipeline_merges_even_with_first_success() {
    let first = Fixed::new(entities(vec![entity("John", "PERSON", 0.8)]));
    let second = Fixed::new(entities(vec![entity("Acme", "ORGANIZATION", 0.9)]));
    let mut inner = ExtractionPipeline::new(vec![stage("a", first), stage("b", second.clone())]);
    inner.merge_strategy = MergeStrategy::FirstSuccess;
    let pipeline = ConditionalPipeline::new(inner, HashMap::new());
    let result = pipeline
        .extract("x", &ExtractOptions::default())
        .await
        .unwrap();
    // Only `stop_on_success` stops a conditional pipeline early.
    assert_eq!(second.calls(), 1);
    assert_eq!(names(&result), ["John"]);
}

// -- batch --------------------------------------------------------------------

fn item(index: usize, success: bool, count: usize) -> BatchItemResult {
    BatchItemResult {
        index,
        result: entities(
            (0..count)
                .map(|i| entity(&format!("e{i}"), "OBJECT", 1.0))
                .collect(),
        ),
        success,
        error: (!success).then(|| "Extraction failed".to_owned()),
        duration_ms: 0.0,
    }
}

#[test]
fn batch_result_statistics() {
    let empty = BatchExtractionResult::default();
    assert_eq!(empty.total_items(), 0);
    assert_eq!(empty.successful_items(), 0);
    assert_eq!(empty.failed_items(), 0);
    assert!(empty.success_rate().abs() < f64::EPSILON);
    assert_eq!(empty.total_entities(), 0);
    assert_eq!(empty.total_relations(), 0);
    assert!(empty.get_extraction_results().is_empty());
    assert!(empty.get_all_entities().is_empty());
    assert!(empty.get_errors().is_empty());

    let mut unnamed = item(2, false, 0);
    unnamed.error = None;
    let mixed = BatchExtractionResult {
        results: vec![
            item(0, true, 1),
            item(1, false, 5),
            item(2, true, 1),
            unnamed,
        ],
        total_duration_ms: 0.0,
    };
    assert_eq!(mixed.total_items(), 4);
    assert_eq!(mixed.successful_items(), 2);
    assert_eq!(mixed.failed_items(), 2);
    assert!((mixed.success_rate() - 0.5).abs() < 1e-9);
    assert_eq!(mixed.total_entities(), 2);
    assert_eq!(mixed.get_all_entities().len(), 2);
    assert_eq!(mixed.get_extraction_results().len(), 2);
    assert_eq!(
        mixed.get_errors(),
        [
            (1, "Extraction failed".to_owned()),
            (2, "Unknown error".to_owned())
        ]
    );
}

fn texts(list: &[&str]) -> Vec<String> {
    list.iter().map(|t| (*t).to_owned()).collect()
}

#[tokio::test]
async fn batch_progress_and_errors() {
    let progress: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = progress.clone();
    let options = BatchOptions {
        on_progress: Some(Arc::new(move |done, total| {
            sink.lock().unwrap().push((done, total))
        })),
        ..BatchOptions::default()
    };
    let extractor = Echo::new(2, Duration::ZERO);
    let result = extract_batch(
        extractor.as_ref(),
        &texts(&["one", "please fail", "three"]),
        options,
    )
    .await
    .unwrap();
    assert_eq!(*progress.lock().unwrap(), [(1, 3), (2, 3), (3, 3)]);
    assert!((result.success_rate() - 2.0 / 3.0).abs() < 1e-9);
    let errors = result.get_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, 1);
    assert_eq!(errors[0].1, "provider error");
    assert_eq!(result.total_entities(), 4);
    assert_eq!(
        result.results[1].result.source_text.as_deref(),
        Some("please fail")
    );
}

#[test]
fn batch_options_default_to_upstream_values() {
    let options = BatchOptions::default();
    assert_eq!(options.batch_size, 10);
    assert_eq!(options.max_concurrency, 5);
    assert!(options.entity_types.is_none());
    assert!(options.extract_relations);
    assert!(options.extract_preferences);
    assert!(options.on_progress.is_none());
    assert!(!options.fail_fast);
}

#[tokio::test]
async fn batch_preserves_order_and_handles_empty_input() {
    let extractor = Echo::new(1, Duration::from_millis(1));
    let empty = extract_batch(extractor.as_ref(), &[], BatchOptions::default())
        .await
        .unwrap();
    assert_eq!(empty.total_items(), 0);
    assert_eq!(extractor.calls.load(Ordering::SeqCst), 0);

    let inputs: Vec<String> = (0..25).map(|i| format!("Text {i}")).collect();
    let options = BatchOptions {
        batch_size: 7,
        ..BatchOptions::default()
    };
    let result = extract_batch(extractor.as_ref(), &inputs, options)
        .await
        .unwrap();
    assert_eq!(result.total_items(), 25);
    assert_eq!(result.successful_items(), 25);
    for (i, item) in result.results.iter().enumerate() {
        assert_eq!(item.index, i);
        assert_eq!(
            item.result.source_text.as_deref(),
            Some(format!("Text {i}").as_str())
        );
    }
}

#[tokio::test]
async fn batch_concurrency_is_bounded() {
    let extractor = Echo::new(1, Duration::from_millis(20));
    let inputs: Vec<String> = (0..10).map(|i| format!("Text {i}")).collect();
    let options = BatchOptions {
        max_concurrency: 3,
        ..BatchOptions::default()
    };
    let result = extract_batch(extractor.as_ref(), &inputs, options)
        .await
        .unwrap();
    assert_eq!(result.successful_items(), 10);
    let peak = extractor.peak.load(Ordering::SeqCst);
    assert!(peak > 1, "expected parallel extraction, peak was {peak}");
    assert!(peak <= 3, "concurrency bound exceeded: {peak}");
}

#[tokio::test]
async fn batch_fail_fast_returns_the_error() {
    let extractor = Echo::new(1, Duration::ZERO);
    let options = BatchOptions {
        fail_fast: true,
        ..BatchOptions::default()
    };
    let error = extract_batch(
        extractor.as_ref(),
        &texts(&["ok", "fail here", "ok"]),
        options,
    )
    .await
    .expect_err("fail fast");
    assert!(error.to_string().contains("Extraction failed"));
}

#[tokio::test]
async fn pipeline_batch_uses_the_stage_fallback() {
    let mut pipeline = ExtractionPipeline::new(vec![stage("echo", Echo::new(1, Duration::ZERO))]);
    pipeline.min_entities_for_success = 1;
    let inputs = texts(&["a", "fail 1", "b", "fail 2", "c"]);
    let result = pipeline
        .extract_batch(&inputs, BatchOptions::default())
        .await
        .unwrap();
    assert_eq!(result.total_items(), 5);
    assert_eq!(result.successful_items(), 5);
    let counts: Vec<usize> = result
        .results
        .iter()
        .map(|r| r.result.entity_count())
        .collect();
    assert_eq!(counts, [1, 0, 1, 0, 1]);
}
