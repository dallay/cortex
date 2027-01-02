//! Schema-aligned extraction (`llm/structured.py`): prompt the model with a
//! JSON Schema, parse the reply tolerantly, validate it and retry with
//! feedback.

use std::fmt;

use muninn_core::error::ProviderError;
use muninn_core::llm::{ChatMessage, CompletionOptions, LlmProvider, StructuredRequest};
use muninn_core::{MemoryError, MemoryResult};
use serde_json::Value;

/// Upstream's `SYSTEM_TEMPLATE`, verbatim; `{schema}` is the schema
/// pretty-printed with an indent of 2.
pub const SYSTEM_TEMPLATE: &str = "You are a structured data extraction system.

Return ONLY a JSON object that validates against this schema:

{schema}

Rules:
- Output JSON only. No prose, no markdown fences, no preamble.
- All required fields must be present.
- Use null for unknown optional fields.
- Do not include any explanation outside the JSON object.
";

/// The system message for a pretty-printed schema.
pub fn system_prompt(schema_json: &str) -> String {
    SYSTEM_TEMPLATE.replacen("{schema}", schema_json, 1)
}

/// Retry prompt after a validation failure. Serde reports one issue
/// without a JSON path, so each line uses `$` as its path.
pub fn validation_retry_prompt(issues: &[String], schema_name: &str) -> String {
    let issues = if issues.is_empty() {
        "(no details available)".to_owned()
    } else {
        issues
            .iter()
            .map(|issue| format!("- $: {issue}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "Your previous response failed schema validation:\n{issues}\n\n\
         Return a corrected JSON object that validates against the {schema_name} schema. \
         Output JSON only \u{2014} no prose, no markdown."
    )
}

/// Retry prompt after a reply that is not a JSON object.
pub fn invalid_json_retry_prompt(error: &str, schema_name: &str) -> String {
    format!(
        "Your previous response was not valid JSON: {error}\n\n\
         Return a valid JSON object that matches the {schema_name} schema. \
         Output JSON only \u{2014} no prose, no markdown."
    )
}

/// Why one attempt failed; the names are what logs and errors show.
enum AttemptFailure {
    InvalidJson(JsonParseError),
    Validation(String),
}

impl AttemptFailure {
    const fn kind(&self) -> &'static str {
        match self {
            Self::InvalidJson(_) => "invalid JSON",
            Self::Validation(_) => "schema validation failed",
        }
    }

    fn retry_prompt(&self, schema_name: &str) -> String {
        match self {
            Self::InvalidJson(error) => invalid_json_retry_prompt(&error.to_string(), schema_name),
            Self::Validation(message) => {
                let issues: Vec<String> = if message.is_empty() {
                    Vec::new()
                } else {
                    vec![message.clone()]
                };
                validation_retry_prompt(&issues, schema_name)
            }
        }
    }
}

/// Schema-aligned extraction (`schema_aligned_extract`).
///
/// Prepends the system template, calls `chat` at most `max_retries + 1`
/// times with `temperature` and `timeout` only, and retries with feedback
/// on parse or validation failures. Provider errors propagate at once.
/// Logs carry the attempt number, the retry limit, the schema name and the
/// failure kind, never model output.
///
/// # Errors
///
/// A provider error from `chat`, or a `structured_extraction` failure that
/// records every attempt and validation message.
pub async fn schema_aligned_extract(
    provider: &dyn LlmProvider,
    messages: &[ChatMessage],
    request: &StructuredRequest<'_>,
) -> MemoryResult<Value> {
    let schema_name = request.schema.name.as_str();
    let schema_json = serde_json::to_string_pretty(&request.schema.schema)
        .map_err(|_| MemoryError::invalid(format!("schema {schema_name} is not serializable")))?;
    let mut conversation = Vec::with_capacity(messages.len() + 1);
    conversation.push(ChatMessage::system(system_prompt(&schema_json)));
    conversation.extend_from_slice(messages);
    let options = CompletionOptions {
        temperature: request.temperature,
        timeout: request.timeout,
        ..CompletionOptions::default()
    };
    let mut attempts = Vec::new();
    let mut validation_errors = Vec::new();
    let mut last_kind = "none";
    for attempt in 0..=request.max_retries {
        let content = provider.chat(&conversation, &options).await?.content;
        attempts.push(content.clone());
        let failure = match tolerant_json_parse(&content) {
            Ok(value) => match (request.validate)(&value) {
                Ok(()) => return Ok(value),
                Err(message) => {
                    validation_errors.push(message.clone());
                    AttemptFailure::Validation(message)
                }
            },
            Err(error) => AttemptFailure::InvalidJson(error),
        };
        last_kind = failure.kind();
        if attempt == request.max_retries {
            break;
        }
        tracing::info!(
            attempt = attempt + 1,
            max_retries = request.max_retries,
            schema = schema_name,
            failure = last_kind,
            "SAP retry"
        );
        conversation.push(ChatMessage::assistant(content));
        conversation.push(ChatMessage::user(failure.retry_prompt(schema_name)));
    }
    Err(ProviderError::structured(
        format!(
            "Failed to produce valid {schema_name} after {} attempts. Last error: {last_kind}",
            u64::from(request.max_retries) + 1
        ),
        attempts,
        validation_errors,
    )
    .into())
}

const FENCE: &str = "```";
const NO_OBJECT: &str = "no JSON object found in response";

/// Why a reply is not a JSON object. The message comes from the parser and
/// never quotes the reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonParseError(String);

impl fmt::Display for JsonParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for JsonParseError {}

/// Parse a model reply into a JSON object with upstream's repair rules
/// (`_tolerant_json_parse`):
///
/// 1. trim;
/// 2. with a triple backtick, take the first fence's content (an optional
///    `json`/`JSON` tag is dropped; other tags stay in the capture);
/// 3. return the value when it parses as an object;
/// 4. otherwise take the first `{` to the last `}`;
/// 5. replace curly quotes with straight ones;
/// 6. drop every comma followed only by whitespace and `}` or `]`, inside
///    string literals too (upstream's regex is not string-aware);
/// 7. parse again, requiring an object.
///
/// `NaN` and `Infinity` are rejected (serde_json; Python accepts them).
///
/// # Errors
///
/// [`JsonParseError`] when no object can be recovered.
pub fn tolerant_json_parse(text: &str) -> Result<Value, JsonParseError> {
    let mut text = text.trim();
    if let Some(fenced) = first_fence(text) {
        text = fenced;
    }
    if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
        return Ok(value);
    }
    let candidate = brace_span(text).ok_or_else(|| JsonParseError(NO_OBJECT.to_owned()))?;
    let candidate = strip_trailing_commas(&straighten_quotes(candidate));
    match serde_json::from_str::<Value>(&candidate) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(other) => Err(JsonParseError(format!(
            "Expected JSON object, got {}",
            python_type_name(&other)
        ))),
        Err(error) => Err(JsonParseError(error.to_string())),
    }
}

/// Content of the first ```` ```(?:json|JSON)?\s*(.*?)\s*``` ```` match,
/// trimmed; `None` when there is no closing fence.
fn first_fence(text: &str) -> Option<&str> {
    let mut search_from = 0;
    while let Some(offset) = text[search_from..].find(FENCE) {
        let open = search_from + offset;
        let mut body = &text[open + FENCE.len()..];
        if let Some(rest) = body
            .strip_prefix("json")
            .or_else(|| body.strip_prefix("JSON"))
        {
            body = rest;
        }
        let body = body.trim_start();
        if let Some(close) = body.find(FENCE) {
            return Some(body[..close].trim());
        }
        search_from = open + 1;
    }
    None
}

/// Greedy `\{.*\}`: the first `{` to the last `}` after it.
fn brace_span(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

fn straighten_quotes(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            other => other,
        })
        .collect()
}

/// `re.sub(r",(\s*[}\]])", r"\1", text)`.
fn strip_trailing_commas(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for (index, character) in text.char_indices() {
        if character == ',' {
            let rest = text[index + 1..].trim_start();
            if rest.starts_with('}') || rest.starts_with(']') {
                continue;
            }
        }
        output.push(character);
    }
    output
}

const fn python_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}
