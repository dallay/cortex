//! OpenAI-compatible gateway adapters (agent-memory 0.9.0
//! `llm/adapters/litellm.py`) and the structured-only wrapper
//! (`llm/adapters/instructor.py`).

use std::sync::Arc;

use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    complete_structured, ChatMessage, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredExtractor, StructuredOptions,
};
use muninn_core::ports::Embedder;
use muninn_core::secret::Secret;
use muninn_core::usage::UsageLedger;
use muninn_core::MemoryError;
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use serde::Deserialize;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn chat_reply(content: &str) -> Value {
    json!({
        "model": "llama-3.1-8b-instant",
        "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 5,
            "completion_tokens": 3,
            "total_tokens": 8,
            "prompt_tokens_details": {"cached_tokens": 2}
        }
    })
}

async fn chat_server(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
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

async fn gateway_llm(
    model: &str,
    prefer_litellm: bool,
    options: ProviderOptions,
) -> Arc<dyn LlmProvider> {
    match from_provider(model, ProviderKind::Llm, prefer_litellm, options)
        .await
        .expect("the gateway route resolves")
    {
        Resolved::Llm(provider) => provider,
        other => panic!("an LLM provider, got {other:?}"),
    }
}

async fn gateway_embedder(model: &str, options: ProviderOptions) -> Arc<dyn Embedder> {
    match from_provider(model, ProviderKind::Embedding, false, options)
        .await
        .expect("the gateway route resolves")
    {
        Resolved::Embedding(embedder) => embedder,
        other => panic!("an embedder, got {other:?}"),
    }
}

// 2.7 Gateway chat and embeddings.

#[tokio::test]
async fn gateway_keeps_the_model_verbatim() {
    let server = chat_server(chat_reply("hi")).await;
    let ledger = Arc::new(UsageLedger::new());
    let provider = gateway_llm(
        "groq/llama-3.1-8b",
        false,
        ProviderOptions {
            usage: Some(Arc::clone(&ledger)),
            ..options(&server)
        },
    )
    .await;
    assert_eq!(provider.model(), "groq/llama-3.1-8b");
    let completion = provider
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "hi");
    assert_eq!(completion.model, "llama-3.1-8b-instant");
    assert_eq!(completion.finish_reason.as_deref(), Some("stop"));
    let usage = completion.usage.expect("usage");
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
            usage.cached_tokens
        ),
        (5, 3, 8, 0),
        "the gateway reports no cached tokens"
    );
    assert!(ledger.snapshot().is_empty(), "the gateway does not record");
    let requests = server.received_requests().await.expect("recording");
    assert_eq!(
        requests[0]
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer sk-test-SECRET")
    );
    let body: Value = serde_json::from_slice(&requests[0].body).expect("JSON body");
    assert_eq!(body["model"], "groq/llama-3.1-8b");

    // prefer_litellm sends a native prefix through the gateway, verbatim.
    let provider = gateway_llm("openai/gpt-4o-mini", true, options(&server)).await;
    assert_eq!(provider.model(), "openai/gpt-4o-mini");

    // Null content is empty and a missing model falls back to the configured one.
    let server = chat_server(json!({"choices": [{"message": {"content": null}}]})).await;
    let completion = gateway_llm("groq/llama-3.1-8b", false, options(&server))
        .await
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "");
    assert_eq!(completion.model, "groq/llama-3.1-8b");
}

#[tokio::test]
async fn gateway_always_sends_temperature() {
    let server = chat_server(chat_reply("ok")).await;
    let provider = gateway_llm("openai/gpt-5-mini", true, options(&server)).await;
    let options = CompletionOptions {
        max_tokens: Some(260),
        stop: vec!["END".to_owned()],
        ..CompletionOptions::default()
    };
    provider
        .chat(&[ChatMessage::user("hi")], &options)
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[0];
    assert_eq!(body["model"], "openai/gpt-5-mini");
    assert_eq!(body["temperature"], 0.0);
    assert_eq!(body["max_tokens"], 260);
    assert!(body.get("max_completion_tokens").is_none(), "{body}");
    assert_eq!(body["stop"], json!(["END"]));
}

#[derive(Debug, Deserialize)]
struct Person {
    name: String,
    age: u32,
}

fn person_schema() -> ResponseSchema {
    ResponseSchema::new(
        "Person",
        json!({
            "type": "object",
            "properties": {"name": {"type": "string"}, "age": {"type": "integer"}},
            "required": ["name", "age"]
        }),
    )
}

#[tokio::test]
async fn gateway_structured_uses_schema_aligned_extraction() {
    let server = chat_server(chat_reply("```json\n{\"name\": \"Ada\", \"age\": 36}\n```")).await;
    let provider = gateway_llm("groq/llama-3.1-8b", false, options(&server)).await;
    let person = complete_structured::<Person>(
        provider.as_structured().expect("the gateway is structured"),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .expect("tolerant parser accepts the fence");
    assert_eq!((person.name.as_str(), person.age), ("Ada", 36));
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 1);
    let system = sent[0]["messages"][0]["content"]
        .as_str()
        .expect("system text");
    assert!(system.starts_with("You are a structured data extraction system."));
    assert!(sent[0].get("response_format").is_none(), "{}", sent[0]);
}

async fn gateway_status_error(status: u16, retry_after: Option<&str>) -> MemoryError {
    let server = MockServer::start().await;
    let mut template = ResponseTemplate::new(status)
        .set_body_json(json!({"error": {"message": "bad input sk-test-SECRET echo"}}));
    if let Some(value) = retry_after {
        template = template.insert_header("retry-after", value);
    }
    Mock::given(method("POST"))
        .respond_with(template)
        .mount(&server)
        .await;
    gateway_llm("groq/llama-3.1-8b", false, options(&server))
        .await
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("HTTP failure")
}

#[tokio::test]
async fn gateway_errors_map_like_litellm() {
    for (status, retry_after, expected) in [
        (401, None, Some(ProviderErrorKind::Auth)),
        (
            429,
            Some("3"),
            Some(ProviderErrorKind::RateLimit {
                retry_after: Some(std::time::Duration::from_secs(3)),
            }),
        ),
        (400, None, Some(ProviderErrorKind::InvalidRequest)),
        (503, None, Some(ProviderErrorKind::Service)),
        (500, None, None),
        (403, None, None),
        (404, None, None),
    ] {
        let error = gateway_status_error(status, retry_after).await;
        assert_eq!(error.provider_kind(), expected.as_ref(), "HTTP {status}");
        if expected.is_none() {
            assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
        }
        let shown = format!("{error} {error:?}");
        assert!(shown.contains(&status.to_string()), "{shown}");
        assert!(!shown.contains("sk-test-SECRET"), "{shown}");
        assert!(!shown.contains("echo"), "{shown}");
    }
}

/// One vector per input, in reverse index order, whose first component is
/// the input parsed as a number.
struct Echo(usize);

impl Respond for Echo {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).expect("JSON body");
        let data: Vec<Value> = body["input"]
            .as_array()
            .expect("input list")
            .iter()
            .enumerate()
            .rev()
            .map(|(index, input)| {
                let mut vector = vec![0.0; self.0];
                vector[0] = input.as_str().and_then(|t| t.parse().ok()).unwrap_or(-1.0);
                json!({"index": index, "embedding": vector})
            })
            .collect();
        ResponseTemplate::new(200)
            .set_body_json(json!({"data": data, "usage": {"prompt_tokens": 1}}))
    }
}

async fn embedding_server(dimensions: usize) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(Echo(dimensions))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn gateway_embeddings_batch_and_sort() {
    let server = embedding_server(4).await;
    let ledger = Arc::new(UsageLedger::new());
    let embedder = gateway_embedder(
        "cohere/embed-english-v3.0",
        ProviderOptions {
            dimensions: Some(4),
            usage: Some(Arc::clone(&ledger)),
            ..options(&server)
        },
    )
    .await;
    assert_eq!(embedder.model(), "cohere/embed-english-v3.0");
    let texts: Vec<String> = (0..250).map(|index| index.to_string()).collect();
    let vectors = embedder.embed_batch(&texts).await.expect("embeds");
    for (index, vector) in vectors.iter().enumerate() {
        assert_eq!(vector[0], index as f64);
    }
    let sent = bodies(&server).await;
    let sizes: Vec<usize> = sent
        .iter()
        .map(|body| body["input"].as_array().expect("inputs").len())
        .collect();
    assert_eq!(sizes, vec![100, 100, 50]);
    assert!(sent
        .iter()
        .all(|body| body["model"] == "cohere/embed-english-v3.0"));
    assert_eq!(embedder.embed_one("7").await.expect("embeds")[0], 7.0);
    assert!(ledger.snapshot().is_empty(), "the gateway does not record");
}

#[tokio::test]
async fn gateway_embeddings_never_send_dimensions() {
    let server = embedding_server(64).await;
    let embedder = gateway_embedder(
        "cohere/embed-english-v3.0",
        ProviderOptions {
            dimensions: Some(64),
            ..options(&server)
        },
    )
    .await;
    embedder.embed("1").await.expect("embeds");
    let body = &bodies(&server).await[0];
    assert!(body.get("dimensions").is_none(), "{body}");

    // A wrong-length vector is still a dimension mismatch (D-4).
    let error = gateway_embedder(
        "cohere/embed-english-v3.0",
        ProviderOptions {
            dimensions: Some(8),
            ..options(&server)
        },
    )
    .await
    .embed("1")
    .await
    .expect_err("64 is not 8");
    assert_eq!(error.category(), "embedding dimension mismatch");
}

#[tokio::test]
async fn gateway_embeddings_dimension_rules() {
    let server = embedding_server(1024).await;
    // Explicit first, then the table (`cohere/embed-english-v3.0` is 1024).
    let explicit = gateway_embedder(
        "cohere/embed-english-v3.0",
        ProviderOptions {
            dimensions: Some(32),
            ..options(&server)
        },
    )
    .await;
    assert_eq!(explicit.dimensions(), 32);
    let table = gateway_embedder("cohere/embed-english-v3.0", options(&server)).await;
    assert_eq!(table.dimensions(), 1024);

    let error = from_provider(
        "cohere/acme-embed",
        ProviderKind::Embedding,
        false,
        options(&server),
    )
    .await
    .expect_err("unknown model");
    assert!(
        error
            .to_string()
            .contains("Could not determine dimensions for embedding model 'cohere/acme-embed'."),
        "{error}"
    );
}

// 2.8 Instructor.

async fn instructor(model: &str, options: ProviderOptions) -> Arc<dyn StructuredExtractor> {
    match from_provider(model, ProviderKind::Llm, false, options)
        .await
        .expect("instructor/ resolves")
    {
        Resolved::Structured(extractor) => extractor,
        other => panic!("a structured extractor, got {other:?}"),
    }
}

#[tokio::test]
async fn instructor_prefix_wraps_the_resolved_provider() {
    // The wrapped provider is the one `groq/...` resolves to: the gateway,
    // whose structured path is schema-aligned extraction.
    let server = chat_server(chat_reply("{\"name\": \"Ada\", \"age\": 36}")).await;
    let extractor = instructor("instructor/groq/llama-3.1-8b", options(&server)).await;
    let person = complete_structured::<Person>(
        extractor.as_ref(),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .expect("valid");
    assert_eq!(person.age, 36);
    let body = &bodies(&server).await[0];
    assert_eq!(body["model"], "groq/llama-3.1-8b");
    assert!(body["messages"][0]["content"]
        .as_str()
        .expect("system text")
        .starts_with("You are a structured data extraction system."));

    // Without a route for the inner model there is nothing to wrap.
    let error = from_provider(
        "instructor/groq/llama-3.1-8b",
        ProviderKind::Llm,
        false,
        ProviderOptions::default(),
    )
    .await
    .expect_err("no gateway");
    assert!(error.to_string().contains("api_base"), "{error}");
}

#[tokio::test]
async fn instructor_delegates_to_native_structured() {
    let server = chat_server(chat_reply("{\"name\": \"Ada\", \"age\": 36}")).await;
    let extractor = instructor("instructor/openai/gpt-4o-mini", options(&server)).await;
    complete_structured::<Person>(
        extractor.as_ref(),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .expect("valid");
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "gpt-4o-mini");
    assert_eq!(sent[0]["response_format"]["type"], "json_schema");
    assert_eq!(sent[0]["response_format"]["json_schema"]["name"], "Person");

    // Errors come back translated (D-8).
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let error = complete_structured::<Person>(
        instructor("instructor/openai/gpt-4o-mini", options(&server))
            .await
            .as_ref(),
        &[ChatMessage::user("x")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .expect_err("auth failure");
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Auth));
}

#[tokio::test]
async fn instructor_exposes_no_chat() {
    let server = chat_server(chat_reply("{}")).await;
    let resolved = from_provider(
        "instructor/openai/gpt-4o-mini",
        ProviderKind::Llm,
        false,
        options(&server),
    )
    .await
    .expect("resolves");
    assert!(
        matches!(resolved, Resolved::Structured(_)),
        "instructor/ yields a structured extractor only: {resolved:?}"
    );
    assert!(
        bodies(&server).await.is_empty(),
        "construction sends nothing"
    );
}
