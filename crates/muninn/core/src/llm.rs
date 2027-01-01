//! LLM provider contracts (`llm/protocol.py`, `llm/types.py`).
//!
//! Adapters live in `muninn-providers`; this module holds only the types and
//! traits that the application, the SDK and the adapters share.

use std::time::Duration;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{MemoryError, MemoryResult};

/// Role of a chat message. The set is closed, as upstream's `Literal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

impl ChatRole {
    /// The wire name (`"system"`, `"user"`, `"assistant"`, `"tool"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

impl std::fmt::Display for ChatRole {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl PartialEq<&str> for ChatRole {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for ChatRole {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

/// One chat message sent to an LLM (`ChatMessage`). Text content only.
///
/// `name` and `tool_call_id` are omitted from the wire when unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    /// A message with the given role and no name or tool call id.
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            name: None,
            tool_call_id: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::new(ChatRole::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::new(ChatRole::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(ChatRole::Assistant, content)
    }

    /// A tool result answering the call `tool_call_id`.
    pub fn tool(content: impl Into<String>, tool_call_id: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(tool_call_id.into()),
            ..Self::new(ChatRole::Tool, content)
        }
    }

    /// The same message with a participant or tool name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// Per-call options of [`LlmProvider::chat`](crate::llm::LlmProvider).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompletionOptions {
    /// Sampling temperature (default 0.0, deterministic where supported).
    pub temperature: f64,
    /// Ask the provider for a JSON object response when it supports it
    /// (Muninn hint; adapters without such a field ignore it).
    pub json_object: bool,
    /// Maximum tokens to generate; `None` uses the adapter default.
    pub max_tokens: Option<u32>,
    /// Stop sequences; empty sends none.
    pub stop: Vec<String>,
    /// Per-call timeout, applied unclamped.
    pub timeout: Option<Duration>,
}

/// Token usage reported by a provider (`Usage`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cached_tokens: u64,
    /// No adapter sets it (upstream neither).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// Result of a chat completion (`Completion`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Completion {
    pub content: String,
    /// The model the provider reports having used.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Provider-native finish reason, passed through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    /// Raw response, present only when the adapter was built to return it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<serde_json::Value>,
}

impl Completion {
    /// A completion with content and model only.
    pub fn new(content: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            model: model.into(),
            usage: None,
            finish_reason: None,
            raw: None,
        }
    }
}

/// Chat-completion provider (`LLMProvider`).
///
/// `chat` is upstream's `complete`; `complete` keeps Muninn's text-only
/// method as a provided adapter over it. Implementations must be safe to
/// share across tasks and translate transport and HTTP failures into typed
/// provider errors.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Canonical `provider/model` name; `"unknown"` when not set.
    fn model(&self) -> &str {
        "unknown"
    }

    /// Run one chat completion.
    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion>;

    /// The completion's text only.
    async fn complete(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<String> {
        Ok(self.chat(messages, options).await?.content)
    }

    /// The adapter's native structured extractor, if it has one.
    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        None
    }
}

/// A JSON Schema with the name that stands in for pydantic's
/// `Model.__name__` in prompts, tool descriptions and strict-mode requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseSchema {
    pub name: String,
    pub schema: serde_json::Value,
}

impl ResponseSchema {
    pub fn new(name: impl Into<String>, schema: serde_json::Value) -> Self {
        Self {
            name: name.into(),
            schema,
        }
    }
}

/// Accepts a candidate value or returns one validation message.
pub type Validator<'a> = &'a (dyn Fn(&serde_json::Value) -> Result<(), String> + Send + Sync);

/// One structured extraction request, as an adapter sees it.
pub struct StructuredRequest<'a> {
    pub schema: &'a ResponseSchema,
    /// The caller's validator; adapters retry or fall back on its failures.
    pub validate: Validator<'a>,
    pub temperature: f64,
    /// Retries after the first attempt.
    pub max_retries: u32,
    pub timeout: Option<Duration>,
}

impl std::fmt::Debug for StructuredRequest<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StructuredRequest")
            .field("schema", &self.schema.name)
            .field("temperature", &self.temperature)
            .field("max_retries", &self.max_retries)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Caller options of [`complete_structured`].
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredOptions {
    /// Default 0.0.
    pub temperature: f64,
    /// Retries after the first attempt (default 2, three attempts in all).
    pub max_retries: u32,
    pub timeout: Option<Duration>,
}

impl Default for StructuredOptions {
    fn default() -> Self {
        Self {
            temperature: 0.0,
            max_retries: 2,
            timeout: None,
        }
    }
}

/// Structured output provider (`StructuredExtractor`), object-safe over JSON
/// values. Use [`complete_structured`] for a typed result.
#[async_trait]
pub trait StructuredExtractor: Send + Sync {
    /// Return a value that `request.validate` accepted.
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<serde_json::Value>;
}

/// Run structured extraction and deserialize the accepted value into `T`.
///
/// Validation is deserialization into `T`; the schema guides the model.
pub async fn complete_structured<T: DeserializeOwned>(
    extractor: &dyn StructuredExtractor,
    messages: &[ChatMessage],
    schema: &ResponseSchema,
    options: StructuredOptions,
) -> MemoryResult<T> {
    let validate = |value: &serde_json::Value| {
        serde_json::from_value::<T>(value.clone())
            .map(drop)
            .map_err(|error| error.to_string())
    };
    let request = StructuredRequest {
        schema,
        validate: &validate,
        temperature: options.temperature,
        max_retries: options.max_retries,
        timeout: options.timeout,
    };
    let value = extractor
        .complete_structured_value(messages, &request)
        .await?;
    // The serde message can quote model output, so it stays off the error.
    serde_json::from_value(value).map_err(|_| {
        MemoryError::provider(format!("structured result does not match {}", schema.name))
    })
}
