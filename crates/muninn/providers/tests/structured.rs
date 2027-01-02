//! Schema-aligned extraction and the tolerant JSON parser
//! (agent-memory 0.9.0 `llm/structured.py`).

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

use async_trait::async_trait;
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    ChatMessage, ChatRole, Completion, CompletionOptions, LlmProvider, ResponseSchema,
    StructuredRequest,
};
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::structured::{
    invalid_json_retry_prompt, schema_aligned_extract, system_prompt, tolerant_json_parse,
    validation_retry_prompt,
};
use serde_json::{json, Value};

fn parsed(text: &str) -> serde_json::Value {
    tolerant_json_parse(text).unwrap_or_else(|error| panic!("{text:?} should parse: {error}"))
}

fn failure(text: &str) -> String {
    tolerant_json_parse(text)
        .expect_err("the parser should reject the text")
        .to_string()
}

#[test]
fn parser_accepts_plain_json() {
    assert_eq!(parsed("  {\"a\": 1}\n"), json!({"a": 1}));
}

#[test]
fn parser_takes_the_first_fence_after_a_reasoning_prefix() {
    assert_eq!(
        parsed("Thinking... ```json {\"a\": 1} ``` and ```json {\"b\": 2}```"),
        json!({"a": 1})
    );
    assert_eq!(parsed("```JSON\n{\"a\": 1}\n```"), json!({"a": 1}));
    assert_eq!(parsed("```\n{\"a\": 1}\n```"), json!({"a": 1}));
}

#[test]
fn parser_keeps_other_fence_tags_in_the_capture() {
    // `python` stays in the captured text, so the brace span recovers it.
    assert_eq!(parsed("```python\n{\"a\": 1}\n```"), json!({"a": 1}));
    // An unclosed fence is not a fence.
    assert_eq!(parsed("```json {\"a\": 1}"), json!({"a": 1}));
}

#[test]
fn parser_repairs_smart_quotes_and_trailing_commas() {
    assert_eq!(parsed("Result: {“a”: [1, 2,], }"), json!({"a": [1, 2]}));
    // Step 5 runs only on the brace span, after a plain parse failed.
    assert_eq!(parsed("see {“a”: “it’s”,}"), json!({"a": "it's"}));
}

#[test]
fn trailing_comma_rule_ignores_string_literals() {
    // Upstream's regex is not string-aware (kept hazard).
    assert_eq!(
        parsed("note: {\"a\": \"x, }\", \"b\": 1,}"),
        json!({"a": "x }", "b": 1})
    );
}

#[test]
fn parser_array_quirk_and_scalar_arrays() {
    assert_eq!(parsed("[{\"a\": 1}]"), json!({"a": 1}));
    assert_eq!(failure("[1, 2, 3]"), "no JSON object found in response");
    assert_eq!(failure("no json here"), "no JSON object found in response");
    assert_eq!(failure("} before {"), "no JSON object found in response");
}

#[test]
fn parser_rejects_truncated_json() {
    // Without a closing brace there is no span (upstream's message too).
    assert_eq!(failure("{\"a\": 1"), "no JSON object found in response");
    // With one, the span itself fails to parse.
    let message = failure("{\"a\": {\"b\": 1}");
    assert!(!message.is_empty());
    assert_ne!(message, "no JSON object found in response");
}

#[test]
fn parser_rejects_non_finite_numbers() {
    assert!(tolerant_json_parse("{\"a\": NaN}").is_err());
    assert!(tolerant_json_parse("{\"a\": Infinity}").is_err());
    assert!(tolerant_json_parse("{\"a\": -Infinity}").is_err());
}

/// Answers scripted replies in order and records every conversation.
struct Scripted {
    replies: Mutex<VecDeque<MemoryResult<String>>>,
    calls: Mutex<Vec<(Vec<ChatMessage>, CompletionOptions)>>,
}

impl Scripted {
    fn new(replies: Vec<MemoryResult<String>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn texts(replies: &[&str]) -> Self {
        Self::new(
            replies
                .iter()
                .map(|reply| Ok((*reply).to_owned()))
                .collect(),
        )
    }

    fn calls(&self) -> Vec<(Vec<ChatMessage>, CompletionOptions)> {
        self.calls.lock().expect("calls lock").clone()
    }
}

#[async_trait]
impl LlmProvider for Scripted {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        self.calls
            .lock()
            .expect("calls lock")
            .push((messages.to_vec(), options.clone()));
        let reply = self
            .replies
            .lock()
            .expect("replies lock")
            .pop_front()
            .expect("a scripted reply");
        reply.map(|content| Completion::new(content, "scripted"))
    }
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

fn validate_person(value: &Value) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Person {
        name: String,
        age: u32,
    }
    serde_json::from_value::<Person>(value.clone())
        .map(drop)
        .map_err(|error| error.to_string())
}

async fn extract(provider: &Scripted, max_retries: u32) -> MemoryResult<Value> {
    let schema = person_schema();
    let request = StructuredRequest {
        schema: &schema,
        validate: &validate_person,
        temperature: 0.0,
        max_retries,
        timeout: Some(std::time::Duration::from_secs(5)),
    };
    schema_aligned_extract(provider, &[ChatMessage::user("Ada is 36.")], &request).await
}

const VALID: &str = "{\"name\": \"Ada\", \"age\": 36}";

#[tokio::test]
async fn success_on_the_first_reply() {
    let provider = Scripted::texts(&[VALID]);
    let value = extract(&provider, 2)
        .await
        .expect("valid on the first reply");
    assert_eq!(value, json!({"name": "Ada", "age": 36}));
    let calls = provider.calls();
    assert_eq!(calls.len(), 1);
    let (messages, options) = &calls[0];
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, ChatRole::System);
    let pretty = serde_json::to_string_pretty(&person_schema().schema).expect("pretty");
    assert_eq!(messages[0].content, system_prompt(&pretty));
    assert!(messages[0].content.starts_with(
        "You are a structured data extraction system.\n\nReturn ONLY a JSON object that \
         validates against this schema:\n\n{\n  \""
    ));
    assert!(messages[0].content.ends_with(
        "Rules:\n- Output JSON only. No prose, no markdown fences, no preamble.\n- All required \
         fields must be present.\n- Use null for unknown optional fields.\n- Do not include any \
         explanation outside the JSON object.\n"
    ));
    assert_eq!(messages[1], ChatMessage::user("Ada is 36."));
    assert_eq!(options.max_tokens, None);
    assert!(options.stop.is_empty());
    assert_eq!(options.timeout, Some(std::time::Duration::from_secs(5)));
}

#[tokio::test]
async fn validation_failure_is_retried_with_feedback() {
    let provider = Scripted::texts(&["{\"name\": \"Ada\"}", VALID]);
    let value = extract(&provider, 2)
        .await
        .expect("valid on the second reply");
    assert_eq!(value["age"], 36);
    let calls = provider.calls();
    assert_eq!(calls.len(), 2);
    let second = &calls[1].0;
    assert_eq!(second.len(), 4, "the conversation grows");
    assert_eq!(second[2], ChatMessage::assistant("{\"name\": \"Ada\"}"));
    assert_eq!(second[3].role, ChatRole::User);
    assert!(second[3].content.contains("failed schema validation"));
    assert!(second[3].content.contains("age"));
    assert!(second[3].content.contains("Person"));
    assert_eq!(
        validation_retry_prompt(&["missing field `age`".to_owned()], "Person"),
        "Your previous response failed schema validation:\n- $: missing field `age`\n\nReturn a \
         corrected JSON object that validates against the Person schema. Output JSON only \u{2014} \
         no prose, no markdown."
    );
    assert!(validation_retry_prompt(&[], "Person").contains("\n(no details available)\n"));
}

#[tokio::test]
async fn invalid_json_retry_prompt_is_verbatim() {
    let provider = Scripted::texts(&["not json at all", VALID]);
    extract(&provider, 2)
        .await
        .expect("valid on the second reply");
    let calls = provider.calls();
    let prompt = &calls[1].0[3].content;
    assert_eq!(
        *prompt,
        invalid_json_retry_prompt("no JSON object found in response", "Person")
    );
    assert_eq!(
        invalid_json_retry_prompt("no JSON object found in response", "Person"),
        "Your previous response was not valid JSON: no JSON object found in response\n\nReturn a \
         valid JSON object that matches the Person schema. Output JSON only \u{2014} no prose, no \
         markdown."
    );
}

fn structured_failure(error: MemoryError) -> Box<muninn_core::error::ProviderError> {
    match error {
        MemoryError::ProviderFailure(failure) => failure,
        other => panic!("expected a structured failure, got {other:?}"),
    }
}

#[tokio::test]
async fn exhausted_retries_record_every_attempt() {
    let provider = Scripted::texts(&[
        "private-user-data one",
        "{\"name\": \"private-user-data\"}",
        "private-user-data three",
    ]);
    let error = extract(&provider, 2).await.expect_err("never valid");
    let shown = error.to_string();
    assert!(!shown.contains("private-user-data"), "{shown}");
    assert!(
        shown.contains("Failed to produce valid Person after 3 attempts."),
        "{shown}"
    );
    assert_eq!(error.category(), "provider error");
    let failure = structured_failure(error);
    assert_eq!(failure.kind(), &ProviderErrorKind::StructuredExtraction);
    assert_eq!(failure.attempt_count(), 3);
    assert_eq!(failure.attempts()[1], "{\"name\": \"private-user-data\"}");
    assert_eq!(
        failure.validation_errors().len(),
        1,
        "parse failures add none"
    );
    assert_eq!(provider.calls().len(), 3);
}

#[tokio::test]
async fn zero_retries_call_once() {
    let provider = Scripted::texts(&["nope"]);
    let failure = structured_failure(extract(&provider, 0).await.expect_err("invalid"));
    assert_eq!(failure.attempt_count(), 1);
    assert_eq!(provider.calls().len(), 1);
}

#[tokio::test]
async fn provider_errors_are_not_retried() {
    let provider = Scripted::new(vec![
        Err(MemoryError::provider_failure(
            ProviderErrorKind::RateLimit { retry_after: None },
            "openai returned HTTP 429",
        )),
        Ok(VALID.to_owned()),
    ]);
    let error = extract(&provider, 2).await.expect_err("rate limited");
    assert_eq!(
        error.provider_kind(),
        Some(&ProviderErrorKind::RateLimit { retry_after: None })
    );
    assert_eq!(provider.calls().len(), 1);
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

#[tokio::test]
async fn retry_log_carries_no_model_output() {
    let captured = capture_logs();
    let provider = Scripted::texts(&[
        "private-user-data",
        "{\"name\": \"private-user-data\"}",
        VALID,
    ]);
    extract(&provider, 2)
        .await
        .expect("valid on the third reply");
    let logs = captured.text();
    assert!(logs.contains("INFO"), "{logs}");
    assert!(logs.contains("Person"), "{logs}");
    assert_eq!(logs.matches("SAP retry").count(), 2, "{logs}");
    assert!(!logs.contains("private-user-data"), "{logs}");
    assert!(!logs.contains("Ada"), "{logs}");
}
