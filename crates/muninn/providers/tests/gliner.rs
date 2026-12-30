//! GLiNER2 HTTP adapter against a mock sidecar (`dev/muninn/gliner_service.py`).
//! Never touches the network or a model.

use std::collections::BTreeMap;
use std::time::Duration;

use muninn_core::extraction::{EntityExtractor, ExtractOptions};
use muninn_core::MemoryError;
use muninn_providers::gliner::{Gliner2EntityExtractor, Gliner2Options, Gliner2Schema};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEXT: &str = "Alice works at Acme in Paris.";

fn entity(id: &str, name: &str, kind: &str, start: i64, end: i64) -> Value {
    let context: String = TEXT
        .chars()
        .skip(usize::try_from(start).unwrap().saturating_sub(50))
        .take(usize::try_from(end).unwrap() + 50)
        .collect();
    json!({"id": id, "name": name, "type": kind, "subtype": null, "start_pos": start,
        "end_pos": end, "confidence": 0.9, "extractor": "gliner2", "context": context,
        "attributes": {"gliner2_label": kind.to_lowercase(), "gliner2_score": 0.9,
            "rescued": false, "sentence_id": null}})
}

fn result(text: &str, entities: Vec<Value>, relations: Vec<Value>) -> Value {
    json!({"entities": entities, "relations": relations, "preferences": [], "source_text": text})
}

fn alice_and_acme() -> Value {
    result(
        TEXT,
        vec![
            entity("e0", "Alice", "PERSON", 0, 5),
            entity("e1", "Acme", "ORGANIZATION", 15, 19),
        ],
        vec![
            json!({"source": "Alice", "target": "Acme", "relation_type": "WORKS_AT",
            "confidence": 0.8, "source_id": "e0", "target_id": "e1", "derived": false}),
        ],
    )
}

fn default_schema() -> Value {
    json!({"threshold": 0.5, "max_words": 384, "chunk_overlap": 64,
        "context_window": 50, "extract_attributes": false})
}

fn adapter(server: &MockServer, options: Gliner2Options) -> Gliner2EntityExtractor {
    Gliner2EntityExtractor::new(&server.uri(), Duration::from_secs(2), options).unwrap()
}

#[test]
fn defaults_match_upstream() {
    let options = Gliner2Options::default();
    assert_eq!(options.schema, Gliner2Schema::Poleo);
    assert!((options.threshold - 0.5).abs() < f64::EPSILON);
    assert_eq!(options.relation_threshold, None);
    assert_eq!(options.max_words, 384);
    assert_eq!(options.chunk_overlap, 64);
    assert_eq!(options.context_window, 50);
    assert!(!options.extract_attributes);
    assert!(options.extract_relations);
    assert_eq!(options.batch_size, 8);
}

#[tokio::test]
async fn extract_posts_the_schema_and_keeps_ids_context_and_relations() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/extract"))
        .and(body_json(json!({"text": TEXT, "entity_types": null,
            "extract_relations": true, "schema": default_schema()})))
        .respond_with(ResponseTemplate::new(200).set_body_json(alice_and_acme()))
        .expect(1)
        .mount(&server)
        .await;
    let result = adapter(&server, Gliner2Options::default())
        .extract(TEXT, &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities.len(), 2);
    assert_eq!(result.entities[0].id.as_deref(), Some("e0"));
    assert_eq!(result.entities[0].extractor.as_deref(), Some("gliner2"));
    assert_eq!(result.entities[0].context.as_deref(), Some(TEXT));
    assert_eq!(result.entities[0].attributes["gliner2_label"], "person");
    assert_eq!(result.relations[0].source_id.as_deref(), Some("e0"));
    assert_eq!(result.relations[0].target_id.as_deref(), Some("e1"));
    assert_eq!(result.relations[0].relation_type, "WORKS_AT");
    assert_eq!(result.source_text.as_deref(), Some(TEXT));
}

#[tokio::test]
async fn schemas_and_per_call_options_shape_the_request() {
    let server = MockServer::start().await;
    let ontology = json!({"domain": {"id": "medical", "name": "Medical"}});
    let mut described = BTreeMap::new();
    described.insert("drug".to_owned(), "A medicine.".to_owned());
    for (schema, expected) in [
        (
            Gliner2Schema::Ontology(ontology.clone()),
            json!({"ontology": ontology}),
        ),
        (
            Gliner2Schema::EntityLabels(vec!["person".to_owned()]),
            json!({"entity_labels": ["person"]}),
        ),
        (
            Gliner2Schema::DescribedLabels(described.clone()),
            json!({"entity_labels": {"drug": "A medicine."}}),
        ),
    ] {
        server.reset().await;
        let mut schema_body = default_schema();
        for (key, value) in expected.as_object().unwrap() {
            schema_body[key] = value.clone();
        }
        schema_body["relation_threshold"] = json!(0.7);
        Mock::given(method("POST"))
            .and(body_json(json!({"text": TEXT, "entity_types": ["PERSON"],
                "extract_relations": false, "schema": schema_body})))
            .respond_with(ResponseTemplate::new(200).set_body_json(result(TEXT, vec![], vec![])))
            .expect(1)
            .mount(&server)
            .await;
        let options = Gliner2Options {
            schema,
            relation_threshold: Some(0.7),
            ..Gliner2Options::default()
        };
        adapter(&server, options)
            .extract(
                TEXT,
                &ExtractOptions {
                    entity_types: Some(vec!["PERSON".to_owned()]),
                    extract_relations: Some(false),
                    ..ExtractOptions::default()
                },
            )
            .await
            .unwrap();
        server.verify().await;
    }
}

#[tokio::test]
async fn disabled_relations_and_empty_types_are_sent_as_upstream_reads_them() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"entity_types": null, "extract_relations": false}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(result(TEXT, vec![], vec![])))
        .expect(1)
        .mount(&server)
        .await;
    let options = Gliner2Options {
        extract_relations: false,
        ..Gliner2Options::default()
    };
    adapter(&server, options)
        .extract(
            TEXT,
            &ExtractOptions {
                entity_types: Some(Vec::new()),
                extract_relations: Some(true),
                ..ExtractOptions::default()
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn blank_text_never_reaches_the_sidecar() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let result = adapter(&server, Gliner2Options::default())
        .extract("   ", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn invalid_options_are_rejected() {
    for options in [
        Gliner2Options {
            max_words: 0,
            chunk_overlap: 0,
            ..Gliner2Options::default()
        },
        Gliner2Options {
            max_words: 64,
            chunk_overlap: 64,
            ..Gliner2Options::default()
        },
        Gliner2Options {
            threshold: 1.5,
            ..Gliner2Options::default()
        },
        Gliner2Options {
            relation_threshold: Some(-0.1),
            ..Gliner2Options::default()
        },
        Gliner2Options {
            batch_size: 0,
            ..Gliner2Options::default()
        },
        Gliner2Options {
            batch_size: 65,
            ..Gliner2Options::default()
        },
        Gliner2Options {
            schema: Gliner2Schema::Ontology(json!(["not", "an", "object"])),
            ..Gliner2Options::default()
        },
    ] {
        let error =
            Gliner2EntityExtractor::new("http://127.0.0.1:8766", Duration::from_secs(1), options)
                .err()
                .unwrap();
        assert!(matches!(error, MemoryError::Provider(_)), "{error}");
    }
}

#[test]
fn invalid_endpoints_do_not_disclose_credentials() {
    for url in [
        "http://user:synthetic-secret@127.0.0.1:8766",
        "file:///invalid",
        "not-a-url",
    ] {
        let error =
            Gliner2EntityExtractor::new(url, Duration::from_secs(1), Gliner2Options::default())
                .err()
                .unwrap();
        assert!(!error.to_string().contains("synthetic-secret"));
        assert!(!error.to_string().contains(url));
    }
    assert!(Gliner2EntityExtractor::new(
        "http://127.0.0.1:8766",
        Duration::ZERO,
        Gliner2Options::default()
    )
    .is_err());
}

#[tokio::test]
async fn forged_entities_and_relations_are_rejected_without_echo() {
    let server = MockServer::start().await;
    let alice = entity("e0", "Alice", "PERSON", 0, 5);
    let with = |key: &str, value: Value| {
        let mut forged = alice.clone();
        forged[key] = value;
        result(TEXT, vec![forged], vec![])
    };
    let dangling = result(
        TEXT,
        vec![alice.clone()],
        vec![
            json!({"source": "Alice", "target": "private", "relation_type": "KNOWS",
            "confidence": 0.8, "source_id": "e0", "target_id": "private-id"}),
        ],
    );
    let bad_relation = result(
        TEXT,
        vec![alice.clone()],
        vec![
            json!({"source": "Alice", "target": "Alice", "relation_type": " ",
            "confidence": 0.8}),
        ],
    );
    for forged in [
        with("extractor", json!("private")),
        with("type", json!("PRIVATE")),
        with("end_pos", json!(999)),
        with("confidence", json!(2.0)),
        with("context", json!("private injected context")),
        dangling,
        bad_relation,
    ] {
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(forged.clone()))
            .mount(&server)
            .await;
        let error = adapter(&server, Gliner2Options::default())
            .extract(TEXT, &ExtractOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(error, MemoryError::Provider(_)), "{forged}");
        assert!(!error.to_string().contains("private"), "{error}");
    }
}

#[tokio::test]
async fn transport_failures_are_explicit_and_redacted() {
    let server = MockServer::start().await;
    for response in [
        ResponseTemplate::new(503).set_body_string("private payload"),
        ResponseTemplate::new(302).set_body_json(result(TEXT, vec![], vec![])),
        ResponseTemplate::new(200).set_body_string("private malformed payload"),
        ResponseTemplate::new(200).set_body_json(json!({"source_text": "x".repeat(4_194_305)})),
    ] {
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(response)
            .mount(&server)
            .await;
        let error = adapter(&server, Gliner2Options::default())
            .extract("secret message", &ExtractOptions::default())
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.starts_with("provider error: GLiNER2 extraction "),
            "{message}"
        );
        for secret in ["private", "secret", &server.uri()] {
            assert!(!message.contains(secret), "{message}");
        }
    }
}

#[tokio::test]
async fn batches_are_split_and_returned_in_order() {
    let server = MockServer::start().await;
    let texts: Vec<String> = ["Alice", "Bob", "Carol"].map(str::to_owned).to_vec();
    let one = |name: &str| result(name, vec![entity_for(name)], vec![]);
    Mock::given(method("POST"))
        .and(path("/extract_batch"))
        .and(body_json(
            json!({"texts": ["Alice", "Bob"], "entity_types": null,
            "extract_relations": true, "schema": default_schema()}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [one("Alice"), one("Bob")]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/extract_batch"))
        .and(body_partial_json(json!({"texts": ["Carol"]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [one("Carol")]})))
        .expect(1)
        .mount(&server)
        .await;
    let options = Gliner2Options {
        batch_size: 2,
        ..Gliner2Options::default()
    };
    let results = adapter(&server, options)
        .extract_batch(&texts, &ExtractOptions::default())
        .await
        .unwrap();
    let names: Vec<&str> = results
        .iter()
        .map(|result| result.entities[0].name.as_str())
        .collect();
    assert_eq!(names, ["Alice", "Bob", "Carol"]);
    assert_eq!(results[2].source_text.as_deref(), Some("Carol"));
}

fn entity_for(name: &str) -> Value {
    let end = i64::try_from(name.len()).unwrap();
    json!({"id": "e0", "name": name, "type": "PERSON", "subtype": null, "start_pos": 0,
        "end_pos": end, "confidence": 0.9, "extractor": "gliner2", "context": name})
}

#[tokio::test]
async fn a_batch_reply_with_the_wrong_length_is_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/extract_batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
        .mount(&server)
        .await;
    let error = adapter(&server, Gliner2Options::default())
        .extract_batch(&["Alice".to_owned()], &ExtractOptions::default())
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "provider error: GLiNER2 extraction invalid response"
    );
    let empty = adapter(&server, Gliner2Options::default())
        .extract_batch(&[], &ExtractOptions::default())
        .await
        .unwrap();
    assert!(empty.is_empty());
}

#[tokio::test]
async fn health_reports_the_sidecar_identity() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "ok", "model": "gliner2.5-base-v1", "gliner2_version": "1.2.3"})))
        .expect(1)
        .mount(&server)
        .await;
    let health = adapter(&server, Gliner2Options::default())
        .health()
        .await
        .unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.model, "gliner2.5-base-v1");
    assert_eq!(health.gliner2_version, "1.2.3");
}

#[tokio::test]
async fn a_base_path_prefixes_every_route() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/gliner/health"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "ok", "model": "m", "gliner2_version": "v"})))
        .expect(1)
        .mount(&server)
        .await;
    let adapter = Gliner2EntityExtractor::new(
        &format!("{}/gliner/", server.uri()),
        Duration::from_secs(2),
        Gliner2Options::default(),
    )
    .unwrap();
    adapter.health().await.unwrap();
}

#[test]
fn the_stage_is_named_gliner2() {
    let adapter = Gliner2EntityExtractor::new(
        "http://127.0.0.1:8766",
        Duration::from_secs(1),
        Gliner2Options::default(),
    )
    .unwrap();
    assert_eq!(adapter.name(), "gliner2");
}
