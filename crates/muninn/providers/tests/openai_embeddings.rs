//! OpenAI embedding provider (agent-memory 0.9.0 `llm/adapters/openai.py`,
//! `OpenAIEmbeddingProvider`).

use std::sync::Arc;

use muninn_core::error::ProviderErrorKind;
use muninn_core::ports::Embedder;
use muninn_core::secret::Secret;
use muninn_core::usage::{UsageLedger, UsageTotals};
use muninn_core::MemoryError;
use muninn_providers::embeddings::OpenAiEmbedder;
use muninn_providers::factory::ProviderOptions;
use muninn_providers::provider_http::RetryPolicy;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Answers every `/embeddings` request with one vector per input, in
/// reverse index order, whose first component is the input's position.
struct Echo {
    dimensions: usize,
    usage: Option<Value>,
}

impl Respond for Echo {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).expect("JSON body");
        let inputs = body["input"].as_array().expect("input list");
        let data: Vec<Value> = inputs
            .iter()
            .enumerate()
            .rev()
            .map(|(index, input)| {
                let mut vector = vec![0.0; self.dimensions];
                vector[0] = input
                    .as_str()
                    .and_then(|text| text.parse::<f64>().ok())
                    .unwrap_or(-1.0);
                json!({"index": index, "embedding": vector})
            })
            .collect();
        let mut reply = json!({"model": "text-embedding-3-small", "data": data});
        if let Some(usage) = &self.usage {
            reply["usage"] = usage.clone();
        }
        ResponseTemplate::new(200).set_body_json(reply)
    }
}

async fn echo_server(dimensions: usize, usage: Option<Value>) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(Echo { dimensions, usage })
        .mount(&server)
        .await;
    server
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .expect("request recording is on")
        .iter()
        .map(|request| serde_json::from_slice(&request.body).expect("JSON body"))
        .collect()
}

fn options(server: &MockServer) -> ProviderOptions {
    ProviderOptions {
        api_key: Some(Secret::new("sk-test-SECRET")),
        api_base: Some(server.uri()),
        max_retries: Some(0),
        ..ProviderOptions::default()
    }
}

#[tokio::test]
async fn explicit_dimensions_are_sent() {
    let server = echo_server(256, Some(json!({"prompt_tokens": 4, "total_tokens": 4}))).await;
    let ledger = Arc::new(UsageLedger::new());
    let embedder = OpenAiEmbedder::from_options(
        "openai/text-embedding-3-small",
        &ProviderOptions {
            dimensions: Some(256),
            usage: Some(Arc::clone(&ledger)),
            ..options(&server)
        },
    )
    .expect("explicit dimensions");
    assert_eq!(embedder.model(), "openai/text-embedding-3-small");
    assert_eq!(embedder.dimensions(), 256);
    let vector = embedder.embed_one("7").await.expect("embeds");
    assert_eq!(vector.len(), 256);
    let body = &bodies(&server).await[0];
    assert_eq!(body["dimensions"], 256);
    assert_eq!(body["model"], "text-embedding-3-small");
    assert_eq!(body["input"], json!(["7"]));
    assert_eq!(
        ledger.snapshot()["text-embedding-3-small"],
        UsageTotals::request(4, 0, 0, 0)
    );

    // Dimensions from the table are not sent.
    let server = echo_server(1536, None).await;
    let embedder = OpenAiEmbedder::from_options("text-embedding-3-small", &options(&server))
        .expect("known model");
    assert_eq!(embedder.model(), "openai/text-embedding-3-small");
    embedder.embed("x").await.expect("embeds");
    assert!(bodies(&server).await[0].get("dimensions").is_none());
}

#[tokio::test]
async fn batches_of_100_keep_order() {
    let server = echo_server(2, None).await;
    let embedder = OpenAiEmbedder::from_options("openai/text-embedding-3-small", &{
        ProviderOptions {
            dimensions: Some(2),
            ..options(&server)
        }
    })
    .expect("embedder");
    let texts: Vec<String> = (0..250).map(|index| index.to_string()).collect();
    let vectors = embedder.embed_batch(&texts).await.expect("embeds");
    assert_eq!(vectors.len(), 250);
    for (index, vector) in vectors.iter().enumerate() {
        assert_eq!(vector[0], index as f64, "vector {index} keeps its position");
    }
    let sizes: Vec<usize> = bodies(&server)
        .await
        .iter()
        .map(|body| body["input"].as_array().expect("inputs").len())
        .collect();
    assert_eq!(sizes, vec![100, 100, 50]);
}

#[test]
fn unknown_model_without_dimensions_fails() {
    let error = OpenAiEmbedder::from_options("openai/acme-embed", &ProviderOptions::default())
        .expect_err("unknown model");
    let message = error.to_string();
    assert!(
        message.contains("Could not determine dimensions for embedding model 'openai/acme-embed'."),
        "{message}"
    );
    assert!(
        message.contains("Pass dimensions=N explicitly"),
        "{message}"
    );
}

#[tokio::test]
async fn embedding_usage_is_recorded_per_batch() {
    let server = echo_server(
        2,
        Some(json!({"prompt_tokens": 10, "total_tokens": 10, "prompt_tokens_details": {"cached_tokens": 1}})),
    )
    .await;
    let ledger = Arc::new(UsageLedger::new());
    let embedder = OpenAiEmbedder::from_options(
        "openai/text-embedding-3-small",
        &ProviderOptions {
            dimensions: Some(2),
            batch_size: Some(2),
            usage: Some(Arc::clone(&ledger)),
            ..options(&server)
        },
    )
    .expect("embedder");
    let texts: Vec<String> = (0..5).map(|index| index.to_string()).collect();
    embedder.embed_batch(&texts).await.expect("embeds");
    assert_eq!(
        ledger.snapshot()["text-embedding-3-small"],
        UsageTotals {
            requests: 3,
            input_tokens: 30,
            cached_tokens: 3,
            output_tokens: 0,
            reasoning_tokens: 0,
        }
    );
}

#[tokio::test]
async fn response_without_usage_counts_one_request() {
    let server = echo_server(2, None).await;
    let ledger = Arc::new(UsageLedger::new());
    OpenAiEmbedder::new(server.uri(), None, "text-embedding-3-small", 2)
        .expect("embedder")
        .with_usage(Arc::clone(&ledger))
        .embed("x")
        .await
        .expect("embeds");
    assert_eq!(
        ledger.snapshot()["text-embedding-3-small"],
        UsageTotals::request(0, 0, 0, 0)
    );
}

#[tokio::test]
async fn empty_batch_sends_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let embedder = OpenAiEmbedder::new(server.uri(), None, "m", 2).expect("embedder");
    assert!(embedder.embed_batch(&[]).await.expect("empty").is_empty());
}

#[tokio::test]
async fn wrong_length_vector_is_a_dimension_mismatch() {
    let server = echo_server(3, None).await;
    let error = OpenAiEmbedder::new(server.uri(), None, "m", 2)
        .expect("embedder")
        .embed("x")
        .await
        .expect_err("3 is not 2");
    assert!(
        matches!(error, MemoryError::DimensionMismatch(_)),
        "{error:?}"
    );
    assert_eq!(error.category(), "embedding dimension mismatch");
}

async fn status_error(status: u16) -> MemoryError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_json(json!({"error": {"message": "bad input sk-test-SECRET echo"}})),
        )
        .mount(&server)
        .await;
    OpenAiEmbedder::new(server.uri(), Some("sk-test-SECRET".to_owned()), "m", 2)
        .expect("embedder")
        .with_retry_policy(RetryPolicy::none())
        .embed("x")
        .await
        .expect_err("HTTP failure")
}

#[tokio::test]
async fn embedding_errors_map_like_openai() {
    for (status, expected) in [
        (401, ProviderErrorKind::Auth),
        (429, ProviderErrorKind::RateLimit { retry_after: None }),
        (400, ProviderErrorKind::InvalidRequest),
        (403, ProviderErrorKind::InvalidRequest),
        (500, ProviderErrorKind::Service),
        (503, ProviderErrorKind::Service),
    ] {
        let error = status_error(status).await;
        assert_eq!(error.provider_kind(), Some(&expected), "HTTP {status}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("sk-test-SECRET"), "{shown}");
        assert!(!shown.contains("echo"), "{shown}");
    }

    // A reply with the wrong vector count or a broken body is unclassified.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [1.0, 0.0]}]
        })))
        .mount(&server)
        .await;
    let error = OpenAiEmbedder::new(server.uri(), None, "m", 2)
        .expect("embedder")
        .embed_batch(&["a".to_owned(), "b".to_owned()])
        .await
        .expect_err("one vector for two inputs");
    assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json sk-test-SECRET"))
        .mount(&server)
        .await;
    let error = OpenAiEmbedder::new(server.uri(), None, "m", 2)
        .expect("embedder")
        .embed("x")
        .await
        .expect_err("broken body");
    assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
    assert!(!error.to_string().contains("sk-test-SECRET"), "{error}");

    // A URL that cannot be built is neither a timeout nor a service failure.
    let error = OpenAiEmbedder::new("not a url", None, "m", 2)
        .expect("the URL is not parsed at construction")
        .embed("x")
        .await
        .expect_err("invalid URL");
    assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
}
