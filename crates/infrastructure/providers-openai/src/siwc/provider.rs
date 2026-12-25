//! `ProviderPort` for one SIWC registration: text-only, stateless,
//! always-streamed `POST /v1/responses` with `store:false`.
//!
//! - Only `model`, `input`, `store:false` and `stream:true` are sent.
//! - State, eligible model and token are checked under the registration's
//!   dispatch guard, held until response headers arrive; disable, disconnect,
//!   refresh and model changes wait for it, so no request is initiated after
//!   they begin.
//! - Success requires a `response.completed` event whose status (when
//!   present) is `completed` and whose output holds only text messages
//!   (reasoning items are ignored, never surfaced). Incomplete, failed,
//!   error, refusal, tool or other non-text events, `[DONE]` without
//!   completion and EOF are failures.
//! - SSE lines, frames, total bytes and aggregate text are bounded.
//! - Usage is reported only when the upstream reports it validly; observed
//!   usage is attached to terminal failures.
//! - Upstream bodies are never echoed into errors; nothing is retried.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use reqwest::StatusCode;
use rook_core::siwc::{
    check_request_contract, siwc_provider_id, RegistrationId, SiwcConnectionState, SiwcModel,
};
use rook_core::{
    ApiFormat, CapabilityEvidence, CapabilityState, CompletionRequest, CompletionResponse,
    FinishReason, HealthStatus, MessageContent, ModelCapabilities, ProviderPort, Role, StreamChunk,
    StreamValidationError, TokenUsage,
};
use serde_json::{json, Value};
use shared_kernel::{CortexError, CortexResult, ModelId, ProviderId, RequestId};

use super::runtime::{unavailable, SiwcRuntime};
use super::store::CredentialGeneration;

/// Largest single SSE line (complete or still buffered).
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
/// Largest assembled SSE event (all `data:` lines of one frame).
const MAX_SSE_FRAME_BYTES: usize = 1024 * 1024;
/// Largest total stream body.
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// Largest aggregate output text.
const MAX_OUTPUT_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_RETRY_AFTER_SECS: u64 = 3600;
const CAPABILITY_SOURCE: &str = "chatgpt-siwc-adapter";

/// Output kinds that never invalidate a text answer (not surfaced).
const IGNORED_ITEM_TYPES: &[&str] = &["reasoning"];
/// Event-name fragments that indicate non-text output Rook cannot represent.
const NON_TEXT_EVENT_MARKERS: &[&str] = &[
    "refusal",
    "function_call",
    "tool",
    "image",
    "audio",
    "web_search",
    "file_search",
    "code_interpreter",
    "mcp",
    "computer",
];

pub struct SiwcProvider {
    id: ProviderId,
    registration: RegistrationId,
    runtime: Arc<SiwcRuntime>,
    models: Vec<ModelId>,
}

impl SiwcProvider {
    pub(crate) fn new(
        runtime: Arc<SiwcRuntime>,
        registration: RegistrationId,
        models: Vec<SiwcModel>,
    ) -> Self {
        Self {
            id: siwc_provider_id(&registration),
            registration,
            runtime,
            models: models.into_iter().map(|m| ModelId::new(m.slug)).collect(),
        }
    }

    /// Strip the advertised `<provider-id>/` prefix.
    fn slug<'a>(&self, model: &'a str) -> &'a str {
        model
            .strip_prefix(self.id.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(model)
    }

    fn payload(&self, req: &CompletionRequest) -> Value {
        let input: Vec<Value> = req
            .messages
            .iter()
            .filter_map(|message| {
                let MessageContent::Text(text) = &message.content else {
                    return None;
                };
                let (role, kind) = match message.role {
                    Role::System | Role::Developer => ("developer", "input_text"),
                    Role::User => ("user", "input_text"),
                    Role::Assistant => ("assistant", "output_text"),
                };
                Some(json!({
                    "type": "message",
                    "role": role,
                    "content": [{"type": kind, "text": text}],
                }))
            })
            .collect();
        json!({
            "model": self.slug(req.model.as_str()),
            "input": input,
            "store": false,
            "stream": true,
        })
    }

    fn preflight(&self, req: &CompletionRequest) -> CortexResult<()> {
        check_request_contract(req)
            .map_err(|rejection| CortexError::invalid_request(rejection.to_string()))
    }

    /// Map a non-success status. Must be called without the dispatch guard:
    /// a 401 takes the registration's exclusive path.
    async fn map_status(
        &self,
        status: StatusCode,
        retry_after: Option<u64>,
        generation: CredentialGeneration,
    ) -> CortexError {
        let code = status.as_u16();
        match status {
            StatusCode::UNAUTHORIZED => {
                self.runtime
                    .upstream_unauthorized(&self.registration, generation)
                    .await;
                unavailable(SiwcConnectionState::ReauthorizationRequired)
            }
            StatusCode::PAYMENT_REQUIRED | StatusCode::FORBIDDEN => CortexError::forbidden(
                format!("Sign in with ChatGPT denied this request for the account (HTTP {code})"),
            ),
            StatusCode::TOO_MANY_REQUESTS => CortexError::rate_limited(
                self.id.clone(),
                retry_after.unwrap_or(30).min(MAX_RETRY_AFTER_SECS),
            ),
            status if status.is_client_error() => CortexError::invalid_request(format!(
                "Sign in with ChatGPT rejected the request (HTTP {code})"
            )),
            _ => CortexError::provider(format!(
                "Sign in with ChatGPT upstream returned HTTP {code}"
            )),
        }
    }

    #[cfg(test)]
    async fn before_send_hook(&self) {
        super::runtime::pause_at(&self.runtime.before_send).await;
    }
}

/// Strict usage parsing: unknown (None) when absent or malformed.
fn usage_from(value: Option<&Value>) -> Option<TokenUsage> {
    let usage = value?.as_object()?;
    let count = |key: &str| -> Option<Option<u32>> {
        match usage.get(key) {
            None => Some(None),
            Some(value) => value.as_u64().and_then(|n| u32::try_from(n).ok()).map(Some),
        }
    };
    let prompt_tokens = count("input_tokens")??;
    let completion_tokens = count("output_tokens")??;
    let total_tokens =
        count("total_tokens")?.unwrap_or_else(|| prompt_tokens.saturating_add(completion_tokens));
    let detail = |pointer: &str| -> Option<Option<u64>> {
        match usage_value(usage, pointer) {
            None => Some(None),
            Some(value) => value.as_u64().map(Some),
        }
    };
    Some(TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens,
        cache_read_tokens: detail("/input_tokens_details/cached_tokens")?,
        cache_creation_tokens: None,
        reasoning_tokens: detail("/output_tokens_details/reasoning_tokens")?,
        // No monetary cost is known for SIWC usage.
        estimated_cost_usd: None,
    })
}

fn usage_value<'a>(usage: &'a serde_json::Map<String, Value>, pointer: &str) -> Option<&'a Value> {
    let mut parts = pointer.trim_start_matches('/').split('/');
    let mut current = usage.get(parts.next()?)?;
    for part in parts {
        current = current.get(part)?;
    }
    Some(current)
}

fn fail(message: &'static str) -> CortexError {
    CortexError::provider(format!("Sign in with ChatGPT {message}"))
}

fn ended_early() -> CortexError {
    fail("stream ended before completion")
}

fn too_large() -> CortexError {
    fail("stream exceeded the size limit")
}

fn allowed_item(item: &Value) -> Result<bool, CortexError> {
    match item.get("type").and_then(Value::as_str) {
        Some("message") => {
            let parts_ok = item
                .get("content")
                .and_then(Value::as_array)
                .is_none_or(|parts| {
                    parts
                        .iter()
                        .all(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
                });
            if parts_ok {
                Ok(true)
            } else {
                Err(fail("returned unsupported non-text output"))
            }
        }
        Some(kind) if IGNORED_ITEM_TYPES.contains(&kind) => Ok(false),
        _ => Err(fail("returned unsupported non-text output")),
    }
}

pub(super) enum Step {
    Text(String),
    Completed(Option<TokenUsage>),
    /// Body ended; reached only if no completion was seen first.
    Eof,
    Skip,
}

pub(super) struct Decoder {
    request_id: RequestId,
    model: ModelId,
    buffer: Vec<u8>,
    event_name: Option<String>,
    data: String,
    total_bytes: usize,
    text_bytes: usize,
    /// `response.completed` was decoded: the response is terminal and any
    /// later bytes (such as a trailing `[DONE]`) are ignored.
    completed: bool,
}

impl Decoder {
    pub(super) fn new(request_id: RequestId, model: ModelId) -> Self {
        Self {
            request_id,
            model,
            buffer: Vec::new(),
            event_name: None,
            data: String::new(),
            total_bytes: 0,
            text_bytes: 0,
            completed: false,
        }
    }

    fn chunk(
        &self,
        delta: String,
        finish: Option<FinishReason>,
        usage: Option<TokenUsage>,
    ) -> StreamChunk {
        StreamChunk {
            id: self.request_id.clone(),
            model: self.model.clone(),
            delta,
            thinking: None,
            tool_calls: Vec::new(),
            finish_reason: finish,
            usage,
        }
    }

    /// Feed bytes; returns decoded steps in order.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Result<Vec<Step>, CortexError> {
        if self.completed {
            return Ok(Vec::new());
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        if self.total_bytes > MAX_STREAM_BYTES {
            return Err(too_large());
        }
        self.buffer.extend_from_slice(bytes);
        let mut steps = Vec::new();
        while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
            if pos > MAX_SSE_LINE_BYTES {
                return Err(too_large());
            }
            let raw: Vec<u8> = self.buffer.drain(..=pos).collect();
            let line = String::from_utf8(raw).map_err(|_| fail("stream was not valid UTF-8"))?;
            if let Some(step) = self.line(line.trim_end_matches(['\r', '\n']))? {
                let terminal = matches!(step, Step::Completed(_));
                steps.push(step);
                if terminal {
                    // Nothing after the completion (e.g. `[DONE]`) is decoded.
                    self.completed = true;
                    self.buffer.clear();
                    return Ok(steps);
                }
            }
        }
        if self.buffer.len() > MAX_SSE_LINE_BYTES {
            return Err(too_large());
        }
        Ok(steps)
    }

    /// End of body: dispatch a trailing unterminated frame, if any.
    fn finish(&mut self) -> Result<Option<Step>, CortexError> {
        if self.completed {
            return Ok(None);
        }
        if !self.buffer.is_empty() {
            let raw = std::mem::take(&mut self.buffer);
            let line = String::from_utf8(raw).map_err(|_| fail("stream was not valid UTF-8"))?;
            if let Some(step) = self.line(line.trim_end_matches('\r'))? {
                return Ok(Some(step));
            }
        }
        self.line("")
    }

    fn line(&mut self, line: &str) -> Result<Option<Step>, CortexError> {
        if line.is_empty() {
            return self.dispatch_frame();
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                if self.data.len() > MAX_SSE_FRAME_BYTES {
                    return Err(too_large());
                }
            }
            "event" => self.event_name = Some(value.to_owned()),
            _ => {}
        }
        Ok(None)
    }

    fn dispatch_frame(&mut self) -> Result<Option<Step>, CortexError> {
        let data = std::mem::take(&mut self.data);
        let event_name = self.event_name.take();
        if data.is_empty() {
            return Ok(None);
        }
        if data == "[DONE]" {
            return Err(ended_early());
        }
        let event: Value =
            serde_json::from_str(&data).map_err(|_| fail("stream carried a malformed event"))?;
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| fail("stream carried an untyped event"))?;
        if event_name.as_deref().is_some_and(|name| name != kind) {
            return Err(fail("stream carried a contradictory event"));
        }
        if NON_TEXT_EVENT_MARKERS
            .iter()
            .any(|marker| kind.contains(marker))
        {
            return Err(fail("returned unsupported non-text output"));
        }
        match kind {
            "response.output_text.delta" => {
                let delta = event
                    .get("delta")
                    .and_then(Value::as_str)
                    .ok_or_else(|| fail("stream carried a malformed event"))?;
                if delta.is_empty() {
                    return Ok(Some(Step::Skip));
                }
                self.text_bytes = self.text_bytes.saturating_add(delta.len());
                if self.text_bytes > MAX_OUTPUT_TEXT_BYTES {
                    return Err(too_large());
                }
                Ok(Some(Step::Text(delta.to_owned())))
            }
            "response.output_item.added" | "response.output_item.done" => {
                allowed_item(event.get("item").unwrap_or(&Value::Null))?;
                Ok(Some(Step::Skip))
            }
            "response.content_part.added" | "response.content_part.done" => {
                if event.pointer("/part/type").and_then(Value::as_str) != Some("output_text") {
                    return Err(fail("returned unsupported non-text output"));
                }
                Ok(Some(Step::Skip))
            }
            "response.completed" => {
                let response = event.get("response").unwrap_or(&Value::Null);
                // Validly reported usage is kept on rejection (never invented).
                let usage = usage_from(response.get("usage"));
                let reject =
                    |error: CortexError| StreamValidationError::attach(error, usage.clone());
                if response
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| status != "completed")
                {
                    return Err(reject(fail("stream carried a contradictory completion")));
                }
                if let Some(output) = response.get("output") {
                    let items = output
                        .as_array()
                        .ok_or_else(|| reject(fail("stream carried a malformed completion")))?;
                    for item in items {
                        allowed_item(item).map_err(reject)?;
                    }
                }
                Ok(Some(Step::Completed(usage)))
            }
            "response.incomplete" => Err(StreamValidationError::attach(
                fail("response incomplete"),
                usage_from(event.pointer("/response/usage")),
            )),
            "response.failed" => Err(StreamValidationError::attach(
                fail("response failed"),
                usage_from(event.pointer("/response/usage")),
            )),
            "error" => Err(fail("upstream error")),
            // Lifecycle and text-done events carry nothing to surface.
            _ => Ok(Some(Step::Skip)),
        }
    }
}

#[async_trait]
impl ProviderPort for SiwcProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn supported_models(&self) -> &[ModelId] {
        &self.models
    }

    fn supports_model(&self, model: &ModelId) -> bool {
        let slug = self.slug(model.as_str());
        self.models.iter().any(|m| m.as_str() == slug)
    }

    fn model_capabilities(&self, _model: &ModelId) -> ModelCapabilities {
        let evidence = |state| CapabilityEvidence {
            state,
            source: CAPABILITY_SOURCE.into(),
        };
        ModelCapabilities {
            tools: evidence(CapabilityState::Unsupported),
            vision: evidence(CapabilityState::Unsupported),
            reasoning: CapabilityEvidence::default(),
            streaming: evidence(CapabilityState::Supported),
            context_tokens: None,
        }
    }

    fn api_format(&self) -> ApiFormat {
        ApiFormat::OpenAI
    }

    fn is_available(&self) -> bool {
        self.runtime
            .state(&self.registration)
            .is_some_and(SiwcConnectionState::dispatchable)
    }

    async fn health_check(&self) -> HealthStatus {
        // Local state only: health probes never spend account quota.
        match self.runtime.state(&self.registration) {
            Some(state) if state.dispatchable() => HealthStatus::Healthy {
                provider: self.id.clone(),
                latency_ms: 0,
            },
            state => HealthStatus::Unhealthy {
                provider: self.id.clone(),
                latency_ms: None,
                error: unavailable(state.unwrap_or(SiwcConnectionState::Disconnected)).to_string(),
            },
        }
    }

    fn check_request(&self, req: &CompletionRequest) -> CortexResult<()> {
        self.preflight(req)
    }

    async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        let start = Instant::now();
        let mut stream = self.stream(req).await?;
        let mut content = String::new();
        let mut terminal: Option<Option<TokenUsage>> = None;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            content.push_str(&chunk.delta);
            if chunk.finish_reason.is_some() {
                terminal = Some(chunk.usage);
            }
        }
        let usage = match terminal {
            None => return Err(ended_early()),
            // The non-streaming contract cannot represent unknown usage;
            // never substitute zero tokens.
            Some(None) => return Err(fail("completion did not report valid usage")),
            Some(Some(usage)) => usage,
        };
        Ok(CompletionResponse {
            id: req.id.clone(),
            provider: self.id.clone(),
            model: req.model.clone(),
            content_blocks: vec![MessageContent::Text(content.clone())],
            content,
            thinking: None,
            tool_calls: Vec::new(),
            finish_reason: Some(FinishReason::Stop),
            usage,
            latency_ms: start.elapsed().as_millis() as u64,
            cache_hit: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> CortexResult<BoxStream<'static, CortexResult<StreamChunk>>> {
        self.preflight(req)?;
        let (guard, token, generation) = self
            .runtime
            .dispatch(&self.registration, Some(self.slug(req.model.as_str())))
            .await?;
        #[cfg(test)]
        self.before_send_hook().await;
        let endpoints = self.runtime.oauth().endpoints();
        let url = endpoints.api_url("responses");
        // Revalidated at the sink: the access token only goes to the API base.
        if !endpoints.permits_api_url(&url) {
            return Err(fail("endpoint is outside the configured API base"));
        }
        let sent = self
            .runtime
            .inference()
            .post(url)
            .bearer_auth(token)
            .header("Accept", "text/event-stream")
            .json(&self.payload(req))
            .send()
            .await;
        // The request has been initiated (or failed): release the guard
        // before any path that takes the registration's exclusive side.
        drop(guard);
        let response = sent.map_err(|_| fail("request failed"))?;
        if !response.status().is_success() {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok());
            return Err(self
                .map_status(response.status(), retry_after, generation)
                .await);
        }

        struct State {
            body: BoxStream<'static, reqwest::Result<Vec<u8>>>,
            decoder: Decoder,
            pending: VecDeque<CortexResult<StreamChunk>>,
            done: bool,
        }
        let state = State {
            body: response
                .bytes_stream()
                .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
                .boxed(),
            decoder: Decoder::new(req.id.clone(), req.model.clone()),
            pending: VecDeque::new(),
            done: false,
        };
        let output = stream::unfold(state, |mut state| async move {
            loop {
                if let Some(item) = state.pending.pop_front() {
                    return Some((item, state));
                }
                if state.done {
                    return None;
                }
                let steps = match state.body.next().await {
                    Some(Ok(bytes)) => state.decoder.push(&bytes),
                    Some(Err(_)) => Err(fail("stream was interrupted")),
                    None => state.decoder.finish().map(|last| {
                        let mut steps: Vec<Step> = last.into_iter().collect();
                        steps.push(Step::Eof);
                        steps
                    }),
                };
                match steps {
                    Ok(steps) => {
                        for step in steps {
                            match step {
                                Step::Text(delta) => {
                                    let chunk = state.decoder.chunk(delta, None, None);
                                    state.pending.push_back(Ok(chunk));
                                }
                                Step::Completed(usage) => {
                                    let chunk = state.decoder.chunk(
                                        String::new(),
                                        Some(FinishReason::Stop),
                                        usage,
                                    );
                                    state.pending.push_back(Ok(chunk));
                                    state.done = true;
                                    break;
                                }
                                Step::Eof => {
                                    state.pending.push_back(Err(ended_early()));
                                    state.done = true;
                                    break;
                                }
                                Step::Skip => {}
                            }
                        }
                    }
                    Err(error) => {
                        state.pending.push_back(Err(error));
                        state.done = true;
                    }
                }
            }
        });
        Ok(Box::pin(output))
    }
}
