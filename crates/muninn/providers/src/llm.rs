//! OpenAI chat-completion adapter (upstream `llm/adapters/openai.py`,
//! `OpenAIProvider`).
//!
//! The adapter talks to `/chat/completions` at a configurable base URL, so it
//! also serves Rook, Ollama and other OpenAI-compatible endpoints. Error
//! messages carry the status or failure class only, never the response body
//! (documented divergence D-14).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    ChatMessage, Completion, CompletionOptions, LlmProvider, StructuredExtractor,
    StructuredRequest, Usage,
};
use muninn_core::usage::{ReportedUsage, UsageLedger};
use muninn_core::MemoryResult;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::factory::ProviderOptions;
use crate::provider_http::{invalid_response, ErrorTable, JsonEndpoint, RetryPolicy};

/// OpenAI's API base URL, the default of the factory route.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Default client timeout of the OpenAI adapters.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Minimum client timeout of a reasoning model.
pub const REASONING_TIMEOUT: Duration = Duration::from_secs(600);
/// Tokens added to `max_tokens` for a reasoning model's hidden reasoning.
pub const REASONING_HEADROOM: u32 = 8192;

const REASONING_PREFIXES: [&str; 4] = ["gpt-5", "o1", "o3", "o4"];
const PROVIDER: &str = "openai";

/// Whether a model is an OpenAI reasoning model (`is_reasoning_model`): the
/// bare name starts with `gpt-5`, `o1`, `o3` or `o4` (plain prefix match).
pub fn is_reasoning_model(model: &str) -> bool {
    let bare = strip_openai_prefix(model);
    REASONING_PREFIXES
        .iter()
        .any(|prefix| bare.starts_with(prefix))
}

fn strip_openai_prefix(model: &str) -> &str {
    model.strip_prefix("openai/").unwrap_or(model)
}

/// `/chat/completions` client (upstream `OpenAIProvider`, default
/// `gpt-4o-mini`).
#[derive(Clone)]
pub struct OpenAiChat {
    endpoint: JsonEndpoint,
    bare: String,
    canonical: String,
    reasoning: bool,
    return_raw: bool,
    usage: Option<Arc<UsageLedger>>,
}

impl std::fmt::Debug for OpenAiChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiChat")
            .field("base_url", &self.endpoint.base_url())
            .field("model", &self.bare)
            .field("timeout", &self.endpoint.timeout)
            .field("records_usage", &self.usage.is_some())
            .finish_non_exhaustive()
    }
}

impl OpenAiChat {
    /// A client for `model` (with or without the `openai/` prefix) at
    /// `base_url`, with a 60-second timeout (600 seconds at least for a
    /// reasoning model) and the default retry policy.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the key is not a valid header value.
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> MemoryResult<Self> {
        let model = model.into();
        let bare = strip_openai_prefix(&model).to_owned();
        let reasoning = is_reasoning_model(&bare);
        let mut endpoint = JsonEndpoint::new(
            &base_url.into(),
            ErrorTable::OpenAi,
            PROVIDER,
            client_timeout(reasoning, DEFAULT_TIMEOUT),
        )?;
        if let Some(key) = api_key {
            endpoint.set_header("authorization", &format!("Bearer {key}"), true)?;
        }
        Ok(Self {
            endpoint,
            canonical: format!("openai/{bare}"),
            bare,
            reasoning,
            return_raw: false,
            usage: None,
        })
    }

    /// Factory constructor for `openai/<model>`: `api_base` (default
    /// OpenAI), key, organization, timeout, `return_raw`, `max_retries` and
    /// the client's usage ledger.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the key or organization is not a valid header
    /// value.
    pub fn from_options(model: &str, options: &ProviderOptions) -> MemoryResult<Self> {
        let mut chat = Self::new(
            options
                .api_base
                .clone()
                .unwrap_or_else(|| OPENAI_BASE_URL.to_owned()),
            options.api_key.as_ref().map(|key| key.expose().to_owned()),
            model,
        )?
        .with_timeout(options.timeout.unwrap_or(DEFAULT_TIMEOUT))
        .with_return_raw(options.return_raw);
        if let Some(max_retries) = options.max_retries {
            chat = chat.with_retry_policy(RetryPolicy::with_max_retries(max_retries));
        }
        if let Some(organization) = &options.organization {
            chat = chat.with_organization(organization)?;
        }
        if let Some(ledger) = &options.usage {
            chat = chat.with_usage(Arc::clone(ledger));
        }
        Ok(chat)
    }

    /// Send `OpenAI-Organization` on every request.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the value is not a valid header value.
    pub fn with_organization(mut self, organization: impl AsRef<str>) -> MemoryResult<Self> {
        self.endpoint
            .set_header("openai-organization", organization.as_ref(), false)?;
        Ok(self)
    }

    /// Client timeout; a reasoning model uses at least 600 seconds.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.endpoint.timeout = client_timeout(self.reasoning, timeout);
        self
    }

    /// Keep the raw response in [`Completion::raw`].
    #[must_use]
    pub const fn with_return_raw(mut self, return_raw: bool) -> Self {
        self.return_raw = return_raw;
        self
    }

    /// Record each response's usage in `ledger`.
    #[must_use]
    pub fn with_usage(mut self, ledger: Arc<UsageLedger>) -> Self {
        self.usage = Some(ledger);
        self
    }

    /// Replace the retry policy (default: 3 retries).
    #[must_use]
    pub const fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.endpoint.retry = policy;
        self
    }

    /// The effective client timeout.
    pub const fn timeout(&self) -> Duration {
        self.endpoint.timeout
    }

    /// Return the base URL string (for wrappers that need to display it).
    pub fn base_url_as_str(&self) -> &str {
        self.endpoint.base_url()
    }

    /// The bare model name sent to the API.
    pub fn model_as_str(&self) -> &str {
        &self.bare
    }

    /// Sampling fields (`_sampling`): a reasoning model gets no temperature
    /// and `max_completion_tokens = max_tokens + 8192` only when
    /// `max_tokens` is set.
    fn sampling(&self, body: &mut Map<String, Value>, temperature: f64, max_tokens: Option<u32>) {
        if self.reasoning {
            if let Some(max_tokens) = max_tokens {
                body.insert(
                    "max_completion_tokens".to_owned(),
                    json!(max_tokens.saturating_add(REASONING_HEADROOM)),
                );
            }
        } else {
            body.insert("temperature".to_owned(), json!(temperature));
            if let Some(max_tokens) = max_tokens {
                body.insert("max_tokens".to_owned(), json!(max_tokens));
            }
        }
    }

    fn record(&self, model: &str, usage: Option<&ReportedUsage>) {
        if let Some(ledger) = &self.usage {
            ledger.record_response(model, usage);
        }
    }
}

const fn client_timeout(reasoning: bool, timeout: Duration) -> Duration {
    if reasoning && timeout.as_secs() < REASONING_TIMEOUT.as_secs() {
        REASONING_TIMEOUT
    } else {
        timeout
    }
}

#[async_trait]
impl LlmProvider for OpenAiChat {
    fn model(&self) -> &str {
        &self.canonical
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        let mut body = Map::new();
        body.insert("model".to_owned(), json!(self.bare));
        body.insert("messages".to_owned(), json!(messages));
        self.sampling(&mut body, options.temperature, options.max_tokens);
        extend_common(&mut body, options);
        let reply = self
            .endpoint
            .post("/chat/completions", &Value::Object(body), options.timeout)
            .await?;
        let parsed = ChatReply::parse(PROVIDER, reply, &self.bare, self.return_raw)?;
        self.record(&parsed.completion.model, parsed.reported.as_ref());
        Ok(parsed.completion)
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

/// Why the strict attempt gave way to schema-aligned extraction.
enum StrictOutcome {
    Accepted(Value),
    Fallback(&'static str),
}

impl OpenAiChat {
    /// One strict `json_schema` request (`_strict_structured`). The reply is
    /// parsed as plain JSON, not with the tolerant parser.
    async fn strict_structured(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<StrictOutcome> {
        let mut schema = request.schema.schema.clone();
        if let Some(object) = schema.as_object_mut() {
            if object.get("type").and_then(Value::as_str) == Some("object") {
                object
                    .entry("additionalProperties")
                    .or_insert(Value::Bool(false));
            }
        }
        let mut body = Map::new();
        body.insert("model".to_owned(), json!(self.bare));
        body.insert("messages".to_owned(), json!(messages));
        self.sampling(&mut body, request.temperature, None);
        body.insert(
            "response_format".to_owned(),
            json!({
                "type": "json_schema",
                "json_schema": {"name": request.schema.name, "strict": true, "schema": schema}
            }),
        );
        let reply = match self
            .endpoint
            .post("/chat/completions", &Value::Object(body), request.timeout)
            .await
        {
            Ok(reply) => reply,
            Err(error) if error.provider_kind() == Some(&ProviderErrorKind::InvalidRequest) => {
                return Ok(StrictOutcome::Fallback("invalid_request"));
            }
            Err(error) => return Err(error),
        };
        let parsed = ChatReply::parse(PROVIDER, reply, &self.bare, false)?;
        self.record(&parsed.completion.model, parsed.reported.as_ref());
        let Ok(value) = serde_json::from_str::<Value>(&parsed.completion.content) else {
            return Ok(StrictOutcome::Fallback("invalid_json"));
        };
        if (request.validate)(&value).is_err() {
            return Ok(StrictOutcome::Fallback("validation"));
        }
        Ok(StrictOutcome::Accepted(value))
    }
}

#[async_trait]
impl StructuredExtractor for OpenAiChat {
    /// Strict mode first; an invalid request, an unparseable reply or a
    /// validation failure falls back to schema-aligned extraction with the
    /// same `max_retries`. Other errors propagate.
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        match self.strict_structured(messages, request).await? {
            StrictOutcome::Accepted(value) => Ok(value),
            StrictOutcome::Fallback(reason) => {
                tracing::debug!(
                    schema = %request.schema.name,
                    reason,
                    "OpenAI strict mode failed; falling back to schema-aligned extraction"
                );
                crate::structured::schema_aligned_extract(self, messages, request).await
            }
        }
    }
}

/// `stop` and the Muninn `json_object` hint, shared with the gateway.
pub(crate) fn extend_common(body: &mut Map<String, Value>, options: &CompletionOptions) {
    if !options.stop.is_empty() {
        body.insert("stop".to_owned(), json!(options.stop));
    }
    if options.json_object {
        body.insert("response_format".to_owned(), json!({"type": "json_object"}));
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    model: Option<String>,
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<ReportedUsage>,
}

#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChoiceMessage {
    #[serde(default)]
    content: Option<String>,
}

/// A parsed `/chat/completions` reply.
pub(crate) struct ChatReply {
    pub(crate) completion: Completion,
    pub(crate) reported: Option<ReportedUsage>,
}

impl ChatReply {
    /// Content of the first choice (empty when null), the reported model
    /// (else `fallback_model`), finish reason and usage. A reply without
    /// choices is an unclassified invalid response.
    pub(crate) fn parse(
        provider: &str,
        reply: Value,
        fallback_model: &str,
        return_raw: bool,
    ) -> MemoryResult<Self> {
        let raw = return_raw.then(|| reply.clone());
        let response: ChatResponse =
            serde_json::from_value(reply).map_err(|_| invalid_response(provider))?;
        let choice = response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| invalid_response(provider))?;
        let usage = response.usage.as_ref().map(|reported| Usage {
            prompt_tokens: reported.prompt_tokens.unwrap_or(0),
            completion_tokens: reported.completion_tokens.unwrap_or(0),
            total_tokens: reported.total_tokens.unwrap_or(0),
            cached_tokens: reported
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens)
                .unwrap_or(0),
            cost_usd: None,
        });
        let completion = Completion {
            content: choice.message.content.unwrap_or_default(),
            model: response.model.unwrap_or_else(|| fallback_model.to_owned()),
            usage,
            finish_reason: choice.finish_reason,
            raw,
        };
        Ok(Self {
            completion,
            reported: response.usage,
        })
    }
}

/// Factory constructor for the `openai/` LLM route.
pub(crate) fn from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Ok(Arc::new(OpenAiChat::from_options(model, options)?))
}
