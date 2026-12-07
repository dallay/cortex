//! Inference `ProviderPort` implementation backed by linked OpenAI Codex OAuth accounts.
//!
//! Sends requests to `https://chatgpt.com/backend-api/codex/responses` using
//! SSE-first Responses API framing (`store: false`, `stream: true`) with
//! automatic OAuth token refresh via `CodexProfileStore::valid_credentials`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use reqwest::{redirect::Policy, Client, Url};
use rook_core::{
    ApiFormat, CapabilityEvidence, CapabilityState, CompletionRequest, CompletionResponse,
    ContextEvidence, FinishReason, HealthStatus, MessageContent, MessageToolCall,
    ModelCapabilities, ProviderPort, Role, StreamChunk, TokenUsage, ToolCallDelta,
    ToolCallFunctionDelta,
};
use serde_json::{json, Value};
use shared_kernel::{CortexError, CortexResult, ModelId, ProviderId, RequestId};

use super::CodexProfileStore;

pub const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
pub const CODEX_MODELS_URL: &str = "https://chatgpt.com/backend-api/codex/models";
const CODEX_ORIGINATOR: &str = "codex_cli_rs";
const DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";
const DEFAULT_CONTEXT_TOKENS: u64 = 400_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

pub fn codex_provider_id(account_id: &str) -> ProviderId {
    ProviderId::new(rook_core::codex_accounts::codex_provider_id_str(account_id))
}

pub fn default_codex_models() -> Vec<ModelId> {
    rook_core::codex_accounts::DEFAULT_CODEX_MODEL_IDS
        .iter()
        .map(|id| ModelId::new(*id))
        .collect()
}

pub fn strip_codex_model_prefix(model: &str) -> &str {
    model
        .strip_prefix("cx/")
        .or_else(|| model.strip_prefix("codex/"))
        .or_else(|| model.strip_prefix("openai-codex/"))
        .unwrap_or(model)
}

pub struct CodexProvider {
    id: ProviderId,
    account_id: String,
    store: Arc<CodexProfileStore>,
    http: Client,
    responses_url: Url,
    models_url: Url,
    models: Vec<ModelId>,
}

impl CodexProvider {
    pub fn new(store: Arc<CodexProfileStore>, account_id: String) -> anyhow::Result<Self> {
        let http = Client::builder()
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            id: codex_provider_id(&account_id),
            account_id,
            store,
            http,
            responses_url: Url::parse(CODEX_RESPONSES_URL)?,
            models_url: Url::parse(CODEX_MODELS_URL)?,
            models: default_codex_models(),
        })
    }

    fn build_responses_payload(req: &CompletionRequest) -> Value {
        let model = strip_codex_model_prefix(req.model.as_str());
        let mut instructions_parts: Vec<String> = Vec::new();
        let mut input_items: Vec<Value> = Vec::new();

        for (msg_index, msg) in req.messages.iter().enumerate() {
            match (&msg.role, &msg.content) {
                (Role::System | Role::Developer, content) => {
                    let text = content.as_text().trim();
                    if !text.is_empty() {
                        instructions_parts.push(text.to_owned());
                    }
                }
                (
                    _,
                    MessageContent::ToolResult {
                        tool_use_id,
                        content,
                    },
                ) => {
                    let output: String = content.iter().map(|p| p.as_text()).collect();
                    input_items.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_use_id,
                        "output": output,
                    }));
                }
                (Role::Assistant, content) => {
                    let text = content.as_text();
                    if !text.is_empty() {
                        input_items.push(json!({
                            "type": "message",
                            "role": "assistant",
                            "content": [{ "type": "output_text", "text": text }],
                        }));
                    }
                    for (call_index, call) in msg.tool_calls.iter().enumerate() {
                        let call_id = call.id.clone().unwrap_or_else(|| {
                            format!("call_{}_{}_{}", req.id, msg_index, call_index)
                        });
                        let arguments = serde_json::to_string(&call.arguments)
                            .unwrap_or_else(|_| "{}".to_owned());
                        input_items.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": call.name,
                            "arguments": arguments,
                        }));
                    }
                }
                (Role::User, content) => {
                    let text = content.as_text();
                    input_items.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": [{ "type": "input_text", "text": text }],
                    }));
                }
            }
        }

        let instructions = if instructions_parts.is_empty() {
            DEFAULT_INSTRUCTIONS.to_owned()
        } else {
            instructions_parts.join("\n\n")
        };

        let mut payload = json!({
            "model": model,
            "instructions": instructions,
            "input": input_items,
            "store": false,
            "stream": true,
        });

        if let Some(tools) = req.tools.as_ref().and_then(convert_tools_to_responses) {
            payload["tools"] = tools;
        }

        if let Some(tool_choice) = req.tool_choice.as_ref() {
            payload["tool_choice"] = tool_choice.clone();
        }

        payload
    }
}

fn convert_tools_to_responses(tools: &Value) -> Option<Value> {
    let arr = tools.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let converted: Vec<Value> = arr
        .iter()
        .filter_map(|tool| {
            let obj = tool.as_object()?;
            if let Some(func) = obj.get("function").and_then(|v| v.as_object()) {
                let mut item = serde_json::Map::new();
                item.insert("type".into(), json!("function"));
                if let Some(name) = func.get("name") {
                    item.insert("name".into(), name.clone());
                }
                if let Some(desc) = func.get("description") {
                    item.insert("description".into(), desc.clone());
                }
                if let Some(params) = func.get("parameters") {
                    item.insert("parameters".into(), params.clone());
                }
                Some(Value::Object(item))
            } else {
                Some(tool.clone())
            }
        })
        .collect();
    if converted.is_empty() {
        None
    } else {
        Some(Value::Array(converted))
    }
}

struct SseDecoderState {
    request_id: RequestId,
    model: ModelId,
    buffer: String,
    next_tool_index: u32,
    tool_index_by_item_id: HashMap<String, u32>,
    saw_tool_calls: bool,
}

impl SseDecoderState {
    fn new(request_id: RequestId, model: ModelId) -> Self {
        Self {
            request_id,
            model,
            buffer: String::new(),
            next_tool_index: 0,
            tool_index_by_item_id: HashMap::new(),
            saw_tool_calls: false,
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> Vec<CortexResult<StreamChunk>> {
        let text = String::from_utf8_lossy(bytes);
        self.buffer.push_str(&text);
        let mut out = Vec::new();
        while let Some(newline_pos) = self.buffer.find('\n') {
            let line = self.buffer[..newline_pos].trim_end_matches('\r').to_owned();
            self.buffer.drain(..=newline_pos);
            if let Some(result) = self.handle_line(&line) {
                out.push(result);
            }
        }
        out
    }

    fn finish(&mut self) -> Option<CortexResult<StreamChunk>> {
        let remaining = self.buffer.trim().to_owned();
        self.buffer.clear();
        if remaining.is_empty() {
            return None;
        }
        self.handle_line(&remaining)
    }

    fn handle_line(&mut self, line: &str) -> Option<CortexResult<StreamChunk>> {
        let data = line.strip_prefix("data:")?.trim();
        if data.is_empty() || data == "[DONE]" {
            return None;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return None;
        };
        let event_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match event_type {
            "response.output_text.delta" => {
                let delta = event.get("delta")?.as_str()?.to_owned();
                if delta.is_empty() {
                    return None;
                }
                Some(Ok(StreamChunk {
                    id: self.request_id.clone(),
                    model: self.model.clone(),
                    delta,
                    thinking: None,
                    tool_calls: Vec::new(),
                    finish_reason: None,
                    usage: None,
                }))
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let delta = event.get("delta")?.as_str()?.to_owned();
                if delta.is_empty() {
                    return None;
                }
                Some(Ok(StreamChunk {
                    id: self.request_id.clone(),
                    model: self.model.clone(),
                    delta: String::new(),
                    thinking: Some(delta),
                    tool_calls: Vec::new(),
                    finish_reason: None,
                    usage: None,
                }))
            }
            "response.output_item.added" => {
                let item = event.get("item")?.as_object()?;
                if item.get("type").and_then(|v| v.as_str()) != Some("function_call") {
                    return None;
                }
                let item_id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| item.get("call_id").and_then(|v| v.as_str()))?
                    .to_owned();
                let call_id = item
                    .get("call_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .or_else(|| Some(item_id.clone()));
                let name = item.get("name").and_then(|v| v.as_str()).map(str::to_owned);
                let index = self.next_tool_index;
                self.next_tool_index += 1;
                self.tool_index_by_item_id.insert(item_id, index);
                self.saw_tool_calls = true;
                Some(Ok(StreamChunk {
                    id: self.request_id.clone(),
                    model: self.model.clone(),
                    delta: String::new(),
                    thinking: None,
                    tool_calls: vec![ToolCallDelta {
                        index,
                        id: call_id,
                        function: ToolCallFunctionDelta {
                            name,
                            arguments: None,
                        },
                    }],
                    finish_reason: None,
                    usage: None,
                }))
            }
            "response.function_call_arguments.delta" => {
                let item_id = event.get("item_id")?.as_str()?;
                let index = *self.tool_index_by_item_id.get(item_id)?;
                let delta = event.get("delta")?.as_str()?.to_owned();
                Some(Ok(StreamChunk {
                    id: self.request_id.clone(),
                    model: self.model.clone(),
                    delta: String::new(),
                    thinking: None,
                    tool_calls: vec![ToolCallDelta {
                        index,
                        id: None,
                        function: ToolCallFunctionDelta {
                            name: None,
                            arguments: Some(delta),
                        },
                    }],
                    finish_reason: None,
                    usage: None,
                }))
            }
            "response.completed" | "response.incomplete" => {
                let resp = event.get("response");
                let usage = resp.and_then(|r| r.get("usage")).map(parse_responses_usage);
                let finish_reason = if event_type == "response.incomplete" {
                    Some(FinishReason::Length)
                } else if self.saw_tool_calls {
                    Some(FinishReason::ToolCalls)
                } else {
                    Some(FinishReason::Stop)
                };
                Some(Ok(StreamChunk {
                    id: self.request_id.clone(),
                    model: self.model.clone(),
                    delta: String::new(),
                    thinking: None,
                    tool_calls: Vec::new(),
                    finish_reason,
                    usage,
                }))
            }
            "response.failed" | "error" => {
                let msg = event
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .or_else(|| {
                        event
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(|m| m.as_str())
                    })
                    .or_else(|| event.get("message").and_then(|m| m.as_str()))
                    .unwrap_or("Codex upstream error");
                Some(Err(CortexError::provider(format!("Codex error: {msg}"))))
            }
            _ => None,
        }
    }
}

fn parse_responses_usage(usage: &Value) -> TokenUsage {
    let prompt_tokens = usage
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let completion_tokens = usage
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let total_tokens = usage
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or_else(|| prompt_tokens.saturating_add(completion_tokens));
    let cache_read_tokens = usage
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64());
    let reasoning_tokens = usage
        .get("output_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|v| v.as_u64());
    TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cache_read_tokens,
        cache_creation_tokens: None,
        reasoning_tokens,
        estimated_cost_usd: None,
    }
}

#[async_trait]
impl ProviderPort for CodexProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn supported_models(&self) -> &[ModelId] {
        &self.models
    }

    fn supports_model(&self, model: &ModelId) -> bool {
        let stripped = strip_codex_model_prefix(model.as_str());
        self.models
            .iter()
            .any(|m| m.as_str() == model.as_str() || m.as_str() == stripped)
    }

    fn model_capabilities(&self, _model: &ModelId) -> ModelCapabilities {
        let supported = || CapabilityEvidence {
            state: CapabilityState::Supported,
            source: "codex-adapter".into(),
        };
        ModelCapabilities {
            tools: supported(),
            vision: CapabilityEvidence::default(),
            reasoning: supported(),
            streaming: supported(),
            context_tokens: Some(ContextEvidence {
                value: DEFAULT_CONTEXT_TOKENS,
                source: "codex-adapter".into(),
            }),
        }
    }

    fn api_format(&self) -> ApiFormat {
        ApiFormat::OpenAI
    }

    fn is_available(&self) -> bool {
        true
    }

    async fn health_check(&self) -> HealthStatus {
        let start = Instant::now();
        let creds = match self.store.valid_credentials(&self.account_id).await {
            Ok(creds) => creds,
            Err(error) => {
                return HealthStatus::Unhealthy {
                    provider: self.id.clone(),
                    latency_ms: Some(start.elapsed().as_millis() as u64),
                    error: format!("Codex credentials unavailable: {error}"),
                };
            }
        };

        let mut req = self
            .http
            .get(self.models_url.clone())
            .bearer_auth(&creds.access_token)
            .header("originator", CODEX_ORIGINATOR);
        if let Some(account_id) = &creds.account_id {
            req = req.header("chatgpt-account-id", account_id);
        }

        match req.send().await {
            Ok(resp) => {
                let latency_ms = start.elapsed().as_millis() as u64;
                match rook_core::probes::classify_status_code(resp.status().as_u16()) {
                    rook_core::probes::ProbeClassification::Ok => HealthStatus::Healthy {
                        provider: self.id.clone(),
                        latency_ms,
                    },
                    rook_core::probes::ProbeClassification::RateLimited => HealthStatus::Warning {
                        provider: self.id.clone(),
                        latency_ms,
                        reason: "Rate limited, but Codex credentials are valid".to_owned(),
                    },
                    rook_core::probes::ProbeClassification::AuthRejected(code) => {
                        HealthStatus::Unhealthy {
                            provider: self.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: format!("Codex auth rejected: HTTP {code}"),
                        }
                    }
                    rook_core::probes::ProbeClassification::ServerError(code)
                    | rook_core::probes::ProbeClassification::ClientError(code) => {
                        HealthStatus::Unhealthy {
                            provider: self.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: format!("Codex health check returned HTTP {code}"),
                        }
                    }
                    rook_core::probes::ProbeClassification::NetworkError(_) => {
                        HealthStatus::Unhealthy {
                            provider: self.id.clone(),
                            latency_ms: Some(latency_ms),
                            error: "Codex health check failed".to_owned(),
                        }
                    }
                }
            }
            Err(error) => HealthStatus::Unhealthy {
                provider: self.id.clone(),
                latency_ms: Some(start.elapsed().as_millis() as u64),
                error: format!("Codex health check network error: {error}"),
            },
        }
    }

    async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        let start = Instant::now();
        let mut s = self.stream(req).await?;
        let mut content = String::new();
        let mut thinking = String::new();
        let mut tool_calls_map: std::collections::BTreeMap<u32, (Option<String>, String, String)> =
            std::collections::BTreeMap::new();
        let mut usage = TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            reasoning_tokens: None,
            estimated_cost_usd: None,
        };
        let mut finish_reason = FinishReason::Stop;

        while let Some(chunk_res) = s.next().await {
            let chunk = chunk_res?;
            content.push_str(&chunk.delta);
            if let Some(t) = chunk.thinking {
                thinking.push_str(&t);
            }
            for tc in chunk.tool_calls {
                let entry = tool_calls_map
                    .entry(tc.index)
                    .or_insert_with(|| (None, String::new(), String::new()));
                if tc.id.is_some() {
                    entry.0 = tc.id;
                }
                if let Some(name) = tc.function.name {
                    entry.1.push_str(&name);
                }
                if let Some(args) = tc.function.arguments {
                    entry.2.push_str(&args);
                }
            }
            if let Some(u) = chunk.usage {
                usage = u;
            }
            if let Some(fr) = chunk.finish_reason {
                finish_reason = fr;
            }
        }

        let tool_calls: Vec<MessageToolCall> = tool_calls_map
            .into_values()
            .map(|(id, name, raw_args)| MessageToolCall {
                id,
                name,
                arguments: serde_json::from_str(&raw_args).unwrap_or(Value::String(raw_args)),
            })
            .collect();

        Ok(CompletionResponse {
            id: req.id.clone(),
            provider: self.id.clone(),
            model: req.model.clone(),
            content_blocks: vec![MessageContent::Text(content.clone())],
            content,
            thinking: (!thinking.is_empty()).then_some(thinking),
            tool_calls,
            finish_reason: Some(finish_reason),
            usage,
            latency_ms: start.elapsed().as_millis() as u64,
            cache_hit: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> CortexResult<BoxStream<'static, CortexResult<StreamChunk>>> {
        let creds = self
            .store
            .valid_credentials(&self.account_id)
            .await
            .map_err(|error| {
                CortexError::provider(format!("Codex credentials unavailable: {error}"))
            })?;

        let payload = Self::build_responses_payload(req);
        let mut request = self
            .http
            .post(self.responses_url.clone())
            .bearer_auth(&creds.access_token)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("originator", CODEX_ORIGINATOR)
            .json(&payload);
        if let Some(account_id) = &creds.account_id {
            request = request.header("chatgpt-account-id", account_id);
        }

        let resp = request.send().await.map_err(|error| {
            CortexError::provider(format!("Codex upstream request failed: {error}"))
        })?;

        let status = resp.status();
        if !status.is_success() {
            let status_code = status.as_u16();
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(30);
            let body = resp.text().await.unwrap_or_default();
            let preview: String = body.chars().take(300).collect();
            return Err(match status_code {
                429 => CortexError::rate_limited(self.id.clone(), retry_after),
                401 | 403 => CortexError::provider(format!(
                    "Codex auth rejected (HTTP {status_code}): {preview}"
                )),
                _ => CortexError::provider(format!(
                    "Codex upstream returned HTTP {status_code}: {preview}"
                )),
            });
        }

        let request_id = req.id.clone();
        let model = req.model.clone();
        let byte_stream = resp.bytes_stream();

        let state = SseDecoderState::new(request_id, model);
        let output = stream::unfold(
            (byte_stream, state, std::collections::VecDeque::new(), false),
            |(mut byte_stream, mut decoder, mut pending, mut finished)| async move {
                loop {
                    if let Some(next_item) = pending.pop_front() {
                        return Some((next_item, (byte_stream, decoder, pending, finished)));
                    }
                    if finished {
                        return None;
                    }
                    match byte_stream.next().await {
                        Some(Ok(bytes)) => {
                            for item in decoder.push_bytes(&bytes) {
                                pending.push_back(item);
                            }
                        }
                        Some(Err(err)) => {
                            finished = true;
                            return Some((
                                Err(CortexError::provider(format!(
                                    "Codex stream read error: {err}"
                                ))),
                                (byte_stream, decoder, pending, finished),
                            ));
                        }
                        None => {
                            finished = true;
                            if let Some(last) = decoder.finish() {
                                pending.push_back(last);
                            }
                        }
                    }
                }
            },
        );

        Ok(Box::pin(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rook_core::Message;

    fn sample_request(model: &str) -> CompletionRequest {
        CompletionRequest {
            id: RequestId::new(),
            model: ModelId::new(model),
            messages: vec![
                Message {
                    role: Role::System,
                    content: MessageContent::Text("Be concise.".into()),
                    tool_calls: Vec::new(),
                },
                Message {
                    role: Role::User,
                    content: MessageContent::Text("Hello".into()),
                    tool_calls: Vec::new(),
                },
            ],
            temperature: None,
            max_tokens: None,
            stream: true,
            tools: Some(json!([{
                "type": "function",
                "function": {
                    "name": "get_weather",
                    "description": "Fetch weather",
                    "parameters": { "type": "object", "properties": {} }
                }
            }])),
            tool_choice: None,
            metadata: rook_core::RequestMetadata {
                origin: "test".to_string(),
                cacheable: true,
                priority: 0,
                api_key_id: None,
                requested_tier: None,
                combo_id: None,
            },
            restrictions: rook_core::ApiKeyRestrictions::default(),
        }
    }

    #[test]
    fn strips_codex_prefixes_and_builds_responses_payload() {
        assert_eq!(strip_codex_model_prefix("cx/gpt-6-luna"), "gpt-6-luna");
        assert_eq!(
            strip_codex_model_prefix("codex/gpt-5.3-codex"),
            "gpt-5.3-codex"
        );
        assert_eq!(strip_codex_model_prefix("gpt-5.4"), "gpt-5.4");

        let req = sample_request("cx/gpt-6-luna");
        let payload = CodexProvider::build_responses_payload(&req);
        assert_eq!(payload["model"], "gpt-6-luna");
        assert_eq!(payload["instructions"], "Be concise.");
        assert_eq!(payload["store"], false);
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["input"][0]["role"], "user");
        assert_eq!(payload["input"][0]["content"][0]["text"], "Hello");
        assert_eq!(payload["tools"][0]["type"], "function");
        assert_eq!(payload["tools"][0]["name"], "get_weather");
    }

    #[test]
    fn decodes_responses_sse_text_tool_calls_and_usage() {
        let mut decoder = SseDecoderState::new(RequestId::new(), ModelId::new("cx/gpt-6-luna"));
        let sse = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi \"}\n\n",
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"item_1\",\"call_id\":\"call_1\",\"name\":\"get_weather\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"item_1\",\"delta\":\"{\\\"city\\\":\\\"Madrid\\\"}\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":8,\"total_tokens\":20}}}\n\n",
        );
        let chunks = decoder.push_bytes(sse.as_bytes());
        assert_eq!(chunks.len(), 4);
        let c0 = chunks[0].as_ref().unwrap();
        assert_eq!(c0.delta, "Hi ");
        let c1 = chunks[1].as_ref().unwrap();
        assert_eq!(c1.tool_calls[0].id.as_deref(), Some("call_1"));
        assert_eq!(
            c1.tool_calls[0].function.name.as_deref(),
            Some("get_weather")
        );
        let c2 = chunks[2].as_ref().unwrap();
        assert_eq!(
            c2.tool_calls[0].function.arguments.as_deref(),
            Some("{\"city\":\"Madrid\"}")
        );
        let c3 = chunks[3].as_ref().unwrap();
        assert_eq!(c3.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(c3.usage.as_ref().unwrap().total_tokens, 20);
    }

    #[test]
    fn decodes_responses_failed_event_as_error() {
        let mut decoder = SseDecoderState::new(RequestId::new(), ModelId::new("gpt-5.4"));
        let sse = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"quota exceeded\"}}}\n";
        let chunks = decoder.push_bytes(sse.as_bytes());
        assert_eq!(chunks.len(), 1);
        let err = chunks[0].as_ref().unwrap_err();
        assert!(err.to_string().contains("quota exceeded"));
    }
}
