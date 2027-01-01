//! Anthropic Messages API adapter (upstream `llm/adapters/anthropic.py`,
//! `AnthropicProvider`).
//!
//! Calls the native `/v1/messages` endpoint. Current Claude models reject
//! sampling parameters, so `temperature` is never sent; a non-zero request
//! logs one process-wide warning with the value only. The Muninn
//! `json_object` hint is ignored (the Messages API has no such field,
//! documented divergence D-16). Anthropic responses are not recorded in the
//! usage ledger, as upstream.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::llm::{
    ChatMessage, ChatRole, Completion, CompletionOptions, LlmProvider, StructuredExtractor,
    StructuredRequest, Usage,
};
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::factory::ProviderOptions;
use crate::provider_http::{invalid_response, ErrorTable, JsonEndpoint, RetryPolicy};

/// Default Anthropic API base URL.
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// Default Anthropic model.
pub const DEFAULT_MODEL: &str = "claude-sonnet-4-20250514";

/// Default Anthropic API version.
pub const DEFAULT_API_VERSION: &str = "2023-06-01";

/// `max_tokens` when the caller sets none (`_DEFAULT_MAX_TOKENS`).
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

/// Default client timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

const PROVIDER: &str = "anthropic";

/// Process-wide "temperature ignored" warning flag
/// (`_sampling_warning_emitted`).
static TEMPERATURE_WARNED: AtomicBool = AtomicBool::new(false);

fn note_dropped_temperature(temperature: f64) {
    if temperature != 0.0 && !TEMPERATURE_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "Anthropic no longer accepts sampling parameters (temperature={temperature} \
             ignored); current Claude models reject them. Use output_config.effort instead."
        );
    }
}

/// Anthropic Messages API chat provider.
#[derive(Clone)]
pub struct AnthropicChat {
    endpoint: JsonEndpoint,
    bare: String,
    canonical: String,
    cache_system: bool,
    default_max_tokens: u32,
    return_raw: bool,
}

impl std::fmt::Debug for AnthropicChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicChat")
            .field("base_url", &self.endpoint.base_url())
            .field("model", &self.bare)
            .field("timeout", &self.endpoint.timeout)
            .finish_non_exhaustive()
    }
}

impl AnthropicChat {
    /// Create an Anthropic chat provider at the default endpoint.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the key is empty or not a valid header value.
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> MemoryResult<Self> {
        Self::with_base_url(DEFAULT_BASE_URL, api_key, model)
    }

    /// Create an Anthropic chat provider with a custom base URL.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the key is empty or not a valid header value.
    pub fn with_base_url(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> MemoryResult<Self> {
        let api_key = api_key.into();
        if api_key.trim().is_empty() {
            return Err(MemoryError::invalid("Anthropic API key must not be empty"));
        }
        let model = model.into();
        let bare = model
            .strip_prefix("anthropic/")
            .unwrap_or(&model)
            .to_owned();
        let mut endpoint = JsonEndpoint::new(
            &base_url.into(),
            ErrorTable::OpenAi,
            PROVIDER,
            DEFAULT_TIMEOUT,
        )?;
        endpoint.set_header("x-api-key", &api_key, true)?;
        endpoint.set_header("anthropic-version", DEFAULT_API_VERSION, false)?;
        Ok(Self {
            endpoint,
            canonical: format!("anthropic/{bare}"),
            bare,
            cache_system: false,
            default_max_tokens: DEFAULT_MAX_TOKENS,
            return_raw: false,
        })
    }

    /// Factory constructor for `anthropic/<model>`: key, `api_base`,
    /// timeout, `max_retries`, `return_raw`, `cache_system` and
    /// `default_max_tokens`.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when no key is configured.
    pub fn from_options(model: &str, options: &ProviderOptions) -> MemoryResult<Self> {
        let key = options
            .api_key
            .as_ref()
            .map(|key| key.expose().to_owned())
            .unwrap_or_default();
        let mut chat = Self::with_base_url(
            options
                .api_base
                .clone()
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned()),
            key,
            model,
        )?
        .with_timeout(options.timeout.unwrap_or(DEFAULT_TIMEOUT))
        .with_return_raw(options.return_raw)
        .with_cache_system(options.cache_system)
        .with_default_max_tokens(options.default_max_tokens.unwrap_or(DEFAULT_MAX_TOKENS));
        if let Some(max_retries) = options.max_retries {
            chat = chat.with_retry_policy(RetryPolicy::with_max_retries(max_retries));
        }
        Ok(chat)
    }

    /// Send the system prompt as one cached text block.
    #[must_use]
    pub const fn with_cache_system(mut self, cache_system: bool) -> Self {
        self.cache_system = cache_system;
        self
    }

    /// `max_tokens` when the caller sets none, and of structured requests.
    #[must_use]
    pub const fn with_default_max_tokens(mut self, max_tokens: u32) -> Self {
        self.default_max_tokens = max_tokens;
        self
    }

    /// Client timeout (default 60 seconds).
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.endpoint.timeout = timeout;
        self
    }

    /// Keep the raw response in [`Completion::raw`].
    #[must_use]
    pub const fn with_return_raw(mut self, return_raw: bool) -> Self {
        self.return_raw = return_raw;
        self
    }

    /// Replace the retry policy (default: 3 retries).
    #[must_use]
    pub const fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.endpoint.retry = policy;
        self
    }

    /// The client timeout.
    pub const fn timeout(&self) -> Duration {
        self.endpoint.timeout
    }

    /// The bare model name sent to the API.
    pub fn model_as_str(&self) -> &str {
        &self.bare
    }

    /// Return the base URL.
    pub fn base_url_as_str(&self) -> &str {
        self.endpoint.base_url()
    }

    /// `model`, `messages`, `max_tokens` and `system` (`_split_system_message`
    /// and `_build_system_param`): the first system message is lifted, later
    /// system and tool messages become user turns without name or id.
    fn base_body(&self, messages: &[ChatMessage], max_tokens: u32) -> Map<String, Value> {
        let mut system = None;
        let mut turns = Vec::with_capacity(messages.len());
        for message in messages {
            match message.role {
                ChatRole::System if system.is_none() => system = Some(message.content.as_str()),
                ChatRole::Assistant => {
                    turns.push(json!({"role": "assistant", "content": message.content}));
                }
                ChatRole::System | ChatRole::User | ChatRole::Tool => {
                    turns.push(json!({"role": "user", "content": message.content}));
                }
            }
        }
        let mut body = Map::new();
        body.insert("model".to_owned(), json!(self.bare));
        body.insert("messages".to_owned(), Value::Array(turns));
        body.insert("max_tokens".to_owned(), json!(max_tokens));
        if let Some(system) = system {
            let system = if self.cache_system {
                json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}])
            } else {
                json!(system)
            };
            body.insert("system".to_owned(), system);
        }
        body
    }

    async fn send(
        &self,
        body: Map<String, Value>,
        timeout: Option<Duration>,
    ) -> MemoryResult<Value> {
        self.endpoint
            .post("/v1/messages", &Value::Object(body), timeout)
            .await
    }
}

#[derive(Deserialize)]
struct MessageResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    content: Vec<ContentBlock>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    block_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    input: Option<Value>,
}

#[derive(Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
}

fn parse_message(reply: Value) -> MemoryResult<MessageResponse> {
    serde_json::from_value(reply).map_err(|_| invalid_response(PROVIDER))
}

#[async_trait]
impl LlmProvider for AnthropicChat {
    fn model(&self) -> &str {
        &self.canonical
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        note_dropped_temperature(options.temperature);
        let mut body = self.base_body(
            messages,
            options.max_tokens.unwrap_or(self.default_max_tokens),
        );
        if !options.stop.is_empty() {
            body.insert("stop_sequences".to_owned(), json!(options.stop));
        }
        let reply = self.send(body, options.timeout).await?;
        let raw = self.return_raw.then(|| reply.clone());
        let response = parse_message(reply)?;
        let content: String = response
            .content
            .iter()
            .filter(|block| block.block_type == "text")
            .filter_map(|block| block.text.as_deref())
            .collect();
        let usage = response.usage.map(|usage| Usage {
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
            total_tokens: usage.input_tokens.saturating_add(usage.output_tokens),
            cached_tokens: usage.cache_read_input_tokens.unwrap_or(0),
            cost_usd: None,
        });
        Ok(Completion {
            content,
            model: response.model.unwrap_or_else(|| self.bare.clone()),
            usage,
            finish_reason: response.stop_reason,
            raw,
        })
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

/// Name of the forced tool of structured requests.
const SUBMIT_TOOL: &str = "submit_extraction";

#[async_trait]
impl StructuredExtractor for AnthropicChat {
    /// Forced tool use: the first `tool_use` block's input is validated; a
    /// validation failure or a reply without `tool_use` falls back to
    /// schema-aligned extraction. The tool path does not retry, and its
    /// request errors propagate. Validation text is never logged (D-15).
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        let name = request.schema.name.as_str();
        let mut body = self.base_body(messages, self.default_max_tokens);
        body.insert(
            "tools".to_owned(),
            json!([{
                "name": SUBMIT_TOOL,
                "description": format!("Submit a structured extraction matching the {name} schema."),
                "input_schema": request.schema.schema,
            }]),
        );
        body.insert(
            "tool_choice".to_owned(),
            json!({"type": "tool", "name": SUBMIT_TOOL}),
        );
        let response = parse_message(self.send(body, request.timeout).await?)?;
        let input = response
            .content
            .into_iter()
            .find(|block| block.block_type == "tool_use")
            .map(|block| match block.input {
                Some(Value::Null) | None => Value::Object(Map::new()),
                Some(input) => input,
            });
        let reason = match input {
            Some(value) => match (request.validate)(&value) {
                Ok(()) => return Ok(value),
                Err(_) => "validation",
            },
            None => "no_tool_use",
        };
        tracing::debug!(
            schema = name,
            reason,
            "Anthropic tool-use extraction failed; falling back to schema-aligned extraction"
        );
        crate::structured::schema_aligned_extract(self, messages, request).await
    }
}

/// Factory constructor for the `anthropic/` LLM route.
pub(crate) fn from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Ok(Arc::new(AnthropicChat::from_options(model, options)?))
}
