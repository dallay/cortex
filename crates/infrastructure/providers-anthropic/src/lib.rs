// providers-anthropic — Anthropic API provider adapter

use async_trait::async_trait;
use futures::StreamExt;
use reqwest::Client;
use rook_core::{
    ApiFormat, CompletionRequest, CompletionResponse, FinishReason, HealthStatus, ModelId,
    ProviderPort, QuotaObservationRecorderPort, Role, StreamChunk, TokenUsage, ToolCallDelta,
    ToolCallFunctionDelta,
};

use providers_core::sanitize_body;
use serde::Deserialize;
use shared_kernel::{CortexError, CortexResult, ModelId as KModelId, ProviderId, RequestId};
use sse_stream::SseBuffer;
use std::collections::VecDeque;
use std::sync::Arc;

/// Parse Anthropic rate-limit response headers into quota observations.
///
/// `scope` carries the `anthropic-workspace-id` response header when the
/// upstream sends one, and stays `None` otherwise. That header identifies
/// the workspace attached to the request — it is NOT a guaranteed statement
/// about the level (account / workspace / key) at which the accompanying
/// limit is enforced.
pub fn parse_anthropic_rate_limit_headers(
    headers: &reqwest::header::HeaderMap,
    provider: ProviderId,
    descriptor_id: &'static str,
    observed_at: chrono::DateTime<chrono::Utc>,
) -> Vec<rook_core::QuotaObservation> {
    use rook_core::QuotaObservation;

    let scope = headers
        .get("anthropic-workspace-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let buckets = [
        ("requests", "anthropic-ratelimit-", "requests"),
        ("tokens", "anthropic-ratelimit-", "tokens"),
        ("input_tokens", "anthropic-ratelimit-", "input-tokens"),
        ("output_tokens", "anthropic-ratelimit-", "output-tokens"),
        (
            "priority_input_tokens",
            "anthropic-priority-",
            "input-tokens",
        ),
        (
            "priority_output_tokens",
            "anthropic-priority-",
            "output-tokens",
        ),
    ];
    buckets
        .into_iter()
        .filter_map(|(metric, prefix, header_metric)| {
            let limit =
                anthropic_header_number(headers, &format!("{prefix}{header_metric}-limit"))?;
            let remaining =
                anthropic_header_number(headers, &format!("{prefix}{header_metric}-remaining"))?;
            let reset_at = headers
                .get(format!("{prefix}{header_metric}-reset"))
                .and_then(|value| value.to_str().ok())
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&chrono::Utc));
            Some(QuotaObservation {
                provider_id: descriptor_id.to_string(),
                provider: provider.clone(),
                connection_id: None,
                metric: metric.to_string(),
                source: "response_headers".to_string(),
                scope: scope.clone(),
                window: Some("minute".to_string()),
                limit: Some(limit),
                remaining: Some(remaining),
                reset_at,
                reset_after_milliseconds: None,
                observed_at,
            })
        })
        .collect()
}

fn anthropic_header_number(headers: &reqwest::header::HeaderMap, name: &str) -> Option<f64> {
    let value = headers.get(name)?.to_str().ok()?.parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn map_anthropic_finish_reason(reason: &str) -> Option<FinishReason> {
    match reason {
        "end_turn" | "stop_sequence" | "pause_turn" => Some(FinishReason::Stop),
        "max_tokens" => Some(FinishReason::Length),
        "tool_use" => Some(FinishReason::ToolCalls),
        "refusal" => Some(FinishReason::ContentFilter),
        _ => None,
    }
}

/// Non-streaming response body from Anthropic API
#[derive(Debug, Deserialize)]
struct AnthropicNonStreamResponse {
    model: String,
    #[serde(default)]
    stop_reason: Option<String>,
    content: Vec<AnthropicNonStreamContentBlock>,
    usage: AnthropicNonStreamUsage,
}

/// A single response content block. Only `type` is required: `text` blocks
/// carry `text`, `tool_use` blocks carry `id`/`name`/`input`, anything else
/// (e.g. `image`, `redacted_thinking`) is skipped instead of failing the
/// whole response.
#[derive(Debug, Deserialize)]
struct AnthropicNonStreamContentBlock {
    #[serde(rename = "type")]
    block_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    id: providers_core::tool_id::ToolId,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct AnthropicNonStreamUsage {
    input_tokens: u32,
    output_tokens: u32,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
}

/// Anthropic streaming request body
#[derive(Debug, serde::Serialize)]
struct AnthropicStreamRequest {
    model: String,
    messages: Vec<AnthropicWireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    stream: bool,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
}

/// Wire message with STRUCTURED content blocks (text / tool_use / tool_result).
/// The previous `content: String` shape silently dropped every tool block.
#[derive(Debug, serde::Serialize)]
struct AnthropicWireMessage {
    role: String,
    content: Vec<AnthropicWireBlock>,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicWireBlock {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: Vec<AnthropicWireBlock>,
    },
}

/// Map one domain content value to a wire block. Empty text is dropped
/// (Anthropic rejects empty text blocks).
fn domain_content_to_wire(content: &rook_core::MessageContent) -> Option<AnthropicWireBlock> {
    match content {
        rook_core::MessageContent::Text(text) if text.is_empty() => None,
        rook_core::MessageContent::Text(text) => {
            Some(AnthropicWireBlock::Text { text: text.clone() })
        }
        rook_core::MessageContent::ToolUse { id, name, input } => {
            Some(AnthropicWireBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            })
        }
        rook_core::MessageContent::ToolResult {
            tool_use_id,
            content,
        } => Some(AnthropicWireBlock::ToolResult {
            tool_use_id: tool_use_id.clone(),
            content: content.iter().filter_map(domain_content_to_wire).collect(),
        }),
    }
}

/// Build Anthropic wire messages from a domain request. System/developer
/// messages are extracted (returned separately); user/assistant messages keep
/// text AND tool blocks. A message that ends up block-less is dropped
/// (Anthropic rejects empty content arrays).
fn build_wire_messages(req: &CompletionRequest) -> Vec<AnthropicWireMessage> {
    req.messages
        .iter()
        .filter(|m| matches!(m.role, Role::User | Role::Assistant))
        .filter_map(|m| {
            let mut blocks: Vec<AnthropicWireBlock> = Vec::new();
            if let Some(block) = domain_content_to_wire(&m.content) {
                // A bare ToolUse content block would duplicate message.tool_calls;
                // prefer the explicit tool_calls list when both describe tools.
                let content_is_tool_use =
                    matches!(m.content, rook_core::MessageContent::ToolUse { .. });
                if !(content_is_tool_use && !m.tool_calls.is_empty()) {
                    blocks.push(block);
                }
            }
            for call in &m.tool_calls {
                blocks.push(AnthropicWireBlock::ToolUse {
                    id: call.id.clone().unwrap_or_default(),
                    name: call.name.clone(),
                    input: call.arguments.clone(),
                });
            }
            if blocks.is_empty() {
                return None;
            }
            Some(AnthropicWireMessage {
                role: match m.role {
                    Role::User => "user".to_string(),
                    _ => "assistant".to_string(),
                },
                content: blocks,
            })
        })
        .collect()
}

/// SSE event types from Anthropic API
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum AnthropicStreamEvent {
    #[serde(rename = "content_block_delta")]
    ContentBlockDelta { index: u32, delta: AnthropicDelta },
    #[serde(rename = "message_delta")]
    MessageDelta {
        delta: AnthropicMessageDeltaDetails,
        usage: AnthropicMessageDeltaUsage,
    },
    #[serde(rename = "error")]
    Error { error: AnthropicErrorDetail },
    #[serde(rename = "message_start")]
    MessageStart {
        #[serde(default)]
        message: Option<AnthropicStreamMessage>,
    },
    #[serde(rename = "content_block_start")]
    ContentBlockStart {
        index: u32,
        content_block: AnthropicContentBlockStart,
    },
    #[serde(rename = "content_block_stop")]
    ContentBlockStop { index: u32 },
    #[serde(rename = "message_stop")]
    MessageStop,
    #[serde(rename = "ping")]
    Ping,
}

/// Delta payload: text fragments or tool-argument JSON fragments. Untagged so
/// a new delta shape fails open (skipped below) instead of discarding the
/// whole event in `serde` — the previous `text`-only struct silently dropped
/// every `input_json_delta`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AnthropicDelta {
    Text { text: String },
    InputJson { partial_json: String },
}

#[derive(Debug, Deserialize)]
struct AnthropicMessageDeltaDetails {
    #[serde(default)]
    stop_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AnthropicMessageDeltaUsage {
    #[serde(default)]
    output_tokens: u32,
    #[serde(default)]
    input_tokens: Option<u32>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct AnthropicStreamMessage {
    usage: AnthropicMessageDeltaUsage,
}

#[derive(Debug, Deserialize)]
struct AnthropicErrorDetail {
    #[serde(rename = "type")]
    error_type: String,
    message: String,
}

#[derive(Debug, Deserialize)]
struct AnthropicContentBlockStart {
    #[serde(rename = "type")]
    block_type: String,
    /// Present when a `tool_use` block starts.
    #[serde(default)]
    id: providers_core::tool_id::ToolId,
    /// Present when a `tool_use` block starts.
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_initial_input")]
    input: Option<serde_json::Value>,
}

fn normalize_tool_id(id: &providers_core::tool_id::ToolId, responses: bool) -> Option<String> {
    if responses {
        // An explicit null must reach Responses validation as an invalid ID,
        // not as an omission eligible for ID generation.
        id.canonical()
    } else {
        id.as_str().map(str::to_owned)
    }
}

fn deserialize_initial_input<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    // Distinguish omitted input from input:null to reject the latter.
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Debug)]
struct TrackedToolUse {
    index: u32,
    id: Option<String>,
    name: Option<String>,
    initial_input: Option<String>,
    received_deltas: bool,
    closed: bool,
}

/// Tracks `tool_use` blocks seen during one stream so the final chunk can
/// carry a tool summary (the transport turns it into `content_block_stop`
/// events). Text-only streams leave this empty and behave exactly as before.
#[derive(Debug, Default)]
struct ToolUseTracker {
    tools: Vec<TrackedToolUse>,
    initial_usage: Option<AnthropicMessageDeltaUsage>,
    argument_bytes: usize,
    responses: bool,
}

#[derive(Debug, Clone)]
pub struct AnthropicProviderConfig {
    pub id: ProviderId,
    /// Canonical descriptor id of the provider this connection represents.
    pub provider_id: &'static str,
    pub api_key: String,
    pub base_url: String,
    pub models: Vec<KModelId>,
    pub timeout_secs: u64,
}

pub struct AnthropicProvider {
    config: AnthropicProviderConfig,
    client: Client,
    quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    chat_path: String,
}

/// Map an Anthropic HTTP error response to a typed `CortexError`.
///
/// Reads `Retry-After` header for 429 and sanitizes the body to prevent leakage.
async fn map_anthropic_http_error(
    provider_id: &ProviderId,
    resp: reqwest::Response,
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
    let sanitized = sanitize_body(&raw_body);

    match status.as_u16() {
        401 => CortexError::auth_failed("Anthropic authentication failed"),
        429 => {
            let retry_secs = retry_after.unwrap_or(60);
            if let Some(reset) = reset_at {
                CortexError::rate_limited_with_reset(provider_id.clone(), retry_secs, reset)
            } else {
                CortexError::rate_limited(provider_id.clone(), retry_secs)
            }
        }
        400 => CortexError::invalid_request(sanitized),
        _ => CortexError::provider(format!("Anthropic error {status}: {sanitized}")),
    }
}

impl AnthropicProvider {
    pub fn new(config: AnthropicProviderConfig) -> anyhow::Result<Arc<Self>> {
        Self::new_with_quota_recorder(config, None)
    }

    pub fn new_with_quota_recorder(
        config: AnthropicProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::new_with_quota_recorder_and_endpoint_policy(config, quota_recorder, None)
    }

    pub fn new_with_endpoint_policy(
        config: AnthropicProviderConfig,
        policy: rook_core::EndpointPolicy,
    ) -> anyhow::Result<Arc<Self>> {
        Self::new_with_quota_recorder_and_endpoint_policy(config, None, Some(policy))
    }

    pub fn new_with_quota_recorder_and_endpoint_policy(
        config: AnthropicProviderConfig,
        quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        endpoint_policy: Option<rook_core::EndpointPolicy>,
    ) -> anyhow::Result<Arc<Self>> {
        let mut builder = Client::builder()
            .timeout(std::time::Duration::from_secs(config.timeout_secs))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(policy) = endpoint_policy {
            let endpoint =
                providers_core::endpoint_resolver::resolver_for_url(policy, &config.base_url)?;
            builder = builder.no_proxy().dns_resolver(endpoint.resolver);
            if let Some((host, addresses)) = endpoint.literal {
                builder = builder.resolve_to_addrs(&host, &addresses);
            }
        }
        let client = builder.build()?;
        let chat_path = rook_core::descriptor_by_id(config.provider_id).map_or_else(
            || "/v1/messages".to_string(),
            |descriptor| descriptor.paths.chat.to_string(),
        );
        Ok(Arc::new(Self {
            config,
            client,
            quota_recorder,
            chat_path,
        }))
    }

    /// Configure the message endpoint from the provider descriptor.
    pub fn with_chat_path(self: Arc<Self>, path: &str) -> Arc<Self> {
        Arc::new(Self {
            config: self.config.clone(),
            client: self.client.clone(),
            quota_recorder: self.quota_recorder.clone(),
            chat_path: path.to_string(),
        })
    }

    async fn record_quota_headers(&self, headers: &reqwest::header::HeaderMap) {
        let Some(recorder) = self.quota_recorder.as_ref() else {
            return;
        };
        let observations = parse_anthropic_rate_limit_headers(
            headers,
            self.config.id.clone(),
            self.config.provider_id,
            chrono::Utc::now(),
        );
        if let Err(error) = recorder.record_observations(observations).await {
            tracing::warn!(%error, "failed to record Anthropic quota observations");
        }
    }

    /// Convert domain tool declarations (OpenAI function shape) into the native
    /// Anthropic wire shape. Already-native declarations pass through unchanged,
    /// so this is idempotent.
    fn normalize_tools(tools: Option<serde_json::Value>) -> Option<serde_json::Value> {
        let Some(serde_json::Value::Array(items)) = tools else {
            return tools;
        };
        let native: Vec<serde_json::Value> = items
            .into_iter()
            .map(|tool| {
                let function = &tool["function"];
                let has_function_shape = function.get("name").is_some();
                if !has_function_shape {
                    return tool;
                }
                let mut out = serde_json::json!({
                    "name": function["name"],
                    "input_schema": function.get("parameters").cloned().unwrap_or(serde_json::json!({"type": "object"})),
                });
                if let Some(description) = function.get("description") {
                    out["description"] = description.clone();
                }
                if let Some(cache_control) = tool.get("cache_control") {
                    out["cache_control"] = cache_control.clone();
                }
                out
            })
            .collect();
        Some(serde_json::Value::Array(native))
    }

    /// Convert domain `tool_choice` (string or OpenAI function form) into the
    /// native Anthropic wire shape. Native objects pass through unchanged.
    fn normalize_tool_choice(
        choice: Option<serde_json::Value>,
    ) -> CortexResult<Option<serde_json::Value>> {
        let Some(choice) = choice else {
            return Ok(None);
        };
        Ok(Some(match &choice {
            serde_json::Value::String(s) => match s.as_str() {
                "auto" => serde_json::json!({"type": "auto"}),
                "none" => serde_json::json!({"type": "none"}),
                "required" => serde_json::json!({"type": "any"}),
                _ => choice,
            },
            serde_json::Value::Object(obj) => {
                if obj.get("type").and_then(|t| t.as_str()) == Some("function") {
                    let name = obj
                        .get("function")
                        .and_then(|function| function.as_object())
                        .and_then(|function| function.get("name"))
                        .and_then(|name| name.as_str())
                        .ok_or_else(|| {
                            CortexError::invalid_request(
                                "function tool_choice requires a function object with a string name",
                            )
                        })?;
                    serde_json::json!({"type": "tool", "name": name})
                } else {
                    choice
                }
            }
            _ => choice,
        }))
    }

    fn build_stream_request(req: &CompletionRequest) -> CortexResult<AnthropicStreamRequest> {
        let system_text = Self::extract_system_messages(req);
        Ok(AnthropicStreamRequest {
            model: req.model.to_string(),
            messages: build_wire_messages(req),
            system: system_text,
            stream: true,
            max_tokens: req.max_tokens.or(Some(4096)),
            temperature: req.temperature,
            tools: Self::normalize_tools(req.tools.clone()),
            tool_choice: Self::normalize_tool_choice(req.tool_choice.clone())?,
        })
    }

    fn extract_system_messages(req: &CompletionRequest) -> Option<String> {
        let parts: Vec<&str> = req
            .messages
            .iter()
            .filter(|m| matches!(m.role, Role::System | Role::Developer))
            .map(|m| m.content.as_text())
            .collect();

        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }

    async fn send_stream_request(
        &self,
        body: &AnthropicStreamRequest,
    ) -> CortexResult<reqwest::Response> {
        self.client
            .post(format!("{}{}", self.config.base_url, self.chat_path))
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| CortexError::provider(format!("request failed: {e}")))
    }

    fn process_bytes(
        request_id: &RequestId,
        model: &ModelId,
        sse_buffer: &mut SseBuffer,
        tracker: &mut ToolUseTracker,
        bytes: &[u8],
    ) -> Vec<Result<StreamChunk, CortexError>> {
        let events = match sse_buffer.push_with_max_event_bytes(bytes, 2 * 1024 * 1024) {
            Ok(events) => events,
            Err(sse_stream::SseBufferError::EventTooLarge { .. }) => {
                return vec![Err(CortexError::provider(
                    "Anthropic SSE event limit exceeded",
                ))]
            }
            Err(error) => {
                return vec![Err(CortexError::provider(format!(
                    "Anthropic SSE event rejected: {error}"
                )))]
            }
        };
        events
            .into_iter()
            .flat_map(|event_text| Self::parse_event_text(&event_text, request_id, model, tracker))
            .collect()
    }

    fn parse_event_text(
        event_text: &str,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Vec<Result<StreamChunk, CortexError>> {
        if tracker.responses {
            let data = event_text
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|line| line.strip_prefix(' ').unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n");
            if data.trim().is_empty() {
                return vec![];
            }
            let value = match serde_json::from_str::<serde_json::Value>(&data) {
                Ok(value) => value,
                Err(_) => {
                    return vec![Err(CortexError::provider(
                        "Invalid Anthropic SSE JSON event",
                    ))]
                }
            };
            let Some(event_type) = value.get("type").and_then(serde_json::Value::as_str) else {
                return vec![Err(CortexError::provider(
                    "Invalid Anthropic SSE JSON event",
                ))];
            };
            let known_event = matches!(
                event_type,
                "content_block_delta"
                    | "message_delta"
                    | "error"
                    | "message_start"
                    | "content_block_start"
                    | "content_block_stop"
                    | "message_stop"
                    | "ping"
            );
            if !known_event {
                return vec![];
            }
            if event_type == "content_block_delta" {
                let Some(delta_type) = value
                    .get("delta")
                    .and_then(|delta| delta.get("type"))
                    .and_then(serde_json::Value::as_str)
                else {
                    return vec![Err(CortexError::provider(
                        "Invalid Anthropic SSE JSON event",
                    ))];
                };
                if !matches!(delta_type, "text_delta" | "input_json_delta") {
                    return vec![];
                }
            }
            return match serde_json::from_value::<AnthropicStreamEvent>(value) {
                Ok(parsed) => Self::event_to_chunk(parsed, request_id, model, tracker)
                    .into_iter()
                    .collect(),
                Err(_) => vec![Err(CortexError::provider(
                    "Invalid Anthropic SSE JSON event",
                ))],
            };
        }
        event_text
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter(|line| !line.trim().is_empty())
            .filter_map(|data_line| serde_json::from_str::<AnthropicStreamEvent>(data_line).ok())
            .filter_map(|parsed| Self::event_to_chunk(parsed, request_id, model, tracker))
            .collect()
    }

    fn tool_summary_chunk(
        request_id: &RequestId,
        model: &ModelId,
        tracker: &ToolUseTracker,
        delta: &AnthropicMessageDeltaDetails,
        usage: &AnthropicMessageDeltaUsage,
    ) -> StreamChunk {
        StreamChunk {
            id: request_id.clone(),
            model: model.clone(),
            delta: String::new(),
            thinking: None,
            tool_calls: tracker
                .tools
                .iter()
                // Raw absent/null stop_reason denotes usage only, not a replay
                // of completed tool blocks. Explicit unknown reasons are errors.
                .filter(|_| !tracker.responses || delta.stop_reason.is_some())
                .map(|tool| ToolCallDelta {
                    index: tool.index,
                    id: tool.id.clone(),
                    function: ToolCallFunctionDelta {
                        // Responses already received the name at block_start. Repeating it
                        // without an upstream ID would alter the generated call identity.
                        name: if tracker.responses {
                            None
                        } else {
                            tool.name.clone()
                        },
                        arguments: None,
                    },
                })
                .collect(),
            finish_reason: delta
                .stop_reason
                .as_deref()
                .and_then(map_anthropic_finish_reason)
                .or_else(|| (!tracker.responses).then_some(FinishReason::Stop)),
            usage: Some(TokenUsage {
                prompt_tokens: usage.input_tokens.unwrap_or(0),
                completion_tokens: usage.output_tokens,
                total_tokens: usage
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(usage.output_tokens),
                cache_read_tokens: usage.cache_read_input_tokens,
                cache_creation_tokens: usage.cache_creation_input_tokens,
                reasoning_tokens: None,
                estimated_cost_usd: None,
            }),
        }
    }

    fn event_to_chunk(
        event: AnthropicStreamEvent,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        match event {
            AnthropicStreamEvent::MessageStart { message } => {
                Self::message_start_chunk(message, request_id, model, tracker)
            }
            AnthropicStreamEvent::ContentBlockStart {
                index,
                content_block,
            } => Self::content_block_start_chunk(index, content_block, request_id, model, tracker),
            AnthropicStreamEvent::ContentBlockDelta { index, delta } => match delta {
                AnthropicDelta::Text { text } => {
                    Some(Ok(Self::base_chunk(request_id, model, text, vec![])))
                }
                AnthropicDelta::InputJson { partial_json } => {
                    Self::input_json_chunk(index, partial_json, request_id, model, tracker)
                }
            },
            AnthropicStreamEvent::ContentBlockStop { index } => {
                Self::content_block_stop_chunk(index, request_id, model, tracker)
            }
            AnthropicStreamEvent::MessageDelta { delta, usage } => {
                Self::message_delta_chunk(delta, usage, request_id, model, tracker)
            }
            AnthropicStreamEvent::Error { error } => Some(Err(CortexError::provider(format!(
                "Anthropic error: {} - {}",
                error.error_type, error.message
            )))),
            _ => None,
        }
    }

    fn base_chunk(
        request_id: &RequestId,
        model: &ModelId,
        delta: String,
        tool_calls: Vec<ToolCallDelta>,
    ) -> StreamChunk {
        StreamChunk {
            id: request_id.clone(),
            model: model.clone(),
            delta,
            thinking: None,
            tool_calls,
            finish_reason: None,
            usage: None,
        }
    }

    fn message_start_chunk(
        message: Option<AnthropicStreamMessage>,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        tracker.initial_usage = message.map(|message| message.usage);
        if !tracker.responses {
            return None;
        }
        // A usage snapshot is a successful domain chunk and commits Responses
        // selection, even before content. Retain it for later usage merging.
        tracker.initial_usage.as_ref().map(|usage| {
            Ok(Self::tool_summary_chunk(
                request_id,
                model,
                tracker,
                &AnthropicMessageDeltaDetails { stop_reason: None },
                usage,
            ))
        })
    }

    fn content_block_start_chunk(
        index: u32,
        content_block: AnthropicContentBlockStart,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        // Legacy parsing ignored events with non-string IDs.
        if !tracker.responses && content_block.id.is_invalid_type() {
            return None;
        }
        if content_block.block_type != "tool_use" {
            return None;
        }
        let id = normalize_tool_id(&content_block.id, tracker.responses);
        if tracker.tools.len() >= 64 {
            return Some(Err(CortexError::provider(
                "Anthropic stream exceeded the limit of 64 tool calls",
            )));
        }
        if tracker.tools.iter().any(|tool| tool.index == index)
            || id
                .as_ref()
                .is_some_and(|id| id.len() > 256 || id.chars().any(char::is_control))
            || content_block
                .name
                .as_ref()
                .is_some_and(|name| name.len() > 4096)
            || content_block
                .input
                .as_ref()
                .is_some_and(|input| !input.is_object())
        {
            return Some(Err(CortexError::provider(
                "Invalid Anthropic tool_use start",
            )));
        }
        let initial_input = content_block.input.map(|input| input.to_string());
        let argument_bytes = tracker
            .argument_bytes
            .saturating_add(initial_input.as_ref().map_or(0, String::len));
        if argument_bytes > 1024 * 1024 {
            return Some(Err(CortexError::provider(
                "Anthropic tool argument limit exceeded",
            )));
        }
        tracker.argument_bytes = argument_bytes;
        tracker.tools.push(TrackedToolUse {
            index,
            id: id.clone(),
            name: content_block.name.clone(),
            initial_input,
            received_deltas: false,
            closed: false,
        });
        Some(Ok(Self::base_chunk(
            request_id,
            model,
            String::new(),
            vec![ToolCallDelta {
                index,
                id,
                function: ToolCallFunctionDelta {
                    name: content_block.name,
                    arguments: None,
                },
            }],
        )))
    }

    fn input_json_chunk(
        index: u32,
        partial_json: String,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        let Some(tool) = tracker
            .tools
            .iter_mut()
            .find(|tool| tool.index == index && !tool.closed)
        else {
            return Some(Err(CortexError::provider(
                "Anthropic tool delta without an open block",
            )));
        };
        let discarded_bytes = tool.initial_input.as_ref().map_or(0, String::len);
        let argument_bytes = tracker
            .argument_bytes
            .saturating_sub(discarded_bytes)
            .saturating_add(partial_json.len());
        if argument_bytes > 1024 * 1024 {
            return Some(Err(CortexError::provider(
                "Anthropic tool argument limit exceeded",
            )));
        }
        tracker.argument_bytes = argument_bytes;
        tool.initial_input = None;
        tool.received_deltas = true;
        Some(Ok(Self::base_chunk(
            request_id,
            model,
            String::new(),
            vec![ToolCallDelta {
                index,
                id: None,
                function: ToolCallFunctionDelta {
                    name: None,
                    arguments: Some(partial_json),
                },
            }],
        )))
    }

    fn content_block_stop_chunk(
        index: u32,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        let tool = tracker.tools.iter_mut().find(|tool| tool.index == index)?;
        tool.closed = true;
        if tool.received_deltas {
            return None;
        }
        let arguments = tool.initial_input.take()?;
        Some(Ok(Self::base_chunk(
            request_id,
            model,
            String::new(),
            vec![ToolCallDelta {
                index,
                id: None,
                function: ToolCallFunctionDelta {
                    name: None,
                    arguments: Some(arguments),
                },
            }],
        )))
    }

    fn message_delta_chunk(
        delta: AnthropicMessageDeltaDetails,
        mut usage: AnthropicMessageDeltaUsage,
        request_id: &RequestId,
        model: &ModelId,
        tracker: &mut ToolUseTracker,
    ) -> Option<Result<StreamChunk, CortexError>> {
        // Preserve legacy skipping of a message_delta without stop_reason.
        if !tracker.responses && delta.stop_reason.is_none() {
            return None;
        }
        if let Some(initial) = tracker.initial_usage.as_ref() {
            usage.input_tokens = usage.input_tokens.or(initial.input_tokens);
            usage.cache_read_input_tokens = usage
                .cache_read_input_tokens
                .or(initial.cache_read_input_tokens);
            usage.cache_creation_input_tokens = usage
                .cache_creation_input_tokens
                .or(initial.cache_creation_input_tokens);
        }
        let chunk = Self::tool_summary_chunk(request_id, model, tracker, &delta, &usage);
        if tracker.responses && delta.stop_reason.is_some() && chunk.finish_reason.is_none() {
            return Some(Err(rook_core::StreamValidationError::attach(
                CortexError::provider("Unknown Anthropic stop_reason"),
                chunk.usage,
            )));
        }
        if tracker.responses {
            // Subsequent partial snapshots inherit the latest accepted counters,
            // including explicit zeros, rather than the message_start counters.
            tracker.initial_usage = Some(usage);
        }
        Some(Ok(chunk))
    }
}

#[async_trait]
impl ProviderPort for AnthropicProvider {
    fn id(&self) -> &ProviderId {
        &self.config.id
    }
    fn supported_models(&self) -> &[KModelId] {
        &self.config.models
    }
    fn api_format(&self) -> ApiFormat {
        ApiFormat::Anthropic
    }
    fn is_available(&self) -> bool {
        !self.config.api_key.is_empty()
    }

    async fn health_check(&self) -> HealthStatus {
        HealthStatus::Unknown {
            provider: self.config.id.clone(),
            reason: "health_check_not_supported".to_string(),
        }
    }

    async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        // Extract system/developer messages into the top-level `system` field.
        // The Anthropic Messages API does not accept role:"system" inside the messages array.
        let system_text: Option<String> = {
            let parts: Vec<&str> = req
                .messages
                .iter()
                .filter(|m| matches!(m.role, Role::System | Role::Developer))
                .map(|m| m.content.as_text())
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        };
        let body = AnthropicStreamRequest {
            model: req.model.to_string(),
            messages: build_wire_messages(req),
            system: system_text,
            stream: false,
            max_tokens: req.max_tokens.or(Some(4096)), // SC-08: default max_tokens
            temperature: req.temperature,
            tools: Self::normalize_tools(req.tools.clone()),
            tool_choice: Self::normalize_tool_choice(req.tool_choice.clone())?,
        };

        let start = std::time::Instant::now();
        let resp = self
            .client
            .post(format!("{}{}", self.config.base_url, self.chat_path))
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| CortexError::provider(format!("request failed: {e}")))?;

        self.record_quota_headers(resp.headers()).await;

        if !resp.status().is_success() {
            return Err(map_anthropic_http_error(&self.config.id, resp).await);
        }

        let anthropic_resp: AnthropicNonStreamResponse = resp
            .json()
            .await
            .map_err(|e| CortexError::provider(format!("json parse failed: {e}")))?;

        if req.metadata.origin != "responses"
            && anthropic_resp
                .content
                .iter()
                .any(|block| block.id.is_invalid_type())
        {
            return Err(CortexError::provider("invalid Anthropic tool-call id type"));
        }

        // Preserve text AND tool_use blocks. Unknown block types are skipped
        // (never fail the whole response because of one block).
        let mut text_parts: Vec<String> = Vec::new();
        let mut content_blocks: Vec<rook_core::MessageContent> = Vec::new();
        let mut tool_calls: Vec<rook_core::MessageToolCall> = Vec::new();
        for block in anthropic_resp.content {
            match block.block_type.as_str() {
                "text" => {
                    let text = block.text.unwrap_or_default();
                    text_parts.push(text.clone());
                    if !text.is_empty() {
                        content_blocks.push(rook_core::MessageContent::Text(text));
                    }
                }
                "tool_use" => {
                    let canonical_id =
                        normalize_tool_id(&block.id, req.metadata.origin == "responses");
                    let id = canonical_id.clone().unwrap_or_default();
                    let name = block.name.unwrap_or_default();
                    let input = block.input.unwrap_or(serde_json::Value::Null);
                    tool_calls.push(rook_core::MessageToolCall {
                        id: if req.metadata.origin == "responses" {
                            canonical_id
                        } else {
                            Some(id.clone())
                        },
                        name: name.clone(),
                        arguments: input.clone(),
                    });
                    content_blocks.push(rook_core::MessageContent::ToolUse { id, name, input });
                }
                _ => continue,
            }
        }
        let text = text_parts.concat();

        Ok(CompletionResponse {
            id: req.id.clone(),
            provider: self.config.id.clone(),
            model: ModelId::new(anthropic_resp.model),
            content: text,
            content_blocks,
            thinking: None,
            tool_calls,
            finish_reason: anthropic_resp
                .stop_reason
                .as_deref()
                .and_then(map_anthropic_finish_reason)
                .or_else(|| (req.metadata.origin != "responses").then_some(FinishReason::Stop)),
            usage: TokenUsage {
                prompt_tokens: anthropic_resp.usage.input_tokens,
                completion_tokens: anthropic_resp.usage.output_tokens,
                total_tokens: anthropic_resp.usage.input_tokens
                    + anthropic_resp.usage.output_tokens,
                cache_read_tokens: anthropic_resp.usage.cache_read_input_tokens,
                cache_creation_tokens: anthropic_resp.usage.cache_creation_input_tokens,
                reasoning_tokens: None,
                estimated_cost_usd: None,
            },
            latency_ms: start.elapsed().as_millis() as u64,
            cache_hit: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> CortexResult<futures::stream::BoxStream<'static, CortexResult<StreamChunk>>> {
        let body = Self::build_stream_request(req)?;
        let resp = self.send_stream_request(&body).await?;

        // Check HTTP status before processing the stream
        if !resp.status().is_success() {
            return Err(map_anthropic_http_error(&self.config.id, resp).await);
        }

        let request_id = req.id.clone();
        let model = req.model.clone();
        let stream = futures::stream::unfold(
            (
                resp.bytes_stream(),
                SseBuffer::new(),
                ToolUseTracker {
                    responses: req.metadata.origin == "responses",
                    ..ToolUseTracker::default()
                },
                VecDeque::<CortexResult<StreamChunk>>::new(),
                false,
            ),
            move |(mut bytes, mut buffer, mut tracker, mut pending, mut terminated)| {
                let request_id = request_id.clone();
                let model = model.clone();
                async move {
                    loop {
                        if terminated {
                            return None;
                        }
                        if let Some(result) = pending.pop_front() {
                            terminated = tracker.responses && result.is_err();
                            return Some((result, (bytes, buffer, tracker, pending, terminated)));
                        }
                        // Drain one HTTP frame before polling another: no background
                        // producer or queue accumulating across upstream reads.
                        match bytes.next().await {
                            Some(Ok(chunk)) => pending.extend(Self::process_bytes(
                                &request_id,
                                &model,
                                &mut buffer,
                                &mut tracker,
                                &chunk,
                            )),
                            Some(Err(error)) => {
                                return Some((
                                    Err(CortexError::provider(format!(
                                        "stream read failed: {error}"
                                    ))),
                                    (bytes, buffer, tracker, pending, true),
                                ));
                            }
                            None => {
                                if tracker.responses && buffer.pending_len() > 0 {
                                    return Some((
                                        Err(CortexError::provider(
                                            "Anthropic stream ended with an incomplete SSE event",
                                        )),
                                        (bytes, buffer, tracker, pending, true),
                                    ));
                                }
                                return None;
                            }
                        }
                    }
                }
            },
        );

        Ok(Box::pin(stream))
    }
}
