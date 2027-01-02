// OpenAI provider implementation — stub until existing impls are migrated

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use reqwest::Client;
use rook_core::{
    ApiFormat, CompletionRequest, CompletionResponse, FinishReason, HealthStatus, ModelId,
    ProviderPort, QuotaObservationRecorderPort, StreamChunk, TokenUsage, ToolCallDelta,
    ToolCallFunctionDelta,
};

use providers_core::{parse_reset_milliseconds, sanitize_body};
use shared_kernel::ConnectionId;
use shared_kernel::{CortexError, CortexResult, ProviderId, RequestId};
use sse_stream::SseBuffer;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::Arc;

pub fn parse_openai_rate_limit_headers(
    headers: &reqwest::header::HeaderMap,
    provider: ProviderId,
    descriptor_id: &'static str,
    observed_at: chrono::DateTime<chrono::Utc>,
) -> Vec<rook_core::QuotaObservation> {
    use rook_core::QuotaObservation;

    let mut observations = Vec::new();
    for (metric, scope, prefix) in [
        ("requests", None, "x-ratelimit-"),
        ("tokens", None, "x-ratelimit-"),
        ("tokens", Some("project"), "x-ratelimit-"),
    ] {
        let names = match (metric, scope.is_some()) {
            ("requests", _) => ("limit-requests", "remaining-requests", "reset-requests"),
            ("tokens", true) => (
                "limit-project-tokens",
                "remaining-project-tokens",
                "reset-project-tokens",
            ),
            ("tokens", false) => ("limit-tokens", "remaining-tokens", "reset-tokens"),
            _ => continue,
        };
        let (Some(limit), Some(remaining)) = (
            header_number(headers, &format!("{prefix}{}", names.0)),
            header_number(headers, &format!("{prefix}{}", names.1)),
        ) else {
            continue;
        };
        observations.push(QuotaObservation {
            provider_id: descriptor_id.to_string(),
            provider: provider.clone(),
            connection_id: None,
            metric: metric.to_string(),
            source: "response_headers".to_string(),
            scope: scope.map(str::to_string),
            window: None,
            limit: Some(limit),
            remaining: Some(remaining),
            reset_at: None,
            reset_after_milliseconds: header_value(headers, &format!("{prefix}{}", names.2))
                .and_then(parse_reset_milliseconds),
            observed_at,
        });
    }
    observations
}

/// Selects the provider-specific quota header schema for an OpenAI-wire adapter.
pub fn parse_groq_rate_limit_headers(
    headers: &reqwest::header::HeaderMap,
    provider: ProviderId,
    descriptor_id: &'static str,
    observed_at: chrono::DateTime<chrono::Utc>,
) -> Vec<rook_core::QuotaObservation> {
    use rook_core::QuotaObservation;

    [
        ("requests", "requests", "day"),
        ("tokens", "tokens", "minute"),
    ]
    .into_iter()
    .filter_map(|(metric, suffix, window)| {
        let limit = header_number(headers, &format!("x-ratelimit-limit-{suffix}"))?;
        let remaining = header_number(headers, &format!("x-ratelimit-remaining-{suffix}"))?;
        Some(QuotaObservation {
            provider_id: descriptor_id.to_string(),
            provider: provider.clone(),
            connection_id: None,
            metric: metric.to_string(),
            source: "response_headers".to_string(),
            scope: Some("organization".to_string()),
            window: Some(window.to_string()),
            limit: Some(limit),
            remaining: Some(remaining),
            reset_at: None,
            reset_after_milliseconds: header_value(headers, &format!("x-ratelimit-reset-{suffix}"))
                .and_then(parse_reset_milliseconds),
            observed_at,
        })
    })
    .collect()
}

fn header_value<'a>(headers: &'a reqwest::header::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn header_number(headers: &reqwest::header::HeaderMap, name: &str) -> Option<f64> {
    let value = header_value(headers, name)?.parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

const MAX_TOOL_CALLS_PER_STREAM: usize = 64;
const MAX_TOTAL_TOOL_CALL_ARGUMENT_BYTES: usize = 1_048_576;
const MAX_TOOL_CALL_NAME_BYTES: usize = 4_096;
const MAX_TOOL_CALL_ID_BYTES: usize = 256;
const MAX_SSE_EVENT_BYTES: usize = 2_097_152;

/// Replace every occurrence of a known secret with a redaction marker.
///
/// Upstream error bodies can echo the credential that Rook sent, so the
/// configured key is removed before the message reaches a client.
fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    let mut redacted = text.to_string();
    for secret in secrets {
        let secret = secret.trim();
        if secret.is_empty() || !redacted.contains(secret) {
            continue;
        }
        redacted = redacted.replace(secret, "[redacted]");
    }
    redacted
}

/// Map an OpenAI HTTP error response to a typed `CortexError`.
///
/// Reads `Retry-After` header for 429 and sanitizes the body to prevent leakage.
async fn map_openai_http_error(
    provider_id: &ProviderId,
    provider_name: &str,
    resp: reqwest::Response,
    secrets: &[&str],
) -> CortexError {
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let reset_at = resp
        .headers()
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let raw_body = resp.text().await.unwrap_or_default();
    let redacted = redact_secrets(&raw_body, secrets);
    let sanitized = sanitize_body(&redacted);

    match status.as_u16() {
        401 => CortexError::auth_failed(format!("{provider_name} authentication failed")),
        429 => {
            let retry_secs = retry_after.unwrap_or(60);
            if let Some(reset) = reset_at {
                CortexError::rate_limited_with_reset(provider_id.clone(), retry_secs, reset)
            } else {
                CortexError::rate_limited(provider_id.clone(), retry_secs)
            }
        }
        400 => CortexError::invalid_request(sanitized),
        _ => CortexError::provider(format!("{provider_name} error {status}: {sanitized}")),
    }
}

/// Configuration for the OpenAI provider
#[derive(Debug, Clone)]
pub struct OpenAIProviderConfig {
    pub id: ProviderId,
    /// Canonical descriptor id of the provider this connection represents
    /// (OpenAI-compatible and Azure reuse this adapter).
    pub provider_id: &'static str,
    pub api_key: String,
    pub base_url: String,
    pub models: Vec<ModelId>,
    pub timeout_secs: u64,
}

pub struct OpenAIProvider {
    pub(crate) config: OpenAIProviderConfig,
    pub(crate) client: Client,
    quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    credential_kind: rook_core::AuthType,
    oauth_token_port: Option<Arc<dyn rook_core::OAuthTokenPort>>,
    connection_id: Option<ConnectionId>,
    chat_path: String,
    health_path: String,
    quota_header_policy: rook_core::QuotaHeaderPolicy,
    provider_name: &'static str,
}

impl OpenAIProvider {
    /// Validate and normalize an Azure OpenAI resource URL before appending the
    /// OpenAI API path. Azure resource hosts are an explicit trust boundary.
    pub fn azure_resource_base_url(value: &str) -> Option<String> {
        let endpoint = reqwest::Url::parse(value).ok()?;
        let host = endpoint.host_str()?;
        let azure_host = rook_core::AZURE_OPENAI_HOST_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(suffix));
        if endpoint.scheme() != "https"
            || !azure_host
            || endpoint.username() != ""
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !matches!(endpoint.path(), "" | "/")
        {
            return None;
        }
        Some(format!(
            "{}{}",
            endpoint.as_str().trim_end_matches('/'),
            rook_core::AZURE_OPENAI_API_PREFIX
        ))
    }

    pub fn new(config: OpenAIProviderConfig) -> anyhow::Result<Self> {
        Self::new_with_quota_recorder(config, None)
    }

    pub fn new_with_quota_recorder(
        config: OpenAIProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    ) -> anyhow::Result<Self> {
        Self::new_with_quota_recorder_and_endpoint_policy(config, quota_recorder, None)
    }

    pub fn new_with_quota_recorder_and_endpoint_policy(
        config: OpenAIProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        endpoint_policy: Option<rook_core::EndpointPolicy>,
    ) -> anyhow::Result<Self> {
        Self::build(config, quota_recorder, endpoint_policy)
    }

    pub fn new_with_endpoint_policy(
        config: OpenAIProviderConfig,
        policy: rook_core::EndpointPolicy,
    ) -> anyhow::Result<Self> {
        Self::build(config, None, Some(policy))
    }

    fn build(
        config: OpenAIProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        endpoint_policy: Option<rook_core::EndpointPolicy>,
    ) -> anyhow::Result<Self> {
        let mut config = config;
        config.base_url = config.base_url.trim_end_matches('/').to_string();
        let mut builder = Client::builder()
            .timeout(std::time::Duration::from_secs(config.timeout_secs))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(policy) = endpoint_policy {
            let endpoint = super::endpoint_resolver::resolver_for_url(policy, &config.base_url)?;
            builder = builder.no_proxy().dns_resolver(endpoint.resolver);
            if let Some((host, addresses)) = endpoint.literal {
                builder = builder.resolve_to_addrs(&host, &addresses);
            }
        }
        let client = builder.build()?;
        let descriptor = rook_core::descriptor_by_id(config.provider_id);
        let paths = descriptor.map(|descriptor| descriptor.paths);
        Ok(Self {
            config,
            client,
            quota_recorder,
            credential_kind: rook_core::AuthType::ApiKey,
            oauth_token_port: None,
            connection_id: None,
            chat_path: paths.map_or_else(
                || "/chat/completions".to_string(),
                |paths| paths.chat.to_string(),
            ),
            health_path: paths
                .map_or_else(|| "/models".to_string(), |paths| paths.health.to_string()),
            quota_header_policy: descriptor.map_or(rook_core::QuotaHeaderPolicy::OpenAi, |d| {
                d.quota_header_policy
            }),
            provider_name: descriptor.map_or("OpenAI", |d| d.display_name),
        })
    }

    /// Configure the provider-relative chat path from its provider descriptor.
    pub fn with_chat_path(mut self, path: impl Into<String>) -> Self {
        self.chat_path = path.into();
        self
    }

    pub fn with_health_path(mut self, path: impl Into<String>) -> Self {
        self.health_path = path.into();
        self
    }

    /// Apply descriptor-declared labels and quota interpretation.
    pub fn with_descriptor_policy(
        mut self,
        provider_name: &'static str,
        quota_header_policy: rook_core::QuotaHeaderPolicy,
    ) -> Self {
        self.provider_name = provider_name;
        self.quota_header_policy = quota_header_policy;
        self
    }

    pub fn new_with_oauth(
        config: OpenAIProviderConfig,
        connection_id: ConnectionId,
        oauth_token_port: Arc<dyn rook_core::OAuthTokenPort>,
    ) -> anyhow::Result<Self> {
        Self::new_with_oauth_and_quota_recorder(config, connection_id, oauth_token_port, None)
    }

    pub fn new_with_oauth_and_quota_recorder(
        config: OpenAIProviderConfig,
        connection_id: ConnectionId,
        oauth_token_port: Arc<dyn rook_core::OAuthTokenPort>,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    ) -> anyhow::Result<Self> {
        Self::new_with_oauth_and_endpoint_policy(
            config,
            connection_id,
            oauth_token_port,
            quota_recorder,
            None,
        )
    }

    pub fn new_with_oauth_and_endpoint_policy(
        config: OpenAIProviderConfig,
        connection_id: ConnectionId,
        oauth_token_port: Arc<dyn rook_core::OAuthTokenPort>,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        endpoint_policy: Option<rook_core::EndpointPolicy>,
    ) -> anyhow::Result<Self> {
        let mut provider = Self::new_with_oauth_access_token_and_endpoint_policy(
            config,
            quota_recorder,
            endpoint_policy,
        )?;
        provider.oauth_token_port = Some(oauth_token_port);
        provider.connection_id = Some(connection_id);
        Ok(provider)
    }

    /// Use the OAuth access token in `config.api_key` when no refresh service is available.
    pub fn new_with_oauth_access_token(
        config: OpenAIProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    ) -> anyhow::Result<Self> {
        Self::new_with_oauth_access_token_and_endpoint_policy(config, quota_recorder, None)
    }

    pub fn new_with_oauth_access_token_and_endpoint_policy(
        config: OpenAIProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        endpoint_policy: Option<rook_core::EndpointPolicy>,
    ) -> anyhow::Result<Self> {
        let mut provider = Self::new_with_quota_recorder_and_endpoint_policy(
            config,
            quota_recorder,
            endpoint_policy,
        )?;
        provider.credential_kind = rook_core::AuthType::OAuth;
        Ok(provider)
    }

    /// Secrets that must never appear in an error message.
    fn secrets(&self) -> Vec<&str> {
        vec![self.config.api_key.as_str()]
    }

    async fn access_token(&self, force_refresh: bool) -> CortexResult<String> {
        match (&self.oauth_token_port, &self.connection_id) {
            (Some(port), Some(connection_id)) => {
                port.access_token(connection_id, force_refresh).await
            }
            _ => Ok(self.config.api_key.clone()),
        }
    }

    fn with_auth_header(
        &self,
        request: reqwest::RequestBuilder,
        token: &str,
    ) -> reqwest::RequestBuilder {
        if self.config.provider_id == "azure-openai"
            && self.credential_kind == rook_core::AuthType::ApiKey
        {
            request.header("api-key", token)
        } else {
            request.header("Authorization", format!("Bearer {token}"))
        }
    }

    async fn send_chat_request(&self, body: &OpenAIRequest) -> CortexResult<reqwest::Response> {
        for attempt in 0..=1 {
            let token = self.access_token(attempt == 1).await?;
            let response = self
                .with_auth_header(
                    self.client
                        .post(format!("{}{}", self.config.base_url, self.chat_path)),
                    &token,
                )
                .json(body)
                .send()
                .await
                .map_err(|e| CortexError::provider(format!("request failed: {e}")))?;
            if response.status() != reqwest::StatusCode::UNAUTHORIZED
                || self.oauth_token_port.is_none()
                || attempt == 1
            {
                return Ok(response);
            }
        }
        unreachable!("retry loop always returns a response")
    }

    async fn send_models_request(&self, url: &str) -> Result<reqwest::Response, String> {
        for attempt in 0..=1 {
            let token = self
                .access_token(attempt == 1)
                .await
                .map_err(|error| error.to_string())?;
            let response = self
                .with_auth_header(self.client.get(url), &token)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            if response.status() != reqwest::StatusCode::UNAUTHORIZED
                || self.oauth_token_port.is_none()
                || attempt == 1
            {
                return Ok(response);
            }
        }
        unreachable!("retry loop always returns a response")
    }

    async fn record_quota_headers(&self, headers: &reqwest::header::HeaderMap) {
        let Some(recorder) = self.quota_recorder.as_ref() else {
            return;
        };
        let observed_at = chrono::Utc::now();
        let observations = match self.quota_header_policy {
            rook_core::QuotaHeaderPolicy::OpenAi => parse_openai_rate_limit_headers(
                headers,
                self.config.id.clone(),
                self.config.provider_id,
                observed_at,
            ),
            rook_core::QuotaHeaderPolicy::Groq => parse_groq_rate_limit_headers(
                headers,
                self.config.id.clone(),
                self.config.provider_id,
                observed_at,
            ),
        };
        if let Err(error) = recorder.record_observations(observations).await {
            tracing::warn!(%error, "failed to record OpenAI quota observations");
        }
    }

    fn message_to_openai(
        message: &rook_core::Message,
        request_id: &RequestId,
        message_index: usize,
    ) -> OpenAIMessage {
        OpenAIMessage {
            role: if matches!(
                message.content,
                rook_core::MessageContent::ToolResult { .. }
            ) {
                "tool"
            } else {
                match message.role {
                    rook_core::Role::System => "system",
                    rook_core::Role::User => "user",
                    rook_core::Role::Assistant => "assistant",
                    rook_core::Role::Developer => "developer",
                }
            }
            .to_string(),
            content: match &message.content {
                rook_core::MessageContent::ToolResult { content, .. } => {
                    content.iter().map(|part| part.as_text()).collect()
                }
                content => content.as_text().to_string(),
            },
            tool_call_id: match &message.content {
                rook_core::MessageContent::ToolResult { tool_use_id, .. } => {
                    Some(tool_use_id.clone())
                }
                _ => None,
            },
            tool_calls: (!message.tool_calls.is_empty()).then(|| {
                message
                    .tool_calls
                    .iter()
                    .enumerate()
                    .map(|(call_index, call)| OpenAIRequestToolCall {
                        id: call.id.clone().unwrap_or_else(|| {
                            format!("call_{request_id}_{message_index}_{call_index}")
                        }),
                        call_type: "function".to_string(),
                        function: OpenAIRequestFunction {
                            name: call.name.clone(),
                            arguments: serde_json::to_string(&call.arguments)
                                .unwrap_or_else(|_| "null".to_string()),
                        },
                    })
                    .collect()
            }),
        }
    }

    fn build_stream_request(req: &CompletionRequest) -> OpenAIRequest {
        OpenAIRequest {
            model: req.model.to_string(),
            messages: req
                .messages
                .iter()
                .enumerate()
                .map(|(index, message)| Self::message_to_openai(message, &req.id, index))
                .collect(),
            stream: true,
            max_tokens: req.max_tokens,
            temperature: req.temperature,
            tools: req.tools.clone(),
            tool_choice: req.tool_choice.clone(),
            stream_options: Some(OpenAIStreamOptions {
                include_usage: true,
            }),
        }
    }

    async fn send_stream_request(&self, body: &OpenAIRequest) -> CortexResult<reqwest::Response> {
        self.send_chat_request(body).await
    }

    fn process_bytes(
        request_id: &RequestId,
        sse_buffer: &mut SseBuffer,
        tool_call_validator: &mut ToolCallStreamValidator,
        bytes: &[u8],
    ) -> impl Stream<Item = Result<StreamChunk, CortexError>> {
        let events = match sse_buffer.push_with_max_event_bytes(bytes, MAX_SSE_EVENT_BYTES) {
            Ok(events) => events,
            Err(error) => {
                return futures::stream::iter(vec![Err(CortexError::provider(error.to_string()))]);
            }
        };
        let chunks: Vec<Result<StreamChunk, CortexError>> = events
            .into_iter()
            .flat_map(|event_text| {
                Self::parse_event_text(&event_text, request_id, tool_call_validator)
            })
            .collect();

        futures::stream::iter(chunks)
    }

    fn parse_event_text(
        event_text: &str,
        request_id: &RequestId,
        tool_call_validator: &mut ToolCallStreamValidator,
    ) -> Vec<Result<StreamChunk, CortexError>> {
        let data = event_text
            .lines()
            .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            return Vec::new();
        }

        if data.trim() == "[DONE]" {
            return tool_call_validator
                .finish_without_marker()
                .err()
                .into_iter()
                .map(Err)
                .collect();
        }

        match serde_json::from_str::<OpenAIStreamResponse>(&data) {
            Ok(parsed) => vec![Self::response_to_chunk(
                parsed,
                request_id,
                tool_call_validator,
            )],
            Err(error) => vec![Err(CortexError::provider(format!(
                "malformed OpenAI stream event: {error}"
            )))],
        }
    }

    fn response_to_chunk(
        parsed: OpenAIStreamResponse,
        request_id: &RequestId,
        tool_call_validator: &mut ToolCallStreamValidator,
    ) -> Result<StreamChunk, CortexError> {
        if !tool_call_validator.allow_incomplete_calls
            && parsed.choices.iter().any(|choice| {
                choice
                    .delta
                    .tool_calls
                    .iter()
                    .any(|call| call.id.is_invalid_type())
            })
        {
            return Err(CortexError::provider("invalid OpenAI tool-call id type"));
        }
        let choice = parsed.choices.first();
        let usage = parsed.usage.map(|usage| TokenUsage {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            cache_read_tokens: usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cached_tokens),
            cache_creation_tokens: None,
            reasoning_tokens: usage
                .completion_tokens_details
                .as_ref()
                .and_then(|d| d.reasoning_tokens),
            estimated_cost_usd: None,
        });

        let tool_calls = choice
            .map(|c| c.delta.tool_calls.as_slice())
            .unwrap_or_default();
        tool_call_validator
            .observe(tool_calls)
            .map_err(|error| rook_core::StreamValidationError::attach(error, usage.clone()))?;
        let finish_reason = choice
            .and_then(|c| c.finish_reason.as_deref())
            .and_then(parse_finish_reason);
        if tool_call_validator.allow_incomplete_calls
            && choice.is_some_and(|c| c.finish_reason.is_some())
            && finish_reason.is_none()
        {
            return Err(rook_core::StreamValidationError::attach(
                CortexError::provider("Unknown OpenAI finish_reason"),
                usage,
            ));
        }
        if finish_reason == Some(FinishReason::ToolCalls) {
            tool_call_validator
                .validate_and_reset()
                .map_err(|error| rook_core::StreamValidationError::attach(error, usage.clone()))?;
        } else if tool_call_validator.allow_incomplete_calls
            && matches!(
                finish_reason,
                Some(FinishReason::Length | FinishReason::ContentFilter)
            )
        {
            // Responses keeps partial arguments when the provider
            // declares an incomplete finish; Chat and Messages keep their contract.
            tool_call_validator.calls.clear();
            tool_call_validator.total_argument_bytes = 0;
        }

        Ok(StreamChunk {
            id: request_id.clone(),
            model: ModelId::new(parsed.model),
            delta: choice
                .and_then(|c| c.delta.content.clone())
                .unwrap_or_default(),
            thinking: choice.and_then(|c| c.delta.thinking.clone()),
            tool_calls: tool_calls
                .iter()
                .map(|tool_call| ToolCallDelta {
                    index: tool_call.index,
                    id: tool_call.id.delta(),
                    function: ToolCallFunctionDelta {
                        name: tool_call.function.name.clone(),
                        arguments: tool_call.function.arguments.clone(),
                    },
                })
                .collect(),
            finish_reason,
            usage,
        })
    }
}

#[derive(Debug, serde::Serialize)]
struct OpenAIRequest {
    model: String,
    messages: Vec<OpenAIMessage>,
    stream: bool,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<OpenAIStreamOptions>,
}

#[derive(Debug, serde::Serialize)]
struct OpenAIStreamOptions {
    include_usage: bool,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct OpenAIMessage {
    role: String,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OpenAIRequestToolCall>>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct OpenAIRequestToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: String,
    function: OpenAIRequestFunction,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct OpenAIRequestFunction {
    name: String,
    arguments: String,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIResponse {
    model: String,
    choices: Vec<OpenAIChoice>,
    usage: OpenAIUsage,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIChoice {
    message: OpenAIMessageResp,
    finish_reason: String,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIMessageResp {
    #[serde(default)]
    content: Option<String>,
    #[serde(default, alias = "reasoning_content", alias = "thinking")]
    thinking: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAIResponseToolCall>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIResponseToolCall {
    #[serde(default)]
    id: providers_core::tool_id::ToolId,
    function: OpenAIResponseFunction,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIResponseFunction {
    name: String,
    arguments: String,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    total_tokens: u32,
    #[serde(default)]
    prompt_tokens_details: Option<OpenAIPromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<OpenAICompletionTokensDetails>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIPromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAICompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIStreamResponse {
    model: String,
    choices: Vec<OpenAIStreamChoice>,
    usage: Option<OpenAIUsage>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIStreamChoice {
    delta: OpenAIStreamDelta,
    finish_reason: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIStreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default, alias = "reasoning_content", alias = "thinking")]
    thinking: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAIStreamToolCallDelta>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAIStreamToolCallDelta {
    index: u32,
    #[serde(default)]
    id: providers_core::tool_id::ToolId,
    #[serde(default)]
    function: OpenAIStreamFunctionDelta,
}

#[derive(Debug, Default, serde::Deserialize)]
struct OpenAIStreamFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Default)]
struct ToolCallStreamValidator {
    calls: BTreeMap<u32, ToolCallAssembly>,
    total_argument_bytes: usize,
    allow_incomplete_calls: bool,
}

#[derive(Debug, Default)]
struct ToolCallAssembly {
    id: Option<String>,
    name: String,
    arguments: String,
}

impl ToolCallStreamValidator {
    fn observe(&mut self, deltas: &[OpenAIStreamToolCallDelta]) -> CortexResult<()> {
        for delta in deltas {
            if delta
                .id
                .as_str()
                .is_some_and(|id| id.len() > MAX_TOOL_CALL_ID_BYTES)
            {
                return Err(CortexError::provider(format!(
                    "OpenAI stream exceeded the tool-call id limit of {MAX_TOOL_CALL_ID_BYTES} bytes"
                )));
            }
            if !self.calls.contains_key(&delta.index)
                && self.calls.len() >= MAX_TOOL_CALLS_PER_STREAM
            {
                return Err(CortexError::provider(format!(
                    "OpenAI stream exceeded the tool-call limit of {MAX_TOOL_CALLS_PER_STREAM}"
                )));
            }
            let call = self.calls.entry(delta.index).or_default();
            if let Some(id) = delta.id.delta() {
                match &call.id {
                    Some(previous) if previous != &id => {
                        return Err(CortexError::provider(format!(
                            "OpenAI stream changed tool-call identity at index {}",
                            delta.index
                        )));
                    }
                    Some(_) => {}
                    None => call.id = Some(id),
                }
            }
            if let Some(name) = &delta.function.name {
                if call.name.len().saturating_add(name.len()) > MAX_TOOL_CALL_NAME_BYTES {
                    return Err(CortexError::provider(format!(
                        "OpenAI stream exceeded the tool-call name limit of {MAX_TOOL_CALL_NAME_BYTES} bytes"
                    )));
                }
                call.name.push_str(name);
            }
            if let Some(arguments) = &delta.function.arguments {
                let total_argument_bytes =
                    self.total_argument_bytes.saturating_add(arguments.len());
                if total_argument_bytes > MAX_TOTAL_TOOL_CALL_ARGUMENT_BYTES {
                    return Err(CortexError::provider(format!(
                        "OpenAI stream exceeded the total tool-call argument limit of {MAX_TOTAL_TOOL_CALL_ARGUMENT_BYTES} bytes"
                    )));
                }
                self.total_argument_bytes = total_argument_bytes;
                call.arguments.push_str(arguments);
            }
        }
        Ok(())
    }

    fn validate_and_reset(&mut self) -> CortexResult<()> {
        let calls = std::mem::take(&mut self.calls);
        self.total_argument_bytes = 0;
        if calls.is_empty() {
            return Err(CortexError::provider(
                "OpenAI stream finished with tool_calls but no tool-call deltas",
            ));
        }
        for (index, call) in &calls {
            if call.id.as_deref().is_some_and(str::is_empty)
                || (!self.allow_incomplete_calls && call.id.is_none())
                || call.name.is_empty()
            {
                return Err(CortexError::provider(format!(
                    "OpenAI stream ended with incomplete tool-call identity at index {index}"
                )));
            }
            serde_json::from_str::<serde_json::Value>(&call.arguments).map_err(|error| {
                CortexError::provider(format!(
                    "OpenAI stream ended with invalid tool-call arguments at index {index}: {error}"
                ))
            })?;
        }
        Ok(())
    }

    fn finish_without_marker(&mut self) -> CortexResult<()> {
        if self.calls.is_empty() {
            return Ok(());
        }
        Err(CortexError::provider(
            "OpenAI stream ended before the tool_calls finish reason",
        ))
    }
}

fn parse_finish_reason(reason: &str) -> Option<FinishReason> {
    match reason {
        "stop" => Some(FinishReason::Stop),
        "length" => Some(FinishReason::Length),
        "content_filter" => Some(FinishReason::ContentFilter),
        "tool_calls" => Some(FinishReason::ToolCalls),
        _ => None,
    }
}

#[async_trait]
impl ProviderPort for OpenAIProvider {
    fn id(&self) -> &ProviderId {
        &self.config.id
    }

    fn supported_models(&self) -> &[ModelId] {
        &self.config.models
    }

    fn api_format(&self) -> ApiFormat {
        ApiFormat::OpenAI
    }

    fn is_available(&self) -> bool {
        self.oauth_token_port.is_some() || !self.config.api_key.is_empty()
    }

    async fn health_check(&self) -> HealthStatus {
        // No API key configured — surface as a yellow warning so the
        // user can still Save and add a key later via Edit.
        if !self.is_available() {
            return HealthStatus::Warning {
                provider: self.config.id.clone(),
                latency_ms: 0,
                reason: "No API key configured. You can add one later via Edit.".to_string(),
            };
        }

        let start = std::time::Instant::now();
        let probe_url = format!("{}{}", self.config.base_url, self.health_path);
        match self.send_models_request(&probe_url).await {
            Ok(resp) => {
                let latency_ms = start.elapsed().as_millis() as u64;
                let status = resp.status();
                match rook_core::probes::classify_status_code(status.as_u16()) {
                    rook_core::probes::ProbeClassification::Ok => HealthStatus::Healthy {
                        provider: self.config.id.clone(),
                        latency_ms,
                    },
                    rook_core::probes::ProbeClassification::RateLimited => HealthStatus::Warning {
                        provider: self.config.id.clone(),
                        latency_ms,
                        reason: "Rate limited, but credentials are valid".to_string(),
                    },
                    rook_core::probes::ProbeClassification::AuthRejected(code) => {
                        HealthStatus::Unhealthy {
                            provider: self.config.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: format!(
                                "auth rejected: HTTP {code} — check that your API key is valid and has access to the model"
                            ),
                        }
                    }
                    rook_core::probes::ProbeClassification::ServerError(code)
                    | rook_core::probes::ProbeClassification::ClientError(code) => {
                        HealthStatus::Unhealthy {
                            provider: self.config.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: format!("GET /models returned HTTP {code}"),
                        }
                    }
                    // Network errors are constructed by the Err arm below,
                    // not by classify_status_code — we shouldn't reach this.
                    rook_core::probes::ProbeClassification::NetworkError(_) => {
                        HealthStatus::Unhealthy {
                            provider: self.config.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: "GET /models returned an unknown status".to_string(),
                        }
                    }
                }
            }
            Err(e) => {
                let latency_ms = start.elapsed().as_millis() as u64;
                HealthStatus::Unhealthy {
                    provider: self.config.id.clone(),
                    latency_ms: Some(latency_ms),
                    error: format!("GET /models failed: {e}"),
                }
            }
        }
    }

    async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        let body = OpenAIRequest {
            model: req.model.to_string(),
            messages: req
                .messages
                .iter()
                .enumerate()
                .map(|(index, message)| Self::message_to_openai(message, &req.id, index))
                .collect(),
            stream: false,
            max_tokens: req.max_tokens,
            temperature: req.temperature,
            tools: req.tools.clone(),
            tool_choice: req.tool_choice.clone(),
            stream_options: None,
        };

        let start = std::time::Instant::now();
        let resp = self.send_chat_request(&body).await?;

        self.record_quota_headers(resp.headers()).await;

        if !resp.status().is_success() {
            let error =
                map_openai_http_error(&self.config.id, self.provider_name, resp, &self.secrets())
                    .await;
            return Err(error);
        }

        let openai_resp: OpenAIResponse = resp
            .json()
            .await
            .map_err(|e| CortexError::provider(format!("json parse failed: {e}")))?;

        let choice = openai_resp
            .choices
            .first()
            .ok_or_else(|| CortexError::provider("no choices in response"))?;

        if req.metadata.origin != "responses"
            && openai_resp.choices.iter().any(|choice| {
                choice
                    .message
                    .tool_calls
                    .iter()
                    .any(|call| call.id.as_str().is_none())
            })
        {
            return Err(CortexError::provider("missing or null OpenAI tool-call id"));
        }

        Ok(CompletionResponse {
            id: req.id.clone(),
            provider: self.config.id.clone(),
            model: ModelId::new(openai_resp.model),
            content: choice.message.content.clone().unwrap_or_default(),
            content_blocks: vec![rook_core::MessageContent::Text(
                choice.message.content.clone().unwrap_or_default(),
            )],
            thinking: choice.message.thinking.clone(),
            tool_calls: choice
                .message
                .tool_calls
                .iter()
                .map(|tool_call| rook_core::MessageToolCall {
                    id: tool_call.id.canonical(),
                    name: tool_call.function.name.clone(),
                    arguments: serde_json::from_str(&tool_call.function.arguments).unwrap_or_else(
                        |_| serde_json::Value::String(tool_call.function.arguments.clone()),
                    ),
                })
                .collect(),
            finish_reason: parse_finish_reason(&choice.finish_reason),
            usage: TokenUsage {
                prompt_tokens: openai_resp.usage.prompt_tokens,
                completion_tokens: openai_resp.usage.completion_tokens,
                total_tokens: openai_resp.usage.total_tokens,
                cache_read_tokens: openai_resp
                    .usage
                    .prompt_tokens_details
                    .as_ref()
                    .and_then(|d| d.cached_tokens),
                cache_creation_tokens: None,
                reasoning_tokens: openai_resp
                    .usage
                    .completion_tokens_details
                    .as_ref()
                    .and_then(|d| d.reasoning_tokens),
                estimated_cost_usd: None, // Cost calculated in usecase layer
            },
            latency_ms: start.elapsed().as_millis() as u64,
            cache_hit: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> CortexResult<futures::stream::BoxStream<'static, CortexResult<StreamChunk>>> {
        let body = Self::build_stream_request(req);
        let resp = self.send_stream_request(&body).await?;

        self.record_quota_headers(resp.headers()).await;

        if !resp.status().is_success() {
            let error =
                map_openai_http_error(&self.config.id, self.provider_name, resp, &self.secrets())
                    .await;
            return Err(error);
        }

        let stream = futures::stream::unfold(
            (
                resp.bytes_stream(),
                SseBuffer::new(),
                ToolCallStreamValidator {
                    allow_incomplete_calls: req.metadata.origin == "responses",
                    ..ToolCallStreamValidator::default()
                },
                req.id.clone(),
                VecDeque::<CortexResult<StreamChunk>>::new(),
                false,
            ),
            |(
                mut byte_stream,
                mut sse_buffer,
                mut tool_call_validator,
                request_id,
                mut pending,
                mut terminated,
            )| async move {
                loop {
                    if let Some(result) = pending.pop_front() {
                        if result.is_err() {
                            terminated = true;
                        }
                        return Some((
                            result,
                            (
                                byte_stream,
                                sse_buffer,
                                tool_call_validator,
                                request_id,
                                pending,
                                terminated,
                            ),
                        ));
                    }
                    if terminated {
                        return None;
                    }

                    match byte_stream.next().await {
                        Some(Ok(bytes)) => {
                            pending.extend(
                                Self::process_bytes(
                                    &request_id,
                                    &mut sse_buffer,
                                    &mut tool_call_validator,
                                    &bytes,
                                )
                                .collect::<Vec<_>>()
                                .await,
                            );
                        }
                        Some(Err(error)) => {
                            terminated = true;
                            return Some((
                                Err(CortexError::provider(format!(
                                    "stream read failed: {error}"
                                ))),
                                (
                                    byte_stream,
                                    sse_buffer,
                                    tool_call_validator,
                                    request_id,
                                    pending,
                                    terminated,
                                ),
                            ));
                        }
                        None => {
                            let validation = if sse_buffer.pending_len() > 0 {
                                Err(CortexError::provider(
                                    "OpenAI stream ended with an incomplete SSE event",
                                ))
                            } else {
                                tool_call_validator.finish_without_marker()
                            };
                            match validation {
                                Ok(()) => return None,
                                Err(error) => {
                                    terminated = true;
                                    return Some((
                                        Err(error),
                                        (
                                            byte_stream,
                                            sse_buffer,
                                            tool_call_validator,
                                            request_id,
                                            pending,
                                            terminated,
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                }
            },
        );

        Ok(Box::pin(stream))
    }
}
