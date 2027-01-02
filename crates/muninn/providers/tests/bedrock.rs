//! Amazon Bedrock adapters (unit C of `muninn-providers-0-9`). Runs only with
//! `--features bedrock`.
//!
//! Adapter behavior runs against a fake of the `BedrockRuntime` seam; one wire
//! test drives the real SDK client against a local mock endpoint with static
//! test credentials. No test calls AWS.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    complete_structured, ChatMessage, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredOptions,
};
use muninn_core::ports::Embedder;
use muninn_core::usage::UsageLedger;
use muninn_core::MemoryError;
use muninn_providers::bedrock::{
    BedrockCallError, BedrockChat, BedrockEmbedder, BedrockRuntime, ConverseCall, ConverseReply,
    ConverseRole, InvokeCall, ReplyBlock, SdkBedrockRuntime, TokenCounts,
};
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use serde::Deserialize;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Runtime fake
// ---------------------------------------------------------------------------

type InvokeHandler = dyn Fn(&InvokeCall) -> Result<Vec<u8>, BedrockCallError> + Send + Sync;

#[derive(Default)]
struct FakeRuntime {
    converse_calls: Mutex<Vec<ConverseCall>>,
    converse_replies: Mutex<VecDeque<Result<ConverseReply, BedrockCallError>>>,
    converse_delay: Option<Duration>,
    invoke_calls: Mutex<Vec<InvokeCall>>,
    invoke_handler: Option<Box<InvokeHandler>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl FakeRuntime {
    fn replying(replies: Vec<Result<ConverseReply, BedrockCallError>>) -> Arc<Self> {
        Arc::new(Self {
            converse_replies: Mutex::new(replies.into()),
            ..Self::default()
        })
    }

    fn embedding(
        handler: impl Fn(&InvokeCall) -> Result<Vec<u8>, BedrockCallError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            invoke_handler: Some(Box::new(handler)),
            ..Self::default()
        })
    }

    fn converse_calls(&self) -> Vec<ConverseCall> {
        self.converse_calls.lock().unwrap().clone()
    }

    fn invoke_calls(&self) -> Vec<InvokeCall> {
        self.invoke_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl BedrockRuntime for FakeRuntime {
    async fn converse(&self, call: ConverseCall) -> Result<ConverseReply, BedrockCallError> {
        self.converse_calls.lock().unwrap().push(call);
        if let Some(delay) = self.converse_delay {
            tokio::time::sleep(delay).await;
        }
        self.converse_replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(text_reply("")))
    }

    async fn invoke_model(&self, call: InvokeCall) -> Result<Vec<u8>, BedrockCallError> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        // Let every request of a chunk start before any finishes.
        tokio::task::yield_now().await;
        self.invoke_calls.lock().unwrap().push(call.clone());
        let result = (self.invoke_handler.as_ref().expect("invoke handler"))(&call);
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

fn text_reply(text: &str) -> ConverseReply {
    ConverseReply {
        content: vec![ReplyBlock::Text(text.to_owned())],
        usage: None,
        stop_reason: Some("end_turn".to_owned()),
    }
}

fn tool_reply(input: Value) -> ConverseReply {
    ConverseReply {
        content: vec![ReplyBlock::ToolUse {
            name: "submit_extraction".to_owned(),
            input,
        }],
        usage: None,
        stop_reason: Some("tool_use".to_owned()),
    }
}

fn service_error(code: &str, status: u16) -> BedrockCallError {
    BedrockCallError::Service {
        code: Some(code.to_owned()),
        status: Some(status),
    }
}

fn chat(runtime: &Arc<FakeRuntime>, model: &str) -> BedrockChat {
    BedrockChat::new(runtime.clone(), model)
}

#[derive(Debug, Deserialize, PartialEq)]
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

// ---------------------------------------------------------------------------
// 3.1 Chat
// ---------------------------------------------------------------------------

#[tokio::test]
async fn converse_request_shape() {
    let runtime = FakeRuntime::replying(vec![Ok(text_reply("ok"))]);
    let provider = chat(&runtime, "bedrock/anthropic.claude-3-haiku");
    assert_eq!(provider.model(), "bedrock/anthropic.claude-3-haiku");
    let messages = [
        ChatMessage::system("a"),
        ChatMessage::system("b"),
        ChatMessage::user("hi"),
        ChatMessage::tool("r", "call_1"),
    ];
    let options = CompletionOptions {
        temperature: 0.3,
        stop: vec!["END".to_owned()],
        ..CompletionOptions::default()
    };
    provider.chat(&messages, &options).await.unwrap();

    let calls = runtime.converse_calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.model_id, "anthropic.claude-3-haiku");
    assert_eq!(call.system, vec!["a".to_owned(), "b".to_owned()]);
    let roles: Vec<ConverseRole> = call.messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, vec![ConverseRole::User, ConverseRole::User]);
    assert_eq!(call.messages[0].text, "hi");
    assert_eq!(call.messages[1].text, "r");
    assert_eq!(call.inference.max_tokens, 4096);
    assert!((call.inference.temperature - 0.3).abs() < f64::EPSILON);
    assert_eq!(call.inference.stop_sequences, Some(vec!["END".to_owned()]));
    assert!(call.tool.is_none());
}

#[tokio::test]
async fn converse_without_system_or_stop_sends_neither() {
    let runtime = FakeRuntime::replying(vec![Ok(text_reply("ok"))]);
    let provider = chat(&runtime, "amazon.titan-text-express-v1").with_default_max_tokens(512);
    let options = CompletionOptions {
        max_tokens: Some(64),
        ..CompletionOptions::default()
    };
    provider
        .chat(
            &[ChatMessage::user("hi"), ChatMessage::assistant("yo")],
            &options,
        )
        .await
        .unwrap();
    let call = &runtime.converse_calls()[0];
    assert!(call.system.is_empty());
    assert_eq!(call.inference.stop_sequences, None);
    assert_eq!(call.inference.max_tokens, 64);
    assert_eq!(call.messages[1].role, ConverseRole::Assistant);
    assert_eq!(provider.model(), "bedrock/amazon.titan-text-express-v1");
}

#[tokio::test]
async fn completion_model_is_the_configured_id() {
    let reply = ConverseReply {
        content: vec![
            ReplyBlock::Text("Hello, ".to_owned()),
            ReplyBlock::ToolUse {
                name: "ignored".to_owned(),
                input: json!({}),
            },
            ReplyBlock::Text("world".to_owned()),
        ],
        usage: Some(TokenCounts {
            input: 10,
            output: 4,
            total: 14,
        }),
        stop_reason: Some("end_turn".to_owned()),
    };
    let runtime = FakeRuntime::replying(vec![Ok(reply)]);
    let completion = chat(&runtime, "bedrock/anthropic.claude-3-haiku")
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap();
    assert_eq!(completion.content, "Hello, world");
    assert_eq!(completion.model, "anthropic.claude-3-haiku");
    let usage = completion.usage.expect("usage is always reported");
    assert_eq!(usage.prompt_tokens, 10);
    assert_eq!(usage.completion_tokens, 4);
    assert_eq!(usage.total_tokens, 14);
    assert_eq!(usage.cached_tokens, 0);
    assert_eq!(completion.finish_reason.as_deref(), Some("end_turn"));
    assert!(completion.raw.is_none());
}

#[tokio::test]
async fn raw_reply_is_kept_only_when_configured() {
    let runtime = FakeRuntime::replying(vec![Ok(text_reply("x"))]);
    let completion = chat(&runtime, "anthropic.claude-3-haiku")
        .with_return_raw(true)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap();
    let raw = completion.raw.expect("raw requested");
    assert_eq!(raw["output"]["message"]["content"][0]["text"], "x");
    assert_eq!(raw["stopReason"], "end_turn");
}

#[tokio::test]
async fn per_call_timeout_is_ignored() {
    let runtime = Arc::new(FakeRuntime {
        converse_replies: Mutex::new(vec![Ok(text_reply("late"))].into()),
        converse_delay: Some(Duration::from_millis(50)),
        ..FakeRuntime::default()
    });
    let options = CompletionOptions {
        timeout: Some(Duration::from_millis(1)),
        ..CompletionOptions::default()
    };
    let completion = chat(&runtime, "anthropic.claude-3-haiku")
        .chat(&[ChatMessage::user("hi")], &options)
        .await
        .expect("Bedrock ignores the per-call timeout, as upstream does");
    assert_eq!(completion.content, "late");
}

#[tokio::test]
async fn bedrock_does_not_record_usage() {
    let runtime = FakeRuntime::replying(vec![Ok(ConverseReply {
        usage: Some(TokenCounts {
            input: 3,
            output: 2,
            total: 5,
        }),
        ..text_reply("ok")
    })]);
    let ledger = Arc::new(UsageLedger::default());
    let options = ProviderOptions {
        usage: Some(ledger.clone()),
        default_max_tokens: Some(100),
        return_raw: true,
        ..ProviderOptions::default()
    };
    let provider = BedrockChat::from_options(
        runtime.clone(),
        "bedrock/anthropic.claude-3-haiku",
        &options,
    );
    let completion = provider
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap();
    assert!(completion.raw.is_some());
    assert_eq!(runtime.converse_calls()[0].inference.max_tokens, 100);
    assert!(ledger.snapshot().is_empty());
}

// ---------------------------------------------------------------------------
// 3.2 Structured output
// ---------------------------------------------------------------------------

#[tokio::test]
async fn anthropic_ids_force_submit_extraction() {
    for model in ["anthropic.claude-3-haiku", "us.anthropic.claude-3-5-sonnet"] {
        let runtime =
            FakeRuntime::replying(vec![Ok(tool_reply(json!({"name": "Ada", "age": 36})))]);
        let provider = BedrockChat::new(runtime.clone(), model).with_default_max_tokens(777);
        let structured = provider
            .as_structured()
            .expect("Bedrock offers structured output");
        let person: Person = complete_structured(
            structured,
            &[
                ChatMessage::system("be precise"),
                ChatMessage::user("Ada is 36"),
            ],
            &person_schema(),
            StructuredOptions {
                temperature: 0.2,
                ..StructuredOptions::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            person,
            Person {
                name: "Ada".to_owned(),
                age: 36
            }
        );
        let calls = runtime.converse_calls();
        assert_eq!(calls.len(), 1, "{model}");
        let call = &calls[0];
        let tool = call.tool.as_ref().expect("forced tool");
        assert_eq!(tool.name, "submit_extraction");
        assert_eq!(
            tool.description,
            "Submit a structured extraction matching the Person schema."
        );
        assert_eq!(tool.input_schema, person_schema().schema);
        assert_eq!(call.inference.max_tokens, 777);
        assert!((call.inference.temperature - 0.2).abs() < f64::EPSILON);
        assert_eq!(call.inference.stop_sequences, None);
        assert_eq!(call.system, vec!["be precise".to_owned()]);
    }
}

#[tokio::test]
async fn eu_profile_uses_schema_aligned_extraction() {
    let runtime = FakeRuntime::replying(vec![Ok(text_reply(r#"{"name": "Ada", "age": 36}"#))]);
    let provider = chat(&runtime, "bedrock/eu.anthropic.claude-3-haiku");
    let person: Person = complete_structured(
        provider.as_structured().unwrap(),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(person.age, 36);
    let call = &runtime.converse_calls()[0];
    assert!(call.tool.is_none());
    assert!(call.system[0].starts_with("You are a structured data extraction system."));
}

#[tokio::test]
async fn invalid_tool_input_falls_back() {
    let runtime = FakeRuntime::replying(vec![
        Ok(tool_reply(json!({"name": "Ada"}))),
        Ok(text_reply(r#"{"name": "Ada", "age": 36}"#)),
    ]);
    let provider = chat(&runtime, "anthropic.claude-3-haiku");
    let person: Person = complete_structured(
        provider.as_structured().unwrap(),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(person.name, "Ada");
    let calls = runtime.converse_calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].tool.is_none());
    assert!(calls[1].system[0].starts_with("You are a structured data extraction system."));
}

#[tokio::test]
async fn missing_tool_use_falls_back() {
    let runtime = FakeRuntime::replying(vec![
        Ok(text_reply("I refuse to call tools")),
        Ok(text_reply(r#"{"name": "Ada", "age": 36}"#)),
    ]);
    let provider = chat(&runtime, "anthropic.claude-3-haiku");
    let person: Person = complete_structured(
        provider.as_structured().unwrap(),
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(person.age, 36);
    assert_eq!(runtime.converse_calls().len(), 2);
}

// ---------------------------------------------------------------------------
// 3.3 Errors
// ---------------------------------------------------------------------------

async fn chat_error(error: BedrockCallError) -> MemoryError {
    let runtime = FakeRuntime::replying(vec![Err(error)]);
    chat(&runtime, "anthropic.claude-3-haiku")
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("the runtime failed")
}

#[tokio::test]
async fn error_codes_map_like_upstream() {
    let cases: [(&str, u16, Option<&str>); 12] = [
        ("UnrecognizedClientException", 403, Some("auth")),
        ("InvalidSignatureException", 403, Some("auth")),
        ("AccessDeniedException", 403, Some("auth")),
        ("ThrottlingException", 429, Some("rate_limit")),
        ("TooManyRequestsException", 429, Some("rate_limit")),
        ("ValidationException", 400, Some("invalid_request")),
        ("InternalServerException", 500, Some("service")),
        ("ServiceUnavailableException", 503, Some("service")),
        ("ModelTimeoutException", 408, Some("service")),
        ("ExpiredTokenException", 403, None),
        ("ResourceNotFoundException", 404, None),
        ("ModelNotReadyException", 429, None),
    ];
    for (code, status, expected) in cases {
        let error = chat_error(service_error(code, status)).await;
        let kind = error.provider_kind().map(ProviderErrorKind::name);
        assert_eq!(kind, expected, "{code}");
        assert_eq!(error.category(), "provider error", "{code}");
        assert!(error.to_string().contains(code), "{code}: {error}");
        if let Some(ProviderErrorKind::RateLimit { retry_after }) = error.provider_kind() {
            assert_eq!(*retry_after, None, "{code}");
        }
    }
    let timeout = chat_error(BedrockCallError::Timeout).await;
    assert_eq!(timeout.provider_kind(), Some(&ProviderErrorKind::Timeout));
    let connect = chat_error(BedrockCallError::Connect).await;
    assert_eq!(connect.provider_kind(), Some(&ProviderErrorKind::Service));
    let other = chat_error(BedrockCallError::Other).await;
    assert!(matches!(other, MemoryError::Provider(_)), "{other:?}");
}

#[tokio::test]
async fn messages_carry_code_not_service_text() {
    let error = chat_error(service_error("ValidationException", 400)).await;
    let message = error.to_string();
    assert!(message.contains("ValidationException"), "{message}");
    assert!(message.contains("400"), "{message}");
    let debug = format!("{error:?}");
    assert!(!debug.contains("sk-test-SECRET"));
    // A code-less service error still names the status.
    let error = chat_error(BedrockCallError::Service {
        code: None,
        status: Some(502),
    })
    .await;
    assert!(matches!(error, MemoryError::Provider(_)));
    assert!(error.to_string().contains("502"), "{error}");
}

// ---------------------------------------------------------------------------
// 3.4 Embeddings
// ---------------------------------------------------------------------------

fn vector(dims: usize, seed: f64) -> Vec<f64> {
    (0..dims).map(|i| seed + i as f64).collect()
}

fn titan_response(dims: usize, seed: f64) -> Vec<u8> {
    serde_json::to_vec(&json!({"embedding": vector(dims, seed), "inputTextTokenCount": 3})).unwrap()
}

fn body(call: &InvokeCall) -> Value {
    serde_json::from_slice(&call.body).unwrap()
}

#[tokio::test]
async fn titan_body_normalizes() {
    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(4, 0.0)));
    let embedder = BedrockEmbedder::new(runtime.clone(), "bedrock/amazon.titan-embed-text-v2:0", 4);
    assert_eq!(embedder.model(), "bedrock/amazon.titan-embed-text-v2:0");
    let vector_one = embedder.embed_one("hello").await.unwrap();
    assert_eq!(vector_one, vector(4, 0.0));
    let calls = runtime.invoke_calls();
    assert_eq!(calls[0].model_id, "amazon.titan-embed-text-v2:0");
    assert_eq!(
        body(&calls[0]),
        json!({"inputText": "hello", "normalize": true})
    );

    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(4, 0.0)));
    let embedder = BedrockEmbedder::new(runtime.clone(), "amazon.titan-embed-text-v1", 4)
        .with_normalize(false);
    embedder.embed("hello").await.unwrap();
    assert_eq!(
        body(&runtime.invoke_calls()[0]),
        json!({"inputText": "hello"})
    );
}

#[tokio::test]
async fn cohere_body_uses_search_document() {
    let runtime = FakeRuntime::embedding(|_| {
        Ok(serde_json::to_vec(&json!({"embeddings": [vector(3, 1.0)], "id": "x"})).unwrap())
    });
    let embedder = BedrockEmbedder::new(runtime.clone(), "cohere.embed-english-v3", 3);
    assert_eq!(embedder.embed("query text").await.unwrap(), vector(3, 1.0));
    assert_eq!(
        body(&runtime.invoke_calls()[0]),
        json!({"texts": ["query text"], "input_type": "search_document"})
    );
}

#[tokio::test]
async fn other_models_send_input_text() {
    let runtime = FakeRuntime::embedding(|call| {
        if body(call)["inputText"] == "a" {
            Ok(serde_json::to_vec(&json!({"embedding": [1.0, 2.0]})).unwrap())
        } else {
            Ok(serde_json::to_vec(&json!({"embeddings": [[3.0, 4.0]]})).unwrap())
        }
    });
    let embedder = BedrockEmbedder::new(runtime.clone(), "acme.embed-v1", 2);
    assert_eq!(embedder.embed("a").await.unwrap(), vec![1.0, 2.0]);
    assert_eq!(embedder.embed("b").await.unwrap(), vec![3.0, 4.0]);
    assert_eq!(body(&runtime.invoke_calls()[0]), json!({"inputText": "a"}));
}

#[tokio::test]
async fn unknown_response_format_names_keys_only() {
    let runtime = FakeRuntime::embedding(|_| {
        Ok(serde_json::to_vec(&json!({"vectors": "private-user-data", "meta": 1})).unwrap())
    });
    let embedder = BedrockEmbedder::new(runtime, "acme.embed-v1", 2);
    let error = embedder.embed("a").await.unwrap_err();
    let message = error.to_string();
    assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
    assert!(message.contains("Unknown response format"), "{message}");
    assert!(
        message.contains("vectors") && message.contains("meta"),
        "{message}"
    );
    assert!(!message.contains("private-user-data"), "{message}");
}

#[tokio::test]
async fn batches_cap_at_25_and_keep_order() {
    let runtime = FakeRuntime::embedding(|call| {
        let text = body(call)["inputText"].as_str().unwrap().to_owned();
        let seed: f64 = text.parse().unwrap();
        Ok(titan_response(2, seed))
    });
    let embedder = BedrockEmbedder::new(runtime.clone(), "amazon.titan-embed-text-v2:0", 2)
        .with_batch_size(100);
    assert_eq!(embedder.batch_size(), 25);
    let texts: Vec<String> = (0..30).map(|i| i.to_string()).collect();
    let vectors = embedder.embed_batch(&texts).await.unwrap();
    assert_eq!(runtime.invoke_calls().len(), 30);
    assert_eq!(runtime.max_in_flight.load(Ordering::SeqCst), 25);
    let expected: Vec<Vec<f64>> = (0..30).map(|i| vector(2, f64::from(i))).collect();
    assert_eq!(vectors, expected);

    assert!(embedder.embed_batch(&[]).await.unwrap().is_empty());
    assert_eq!(runtime.invoke_calls().len(), 30);
}

#[tokio::test]
async fn factory_unknown_model_fails_with_upstream_message() {
    let error = from_provider(
        "bedrock/acme.embed-v1",
        ProviderKind::Embedding,
        false,
        ProviderOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid input: Could not determine dimensions for Bedrock model 'bedrock/acme.embed-v1'. \
         Pass dimensions=N explicitly or use a model in the defaults table."
    );
    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(8, 0.0)));
    let explicit = ProviderOptions {
        dimensions: Some(8),
        batch_size: Some(10),
        ..ProviderOptions::default()
    };
    let embedder =
        BedrockEmbedder::from_options(runtime.clone(), "bedrock/acme.embed-v1", &explicit).unwrap();
    assert_eq!(embedder.dimensions(), 8);
    assert_eq!(embedder.batch_size(), 10);
    let table = BedrockEmbedder::from_options(
        runtime,
        "bedrock/amazon.titan-embed-text-v1",
        &ProviderOptions::default(),
    )
    .unwrap();
    assert_eq!(table.dimensions(), 1536);
    assert_eq!(table.batch_size(), 25);
}

#[tokio::test]
async fn legacy_unknown_model_is_1024() {
    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(1024, 0.0)));
    let unknown = BedrockEmbedder::legacy(runtime.clone(), "acme.embed-v1");
    assert_eq!(unknown.dimensions(), 1024);
    assert_eq!(unknown.model(), "bedrock/acme.embed-v1");
    let known = BedrockEmbedder::legacy(runtime, "amazon.titan-embed-text-v1");
    assert_eq!(known.dimensions(), 1536);
}

#[tokio::test]
async fn wrong_length_vector_is_a_dimension_mismatch() {
    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(3, 0.0)));
    let embedder = BedrockEmbedder::new(runtime, "amazon.titan-embed-text-v2:0", 1024);
    let error = embedder.embed("a").await.unwrap_err();
    assert_eq!(
        error.category(),
        "embedding dimension mismatch",
        "{error:?}"
    );
}

#[tokio::test]
async fn embedding_failures_are_unclassified() {
    for failure in [
        service_error("ThrottlingException", 429),
        service_error("AccessDeniedException", 403),
        BedrockCallError::Timeout,
        BedrockCallError::Connect,
        BedrockCallError::Other,
    ] {
        let runtime = FakeRuntime::embedding(move |_| Err(failure.clone()));
        let embedder = BedrockEmbedder::new(runtime, "amazon.titan-embed-text-v2:0", 2);
        let error = embedder.embed("a").await.unwrap_err();
        assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
        let batch_error = embedder
            .embed_batch(&["a".to_owned(), "b".to_owned()])
            .await
            .unwrap_err();
        assert!(
            matches!(batch_error, MemoryError::Provider(_)),
            "{batch_error:?}"
        );
    }
    let runtime = FakeRuntime::embedding(|_| Ok(b"not json".to_vec()));
    let embedder = BedrockEmbedder::new(runtime, "amazon.titan-embed-text-v2:0", 2);
    assert!(matches!(
        embedder.embed("a").await.unwrap_err(),
        MemoryError::Provider(_)
    ));
}

#[tokio::test]
async fn identity_must_match_dimensions() {
    use muninn_core::ports::EmbeddingIdentity;
    let runtime = FakeRuntime::embedding(|_| Ok(titan_response(2, 0.0)));
    let embedder = BedrockEmbedder::new(runtime.clone(), "amazon.titan-embed-text-v2:0", 2);
    assert!(embedder.identity().is_err());
    let identity = EmbeddingIdentity::new("bedrock:amazon.titan-embed-text-v2:0", 2).unwrap();
    let embedder = embedder.with_identity(identity).unwrap();
    assert_eq!(embedder.identity().unwrap().dimensions(), 2);
    let wrong = EmbeddingIdentity::new("bedrock:x", 3).unwrap();
    assert!(
        BedrockEmbedder::new(runtime, "amazon.titan-embed-text-v2:0", 2)
            .with_identity(wrong)
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// 3.5 SDK wire test and 3.9 factory arms
// ---------------------------------------------------------------------------

mod wire {
    use aws_credential_types::provider::{error::CredentialsError, future, ProvideCredentials};
    use aws_sdk_bedrockruntime::config::{BehaviorVersion, Credentials, Region};
    use wiremock::matchers::{header_exists, method, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[derive(Debug)]
    struct FailingCredentials;

    impl ProvideCredentials for FailingCredentials {
        fn provide_credentials<'a>(&'a self) -> future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            future::ProvideCredentials::ready(Err(CredentialsError::provider_error(
                std::io::Error::other("credentials failed at /private/credentials-file"),
            )))
        }
    }

    fn sdk_runtime(endpoint: &str) -> Arc<SdkBedrockRuntime> {
        // Static test credentials; the strings match no AWS key pattern.
        let config = aws_sdk_bedrockruntime::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .endpoint_url(endpoint)
            .credentials_provider(Credentials::new(
                "test-access-key",
                "test-secret-key",
                None,
                None,
                "muninn-tests",
            ))
            .build();
        Arc::new(SdkBedrockRuntime::from_client(
            aws_sdk_bedrockruntime::Client::from_conf(config),
        ))
    }

    #[tokio::test]
    async fn sdk_client_round_trips_against_a_mock_endpoint() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path_regex(r"^/model/anthropic\.claude-3-haiku/converse$"))
            .and(header_exists("authorization"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "output": {"message": {"role": "assistant", "content": [
                    {"text": "Hello"},
                    {"toolUse": {"toolUseId": "t1", "name": "submit_extraction",
                                 "input": {"name": "Ada", "age": 36}}}
                ]}},
                "stopReason": "tool_use",
                "usage": {"inputTokens": 10, "outputTokens": 4, "totalTokens": 14},
                "metrics": {"latencyMs": 5}
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path_regex(
                r"^/model/amazon\.titan-embed-text-v2(:|%3A)0/invoke$",
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_json(json!({"embedding": [0.5, 0.25], "inputTextTokenCount": 1})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path_regex(r"^/model/anthropic\.denied/converse$"))
            .respond_with(
                ResponseTemplate::new(403)
                    .insert_header("x-amzn-ErrorType", "AccessDeniedException")
                    .set_body_json(json!({"message": "denied for sk-test-SECRET"})),
            )
            .mount(&server)
            .await;

        let runtime = sdk_runtime(&server.uri());
        let provider = BedrockChat::new(runtime.clone(), "bedrock/anthropic.claude-3-haiku");
        let completion = provider
            .chat(
                &[ChatMessage::system("s"), ChatMessage::user("hi")],
                &CompletionOptions {
                    stop: vec!["END".to_owned()],
                    ..CompletionOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(completion.content, "Hello");
        assert_eq!(completion.usage.unwrap().total_tokens, 14);
        assert_eq!(completion.finish_reason.as_deref(), Some("tool_use"));

        let person: Person = complete_structured(
            provider.as_structured().unwrap(),
            &[ChatMessage::user("Ada is 36")],
            &person_schema(),
            StructuredOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(person.age, 36);

        let requests = server.received_requests().await.unwrap();
        let converse: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(converse["system"], json!([{"text": "s"}]));
        assert_eq!(
            converse["messages"],
            json!([{"role": "user", "content": [{"text": "hi"}]}])
        );
        assert_eq!(converse["inferenceConfig"]["maxTokens"], 4096);
        assert_eq!(converse["inferenceConfig"]["stopSequences"], json!(["END"]));
        let structured: Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert_eq!(
            structured["toolConfig"]["toolChoice"],
            json!({"tool": {"name": "submit_extraction"}})
        );
        assert_eq!(
            structured["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"],
            person_schema().schema
        );

        let embedder = BedrockEmbedder::new(runtime.clone(), "amazon.titan-embed-text-v2:0", 2);
        assert_eq!(embedder.embed("x").await.unwrap(), vec![0.5, 0.25]);
        let requests = server.received_requests().await.unwrap();
        let invoke = requests.last().unwrap();
        assert_eq!(
            invoke
                .headers
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap(),
            "application/json"
        );
        assert_eq!(
            invoke.headers.get("accept").unwrap().to_str().unwrap(),
            "application/json"
        );
        let invoke_body: Value = serde_json::from_slice(&invoke.body).unwrap();
        assert_eq!(invoke_body, json!({"inputText": "x", "normalize": true}));

        let error = BedrockChat::new(runtime, "anthropic.denied")
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(
            error.provider_kind(),
            Some(&ProviderErrorKind::Auth),
            "{error:?}"
        );
        let message = error.to_string();
        assert!(message.contains("AccessDeniedException"), "{message}");
        assert!(message.contains("403"), "{message}");
        assert!(!message.contains("sk-test-SECRET"), "{message}");
        assert!(!format!("{error:?}").contains("sk-test-SECRET"));
    }

    #[tokio::test]
    async fn credential_chain_failure_is_a_sanitized_auth_error() {
        let config = aws_sdk_bedrockruntime::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .credentials_provider(FailingCredentials)
            .endpoint_url("http://127.0.0.1:9")
            .build();
        let runtime = Arc::new(SdkBedrockRuntime::from_client(
            aws_sdk_bedrockruntime::Client::from_conf(config),
        ));
        let error = BedrockChat::new(runtime, "bedrock/anthropic.claude-3-haiku")
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .expect_err("credentials are unavailable");
        assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Auth));
        assert!(!error.to_string().contains("private"), "{error}");
        assert!(!error.to_string().contains("credentials-file"), "{error}");
    }

    #[tokio::test]
    async fn connection_refused_is_a_service_error() {
        // Bind and drop a listener so the port is closed.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let runtime = sdk_runtime(&format!("http://127.0.0.1:{port}"));
        let error = BedrockChat::new(runtime, "anthropic.claude-3-haiku")
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .unwrap_err();
        assert_eq!(
            error.provider_kind(),
            Some(&ProviderErrorKind::Service),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn factory_builds_bedrock_adapters() {
        let options = ProviderOptions {
            aws_region: Some("us-west-2".to_owned()),
            ..ProviderOptions::default()
        };
        let Resolved::Embedding(embedder) = from_provider(
            "bedrock/amazon.titan-embed-text-v2:0",
            ProviderKind::Embedding,
            false,
            options.clone(),
        )
        .await
        .unwrap() else {
            panic!("expected an embedder");
        };
        assert_eq!(embedder.model(), "bedrock/amazon.titan-embed-text-v2:0");
        assert_eq!(embedder.dimensions(), 1024);

        let Resolved::Llm(llm) = from_provider(
            "bedrock/anthropic.claude-3-haiku",
            ProviderKind::Llm,
            false,
            options,
        )
        .await
        .unwrap() else {
            panic!("expected an LLM");
        };
        assert_eq!(llm.model(), "bedrock/anthropic.claude-3-haiku");
        assert!(llm.as_structured().is_some());
        let debug = format!("{:?}", Resolved::Llm(llm));
        assert!(debug.contains("bedrock/anthropic.claude-3-haiku"));
    }
}
