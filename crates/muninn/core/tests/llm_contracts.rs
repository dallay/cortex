//! Contracts of the LLM provider layer (agent-memory 0.9.0 `llm/protocol.py`,
//! `llm/types.py`, `llm/errors.py` and `llm/usage.py`).

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use muninn_core::error::{parse_retry_after, DimensionMismatch, ProviderError, ProviderErrorKind};
use muninn_core::llm::{
    complete_structured, ChatMessage, ChatRole, Completion, CompletionOptions, LlmProvider,
    ResponseSchema, StructuredExtractor, StructuredOptions, StructuredRequest, Usage,
};
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

/// A provider that implements only `chat` and counts its calls.
#[derive(Default)]
struct ChatOnly {
    calls: AtomicUsize,
}

#[async_trait]
impl LlmProvider for ChatOnly {
    async fn chat(
        &self,
        _messages: &[ChatMessage],
        _options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Completion::new("{\"ok\":true}", "fake-model"))
    }
}

#[test]
fn optional_message_fields_stay_off_the_wire() {
    let value = serde_json::to_value(ChatMessage::user("hi")).expect("message serializes");
    assert_eq!(value, json!({"role": "user", "content": "hi"}));
}

#[test]
fn tool_messages_keep_their_identifiers() {
    let message = ChatMessage::tool("result", "call_1").with_name("lookup");
    assert_eq!(message.role, ChatRole::Tool);
    assert_eq!(message.role, "tool");
    let value = serde_json::to_value(&message).expect("message serializes");
    assert_eq!(
        value,
        json!({"role": "tool", "content": "result", "tool_call_id": "call_1", "name": "lookup"})
    );
    let back: ChatMessage = serde_json::from_value(value).expect("message deserializes");
    assert_eq!(back, message);
    assert!(
        serde_json::from_value::<ChatMessage>(json!({"role": "robot", "content": "x"})).is_err()
    );
    assert_eq!(ChatMessage::assistant("ok").role, "assistant");
}

#[test]
fn usage_defaults_to_zero() {
    let usage = Usage::default();
    assert_eq!(usage.prompt_tokens, 0);
    assert_eq!(usage.completion_tokens, 0);
    assert_eq!(usage.total_tokens, 0);
    assert_eq!(usage.cached_tokens, 0);
    assert_eq!(usage.cost_usd, None);
    let options = CompletionOptions::default();
    assert!((options.temperature - 0.0).abs() < f64::EPSILON);
    assert!(!options.json_object);
    assert_eq!(options.max_tokens, None);
    assert!(options.stop.is_empty());
    assert_eq!(options.timeout, None);
}

#[test]
fn raw_response_is_opt_in() {
    let completion = Completion::new("text", "gpt-4o-mini");
    assert_eq!(completion.content, "text");
    assert_eq!(completion.model, "gpt-4o-mini");
    assert_eq!(completion.usage, None);
    assert_eq!(completion.finish_reason, None);
    assert_eq!(completion.raw, None);
}

#[tokio::test]
async fn complete_delegates_to_chat() {
    let provider = ChatOnly::default();
    let text = provider
        .complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("complete succeeds");
    assert_eq!(text, "{\"ok\":true}");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn plain_providers_are_not_structured() {
    let provider = ChatOnly::default();
    assert!(provider.as_structured().is_none());
    let shared: &dyn LlmProvider = &provider;
    assert!(shared.as_structured().is_none());
}

#[test]
fn model_defaults_to_unknown_for_llm() {
    assert_eq!(ChatOnly::default().model(), "unknown");
}

/// A structured extractor that always answers the same value and checks it
/// with the caller's validator, as an adapter would.
struct FixedStructured(serde_json::Value);

#[async_trait]
impl StructuredExtractor for FixedStructured {
    async fn complete_structured_value(
        &self,
        _messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<serde_json::Value> {
        assert_eq!(request.schema.name, "Person");
        assert_eq!(request.max_retries, 2);
        (request.validate)(&self.0).map_err(muninn_core::MemoryError::provider)?;
        Ok(self.0.clone())
    }
}

#[derive(Debug, PartialEq, Deserialize)]
struct Person {
    name: String,
    age: u32,
}

#[tokio::test]
async fn typed_structured_result() {
    let extractor = FixedStructured(json!({"name": "Ada", "age": 36}));
    let schema = ResponseSchema::new(
        "Person",
        json!({"type": "object", "required": ["name", "age"]}),
    );
    let person: Person = complete_structured(
        &extractor,
        &[ChatMessage::user("who?")],
        &schema,
        StructuredOptions::default(),
    )
    .await
    .expect("structured result");
    assert_eq!(
        person,
        Person {
            name: "Ada".to_owned(),
            age: 36
        }
    );

    let wrong = FixedStructured(json!({"name": "Ada"}));
    let error = complete_structured::<Person>(
        &wrong,
        &[ChatMessage::user("who?")],
        &schema,
        StructuredOptions::default(),
    )
    .await
    .expect_err("validation rejects a missing field");
    assert!(error.to_string().contains("age"), "{error}");
}

#[test]
fn provider_kinds_share_the_provider_category() {
    let kinds = [
        (ProviderErrorKind::Auth, "auth"),
        (
            ProviderErrorKind::RateLimit { retry_after: None },
            "rate_limit",
        ),
        (ProviderErrorKind::Timeout, "timeout"),
        (ProviderErrorKind::InvalidRequest, "invalid_request"),
        (ProviderErrorKind::Service, "service"),
        (
            ProviderErrorKind::StructuredExtraction,
            "structured_extraction",
        ),
    ];
    for (kind, name) in kinds {
        assert_eq!(kind.name(), name);
        let error = MemoryError::provider_failure(kind.clone(), "openai returned HTTP 401");
        assert_eq!(error.category(), "provider error");
        assert_eq!(error.provider_kind(), Some(&kind));
        assert_eq!(
            error.to_string(),
            format!("provider error: {name}: openai returned HTTP 401")
        );
    }
    // The unclassified variant keeps its category and message.
    assert_eq!(MemoryError::provider("x").category(), "provider error");
    assert_eq!(MemoryError::provider("x").provider_kind(), None);
}

#[test]
fn retry_after_parses_numeric_seconds_only() {
    assert_eq!(parse_retry_after("2.5"), Some(Duration::from_millis(2500)));
    assert_eq!(parse_retry_after(" 30 "), Some(Duration::from_secs(30)));
    assert_eq!(parse_retry_after("0"), Some(Duration::ZERO));
    for invalid in [
        "Wed, 21 Oct 2026 07:28:00 GMT",
        "-1",
        "NaN",
        "inf",
        "",
        "1e400",
    ] {
        assert_eq!(parse_retry_after(invalid), None, "{invalid}");
    }
    let error = MemoryError::provider_failure(
        ProviderErrorKind::RateLimit {
            retry_after: parse_retry_after("2.5"),
        },
        "openai returned HTTP 429",
    );
    assert_eq!(error.category(), "provider error");
    assert_eq!(
        error.provider_kind(),
        Some(&ProviderErrorKind::RateLimit {
            retry_after: Some(Duration::from_millis(2500))
        })
    );
}

#[test]
fn structured_error_keeps_attempts_off_display() {
    let attempts = vec![
        "not json private-user-data".to_owned(),
        "{private-user-data".to_owned(),
        "still private-user-data".to_owned(),
    ];
    let error = ProviderError::structured(
        "Failed to produce valid Person after 3 attempts. Last error: invalid JSON",
        attempts.clone(),
        vec!["$: missing field `age`".to_owned()],
    );
    assert_eq!(error.kind(), &ProviderErrorKind::StructuredExtraction);
    assert_eq!(error.attempts(), attempts.as_slice());
    assert_eq!(error.attempt_count(), 3);
    assert_eq!(error.validation_errors(), ["$: missing field `age`"]);
    let memory = MemoryError::from(error);
    let shown = format!("{memory}");
    assert!(!shown.contains("private-user-data"), "{shown}");
    assert!(shown.contains("after 3 attempts"), "{shown}");
    let debug = format!("{memory:?}");
    assert!(!debug.contains("private-user-data"), "{debug}");
    match memory {
        MemoryError::ProviderFailure(failure) => assert_eq!(failure.attempts().len(), 3),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn dimension_mismatch_carries_its_fields() {
    let error = MemoryError::dimension_mismatch(1536, 384, "message_embedding_idx");
    assert_eq!(error.category(), "embedding dimension mismatch");
    match &error {
        MemoryError::EmbeddingDimensionMismatch(mismatch) => {
            assert_eq!(
                **mismatch,
                DimensionMismatch {
                    expected: 1536,
                    actual: 384,
                    index_name: "message_embedding_idx".to_owned(),
                }
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    let shown = error.to_string();
    assert!(
        shown.starts_with("embedding dimension mismatch: "),
        "{shown}"
    );
    assert!(shown.contains("1536") && shown.contains("384"), "{shown}");
    assert!(shown.contains("message_embedding_idx"), "{shown}");
}
