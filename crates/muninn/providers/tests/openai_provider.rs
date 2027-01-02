//! OpenAI chat adapter (agent-memory 0.9.0 `llm/adapters/openai.py`,
//! `OpenAIProvider`).

use std::sync::Arc;
use std::time::Duration;

use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    complete_structured, ChatMessage, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredOptions,
};
use muninn_core::usage::{UsageLedger, UsageTotals};
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::llm::{is_reasoning_model, OpenAiChat};
use muninn_providers::provider_http::RetryPolicy;
use serde::Deserialize;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn reply(content: &str) -> Value {
    json!({
        "model": "gpt-4o-mini-2024-07-18",
        "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
    })
}

async fn server_replying(body: Value) -> MockServer {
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

fn chat(server: &MockServer, model: &str) -> OpenAiChat {
    OpenAiChat::new(server.uri(), Some("sk-test-SECRET".to_owned()), model)
        .expect("client")
        .with_retry_policy(RetryPolicy::none())
}

fn with_max_tokens(max_tokens: u32) -> CompletionOptions {
    CompletionOptions {
        max_tokens: Some(max_tokens),
        ..CompletionOptions::default()
    }
}

#[test]
fn reasoning_prefixes_match_upstream() {
    for model in [
        "gpt-5",
        "gpt-5-mini",
        "o1",
        "o1-mini",
        "o3-mini",
        "o4-mini",
        "openai/gpt-5-nano",
    ] {
        assert!(is_reasoning_model(model), "{model}");
    }
    for model in [
        "gpt-4o",
        "gpt-4o-mini",
        "gpt-4.1",
        "text-o1",
        "openai/gpt-4o",
    ] {
        assert!(!is_reasoning_model(model), "{model}");
    }
}

#[tokio::test]
async fn reasoning_model_request_shape() {
    let server = server_replying(reply("ok")).await;
    let adapter = chat(&server, "gpt-5-mini");
    assert_eq!(adapter.model(), "openai/gpt-5-mini");
    assert!(adapter.timeout() >= Duration::from_secs(600));
    adapter
        .chat(&[ChatMessage::user("hi")], &with_max_tokens(260))
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[0];
    assert_eq!(body["model"], "gpt-5-mini");
    assert!(body.get("temperature").is_none(), "{body}");
    assert!(body.get("max_tokens").is_none(), "{body}");
    assert_eq!(body["max_completion_tokens"], 8452);

    // Without max_tokens a reasoning model sends no token limit at all.
    adapter
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[1];
    assert!(body.get("max_completion_tokens").is_none(), "{body}");
    assert!(body.get("temperature").is_none(), "{body}");
}

#[tokio::test]
async fn standard_model_request_shape() {
    let server = server_replying(reply("ok")).await;
    let adapter = chat(&server, "openai/gpt-4o-mini");
    assert_eq!(adapter.model(), "openai/gpt-4o-mini");
    assert_eq!(adapter.timeout(), Duration::from_secs(60));
    adapter
        .chat(
            &[ChatMessage::system("be brief"), ChatMessage::user("hi")],
            &with_max_tokens(260),
        )
        .await
        .expect("chat succeeds");
    let body = &bodies(&server).await[0];
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["temperature"], 0.0);
    assert_eq!(body["max_tokens"], 260);
    assert!(body.get("max_completion_tokens").is_none(), "{body}");
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "hi"}
        ])
    );
}

#[tokio::test]
async fn stop_timeout_and_organization_are_sent() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(reply("late"))
                .set_delay(Duration::from_millis(400)),
        )
        .mount(&server)
        .await;
    let adapter = chat(&server, "gpt-4o-mini")
        .with_organization("org-test")
        .expect("valid header");
    let options = CompletionOptions {
        stop: vec!["END".to_owned()],
        timeout: Some(Duration::from_millis(50)),
        ..CompletionOptions::default()
    };
    let error = adapter
        .chat(&[ChatMessage::user("hi")], &options)
        .await
        .expect_err("the per-call timeout applies unclamped");
    assert_eq!(
        error.provider_kind(),
        Some(&muninn_core::error::ProviderErrorKind::Timeout)
    );
    let requests = server.received_requests().await.expect("recording");
    let request = &requests[0];
    assert_eq!(
        request
            .headers
            .get("openai-organization")
            .and_then(|value| value.to_str().ok()),
        Some("org-test")
    );
    assert_eq!(
        request
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer sk-test-SECRET")
    );
    let body: Value = serde_json::from_slice(&request.body).expect("JSON body");
    assert_eq!(body["stop"], json!(["END"]));
}

#[tokio::test]
async fn json_object_hint_sets_response_format() {
    let server = server_replying(reply("{}")).await;
    let options = CompletionOptions {
        json_object: true,
        ..CompletionOptions::default()
    };
    chat(&server, "gpt-4o-mini")
        .chat(&[ChatMessage::user("hi")], &options)
        .await
        .expect("chat succeeds");
    assert_eq!(
        bodies(&server).await[0]["response_format"],
        json!({"type": "json_object"})
    );
}

#[tokio::test]
async fn optional_fields_are_omitted() {
    let server = server_replying(reply("ok")).await;
    let adapter = OpenAiChat::new(server.uri(), None, "gpt-4o-mini").expect("client");
    adapter
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    let requests = server.received_requests().await.expect("recording");
    let request = &requests[0];
    assert!(request.headers.get("authorization").is_none());
    assert!(request.headers.get("openai-organization").is_none());
    let body: Value = serde_json::from_slice(&request.body).expect("JSON body");
    for field in [
        "max_tokens",
        "max_completion_tokens",
        "stop",
        "response_format",
    ] {
        assert!(body.get(field).is_none(), "{field}: {body}");
    }
    assert_eq!(
        body["messages"][0],
        json!({"role": "user", "content": "hi"})
    );
}

// 2.2 Responses and errors.

#[tokio::test]
async fn completion_carries_model_usage_and_finish_reason() {
    let server = server_replying(json!({
        "model": "gpt-4o-mini-2024-07-18",
        "choices": [{"message": {"content": "hello"}, "finish_reason": "length"}],
        "usage": {
            "prompt_tokens": 11,
            "completion_tokens": 7,
            "total_tokens": 18,
            "prompt_tokens_details": {"cached_tokens": 4}
        }
    }))
    .await;
    let adapter = chat(&server, "gpt-4o-mini");
    let completion = adapter
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "hello");
    assert_eq!(completion.model, "gpt-4o-mini-2024-07-18");
    assert_eq!(completion.finish_reason.as_deref(), Some("length"));
    let usage = completion.usage.expect("usage");
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
            usage.cached_tokens
        ),
        (11, 7, 18, 4)
    );
    assert!(usage.cost_usd.is_none());
    assert!(completion.raw.is_none(), "raw is opt-in");

    let raw = adapter
        .with_return_raw(true)
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds")
        .raw
        .expect("raw requested");
    assert_eq!(raw["choices"][0]["finish_reason"], "length");
}

#[tokio::test]
async fn null_content_is_empty() {
    let server = server_replying(json!({
        "model": "gpt-4o-mini",
        "choices": [{"message": {"content": null}, "finish_reason": "content_filter"}]
    }))
    .await;
    let completion = chat(&server, "gpt-4o-mini")
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(completion.content, "");
    assert!(completion.usage.is_none());

    // A reply without choices or with a broken body stays unclassified.
    for body in [json!({"choices": []}), json!("not an object")] {
        let server = server_replying(body).await;
        let error = chat(&server, "gpt-4o-mini")
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .expect_err("invalid reply");
        assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
        assert_eq!(
            error.to_string(),
            "provider error: openai returned an invalid response"
        );
    }
}

async fn status_error(status: u16, retry_after: Option<&str>) -> MemoryError {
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
    chat(&server, "gpt-4o-mini")
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("HTTP failure")
}

#[tokio::test]
async fn errors_map_like_the_openai_sdk() {
    let cases: [(u16, Option<&str>, ProviderErrorKind); 10] = [
        (401, None, ProviderErrorKind::Auth),
        (
            429,
            Some("2.5"),
            ProviderErrorKind::RateLimit {
                retry_after: Some(Duration::from_millis(2500)),
            },
        ),
        (
            429,
            Some("Wed, 21 Oct 2026 07:28:00 GMT"),
            ProviderErrorKind::RateLimit { retry_after: None },
        ),
        (
            429,
            None,
            ProviderErrorKind::RateLimit { retry_after: None },
        ),
        (400, None, ProviderErrorKind::InvalidRequest),
        (403, None, ProviderErrorKind::InvalidRequest),
        (404, None, ProviderErrorKind::InvalidRequest),
        (422, None, ProviderErrorKind::InvalidRequest),
        (500, None, ProviderErrorKind::Service),
        (503, None, ProviderErrorKind::Service),
    ];
    for (status, retry_after, expected) in cases {
        let error = status_error(status, retry_after).await;
        assert_eq!(error.provider_kind(), Some(&expected), "HTTP {status}");
        assert_eq!(error.category(), "provider error");
        assert!(error.to_string().contains(&status.to_string()), "{error}");
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let timeout = chat(&server, "gpt-4o-mini")
        .with_timeout(Duration::from_millis(50))
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("times out");
    assert_eq!(timeout.provider_kind(), Some(&ProviderErrorKind::Timeout));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;

        let (mut stream, _) = listener.accept().await.expect("accept TLS handshake");
        stream
            .write_all(b"not a TLS stream")
            .await
            .expect("reject TLS");
    });
    let connect_failure = OpenAiChat::new(format!("https://{address}"), None, "gpt-4o-mini")
        .expect("client")
        .with_timeout(Duration::from_secs(2))
        .with_retry_policy(RetryPolicy::none())
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("connection failure");
    server.await.expect("server");
    assert_eq!(
        connect_failure.provider_kind(),
        Some(&ProviderErrorKind::Service)
    );
    assert!(!connect_failure.to_string().contains(&address.to_string()));

    // A URL that cannot be built is neither a timeout nor a service failure.
    let invalid = OpenAiChat::new("not a url", None, "gpt-4o-mini")
        .expect("the URL is not parsed at construction")
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("invalid URL");
    assert!(matches!(invalid, MemoryError::Provider(_)), "{invalid:?}");
}

#[tokio::test]
async fn errors_never_echo_the_body() {
    for status in [400, 401, 403, 429, 500] {
        let error = status_error(status, None).await;
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("sk-test-SECRET"), "{shown}");
        assert!(!shown.contains("echo"), "{shown}");
        assert!(shown.contains(&status.to_string()), "{shown}");
    }
}

#[test]
fn debug_redacts_the_key() {
    let adapter = OpenAiChat::new(
        "https://example.invalid/v1/",
        Some("sk-test-SECRET".to_owned()),
        "gpt-4o-mini",
    )
    .expect("client")
    .with_organization("org-test")
    .expect("valid header");
    let debug = format!("{adapter:?}");
    assert!(!debug.contains("sk-test-SECRET"), "{debug}");
    assert!(debug.contains("https://example.invalid/v1"), "{debug}");
    assert!(debug.contains("gpt-4o-mini"), "{debug}");
    assert_eq!(adapter.base_url_as_str(), "https://example.invalid/v1");
    assert_eq!(adapter.model_as_str(), "gpt-4o-mini");
}

// 2.3 Usage.

#[tokio::test]
async fn chat_records_usage_by_reported_model() {
    let server = server_replying(json!({
        "model": "gpt-5-mini-2025-08-07",
        "choices": [{"message": {"content": "ok"}}],
        "usage": {
            "prompt_tokens": 9,
            "completion_tokens": 40,
            "prompt_tokens_details": {"cached_tokens": 2},
            "completion_tokens_details": {"reasoning_tokens": 32}
        }
    }))
    .await;
    let ledger = Arc::new(UsageLedger::new());
    chat(&server, "gpt-5-mini")
        .with_usage(Arc::clone(&ledger))
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    let snapshot = ledger.snapshot();
    assert_eq!(snapshot.len(), 1, "{snapshot:?}");
    assert_eq!(
        snapshot["gpt-5-mini-2025-08-07"],
        UsageTotals::request(9, 2, 40, 32)
    );

    // Without a reported model the configured bare model is the key.
    let server = server_replying(json!({"choices": [{"message": {"content": "ok"}}]})).await;
    chat(&server, "openai/gpt-4o-mini")
        .with_usage(Arc::clone(&ledger))
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    assert_eq!(
        ledger.snapshot()["gpt-4o-mini"],
        UsageTotals::request(0, 0, 0, 0)
    );
}

#[tokio::test]
async fn two_chat_calls_aggregate() {
    let server = server_replying(json!({
        "model": "gpt-5-mini",
        "choices": [{"message": {"content": "ok"}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
    }))
    .await;
    let ledger = Arc::new(UsageLedger::new());
    let adapter = chat(&server, "gpt-5-mini").with_usage(Arc::clone(&ledger));
    for _ in 0..2 {
        adapter
            .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
            .await
            .expect("chat succeeds");
    }
    let snapshot = ledger.snapshot();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(
        snapshot["gpt-5-mini"],
        UsageTotals {
            requests: 2,
            input_tokens: 10,
            cached_tokens: 0,
            output_tokens: 6,
            reasoning_tokens: 0,
        }
    );
}

// 2.4 Strict structured output.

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

async fn extract_person(adapter: &OpenAiChat) -> MemoryResult<Person> {
    let extractor = adapter.as_structured().expect("OpenAI is structured");
    complete_structured::<Person>(
        extractor,
        &[ChatMessage::user("Ada is 36")],
        &person_schema(),
        StructuredOptions::default(),
    )
    .await
}

/// A server that answers the first request with `first` and every later
/// one with a valid `Person`.
async fn strict_then_valid(first: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(first)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(reply("{\"name\": \"Ada\", \"age\": 36}")),
        )
        .mount(&server)
        .await;
    server
}

fn assert_schema_aligned(body: &Value) {
    let system = body["messages"][0]["content"]
        .as_str()
        .expect("system text");
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(
        system.starts_with("You are a structured data extraction system."),
        "{system}"
    );
    assert!(body.get("response_format").is_none(), "{body}");
}

#[tokio::test]
async fn strict_mode_request_shape() {
    let server = server_replying(reply("{\"name\": \"Ada\", \"age\": 36}")).await;
    let person = extract_person(&chat(&server, "gpt-4o-mini"))
        .await
        .expect("strict reply is valid");
    assert_eq!(
        person,
        Person {
            name: "Ada".to_owned(),
            age: 36
        }
    );
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 1);
    let body = &sent[0];
    let format = &body["response_format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["json_schema"]["name"], "Person");
    assert_eq!(format["json_schema"]["strict"], true);
    assert_eq!(
        format["json_schema"]["schema"]["additionalProperties"],
        false
    );
    assert_eq!(
        format["json_schema"]["schema"]["required"],
        json!(["name", "age"])
    );
    assert_eq!(body["temperature"], 0.0);
    assert!(body.get("max_tokens").is_none(), "{body}");
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": "Ada is 36"}])
    );
}

#[tokio::test]
async fn strict_mode_keeps_an_explicit_additional_properties() {
    let server = server_replying(reply("{\"name\": \"Ada\", \"age\": 36}")).await;
    let schema = ResponseSchema::new(
        "Person",
        json!({"type": "object", "additionalProperties": true, "properties": {}}),
    );
    let adapter = chat(&server, "gpt-4o-mini");
    complete_structured::<Person>(
        adapter.as_structured().expect("structured"),
        &[ChatMessage::user("x")],
        &schema,
        StructuredOptions::default(),
    )
    .await
    .expect("valid");
    let body = &bodies(&server).await[0];
    assert_eq!(
        body["response_format"]["json_schema"]["schema"]["additionalProperties"],
        true
    );
}

#[tokio::test]
async fn strict_mode_falls_back_after_400() {
    let server = strict_then_valid(
        ResponseTemplate::new(400).set_body_json(json!({"error": "strict schema rejected"})),
    )
    .await;
    let person = extract_person(&chat(&server, "gpt-4o-mini"))
        .await
        .expect("fallback succeeds");
    assert_eq!(person.age, 36);
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["response_format"]["type"], "json_schema");
    assert_schema_aligned(&sent[1]);
}

#[tokio::test]
async fn strict_mode_falls_back_on_unparseable_reply() {
    // The strict path uses plain JSON, so a fenced reply is a parse failure
    // there while the tolerant fallback parser accepts the next reply.
    let server = strict_then_valid(
        ResponseTemplate::new(200).set_body_json(reply("```json\n{\"name\": \"Ada\"")),
    )
    .await;
    extract_person(&chat(&server, "gpt-4o-mini"))
        .await
        .expect("fallback succeeds");
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    assert_schema_aligned(&sent[1]);

    // A refusal (null content) is an empty reply, hence a parse failure.
    let server = strict_then_valid(ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": null, "refusal": "no"}}]
    })))
    .await;
    extract_person(&chat(&server, "gpt-4o-mini"))
        .await
        .expect("fallback succeeds");
    assert_eq!(bodies(&server).await.len(), 2);
}

#[tokio::test]
async fn strict_mode_falls_back_on_validation_failure() {
    let server =
        strict_then_valid(ResponseTemplate::new(200).set_body_json(reply("{\"name\": \"Ada\"}")))
            .await;
    extract_person(&chat(&server, "gpt-4o-mini"))
        .await
        .expect("fallback succeeds");
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    assert_schema_aligned(&sent[1]);
}

#[tokio::test]
async fn auth_errors_do_not_fall_back() {
    for (status, expected) in [
        (401, ProviderErrorKind::Auth),
        (429, ProviderErrorKind::RateLimit { retry_after: None }),
        (500, ProviderErrorKind::Service),
    ] {
        let server = strict_then_valid(ResponseTemplate::new(status)).await;
        let error = extract_person(&chat(&server, "gpt-4o-mini"))
            .await
            .expect_err("no fallback");
        assert_eq!(error.provider_kind(), Some(&expected), "HTTP {status}");
        assert_eq!(bodies(&server).await.len(), 1, "HTTP {status}");
    }
}

#[tokio::test]
async fn strict_mode_records_usage() {
    let server = server_replying(reply("{\"name\": \"Ada\", \"age\": 36}")).await;
    let ledger = Arc::new(UsageLedger::new());
    extract_person(&chat(&server, "gpt-4o-mini").with_usage(Arc::clone(&ledger)))
        .await
        .expect("valid");
    assert_eq!(
        ledger.snapshot()["gpt-4o-mini-2024-07-18"],
        UsageTotals::request(5, 0, 3, 0)
    );
}

#[tokio::test]
async fn reasoning_structured_omits_temperature() {
    let server = strict_then_valid(ResponseTemplate::new(400)).await;
    extract_person(&chat(&server, "gpt-5-mini"))
        .await
        .expect("fallback succeeds");
    let sent = bodies(&server).await;
    assert_eq!(sent.len(), 2);
    for body in &sent {
        assert!(body.get("temperature").is_none(), "{body}");
        assert!(body.get("max_completion_tokens").is_none(), "{body}");
    }
}

// 2.11 Factory arm.

#[tokio::test]
async fn factory_builds_the_openai_adapters() {
    use muninn_core::secret::Secret;
    use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};

    let server = server_replying(reply("ok")).await;
    let ledger = Arc::new(UsageLedger::new());
    let options = ProviderOptions {
        api_key: Some(Secret::new("sk-test-SECRET")),
        api_base: Some(server.uri()),
        organization: Some("org-test".to_owned()),
        max_retries: Some(0),
        usage: Some(Arc::clone(&ledger)),
        ..ProviderOptions::default()
    };
    let Resolved::Llm(provider) =
        from_provider("gpt-4o-mini", ProviderKind::Llm, false, options.clone())
            .await
            .expect("bare names route to OpenAI")
    else {
        panic!("an LLM provider");
    };
    assert_eq!(provider.model(), "openai/gpt-4o-mini");
    assert!(provider.as_structured().is_some());
    provider
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("chat succeeds");
    let requests = server.received_requests().await.expect("recording");
    assert_eq!(
        requests[0]
            .headers
            .get("openai-organization")
            .and_then(|value| value.to_str().ok()),
        Some("org-test")
    );
    assert_eq!(ledger.snapshot().len(), 1, "the factory passes the ledger");

    let Resolved::Embedding(embedder) = from_provider(
        "text-embedding-3-large",
        ProviderKind::Embedding,
        false,
        options,
    )
    .await
    .expect("text-embedding- names route to OpenAI") else {
        panic!("an embedder");
    };
    assert_eq!(embedder.model(), "openai/text-embedding-3-large");
    assert_eq!(embedder.dimensions(), 3072);
}
