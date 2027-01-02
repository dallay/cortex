//! `ExtractorBuilder` and `create_extractor` fidelity with upstream
//! `extraction/factory.py`. Sidecars are wiremock servers; nothing touches
//! the network or a model.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::pipeline::MergeStrategy;
use muninn_core::config::ExtractorType;
use muninn_core::extraction::{
    ChatMessage, CompletionOptions, EntityExtractor, ExtractOptions, LlmProvider,
};
use muninn_core::MemoryResult;
use muninn_ontology::OntologyDocument;
use muninn_sdk::extraction::{
    create_extractor, extractor_from_settings, resolve_ontology, BuiltExtractor, ExtractorBuilder,
};
use muninn_sdk::settings::ExtractionSettings;
use muninn_sdk::SdkError;
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Canned {
    reply: String,
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl LlmProvider for Canned {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        _: &CompletionOptions,
    ) -> MemoryResult<muninn_core::llm::Completion> {
        self.prompts
            .lock()
            .unwrap()
            .push(messages[1].content.clone());
        Ok(muninn_core::llm::Completion::new(
            self.reply.clone(),
            "canned",
        ))
    }
}

fn llm(reply: &str) -> Arc<Canned> {
    Arc::new(Canned {
        reply: reply.to_owned(),
        prompts: Mutex::new(Vec::new()),
    })
}

fn empty_result() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(
        json!({"entities": [], "relations": [], "preferences": [], "source_text": "x"}),
    )
}

fn medical() -> OntologyDocument {
    serde_json::from_value(json!({
        "domain": {"id": "medical", "name": "Medical"},
        "entity_types": [
            {"label": "Hospital", "pole_type": "ORGANIZATION", "subtype": null},
            {"label": "City", "pole_type": "LOCATION", "subtype": "GEOPOLITICAL"},
            {"label": "Doctor", "pole_type": "person"}
        ]
    }))
    .unwrap()
}

// -- builder -------------------------------------------------------------------

#[tokio::test]
async fn an_empty_builder_builds_the_noop_extractor() {
    let built = ExtractorBuilder::new().build().unwrap();
    assert!(matches!(built, BuiltExtractor::NoOp(_)));
    let result = built
        .extract("Alice", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.is_empty());
    assert_eq!(result.source_text.as_deref(), Some("Alice"));
}

#[test]
fn naming_an_ontology_enables_no_stage() {
    let built = ExtractorBuilder::new()
        .with_ontology(medical())
        .build()
        .unwrap();
    assert!(matches!(built, BuiltExtractor::NoOp(_)));
}

#[tokio::test]
async fn one_stage_is_returned_bare_without_a_confidence_floor() {
    let provider =
        llm("{\"entities\": [{\"name\": \"Alice\", \"type\": \"PERSON\", \"confidence\": 0.1}]}");
    let built = ExtractorBuilder::new()
        .with_llm_fallback(provider)
        .with_confidence_threshold(0.9)
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(built.stage_names(), ["llm"]);
    assert!(matches!(built, BuiltExtractor::Stage(_)));
    let result = built
        .extract("Alice", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities.len(), 1);
}

#[test]
fn several_stages_build_a_pipeline_with_the_merge_ontology_and_floor() {
    let built = ExtractorBuilder::new()
        .with_spacy("http://127.0.0.1:8765/extract")
        .with_gliner("http://127.0.0.1:8766", 0.5, None)
        .with_llm(llm("{}"))
        .with_ontology(medical())
        .with_confidence_threshold(0.7)
        .unwrap()
        .merge_by_cascade()
        .build()
        .unwrap();
    assert_eq!(built.stage_names(), ["spacy", "gliner2", "llm"]);
    let BuiltExtractor::Pipeline(pipeline) = built else {
        panic!("expected a pipeline");
    };
    assert_eq!(pipeline.merge_strategy, MergeStrategy::Cascade);
    assert_eq!(pipeline.min_confidence, Some(0.7));
    assert!(pipeline.ontology.is_some());
    assert!(!pipeline.stop_on_success);
}

#[test]
fn an_unconfigured_pipeline_keeps_every_relation() {
    let built = ExtractorBuilder::new()
        .with_spacy("http://127.0.0.1:8765/extract")
        .with_llm(llm("{}"))
        .merge_by_union()
        .build()
        .unwrap();
    let BuiltExtractor::Pipeline(pipeline) = built else {
        panic!("expected a pipeline");
    };
    assert!(pipeline.ontology.is_none());
    assert_eq!(pipeline.min_confidence, None);
    assert_eq!(pipeline.merge_strategy, MergeStrategy::Union);
}

#[test]
fn merge_methods_select_their_strategy() {
    let strategy = |builder: ExtractorBuilder| {
        let built = builder
            .with_spacy("http://127.0.0.1:8765/extract")
            .with_llm(llm("{}"))
            .build()
            .unwrap();
        match built {
            BuiltExtractor::Pipeline(pipeline) => pipeline.merge_strategy,
            _ => panic!("expected a pipeline"),
        }
    };
    assert_eq!(strategy(ExtractorBuilder::new()), MergeStrategy::Confidence);
    assert_eq!(
        strategy(ExtractorBuilder::new().merge_by_intersection()),
        MergeStrategy::Intersection
    );
    assert_eq!(
        strategy(
            ExtractorBuilder::new()
                .merge_by_union()
                .merge_by_confidence()
        ),
        MergeStrategy::Confidence
    );
}

#[test]
fn a_confidence_threshold_outside_the_unit_interval_is_rejected() {
    for threshold in [-0.1, 1.1, f64::NAN] {
        let error = ExtractorBuilder::new()
            .with_confidence_threshold(threshold)
            .err()
            .unwrap();
        assert!(matches!(error, SdkError::Validation(_)), "{error}");
    }
}

#[tokio::test]
async fn an_ontology_sets_sorted_types_and_the_llm_prompt_guidance() {
    let provider = llm("{}");
    let built = ExtractorBuilder::new()
        .with_llm(provider.clone())
        .with_ontology(medical())
        .build()
        .unwrap();
    built
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    let prompt = provider.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("Extract entities of these types:\nLOCATION, ORGANIZATION, PERSON\n"));
    assert!(prompt.contains("The graph is governed by this ontology."));
    assert!(prompt.contains("- City (LOCATION:GEOPOLITICAL)"));
}

#[tokio::test]
async fn entity_types_reach_the_llm_and_lowercased_gliner_labels() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/extract"))
        .and(body_partial_json(json!({"extract_relations": false,
            "schema": {"entity_labels": ["person", "location"], "threshold": 0.8}})))
        .respond_with(empty_result())
        .expect(1)
        .mount(&server)
        .await;
    let built = ExtractorBuilder::new()
        .with_gliner(server.uri(), 0.5, None)
        .with_entity_types(vec!["PERSON".to_owned(), "LOCATION".to_owned()])
        .with_confidence_threshold(0.8)
        .unwrap()
        .extract_relations(false)
        .build()
        .unwrap();
    assert_eq!(built.stage_names(), ["gliner2"]);
    built
        .extract("Alice in Paris", &ExtractOptions::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_gliner_schema_template_wins_over_the_ontology() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/extract"))
        .and(body_partial_json(json!({"schema": {
            "ontology": {"domain": {"id": "poleo"}}, "relation_threshold": 0.4}})))
        .respond_with(empty_result())
        .expect(1)
        .mount(&server)
        .await;
    let built = ExtractorBuilder::new()
        .with_ontology(medical())
        .with_gliner_schema("poleo", server.uri(), 0.5, Some(0.4))
        .build()
        .unwrap();
    built
        .extract("Alice", &ExtractOptions::default())
        .await
        .unwrap();
}

#[test]
fn an_unknown_gliner_schema_fails_the_build() {
    let error = ExtractorBuilder::new()
        .with_gliner_schema("no-such-schema", "http://127.0.0.1:8766", 0.5, None)
        .build()
        .err()
        .unwrap();
    assert!(matches!(error, SdkError::Validation(_)), "{error}");
}

#[tokio::test]
async fn an_ontology_with_subtypes_remaps_spacy_and_drops_unmapped_labels() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"drop_unmapped": true, "context_window": 50,
            "type_mapping": {"GPE": "LOCATION", "ORG": "ORGANIZATION"},
            "subtype_mapping": {"GPE": "GEOPOLITICAL"}}),
        ))
        .respond_with(empty_result())
        .expect(1)
        .mount(&server)
        .await;
    let built = ExtractorBuilder::new()
        .with_spacy(format!("{}/extract", server.uri()))
        .with_ontology(medical())
        .build()
        .unwrap();
    built
        .extract("Paris", &ExtractOptions::default())
        .await
        .unwrap();
}

#[test]
fn an_invalid_sidecar_endpoint_is_a_redacted_configuration_error() {
    let error = ExtractorBuilder::new()
        .with_spacy("http://user:synthetic-secret@127.0.0.1/extract")
        .build()
        .err()
        .unwrap();
    assert!(matches!(error, SdkError::Configuration(_)), "{error}");
    assert!(!error.to_string().contains("synthetic-secret"));
    let error = ExtractorBuilder::new()
        .with_gliner("http://127.0.0.1:8766", 0.5, None)
        .with_gliner_timeout(Duration::ZERO)
        .build()
        .err()
        .unwrap();
    assert!(matches!(error, SdkError::Configuration(_)), "{error}");
}

// -- factory -------------------------------------------------------------------

fn settings() -> ExtractionSettings {
    ExtractionSettings::default()
}

#[test]
fn resolve_ontology_prefers_the_template_then_the_argument_then_poleo() {
    let mut config = settings().config;
    assert_eq!(
        resolve_ontology(&config, Some(&medical())).domain.id,
        "medical"
    );
    assert_eq!(resolve_ontology(&config, None).domain.id, "poleo");
    config.gliner_schema = Some("poleo".to_owned());
    assert_eq!(
        resolve_ontology(&config, Some(&medical())).domain.id,
        "poleo"
    );
    config.gliner_schema = Some("no-such-schema".to_owned());
    assert_eq!(
        resolve_ontology(&config, Some(&medical())).domain.id,
        "medical"
    );
}

#[test]
fn extractor_type_none_builds_the_noop_extractor() {
    let mut settings = settings();
    settings.config.extractor_type = ExtractorType::None;
    let built = create_extractor(&settings, None, None).unwrap();
    assert!(matches!(built, BuiltExtractor::NoOp(_)));
}

#[test]
fn a_pipeline_without_buildable_stages_holds_the_noop_stage() {
    let built = create_extractor(&settings(), None, None).unwrap();
    assert_eq!(built.stage_names(), ["NoOpExtractor"]);
    let BuiltExtractor::Pipeline(pipeline) = built else {
        panic!("expected a pipeline");
    };
    // Upstream defaults: confidence merging, fallback on empty, 0.5 floor,
    // and always an ontology (POLE+O).
    assert_eq!(pipeline.merge_strategy, MergeStrategy::Confidence);
    assert!(!pipeline.stop_on_success);
    assert_eq!(pipeline.min_confidence, Some(0.5));
    assert!(pipeline.ontology.is_some());
}

#[test]
fn the_pipeline_follows_the_enable_flags_and_endpoints() {
    let mut settings = settings();
    settings.spacy_endpoint = Some("http://127.0.0.1:8765/extract".to_owned());
    settings.gliner_endpoint = Some("http://127.0.0.1:8766".to_owned());
    settings.config.fallback_on_empty = false;
    settings.config.confidence_threshold = 0.6;
    let built = create_extractor(&settings, Some(llm("{}")), None).unwrap();
    assert_eq!(built.stage_names(), ["spacy", "gliner2", "llm"]);
    let BuiltExtractor::Pipeline(pipeline) = &built else {
        panic!("expected a pipeline");
    };
    assert!(pipeline.stop_on_success);
    assert_eq!(pipeline.min_confidence, Some(0.6));

    settings.config.enable_gliner = false;
    settings.config.enable_llm_fallback = false;
    let built = create_extractor(&settings, Some(llm("{}")), None).unwrap();
    assert_eq!(built.stage_names(), ["spacy"]);
    assert!(matches!(built, BuiltExtractor::Pipeline(_)));
}

#[test]
fn single_extractor_types_need_their_backend() {
    let mut settings = settings();
    settings.config.extractor_type = ExtractorType::Spacy;
    assert!(matches!(
        create_extractor(&settings, None, None).err().unwrap(),
        SdkError::Configuration(_)
    ));
    settings.config.extractor_type = ExtractorType::Gliner;
    assert!(matches!(
        create_extractor(&settings, None, None).err().unwrap(),
        SdkError::Configuration(_)
    ));
    settings.config.extractor_type = ExtractorType::Llm;
    let error = create_extractor(&settings, None, None).err().unwrap();
    assert!(matches!(error, SdkError::Configuration(_)), "{error}");
    let built = create_extractor(&settings, Some(llm("{}")), None).unwrap();
    assert_eq!(built.stage_names(), ["llm"]);
    assert!(matches!(built, BuiltExtractor::Stage(_)));
}

#[tokio::test]
async fn the_factory_gliner_stage_extracts_against_the_resolved_ontology() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"schema": {"ontology": {"domain": {"id": "medical"}},
            "max_words": 200, "chunk_overlap": 10, "extract_attributes": true,
            "threshold": 0.3}}),
        ))
        .respond_with(empty_result())
        .expect(1)
        .mount(&server)
        .await;
    let mut settings = settings();
    settings.config.extractor_type = ExtractorType::Gliner;
    settings.config.gliner_schema = Some("unknown".to_owned());
    settings.config.gliner_max_words = 200;
    settings.config.gliner_chunk_overlap = 10;
    settings.config.gliner_extract_attributes = true;
    settings.config.gliner_threshold = 0.3;
    settings.gliner_endpoint = Some(server.uri());
    let built = create_extractor(&settings, None, Some(&medical())).unwrap();
    built
        .extract("Alice", &ExtractOptions::default())
        .await
        .unwrap();
}

#[test]
fn settings_wire_an_extractor_only_when_a_sidecar_stage_is_configured() {
    assert!(extractor_from_settings(&settings(), None)
        .unwrap()
        .is_none());
    let mut configured = settings();
    configured.gliner_endpoint = Some("http://127.0.0.1:8766".to_owned());
    let built = extractor_from_settings(&configured, None).unwrap().unwrap();
    assert_eq!(built.stage_names(), ["gliner2"]);
    configured.config.enable_gliner = false;
    assert!(extractor_from_settings(&configured, None)
        .unwrap()
        .is_none());
    let mut none = settings();
    none.config.extractor_type = ExtractorType::None;
    none.spacy_endpoint = Some("http://127.0.0.1:8765/extract".to_owned());
    assert!(extractor_from_settings(&none, Some(llm("{}")))
        .unwrap()
        .is_none());
    let mut llm_only = settings();
    llm_only.config.extractor_type = ExtractorType::Llm;
    assert!(matches!(
        extractor_from_settings(&llm_only, None).err().unwrap(),
        SdkError::Configuration(_)
    ));
}

#[test]
fn an_llm_alone_wires_the_default_pipeline() {
    let built = extractor_from_settings(&settings(), Some(llm("{}")))
        .unwrap()
        .unwrap();
    assert_eq!(built.stage_names(), ["llm"]);
    let mut without_fallback = settings();
    without_fallback.config.enable_llm_fallback = false;
    assert!(extractor_from_settings(&without_fallback, Some(llm("{}")))
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn extract_preferences_toggles_preferences_in_the_result() {
    let reply = "{\"entities\": [], \"relations\": [], \
                 \"preferences\": [{\"category\": \"food\", \"preference\": \"likes pizza\"}]}";
    let with = ExtractorBuilder::new()
        .with_llm(llm(reply))
        .build()
        .unwrap();
    let result = with
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.preferences.len(), 1);

    let without = ExtractorBuilder::new()
        .with_llm(llm(reply))
        .extract_preferences(false)
        .build()
        .unwrap();
    let result = without
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.preferences.is_empty());
}

#[tokio::test]
async fn with_schema_sets_the_ontology_and_entity_types() {
    let schema: muninn_ontology::EntitySchemaConfig = serde_json::from_value(json!({
        "name": "legal",
        "entity_types": [{"name": "PERSON"}, {"name": "ORGANIZATION"}]
    }))
    .unwrap();
    let provider = llm("{}");
    let built = ExtractorBuilder::new()
        .with_llm(provider.clone())
        .with_schema(&schema)
        .build()
        .unwrap();
    built
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    let prompt = provider.prompts.lock().unwrap()[0].clone();
    assert!(
        prompt.contains("Extract entities of these types:\nPERSON, ORGANIZATION\n"),
        "{prompt}"
    );
}
