//! Anthropic adapter (agent-memory 0.9.0 `llm/adapters/anthropic.py`,
//! `AnthropicProvider`).
//!
//! Only `temperature_warning_is_logged_once` may request a non-zero
//! temperature: the warning is process-wide, and every test of this binary
//! shares the process.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    complete_structured, ChatMessage, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredOptions,
};
use muninn_core::secret::Secret;
use muninn_core::usage::UsageLedger;
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::anthropic::{AnthropicChat, DEFAULT_API_VERSION};
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use muninn_providers::provider_http::RetryPolicy;
use serde::Deserialize;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn text_reply(blocks: &[&str]) -> Value {
    let content: Vec<Value> = blocks
        .iter()
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    json!({
        "model": "claude-sonnet-4-20250514",
        "content": content,
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 5, "cache_read_input_tokens": 3}
    })
}

async fn server_replying(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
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

fn chat(server: &MockServer) -> AnthropicChat {
    AnthropicChat::with_base_url(server.uri(), "sk-test-SECRET", "claude-sonnet-4-20250514")
        .expect("client")
        .with_retry_policy(RetryPolicy::none())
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

// 2.5 Chat.

#[tokio::test]
async fn lifts_first_system_and_sends_no_sampling() {
    let server = server_replying(text_reply(&["ok"])).await;
    let adapter = chat(&server);
    assert_eq!(adapter.model(), "anthropic/claude-sonnet-4-20250514");
    assert_eq!(adapter.timeout(), Duration::from_secs(60));
    let options = CompletionOptions {
        max_tokens: Some(64),
        stop: vec!["END".to_owned()],
        ..CompletionOptions::default()
    };
    adapter
        .chat(
            &[
                ChatMessage::system("a"),
                ChatMessage::user("hi"),
                ChatMessage::system("b"),
            ],
            &options,
        )
        .await
        .expect("chat succeeds");
    let requests = server.received_requests().await.expect("recording");
    let request = &requests[0];
    assert_eq!(
        request
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("sk-test-SECRET")
    );
    assert_eq!(
        request
            .headers
            .get("anthropic-version")
            .and_then(|value| value.to_str().ok()),
        Some(DEFAULT_API_VERSION)
    );
    let body: Value = serde_json::from_slice(&request.body).expect("JSON body");
    assert_eq!(body["model"], "claude-sonnet-4-20250514");
    assert_eq!(body["system"], "a");
    assert_eq!(
        body["messages"],
        json!([
            {"role": "user", "content": "hi"},
            {"role": "user", "content": "b"}
        ])
    );
    assert_eq!(body["max_tokens"], 64);
    assert_eq!(body["stop_sequences"], json!(["END"]));
    for field in ["temperature", "top_p", "top_k", "response_format"] {
        assert!(body.get(field).is_none(), "{field}: {body}");
    }
}

#[tokio::test]
async fn tool_messages_become_user() {
    let server = server_replying(text_reply(&["ok"])).await;
    chat(&server)
        .chat(
            &[
                ChatMessage::user("look it up").with_name("ada"),
                ChatMessage::assistant("calling"),
                ChatMessage::tool("42", "call_1").with_name("lookup"),
                ChatMessage::user("thanks"),
            ],
            &CompletionOptions::default(),
        )
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[0];
    assert!(body.get("system").is_none(), "{body}");
    assert_eq!(
        body["messages"],
        json!([
            {"role": "user", "content": "look it up"},
            {"role": "assistant", "content": "calling"},
            {"role": "user", "content": "42"},
            {"role": "user", "content": "thanks"}
        ])
    );
}

#[tokio::test]
async fn default_max_tokens_is_4096() {
    let server = server_replying(text_reply(&["ok"])).await;
    chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    chat(&server)
        .with_default_max_tokens(512)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    let sent = bodies(&server).await;
    assert_eq!(sent[0]["max_tokens"], 4096);
    assert_eq!(sent[1]["max_tokens"], 512);
    assert!(sent[0].get("stop_sequences").is_none(), "{}", sent[0]);
}

#[tokio::test]
async fn cache_system_marks_the_system_block() {
    let server = server_replying(text_reply(&["ok"])).await;
    chat(&server)
        .with_cache_system(true)
        .chat(
            &[ChatMessage::system("rules"), ChatMessage::user("hi")],
            &CompletionOptions::default(),
        )
        .await
        .expect("chat succeeds");
    assert_eq!(
        bodies(&server).await[0]["system"],
        json!([{"type": "text", "text": "rules", "cache_control": {"type": "ephemeral"}}])
    );
}

#[tokio::test]
async fn json_object_hint_is_ignored() {
    let server = server_replying(text_reply(&["{}"])).await;
    let options = CompletionOptions {
        json_object: true,
        ..CompletionOptions::default()
    };
    chat(&server)
        .chat(&[ChatMessage::user("hi")], &options)
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[0];
    assert!(body.get("response_format").is_none(), "{body}");
}

#[tokio::test]
async fn completion_concatenates_text_blocks() {
    let server = server_replying(json!({
        "model": "claude-sonnet-4-20250514",
        "content": [
            {"type": "text", "text": "first "},
            {"type": "tool_use", "id": "t1", "name": "x", "input": {}},
            {"type": "text", "text": "second"}
        ],
        "stop_reason": "max_tokens"
    }))
    .await;
    let completion = chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "first second");
    assert_eq!(completion.model, "claude-sonnet-4-20250514");
    assert_eq!(completion.finish_reason.as_deref(), Some("max_tokens"));
    assert!(completion.raw.is_none());

    // No text block at all is an empty completion, as upstream.
    let server = server_replying(json!({
        "content": [{"type": "tool_use", "id": "t1", "name": "x", "input": {}}]
    }))
    .await;
    let completion = chat(&server)
        .with_return_raw(true)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "");
    assert_eq!(completion.model, "claude-sonnet-4-20250514");
    assert!(completion.raw.is_some());

    let server = server_replying(json!("not a message")).await;
    let error = chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("invalid reply");
    assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
}

#[tokio::test]
async fn usage_reads_cache_read_tokens() {
    let server = server_replying(text_reply(&["ok"])).await;
    let usage = chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds")
        .usage
        .expect("usage");
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
            usage.cached_tokens
        ),
        (12, 5, 17, 3)
    );
}

#[tokio::test]
async fn temperature_warning_is_logged_once() {
    let captured = capture_logs();
    let server = server_replying(text_reply(&["ok"])).await;
    let adapter = chat(&server);
    for temperature in [0.7, 0.7, 0.0] {
        let options = CompletionOptions {
            temperature,
            ..CompletionOptions::default()
        };
        adapter
            .chat(&[ChatMessage::user("private-user-text")], &options)
            .await
            .expect("chat succeeds");
    }
    let logs = captured.text();
    assert_eq!(logs.matches("WARN").count(), 1, "{logs}");
    assert!(logs.contains("0.7"), "{logs}");
    assert!(!logs.contains("private-user-text"), "{logs}");
    for body in bodies(&server).await {
        assert!(body.get("temperature").is_none(), "{body}");
    }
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
    chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("HTTP failure")
}

#[tokio::test]
async fn errors_map_like_the_anthropic_sdk() {
    for (status, expected) in [
        (401, ProviderErrorKind::Auth),
        (429, ProviderErrorKind::RateLimit { retry_after: None }),
        (400, ProviderErrorKind::InvalidRequest),
        (403, ProviderErrorKind::InvalidRequest),
        (404, ProviderErrorKind::InvalidRequest),
        (500, ProviderErrorKind::Service),
        (529, ProviderErrorKind::Service),
    ] {
        let error = status_error(status).await;
        assert_eq!(error.provider_kind(), Some(&expected), "HTTP {status}");
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    let refused = AnthropicChat::with_base_url(format!("http://{address}"), "key", "m")
        .expect("client")
        .with_retry_policy(RetryPolicy::none())
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("connection refused");
    assert_eq!(refused.provider_kind(), Some(&ProviderErrorKind::Service));
}

#[tokio::test]
async fn errors_never_echo_the_body() {
    for status in [400, 401, 403, 500, 529] {
        let error = status_error(status).await;
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("sk-test-SECRET"), "{shown}");
        assert!(!shown.contains("echo"), "{shown}");
        assert!(shown.contains(&status.to_string()), "{shown}");
    }
    let adapter = AnthropicChat::new("sk-test-SECRET", "claude-test-model").expect("client");
    let debug = format!("{adapter:?}");
    assert!(!debug.contains("sk-test-SECRET"), "{debug}");
    assert!(debug.contains("https://api.anthropic.com"), "{debug}");
    assert!(debug.contains("claude-test-model"), "{debug}");
}

#[test]
fn empty_keys_are_rejected_and_urls_trimmed() {
    assert!(matches!(
        AnthropicChat::new("", "m"),
        Err(MemoryError::InvalidInput(_))
    ));
    assert!(matches!(
        AnthropicChat::with_base_url("https://example.invalid", "   ", "m"),
        Err(MemoryError::InvalidInput(message)) if message == "Anthropic API key must not be empty"
    ));
    let adapter =
        AnthropicChat::with_base_url("https://example.invalid/", "key", "anthropic/claude-x")
            .expect("client");
    assert_eq!(adapter.base_url_as_str(), "https://example.invalid");
    assert_eq!(adapter.model_as_str(), "claude-x");
    assert_eq!(adapter.model(), "anthropic/claude-x");
}

#[tokio::test]
async fn anthropic_does_not_record_usage() {
    let server = server_replying(text_reply(&["ok"])).await;
    let ledger = Arc::new(UsageLedger::new());
    let options = ProviderOptions {
        api_key: Some(Secret::new("sk-test-SECRET")),
        api_base: Some(server.uri()),
        usage: Some(Arc::clone(&ledger)),
        max_retries: Some(0),
        ..ProviderOptions::default()
    };
    let Resolved::Llm(provider) = from_provider(
        "anthropic/claude-sonnet-4-20250514",
        ProviderKind::Llm,
        false,
        options,
    )
    .await
    .expect("factory builds the adapter") else {
        panic!("an LLM provider");
    };
    assert_eq!(provider.model(), "anthropic/claude-sonnet-4-20250514");
    provider
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert!(ledger.snapshot().is_empty());
}

// 2.6 Structured output.

#[derive(Debug, PartialEq, Deserialize)]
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

fn tool_reply(input: &Value) -> Value {
    json!({
        "model": "claude-sonnet-4-20250514",
        "content": [
            {"type": "text", "text": "Submitting."},
            {"type": "tool_use", "id": "toolu_1", "name": "submit_extraction", "input": input}
        ],
        "stop_reason": "tool_use"
    })
}

async fn extract_person(adapter: &AnthropicChat) -> MemoryResult<Person> {
    complete_structured::<Person>(
        adapter.as_structured().expect("Anthropic is structured"),
        &[ChatMessage::system("rules"), ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
}

async fn first_then_text(first: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(first))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(text_reply(&["{\"name\": \"Ada\", \"age\": 36}"])),
        )
        .mount(&server)
        .await;
    server
}

fn assert_schema_aligned(body: &Value) {
    assert!(body.get("tools").is_none(), "{body}");
    let system = body["system"].as_str().expect("system text");
    assert!(
        system.starts_with("You are a structured data extraction system."),
        "{system}"
    );
    // The caller's system prompt is demoted to a user turn (upstream hazard).
    assert_eq!(
        body["messages"][0],
        json!({"role": "user", "content": "rules"})
    );
}

#[tokio::test]
async fn structured_forces_submit_extraction() {
    let server = server_replying(tool_reply(&json!({"name": "Ada", "age": 36}))).await;
    let person = extract_person(&chat(&server).with_default_max_tokens(1000))
        .await
        .expect("valid tool input");
    assert_eq!(
        person,
        Person {
            name: "Ada".to_owned(),
            age: 36
        }
    );
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 1, "no second request");
    let body = &sent[0];
    assert_eq!(
        body["tools"],
        json!([{
            "name": "submit_extraction",
            "description": "Submit a structured extraction matching the Person schema.",
            "input_schema": person_schema().schema
        }])
    );
    assert_eq!(
        body["tool_choice"],
        json!({"type": "tool", "name": "submit_extraction"})
    );
    assert_eq!(body["max_tokens"], 1000);
    assert_eq!(body["system"], "rules");
    assert!(body.get("temperature").is_none(), "{body}");
}

#[tokio::test]
async fn invalid_tool_input_falls_back() {
    let server = first_then_text(tool_reply(&json!({"name": "Ada"}))).await;
    let person = extract_person(&chat(&server))
        .await
        .expect("fallback succeeds");
    assert_eq!(person.age, 36);
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    assert_schema_aligned(&sent[1]);
}

#[tokio::test]
async fn missing_tool_use_falls_back() {
    let server = first_then_text(text_reply(&["I would rather not."])).await;
    extract_person(&chat(&server))
        .await
        .expect("fallback succeeds");
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    assert_schema_aligned(&sent[1]);

    // Errors of the tool request propagate without a fallback.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let error = extract_person(&chat(&server))
        .await
        .expect_err("auth failure");
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Auth));
    assert_eq!(bodies(&server).await.len(), 1);
}

#[tokio::test]
async fn validation_text_is_not_logged() {
    let captured = capture_logs();
    let server = first_then_text(tool_reply(&json!({"name": "private-user-data"}))).await;
    extract_person(&chat(&server))
        .await
        .expect("fallback succeeds");
    let logs = captured.text();
    assert!(logs.contains("Person"), "{logs}");
    assert!(!logs.contains("private-user-data"), "{logs}");
    assert!(!logs.contains("missing field"), "{logs}");
}

#[tokio::test]
async fn redirects_are_not_followed_so_the_key_stays_put() {
    let elsewhere = server_replying(text_reply(&["redirected"])).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(307).insert_header(
            "location",
            format!("{}/v1/messages", elsewhere.uri()).as_str(),
        ))
        .mount(&server)
        .await;
    let error = chat(&server)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("redirected"), "{error}");
    let forwarded = elsewhere.received_requests().await.unwrap();
    assert!(
        forwarded.is_empty(),
        "the x-api-key left for another origin"
    );
}
