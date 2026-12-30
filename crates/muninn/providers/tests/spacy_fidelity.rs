//! spaCy stage fidelity with upstream `extraction/spacy_extractor.py`:
//! context, attributes, custom mappings, `drop_unmapped` and the default
//! confidence, over the loopback sidecar contract.

use std::collections::BTreeMap;
use std::time::Duration;

use muninn_core::extraction::{EntityExtractor, ExtractOptions};
use muninn_core::MemoryError;
use muninn_providers::spacy::{SpacyEntityExtractor, SpacyOptions};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEXT: &str = "We flew from Paris to Berlin.";

fn paris(extra: Value) -> Value {
    let mut entity = json!({"name": "Paris", "type": "LOCATION", "subtype": "GEOPOLITICAL",
        "start_pos": 13, "end_pos": 18, "confidence": 0.85, "extractor": "spacy"});
    for (key, value) in extra.as_object().unwrap() {
        entity[key] = value.clone();
    }
    entity
}

fn reply(entities: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "entities": entities, "relations": [], "preferences": [], "source_text": TEXT}))
}

async fn adapter(server: &MockServer, options: SpacyOptions) -> SpacyEntityExtractor {
    SpacyEntityExtractor::with_options(
        &format!("{}/extract", server.uri()),
        Duration::from_secs(2),
        options,
    )
    .unwrap()
}

#[tokio::test]
async fn default_options_request_upstream_context_and_keep_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/extract"))
        .and(body_json(
            json!({"text": TEXT, "entity_types": null, "context_window": 50}),
        ))
        .respond_with(reply(vec![paris(json!({"context": TEXT,
            "attributes": {"spacy_label": "GPE", "spacy_label_description": "GPE"}}))]))
        .expect(1)
        .mount(&server)
        .await;
    let result = adapter(&server, SpacyOptions::default())
        .await
        .extract(TEXT, &ExtractOptions::default())
        .await
        .unwrap();
    let entity = &result.entities[0];
    assert_eq!(entity.context.as_deref(), Some(TEXT));
    assert_eq!(entity.attributes["spacy_label"], "GPE");
    assert_eq!(entity.attributes["spacy_label_description"], "GPE");
}

#[test]
fn default_options_match_upstream() {
    let options = SpacyOptions::default();
    assert_eq!(options.type_mapping, None);
    assert_eq!(options.subtype_mapping, None);
    assert!((options.default_confidence - 0.85).abs() < f64::EPSILON);
    assert_eq!(options.context_window, Some(50));
    assert!(!options.drop_unmapped);
}

#[tokio::test]
async fn custom_options_travel_in_the_request() {
    let server = MockServer::start().await;
    let mut type_mapping = BTreeMap::new();
    type_mapping.insert("GPE".to_owned(), "LOCATION".to_owned());
    let mut subtype_mapping = BTreeMap::new();
    subtype_mapping.insert("GPE".to_owned(), "CITY".to_owned());
    Mock::given(method("POST"))
        .and(body_json(
            json!({"text": TEXT, "entity_types": ["LOCATION"],
            "type_mapping": {"GPE": "LOCATION"}, "subtype_mapping": {"GPE": "CITY"},
            "drop_unmapped": true, "default_confidence": 0.9, "context_window": 5}),
        ))
        .respond_with(reply(vec![paris(
            json!({"subtype": "CITY", "confidence": 0.9,
            "context": "from Paris to B",
            "attributes": {"spacy_label": "GPE", "spacy_label_description": "GPE"}}),
        )]))
        .expect(1)
        .mount(&server)
        .await;
    let options = SpacyOptions {
        type_mapping: Some(type_mapping),
        subtype_mapping: Some(subtype_mapping),
        default_confidence: 0.9,
        context_window: Some(5),
        drop_unmapped: true,
    };
    let result = adapter(&server, options)
        .await
        .extract(
            TEXT,
            &ExtractOptions {
                entity_types: Some(vec!["LOCATION".to_owned()]),
                ..ExtractOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.entities[0].subtype.as_deref(), Some("CITY"));
    assert_eq!(
        result.entities[0].context.as_deref(),
        Some("from Paris to B")
    );
}

#[tokio::test]
async fn the_legacy_constructor_keeps_the_previous_wire_shape() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_json(json!({"text": TEXT, "entity_types": null})))
        .respond_with(reply(vec![paris(json!({}))]))
        .expect(1)
        .mount(&server)
        .await;
    let adapter =
        SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
            .unwrap();
    let result = adapter
        .extract(TEXT, &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].context, None);
}

#[tokio::test]
async fn forged_context_or_attributes_are_rejected_without_echo() {
    let server = MockServer::start().await;
    let adapter = adapter(&server, SpacyOptions::default()).await;
    let attributes = json!({"spacy_label": "GPE", "spacy_label_description": "GPE"});
    for forged in [
        json!({"context": "private injected context", "attributes": attributes}),
        json!({"attributes": attributes}),
        json!({"context": TEXT}),
        json!({"context": TEXT, "attributes": {"spacy_label": "GPE"}}),
        json!({"context": TEXT, "attributes": {"spacy_label": "GPE",
            "spacy_label_description": "GPE", "private": "x"}}),
        json!({"context": TEXT, "attributes": {"spacy_label": 1,
            "spacy_label_description": "GPE"}}),
    ] {
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(reply(vec![paris(forged.clone())]))
            .mount(&server)
            .await;
        let error = adapter
            .extract(TEXT, &ExtractOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(error, MemoryError::Provider(_)), "{forged}");
        assert!(!error.to_string().contains("private"), "{error}");
    }
}

#[tokio::test]
async fn the_legacy_constructor_rejects_unrequested_details() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply(vec![paris(json!({"context": TEXT}))]))
        .mount(&server)
        .await;
    let adapter =
        SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
            .unwrap();
    assert!(adapter
        .extract(TEXT, &ExtractOptions::default())
        .await
        .is_err());
}

#[tokio::test]
async fn the_085_floor_still_applies_to_a_lower_default_confidence() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply(vec![paris(
            json!({"confidence": 0.5, "context": TEXT,
            "attributes": {"spacy_label": "GPE", "spacy_label_description": "GPE"}}),
        )]))
        .mount(&server)
        .await;
    let options = SpacyOptions {
        default_confidence: 0.5,
        ..SpacyOptions::default()
    };
    let result = adapter(&server, options)
        .await
        .extract(TEXT, &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.entities.is_empty());
}

#[test]
fn invalid_options_are_rejected_without_echo() {
    let mapping = |key: &str, value: &str| {
        let mut map = BTreeMap::new();
        map.insert(key.to_owned(), value.to_owned());
        Some(map)
    };
    let too_many: BTreeMap<String, String> = (0..257)
        .map(|i| (format!("L{i}"), "OBJECT".to_owned()))
        .collect();
    for options in [
        SpacyOptions {
            default_confidence: 1.5,
            ..SpacyOptions::default()
        },
        SpacyOptions {
            default_confidence: f64::NAN,
            ..SpacyOptions::default()
        },
        SpacyOptions {
            type_mapping: mapping("GPE", "private-CITYTYPE"),
            ..SpacyOptions::default()
        },
        SpacyOptions {
            type_mapping: mapping("", "LOCATION"),
            ..SpacyOptions::default()
        },
        SpacyOptions {
            subtype_mapping: mapping("GPE", ""),
            ..SpacyOptions::default()
        },
        SpacyOptions {
            type_mapping: Some(too_many),
            ..SpacyOptions::default()
        },
    ] {
        let error = SpacyEntityExtractor::with_options(
            "http://127.0.0.1:8765/extract",
            Duration::from_secs(1),
            options,
        )
        .err()
        .unwrap();
        assert!(matches!(error, MemoryError::Provider(_)));
        assert!(!error.to_string().contains("private"), "{error}");
    }
}

#[test]
fn the_stage_is_named_spacy() {
    let adapter =
        SpacyEntityExtractor::new("http://127.0.0.1:8765/extract", Duration::from_secs(1)).unwrap();
    assert_eq!(adapter.name(), "spacy");
}
