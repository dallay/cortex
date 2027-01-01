//! Legacy OpenAI embedder (upstream `embeddings/openai.py`), unit D of
//! `muninn-providers-0-9`.

use std::io::Write;
use std::sync::Arc;

use muninn_core::ports::Embedder;
use muninn_core::usage::UsageLedger;
use muninn_core::MemoryError;
use muninn_providers::openai_legacy::{LegacyOpenAiEmbedder, CHAR_BUDGET, LEGACY_DEFAULT_MODEL};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SENTINEL: &str = "sk-test-SECRET";

fn vector(dimensions: usize) -> Vec<f64> {
    vec![0.5; dimensions]
}

/// A mock that answers every embeddings request with one vector per input.
async fn echo_server(dimensions: usize) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).expect("json body");
            let count = body["input"].as_array().map_or(1, Vec::len);
            let data: Vec<Value> = (0..count)
                .map(|index| json!({"index": index, "embedding": vector(dimensions)}))
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({
                "data": data,
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 3, "total_tokens": 3}
            }))
        })
        .mount(&server)
        .await;
    server
}

fn embedder(server: &MockServer, dimensions: Option<usize>) -> LegacyOpenAiEmbedder {
    LegacyOpenAiEmbedder::new(
        Some(format!("{}/v1", server.uri())),
        Some(SENTINEL.to_owned()),
        None,
        dimensions,
    )
    .expect("legacy embedder")
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .expect("recorded requests")
        .iter()
        .map(|request| serde_json::from_slice(&request.body).expect("json body"))
        .collect()
}

fn inputs(body: &Value) -> Vec<String> {
    body["input"]
        .as_array()
        .expect("input array")
        .iter()
        .map(|value| value.as_str().expect("string input").to_owned())
        .collect()
}

thread_local! {
    static LOGS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Writes into the current thread's buffer. One global subscriber avoids
/// the callsite-interest races of per-thread default subscribers.
struct ThreadWriter;

impl Write for ThreadWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOGS.with(|logs| logs.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Logs emitted on this thread since [`capture`].
struct Captured;

impl Captured {
    fn text(&self) -> String {
        LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).expect("utf-8 logs"))
    }
}

fn capture() -> Captured {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(|| ThreadWriter)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");
    });
    LOGS.with(|logs| logs.borrow_mut().clear());
    Captured
}

#[tokio::test]
async fn legacy_truncates_by_characters() {
    assert_eq!(CHAR_BUDGET, 32_000);
    let server = echo_server(1536).await;
    // Multi-byte characters: the budget counts characters, not bytes.
    let text = "é".repeat(40_000);
    embedder(&server, None)
        .embed(&text)
        .await
        .expect("embedding");
    let sent = inputs(&bodies(&server).await[0]);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].chars().count(), 32_000);
    assert!(text.starts_with(&sent[0]));
}

#[tokio::test]
async fn legacy_input_under_budget_is_unchanged() {
    let server = echo_server(1536).await;
    let captured = capture();
    let text = "a".repeat(31_999);
    embedder(&server, None)
        .embed(&text)
        .await
        .expect("embedding");
    assert_eq!(inputs(&bodies(&server).await[0]), vec![text]);
    assert!(!captured.text().contains("WARN"), "{}", captured.text());
}

#[tokio::test]
async fn legacy_batch_truncates_each_input() {
    let server = echo_server(1536).await;
    let texts = vec!["b".repeat(32_001), "short".to_owned(), "c".repeat(50_000)];
    let vectors = embedder(&server, None)
        .embed_batch(&texts)
        .await
        .expect("embeddings");
    assert_eq!(vectors.len(), 3);
    let requests = bodies(&server).await;
    assert_eq!(requests.len(), 1, "one batch of 100");
    let sent = inputs(&requests[0]);
    assert_eq!(sent[0], "b".repeat(32_000));
    assert_eq!(sent[1], "short");
    assert_eq!(sent[2], "c".repeat(32_000));
}

#[tokio::test]
async fn legacy_batches_of_100_and_empty_batch_sends_nothing() {
    let server = echo_server(1536).await;
    let embedder = embedder(&server, None);
    assert!(embedder.embed_batch(&[]).await.expect("empty").is_empty());
    assert!(bodies(&server).await.is_empty());
    let texts: Vec<String> = (0..250).map(|index| format!("text {index}")).collect();
    let vectors = embedder.embed_batch(&texts).await.expect("embeddings");
    assert_eq!(vectors.len(), 250);
    let sizes: Vec<usize> = bodies(&server)
        .await
        .iter()
        .map(|body| inputs(body).len())
        .collect();
    assert_eq!(sizes, vec![100, 100, 50]);
}

#[tokio::test]
async fn truncation_warning_has_counts_only() {
    let server = echo_server(1536).await;
    let captured = capture();
    let text = format!("{}{}", "private-user-text ".repeat(2_000), "z".repeat(10));
    let length = text.chars().count();
    embedder(&server, None)
        .embed(&text)
        .await
        .expect("embedding");
    let logs = captured.text();
    assert_eq!(logs.matches("WARN").count(), 1, "{logs}");
    assert!(logs.contains(&length.to_string()), "{logs}");
    assert!(logs.contains("32000"), "{logs}");
    assert!(logs.contains(LEGACY_DEFAULT_MODEL), "{logs}");
    assert!(!logs.contains("private-user-text"), "{logs}");
    assert!(!logs.contains(SENTINEL), "{logs}");
}

#[test]
fn legacy_unknown_model_falls_back_to_1536() {
    let build = |model: Option<&str>, dimensions: Option<usize>| {
        LegacyOpenAiEmbedder::new(None, None, model, dimensions)
            .expect("legacy embedder")
            .dimensions()
    };
    assert_eq!(LEGACY_DEFAULT_MODEL, "text-embedding-3-small");
    assert_eq!(build(None, None), 1536);
    assert_eq!(build(Some("acme-embed"), None), 1536);
    assert_eq!(build(Some("text-embedding-3-large"), None), 3072);
    assert_eq!(build(Some("text-embedding-ada-002"), None), 1536);
    assert_eq!(build(Some("acme-embed"), Some(256)), 256);
}

#[tokio::test]
async fn legacy_sends_dimensions_only_when_not_1536() {
    let server = echo_server(1536).await;
    embedder(&server, None).embed("a").await.expect("default");
    embedder(&server, Some(1536))
        .embed("b")
        .await
        .expect("explicit 1536");
    let requests = bodies(&server).await;
    assert!(requests.iter().all(|body| body.get("dimensions").is_none()));
    assert!(requests
        .iter()
        .all(|body| body["model"] == "text-embedding-3-small"));

    let reduced = echo_server(256).await;
    embedder(&reduced, Some(256))
        .embed("c")
        .await
        .expect("reduced");
    assert_eq!(bodies(&reduced).await[0]["dimensions"], 256);

    let large = echo_server(3072).await;
    LegacyOpenAiEmbedder::new(
        Some(format!("{}/v1", large.uri())),
        None,
        Some("text-embedding-3-large"),
        None,
    )
    .expect("large")
    .embed("d")
    .await
    .expect("large embedding");
    assert_eq!(bodies(&large).await[0]["dimensions"], 3072);
}

#[tokio::test]
async fn legacy_errors_are_unclassified_without_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"error": {"message": format!("leaked {SENTINEL}")}})),
        )
        .mount(&server)
        .await;
    let embedder = embedder(&server, None);
    for (error, phrase) in [
        (
            embedder.embed("a").await.expect_err("single fails"),
            "failed to generate embedding",
        ),
        (
            embedder
                .embed_batch(&["a".to_owned(), "b".to_owned()])
                .await
                .expect_err("batch fails"),
            "failed to generate embeddings",
        ),
    ] {
        let MemoryError::Provider(message) = &error else {
            panic!("unclassified provider error expected, got {error:?}");
        };
        assert!(message.starts_with(phrase), "{message}");
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SENTINEL), "{rendered}");
        assert!(!rendered.contains("leaked"), "{rendered}");
        assert!(error.provider_kind().is_none());
    }
}

#[tokio::test]
async fn legacy_wrong_length_vector_is_a_dimension_mismatch() {
    let server = echo_server(3).await;
    let error = embedder(&server, None)
        .embed("a")
        .await
        .expect_err("wrong length");
    assert!(
        matches!(error, MemoryError::DimensionMismatch(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn legacy_records_usage() {
    let server = echo_server(1536).await;
    let ledger = Arc::new(UsageLedger::new());
    let embedder = embedder(&server, None).with_usage(Arc::clone(&ledger));
    embedder.embed("a").await.expect("single");
    embedder
        .embed_batch(&["b".to_owned(), "c".to_owned()])
        .await
        .expect("batch");
    let snapshot = ledger.snapshot();
    let totals = snapshot
        .get("text-embedding-3-small")
        .expect("row for the reported model");
    assert_eq!(totals.requests, 2);
    assert_eq!(totals.input_tokens, 6);
}

#[test]
fn legacy_debug_redacts_the_key() {
    let embedder = LegacyOpenAiEmbedder::new(None, Some(SENTINEL.to_owned()), None, None)
        .expect("legacy embedder");
    let rendered = format!("{embedder:?}");
    assert!(!rendered.contains(SENTINEL), "{rendered}");
    assert!(rendered.contains("text-embedding-3-small"), "{rendered}");
}

#[test]
fn legacy_from_options_uses_the_legacy_rules() {
    use muninn_core::secret::Secret;
    use muninn_providers::factory::ProviderOptions;
    let options = ProviderOptions {
        api_key: Some(Secret::new(SENTINEL.to_owned())),
        ..ProviderOptions::default()
    };
    let embedder =
        muninn_providers::openai_legacy::from_options("acme-embed", &options).expect("built");
    assert_eq!(embedder.dimensions(), 1536);
}

#[tokio::test]
async fn legacy_settings_options_reach_the_embedder() {
    let server = echo_server(1536).await;
    let options = muninn_providers::factory::ProviderOptions {
        api_base: Some(format!("{}/v1", server.uri())),
        batch_size: Some(2),
        max_retries: Some(0),
        ..Default::default()
    };
    let embedder = muninn_providers::openai_legacy::from_options("openai/", &options).unwrap();
    let texts: Vec<String> = (0..3).map(|index| format!("text {index}")).collect();
    embedder.embed_batch(&texts).await.expect("embeddings");
    assert_eq!(bodies(&server).await.len(), 2, "batches of 2");

    let failing = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&failing)
        .await;
    let options = muninn_providers::factory::ProviderOptions {
        api_base: Some(format!("{}/v1", failing.uri())),
        max_retries: Some(0),
        ..Default::default()
    };
    let embedder = muninn_providers::openai_legacy::from_options("", &options).unwrap();
    embedder.embed("x").await.expect_err("503");
    assert_eq!(
        failing.received_requests().await.unwrap().len(),
        1,
        "no retry"
    );
}
