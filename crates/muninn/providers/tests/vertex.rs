//! Google Vertex AI adapters (unit C of `muninn-providers-0-9`). Runs only with
//! `--features vertex`.
//!
//! Requests go to a local mock endpoint with a fake token source; the ADC
//! implementation is exercised only for its failure path, in a child process
//! whose environment points at a missing credentials file. No test calls
//! Google.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    complete_structured, ChatMessage, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredOptions,
};
use muninn_core::ports::Embedder;
use muninn_core::secret::Secret;
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use muninn_providers::llm::OpenAiChat;
use muninn_providers::vertex::{AccessTokenSource, AdcTokenSource, VertexChat, VertexEmbedder};
use serde::Deserialize;
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const TOKEN: &str = "ya29.test-token-SECRET";
const PREDICT_005: &str =
    "/v1/projects/p/locations/us-central1/publishers/google/models/text-embedding-005:predict";

// ---------------------------------------------------------------------------
// Doubles
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FakeTokens {
    tokens: Mutex<Vec<&'static str>>,
    calls: AtomicUsize,
}

impl FakeTokens {
    fn fixed() -> Arc<Self> {
        Self::sequence(vec![TOKEN])
    }

    /// Returns the tokens in order, repeating the last one.
    fn sequence(tokens: Vec<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            tokens: Mutex::new(tokens),
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl AccessTokenSource for FakeTokens {
    async fn bearer(&self) -> MemoryResult<Secret> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let tokens = self.tokens.lock().unwrap();
        Ok(Secret::new(tokens[call.min(tokens.len() - 1)]))
    }
}

struct FailingTokens;

#[async_trait]
impl AccessTokenSource for FailingTokens {
    async fn bearer(&self) -> MemoryResult<Secret> {
        Err(MemoryError::provider_failure(
            ProviderErrorKind::Auth,
            "no token",
        ))
    }
}

/// Answers `:predict` with one vector of `dims` per instance; vector `i` of a
/// request starts at the instance's `content` parsed as a number (or 0).
struct Predictions {
    dims: usize,
}

impl Respond for Predictions {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let predictions: Vec<Value> = body["instances"]
            .as_array()
            .unwrap()
            .iter()
            .map(|instance| {
                let seed: f64 = instance["content"]
                    .as_str()
                    .and_then(|text| text.parse().ok())
                    .unwrap_or(0.0);
                json!({"embeddings": {"values": vector(self.dims, seed),
                                      "statistics": {"truncated": false, "token_count": 1}}})
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "predictions": predictions }))
    }
}

fn vector(dims: usize, seed: f64) -> Vec<f64> {
    (0..dims).map(|i| seed + i as f64).collect()
}

async fn predict_server(route: &str, dims: usize) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(Predictions { dims })
        .mount(&server)
        .await;
    server
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect()
}

fn texts(count: usize) -> Vec<String> {
    (0..count).map(|i| i.to_string()).collect()
}

fn project_options() -> ProviderOptions {
    ProviderOptions {
        project_id: Some("p".to_owned()),
        ..ProviderOptions::default()
    }
}

const RETIRED_004: &str =
    "Vertex AI embedding model 'text-embedding-004' was retired by Google on \
    2026-01-14 and no longer serves requests. Use one of: gemini-embedding-001, \
    text-embedding-005, text-multilingual-embedding-002 (default: gemini-embedding-001).";

// ---------------------------------------------------------------------------
// 3.6 Embeddings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn predict_request_shape() {
    let route =
        "/v1/projects/p/locations/europe-west4/publishers/google/models/text-embedding-005:predict";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(route))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(Predictions { dims: 768 })
        .expect(2)
        .mount(&server)
        .await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-005")
        .location("europe-west4")
        .endpoint(server.uri())
        .build()
        .unwrap();
    let vectors = embedder
        .embed_batch(&["1".to_owned(), "2".to_owned()])
        .await
        .unwrap();
    assert_eq!(vectors, vec![vector(768, 1.0), vector(768, 2.0)]);
    assert_eq!(
        bodies(&server).await[0],
        json!({
            "instances": [
                {"content": "1", "task_type": "RETRIEVAL_DOCUMENT"},
                {"content": "2", "task_type": "RETRIEVAL_DOCUMENT"}
            ],
            "parameters": {"outputDimensionality": 768}
        })
    );
    assert_eq!(embedder.embed_one("3").await.unwrap(), vector(768, 3.0));
}

#[tokio::test]
async fn factory_forwards_explicit_output_dimensionality_to_request_and_embedder() {
    let server = predict_server(PREDICT_005, 256).await;
    let options = ProviderOptions {
        project_id: Some("p".to_owned()),
        output_dimensionality: Some(256),
        ..ProviderOptions::default()
    };
    let embedder = VertexEmbedder::from_options(
        FakeTokens::fixed(),
        "vertex_ai/text-embedding-005",
        &options,
    )
    .unwrap()
    .with_endpoint(server.uri());

    assert_eq!(embedder.dimensions(), 256);
    assert_eq!(embedder.embed("hello").await.unwrap().len(), 256);
    let request = server.received_requests().await.unwrap().remove(0);
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["parameters"]["outputDimensionality"], 256);
}

#[tokio::test]
async fn embedding_client_does_not_follow_redirects() {
    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/capture"))
        .respond_with(Predictions { dims: 768 })
        .expect(0)
        .mount(&target)
        .await;

    let source = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("Location", format!("{}/capture", target.uri())),
        )
        .mount(&source)
        .await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .endpoint(source.uri())
        .build()
        .unwrap();

    assert!(embedder.embed("private text").await.is_err());
    target.verify().await;
}

#[tokio::test]
async fn gemini_embedding_sends_one_text_per_request() {
    let server = predict_server(
        "/v1/projects/p/locations/us-central1/publishers/google/models/gemini-embedding-001:predict",
        768,
    )
    .await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .batch_size(500)
        .endpoint(server.uri())
        .build()
        .unwrap();
    assert_eq!(embedder.batch_size(), 1);
    let vectors = embedder.embed_batch(&texts(3)).await.unwrap();
    assert_eq!(vectors.len(), 3);
    assert_eq!(vectors[2], vector(768, 2.0));
    let bodies = bodies(&server).await;
    assert_eq!(bodies.len(), 3);
    assert!(bodies
        .iter()
        .all(|body| body["instances"].as_array().unwrap().len() == 1));
}

#[tokio::test]
async fn batch_caps_follow_the_model_table() {
    let server = predict_server(PREDICT_005, 768).await;
    let build = |batch_size| {
        VertexEmbedder::builder(FakeTokens::fixed(), "p")
            .model("text-embedding-005")
            .batch_size(batch_size)
            .endpoint(server.uri())
            .build()
            .unwrap()
    };
    assert_eq!(build(500).batch_size(), 250);
    assert_eq!(build(0).batch_size(), 1);
    assert_eq!(build(3).batch_size(), 3);
    let embedder = build(250);
    let vectors = embedder.embed_batch(&texts(260)).await.unwrap();
    assert_eq!(vectors.len(), 260);
    assert_eq!(vectors[259], vector(768, 259.0));
    let sizes: Vec<usize> = bodies(&server)
        .await
        .iter()
        .map(|body| body["instances"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, vec![250, 10]);
    assert!(embedder.embed_batch(&[]).await.unwrap().is_empty());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[test]
fn legacy_defaults() {
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .build()
        .unwrap();
    assert_eq!(embedder.model_id(), "gemini-embedding-001");
    assert_eq!(embedder.model(), "vertex_ai/gemini-embedding-001");
    assert_eq!(embedder.task_type(), "RETRIEVAL_DOCUMENT");
    assert_eq!(embedder.output_dimensionality(), Some(768));
    assert_eq!(embedder.dimensions(), 768);
    assert_eq!(embedder.location(), "us-central1");
    assert_eq!(
        embedder.endpoint(),
        "https://us-central1-aiplatform.googleapis.com"
    );
    let global = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .location("global")
        .build()
        .unwrap();
    assert_eq!(global.endpoint(), "https://aiplatform.googleapis.com");
}

#[tokio::test]
async fn legacy_dimensions_follow_output_dimensionality() {
    let build = |model: &str, output: Option<usize>| {
        VertexEmbedder::builder(FakeTokens::fixed(), "p")
            .model(model)
            .output_dimensionality(output)
            .build()
            .unwrap()
    };
    assert_eq!(build("gemini-embedding-001", Some(1536)).dimensions(), 1536);
    assert_eq!(build("gemini-embedding-001", None).dimensions(), 3072);
    assert_eq!(build("text-embedding-005", None).dimensions(), 768);
    assert_eq!(build("acme-embed", None).dimensions(), 768);
    assert_eq!(build("acme-embed", None).output_dimensionality(), None);

    let server = predict_server(PREDICT_005, 768).await;
    let native = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-005")
        .output_dimensionality(None)
        .task_type("RETRIEVAL_QUERY")
        .endpoint(server.uri())
        .build()
        .unwrap();
    native.embed("1").await.unwrap();
    assert_eq!(
        bodies(&server).await[0],
        json!({"instances": [{"content": "1", "task_type": "RETRIEVAL_QUERY"}]})
    );
}

#[test]
fn legacy_rejects_non_positive_output_dimensionality() {
    let error = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .output_dimensionality(Some(0))
        .build()
        .unwrap_err();
    assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("output_dimensionality must be a positive int or None, got 0."),
        "{error}"
    );
}

#[test]
fn legacy_rejects_retired_model_at_construction() {
    let error = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-004")
        .build()
        .unwrap_err();
    assert!(error.to_string().ends_with(RETIRED_004), "{error}");
    for model in [
        "textembedding-gecko",
        "textembedding-gecko@001",
        "textembedding-gecko@002",
        "textembedding-gecko@003",
        "textembedding-gecko-multilingual@001",
    ] {
        let error = VertexEmbedder::builder(FakeTokens::fixed(), "p")
            .model(model)
            .build()
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("retired by Google on 2025-04-09"),
            "{message}"
        );
        assert!(message.contains("gemini-embedding-001"), "{message}");
    }
}

#[test]
fn legacy_requires_a_valid_project_and_location() {
    for (project, location) in [
        ("", "us-central1"),
        ("p/../q", "us-central1"),
        ("p", "us-central1/../x"),
        ("p", "evil.example.com#"),
    ] {
        let error = VertexEmbedder::builder(FakeTokens::fixed(), project)
            .location(location)
            .build()
            .unwrap_err();
        assert!(
            matches!(error, MemoryError::InvalidInput(_)),
            "{project} {location}: {error:?}"
        );
    }
}

#[tokio::test]
async fn factory_defaults_to_text_embedding_004() {
    let embedder =
        VertexEmbedder::from_options(FakeTokens::fixed(), "", &project_options()).unwrap();
    assert_eq!(embedder.model(), "vertex_ai/text-embedding-004");
    assert_eq!(embedder.dimensions(), 768);
    assert_eq!(embedder.task_type(), "RETRIEVAL_DOCUMENT");
}

#[tokio::test]
async fn factory_retired_model_fails_at_first_embed() {
    let server = MockServer::start().await;
    let embedder = VertexEmbedder::from_options(
        FakeTokens::fixed(),
        "vertex_ai/text-embedding-004",
        &project_options(),
    )
    .unwrap()
    .with_endpoint(server.uri());
    assert!(embedder.embed_batch(&[]).await.unwrap().is_empty());
    let error = embedder.embed("a").await.unwrap_err();
    assert!(error.to_string().ends_with(RETIRED_004), "{error}");
    let batch = embedder.embed_batch(&texts(2)).await.unwrap_err();
    assert!(batch.to_string().contains("retired"), "{batch}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

thread_local! {
    static LOGS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Writes into the current thread's buffer. One global subscriber avoids
/// the callsite-interest races of per-thread default subscribers when tests
/// run in parallel.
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

/// Logs emitted on this thread since [`capture_logs`].
struct Captured;

impl Captured {
    fn text(&self) -> String {
        LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).expect("utf-8 logs"))
    }
}

fn capture_logs() -> Captured {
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

#[test]
fn factory_unknown_model_assumes_768() {
    let logs = capture_logs();
    let embedder = VertexEmbedder::from_options(
        FakeTokens::fixed(),
        "vertex_ai/acme-embed",
        &project_options(),
    )
    .unwrap();
    assert_eq!(embedder.dimensions(), 768);
    let output = logs.text();
    let warning = "VertexAIEmbeddingProvider: dimensions for 'vertex_ai/acme-embed' not in \
                   defaults table; assuming 768.";
    assert_eq!(output.matches(warning).count(), 1, "{output}");
    assert!(output.contains("WARN"), "{output}");
}

#[tokio::test]
async fn factory_does_not_forward_explicit_dimensions() {
    let server = predict_server(
        "/v1/projects/p/locations/us-central1/publishers/google/models/gemini-embedding-001:predict",
        768,
    )
    .await;
    let options = ProviderOptions {
        dimensions: Some(3072),
        task_type: Some("SEMANTIC_SIMILARITY".to_owned()),
        batch_size: Some(10),
        ..project_options()
    };
    let embedder = VertexEmbedder::from_options(
        FakeTokens::fixed(),
        "vertex_ai/gemini-embedding-001",
        &options,
    )
    .unwrap()
    .with_endpoint(server.uri());
    assert_eq!(embedder.dimensions(), 3072);
    assert_eq!(embedder.batch_size(), 1);
    // Upstream's wrapped embedder truncates to 768, so the declared 3072
    // surfaces as a dimension mismatch (hazard kept, caught by D-4).
    let error = embedder.embed("1").await.unwrap_err();
    assert_eq!(error.category(), "embedding dimension mismatch");
    assert_eq!(
        bodies(&server).await[0],
        json!({
            "instances": [{"content": "1", "task_type": "SEMANTIC_SIMILARITY"}],
            "parameters": {"outputDimensionality": 768}
        })
    );
}

#[tokio::test]
async fn wrong_length_vector_is_a_dimension_mismatch() {
    let server = predict_server(PREDICT_005, 12).await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-005")
        .endpoint(server.uri())
        .build()
        .unwrap();
    let error = embedder.embed("1").await.unwrap_err();
    assert_eq!(
        error.category(),
        "embedding dimension mismatch",
        "{error:?}"
    );
}

#[tokio::test]
async fn embedding_failures_are_unclassified() {
    for status in [400, 401, 429, 500, 503] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(json!({"error": {"message": "sk-test-SECRET echo"}})),
            )
            .mount(&server)
            .await;
        let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
            .model("text-embedding-005")
            .endpoint(server.uri())
            .build()
            .unwrap();
        let error = embedder.embed("1").await.unwrap_err();
        assert!(
            matches!(error, MemoryError::Provider(_)),
            "{status}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains(&status.to_string()), "{message}");
        assert!(!message.contains("sk-test-SECRET"), "{message}");
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"predictions": []})))
        .mount(&server)
        .await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-005")
        .endpoint(server.uri())
        .build()
        .unwrap();
    assert!(matches!(
        embedder.embed("1").await.unwrap_err(),
        MemoryError::Provider(_)
    ));
}

#[tokio::test]
async fn token_failures_are_auth() {
    let server = MockServer::start().await;
    let embedder = VertexEmbedder::builder(Arc::new(FailingTokens), "p")
        .model("text-embedding-005")
        .endpoint(server.uri())
        .build()
        .unwrap();
    let error = embedder.embed("1").await.unwrap_err();
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Auth));
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// 3.7 Chat
// ---------------------------------------------------------------------------

const CHAT_PATH: &str = "/v1/projects/p/locations/us-central1/endpoints/openapi/chat/completions";

fn chat_reply(content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "x",
        "model": "google/gemini-2.5-flash",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": content},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    }))
}

fn vertex_chat(tokens: Arc<dyn AccessTokenSource>, server: &MockServer) -> VertexChat {
    // One attempt: retries have their own test, and Retry-After waits would slow the suite.
    let options = ProviderOptions {
        max_retries: Some(0),
        ..project_options()
    };
    VertexChat::from_options(tokens, "vertex_ai/gemini-2.5-flash", &options)
        .unwrap()
        .with_endpoint(server.uri())
}

#[tokio::test]
async fn vertex_chat_honors_max_retries() {
    for (max_retries, expected) in [(Some(0), 1), (Some(1), 2)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let options = ProviderOptions {
            max_retries,
            ..project_options()
        };
        VertexChat::from_options(FakeTokens::fixed(), "vertex_ai/gemini-2.5-flash", &options)
            .unwrap()
            .with_endpoint(server.uri())
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .unwrap_err();
        let requests = server.received_requests().await.unwrap().len();
        assert_eq!(requests, expected, "max_retries {max_retries:?}");
    }
}

#[tokio::test]
async fn vertex_chat_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CHAT_PATH))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .and(body_partial_json(
            json!({"model": "google/gemini-2.5-flash"}),
        ))
        .respond_with(chat_reply("hello"))
        .expect(1)
        .mount(&server)
        .await;
    let chat = vertex_chat(FakeTokens::fixed(), &server);
    assert_eq!(chat.model(), "vertex_ai/gemini-2.5-flash");
    let completion = chat
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap();
    assert_eq!(completion.content, "hello");
}

#[tokio::test]
async fn chat_uses_the_current_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CHAT_PATH))
        .respond_with(chat_reply("ok"))
        .mount(&server)
        .await;
    let tokens = FakeTokens::sequence(vec!["ya29.first", "ya29.first", "ya29.second"]);
    let chat = vertex_chat(tokens, &server);
    for _ in 0..3 {
        chat.chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .unwrap();
    }
    let auth: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| {
            request.headers["authorization"]
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        auth,
        vec![
            "Bearer ya29.first",
            "Bearer ya29.first",
            "Bearer ya29.second"
        ]
    );
}

#[derive(Debug, Deserialize, PartialEq)]
struct Person {
    name: String,
    age: u32,
}

#[tokio::test]
async fn vertex_structured_uses_schema_aligned_extraction() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CHAT_PATH))
        .respond_with(chat_reply(r#"{"name": "Ada", "age": 36}"#))
        .mount(&server)
        .await;
    let chat = vertex_chat(FakeTokens::fixed(), &server);
    let schema = ResponseSchema::new(
        "Person",
        json!({"type": "object", "properties": {"name": {"type": "string"},
               "age": {"type": "integer"}}, "required": ["name", "age"]}),
    );
    let person: Person = complete_structured(
        chat.as_structured().expect("schema-aligned extraction"),
        &[ChatMessage::user("Ada is 36")],
        &schema,
        StructuredOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(person.age, 36);
    let body = &bodies(&server).await[0];
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .starts_with("You are a structured data extraction system."));
    assert!(body.get("response_format").is_none());
    assert!(body.get("tools").is_none());
}

#[tokio::test]
async fn vertex_chat_errors_map_like_openai() {
    for status in [400, 401, 403, 404, 429, 500, 503] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("retry-after", "2")
                    .set_body_json(json!({"error": {"message": "sk-test-SECRET echo"}})),
            )
            .mount(&server)
            .await;
        let vertex = vertex_chat(FakeTokens::fixed(), &server)
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .unwrap_err();
        let openai = OpenAiChat::new(
            format!(
                "{}/v1/projects/p/locations/us-central1/endpoints/openapi",
                server.uri()
            ),
            Some(TOKEN.to_owned()),
            "google/gemini-2.5-flash",
        )
        .unwrap()
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap_err();
        assert_eq!(vertex.provider_kind(), openai.provider_kind(), "{status}");
        assert_eq!(vertex.category(), openai.category(), "{status}");
        let message = vertex.to_string();
        assert!(!message.contains("sk-test-SECRET"), "{message}");
        assert!(!message.contains(TOKEN), "{message}");
    }
}

// ---------------------------------------------------------------------------
// 3.8 Credentials
// ---------------------------------------------------------------------------

const ADC_CHILD: &str = "MUNINN_VERTEX_ADC_CHILD";
const MISSING_ADC: &str = "/nonexistent/muninn-missing-adc/credentials.json";

#[test]
fn missing_adc_is_auth_without_paths() {
    if std::env::var_os(ADC_CHILD).is_none() {
        // The environment change must not leak into other tests, and the
        // workspace forbids `unsafe` (`set_var`), so the check runs in a
        // child process.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "missing_adc_is_auth_without_paths",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ADC_CHILD, "1")
            .env("GOOGLE_APPLICATION_CREDENTIALS", MISSING_ADC)
            .status()
            .unwrap();
        assert!(status.success(), "child check failed: {status}");
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let tokens = Arc::new(AdcTokenSource::new());
    let error = runtime.block_on(tokens.bearer()).unwrap_err();
    assert_eq!(
        error.provider_kind(),
        Some(&ProviderErrorKind::Auth),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("Application Default Credentials"),
        "{message}"
    );
    for rendered in [message, format!("{error:?}"), format!("{tokens:?}")] {
        assert!(!rendered.contains("muninn-missing-adc"), "{rendered}");
        assert!(!rendered.contains("credentials.json"), "{rendered}");
    }
    let embedder = VertexEmbedder::builder(tokens, "p")
        .model("text-embedding-005")
        .endpoint("http://127.0.0.1:9")
        .build()
        .unwrap();
    let error = runtime.block_on(embedder.embed("x")).unwrap_err();
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Auth));
    println!("child: missing ADC reported as auth without paths");
}

#[tokio::test]
async fn token_is_not_in_debug_or_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string(TOKEN))
        .mount(&server)
        .await;
    let embedder = VertexEmbedder::builder(FakeTokens::fixed(), "p")
        .model("text-embedding-005")
        .endpoint(server.uri())
        .build()
        .unwrap();
    let chat = vertex_chat(FakeTokens::fixed(), &server);
    let embed_error = embedder.embed("x").await.unwrap_err();
    let chat_error = chat
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap_err();
    for rendered in [
        format!("{embedder:?}"),
        format!("{chat:?}"),
        embed_error.to_string(),
        format!("{embed_error:?}"),
        chat_error.to_string(),
        format!("{chat_error:?}"),
    ] {
        assert!(!rendered.contains(TOKEN), "{rendered}");
        assert!(!rendered.contains("SECRET"), "{rendered}");
    }
}

// ---------------------------------------------------------------------------
// 3.9 Factory arms
// ---------------------------------------------------------------------------

#[tokio::test]
async fn factory_builds_vertex_adapters() {
    let Resolved::Embedding(embedder) = from_provider(
        "vertex_ai/text-embedding-005",
        ProviderKind::Embedding,
        false,
        project_options(),
    )
    .await
    .unwrap() else {
        panic!("expected an embedder");
    };
    assert_eq!(embedder.model(), "vertex_ai/text-embedding-005");
    assert_eq!(embedder.dimensions(), 768);

    let Resolved::Llm(llm) = from_provider(
        "vertex_ai/gemini-2.5-flash",
        ProviderKind::Llm,
        false,
        project_options(),
    )
    .await
    .unwrap() else {
        panic!("expected an LLM");
    };
    assert_eq!(llm.model(), "vertex_ai/gemini-2.5-flash");
    assert!(llm.as_structured().is_some());
}

#[tokio::test]
async fn factory_requires_a_project_id() {
    for kind in [ProviderKind::Embedding, ProviderKind::Llm] {
        let error = from_provider(
            "vertex_ai/text-embedding-005",
            kind,
            false,
            ProviderOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("project_id"), "{error}");
    }
}
