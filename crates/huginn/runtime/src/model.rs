use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_core::{
    AgentError, CancellationToken, Message, ModelDelta, ModelProvider, ModelRequest, Result, Role,
    ToolCall,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

const MAX_PROVIDER_ERROR_BODY_BYTES: usize = 16 * 1024;

fn is_context_overflow_error(value: &Value) -> bool {
    value
        .get("error")
        .and_then(Value::as_object)
        .is_some_and(|error| {
            ["code", "type"].into_iter().any(|field| {
                error
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|value| value == "context_length_exceeded")
            })
        })
}

async fn bounded_error_body(
    mut response: reqwest::Response,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<u8>>> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PROVIDER_ERROR_BODY_BYTES as u64)
    {
        return Ok(None);
    }
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(AgentError::Cancelled),
            result = response.chunk() => match result {
                Ok(chunk) => chunk,
                Err(_) => return Ok(None),
            },
        };
        let Some(chunk) = chunk else {
            return Ok(Some(body));
        };
        if body.len().saturating_add(chunk.len()) > MAX_PROVIDER_ERROR_BODY_BYTES {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
}

fn is_context_overflow_body(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|value| is_context_overflow_error(&value))
}

pub struct OpenAiProvider {
    client: reqwest::Client,
    url: String,
    model: String,
    key: Option<String>,
    timeout_secs: u64,
    reasoning_effort: Option<huginn_core::providers::ReasoningEffort>,
    use_max_completion_tokens: bool,
}
impl OpenAiProvider {
    #[cfg(all(feature = "test-hooks", debug_assertions))]
    #[doc(hidden)]
    pub fn trust_test_certificate(&mut self, certificate_der: &[u8]) -> Result<()> {
        self.client = transport_builder(&self.url, self.timeout_secs, false)?
            .add_root_certificate(
                reqwest::Certificate::from_der(certificate_der)
                    .map_err(|_| AgentError::Configuration("invalid test certificate".into()))?,
            )
            .build()
            .map_err(|_| AgentError::Configuration("cannot construct test HTTP client".into()))?;
        Ok(())
    }

    #[cfg(all(feature = "test-hooks", debug_assertions))]
    #[doc(hidden)]
    pub fn trust_test_proxy(&mut self, proxy_url: &str, certificate_der: &[u8]) -> Result<()> {
        let proxy = reqwest::Proxy::https(proxy_url)
            .map_err(|_| AgentError::Configuration("invalid test proxy".into()))?;
        self.client = transport_builder(&self.url, self.timeout_secs, false)?
            .proxy(proxy)
            .add_root_certificate(
                reqwest::Certificate::from_der(certificate_der)
                    .map_err(|_| AgentError::Configuration("invalid test certificate".into()))?,
            )
            .build()
            .map_err(|_| AgentError::Configuration("cannot construct test HTTP client".into()))?;
        Ok(())
    }

    pub fn new(
        base_url: &str,
        model: String,
        key: Option<String>,
        timeout_secs: u64,
    ) -> Result<Self> {
        Self::with_transport(base_url, model, key, timeout_secs, false)
    }
    /// HTTP requires an explicit connection-local opt-in and a literal loopback IP.
    pub fn with_transport(
        base_url: &str,
        model: String,
        key: Option<String>,
        timeout_secs: u64,
        allow_loopback_http: bool,
    ) -> Result<Self> {
        let client = transport_client(base_url, timeout_secs, allow_loopback_http)?;
        let use_max_completion_tokens =
            huginn_core::providers::is_official_openai_api_endpoint(base_url)
                && huginn_core::providers::is_verified_openai_reasoning_model(&model);
        Ok(Self {
            client,
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            model,
            key,
            timeout_secs,
            reasoning_effort: None,
            use_max_completion_tokens,
        })
    }

    pub const fn with_reasoning_effort(
        mut self,
        reasoning_effort: Option<huginn_core::providers::ReasoningEffort>,
    ) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    fn request_body(&self, request: &ModelRequest) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": request.messages.iter().map(wire_message).collect::<Vec<_>>(),
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if self.use_max_completion_tokens {
            body["max_completion_tokens"] = json!(request.max_tokens);
        } else {
            body["max_tokens"] = json!(request.max_tokens);
        }
        if let Some(effort) = self.reasoning_effort {
            body["reasoning_effort"] = json!(effort.as_str());
        }
        if !request.tools.is_empty() {
            body["tools"] = Value::Array(
                request
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.input_schema
                            }
                        })
                    })
                    .collect(),
            );
        }
        body
    }
}
pub(crate) fn transport_client(
    base_url: &str,
    timeout_secs: u64,
    allow_loopback_http: bool,
) -> Result<reqwest::Client> {
    transport_builder(base_url, timeout_secs, allow_loopback_http)?
        .build()
        .map_err(|_| AgentError::Configuration("cannot construct HTTP client".into()))
}
fn transport_builder(
    base_url: &str,
    timeout_secs: u64,
    allow_loopback_http: bool,
) -> Result<reqwest::ClientBuilder> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|_| AgentError::Configuration("invalid model base_url".into()))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || timeout_secs == 0
        || (parsed.scheme() == "http"
            && (!allow_loopback_http || !huginn_core::connections::is_loopback_endpoint(&parsed)))
    {
        return Err(AgentError::Configuration(
            "endpoint requires validated HTTPS or explicitly enabled literal loopback HTTP; no credentials, query or fragment".into(),
        ));
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none());
    // A loopback exception must never forward content or authorization through
    // an environment-configured HTTP proxy.
    if huginn_core::connections::is_loopback_endpoint(&parsed) {
        builder = builder.no_proxy();
    }
    Ok(builder)
}

/// Whether the failure identifies a permanent TLS configuration or protocol problem.
///
/// `reqwest` exposes no typed TLS cause, and a certificate failure also reports as
/// `is_connect()`, so inspect specific cause descriptions. Generic TLS and handshake errors
/// include transient network failures such as an EOF and must remain retryable.
fn is_tls_failure(error: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        let detail = error.to_string().to_ascii_lowercase();
        if [
            "certificate",
            "received fatal alert: unknownca",
            "peer is incompatible",
            "received corrupt message of type invalidcontenttype",
            "received corrupt message of type unknownprotocolversion",
            "received fatal alert: protocolversion",
            "received fatal alert: noapplicationprotocol",
            "peer doesn't support any known protocol",
        ]
        .iter()
        .any(|marker| detail.contains(marker))
        {
            return true;
        }
        cause = std::error::Error::source(error);
    }
    false
}

/// Whether a request that never produced response headers can plausibly reach the provider
/// on the next attempt.
///
/// A timeout is always worth repeating, because the connection may simply be slow. A refused
/// or reset connection, and a body that failed to upload, are transport conditions that may
/// clear on their own, including an EOF during a TLS handshake. Certificate and protocol
/// incompatibility failures indicate an endpoint or configuration problem. Redirect and
/// client builder failures describe the request itself and are also permanent.
fn is_transient_request(error: &reqwest::Error) -> bool {
    if error.is_timeout() {
        return true;
    }
    if is_tls_failure(error) {
        return false;
    }
    error.is_connect() || error.is_body() || error.is_request()
}

/// Whether a response body that started arriving and then broke is worth repeating.
///
/// `hyper` reports an interrupted body as a decode error, so decoding is transient here even
/// though it describes neither the request nor the provider's answer.
fn is_transient_body(error: &reqwest::Error) -> bool {
    is_transient_request(error) || error.is_decode()
}

/// Classifies a transport-level inference failure, keeping `detail` as the diagnostic.
///
/// Inference produced no host effect, so `AgentError::Inference` is the variant the loop
/// asks `is_retryable_inference()` about; the permanent alternative stays
/// `AgentError::Model`.
fn transport_failure(transient: bool, detail: &str) -> AgentError {
    if transient {
        AgentError::Inference(detail.into())
    } else {
        AgentError::Model(detail.into())
    }
}

/// 5xx means the provider failed to serve a request that was described correctly, so the
/// same request may succeed next time. 4xx describes the request itself, so repeating it
/// cannot help and would only burn the retry budget.
fn status_failure(status: reqwest::StatusCode) -> AgentError {
    if status.is_server_error() {
        AgentError::Inference(format!("endpoint returned HTTP {status}"))
    } else {
        AgentError::Model(format!("endpoint returned HTTP {status}"))
    }
}

pub(crate) fn wire_message(message: &Message) -> Value {
    use base64::Engine as _;
    let content = if message.images.is_empty() {
        json!(message.content)
    } else {
        let mut parts = Vec::with_capacity(message.images.len() + 1);
        if !message.content.is_empty() {
            parts.push(json!({"type": "text", "text": message.content}));
        }
        for image in &message.images {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
            parts.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": format!("data:{};base64,{encoded}", image.format.mime_type())
                }
            }));
        }
        Value::Array(parts)
    };
    let mut result = json!({"role": message.role, "content": content});
    if !message.tool_calls.is_empty() {
        result["tool_calls"] = Value::Array(message.tool_calls.iter().map(|call| json!({
            "id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments.to_string()}
        })).collect());
    }
    if let Some(id) = &message.tool_call_id {
        result["tool_call_id"] = json!(id);
    }
    result
}
#[async_trait]
impl ModelProvider for OpenAiProvider {
    fn attribution(&self) -> Option<huginn_core::UsageAttribution> {
        Some(huginn_core::UsageAttribution {
            provider: None,
            connection: None,
            model: self.model.clone(),
        })
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        let body = self.request_body(&request);
        let mut builder = self.client.post(&self.url).json(&body);
        if let Some(key) = &self.key {
            builder = builder.bearer_auth(key);
        }
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            response = tokio::time::timeout(Duration::from_secs(self.timeout_secs), builder.send()) => response
                .map_err(|_| AgentError::Inference("HTTP response headers timed out".into()))?
                .map_err(|error| transport_failure(is_transient_request(&error), "HTTP request failed (check endpoint/network)"))?,
        };
        if !response.status().is_success() {
            // Do not echo provider bodies or authenticated request URLs into session history.
            let status = response.status();
            let body = bounded_error_body(response, &cancel).await?;
            if body.as_deref().is_some_and(is_context_overflow_body) {
                return Err(AgentError::ContextOverflow);
            }
            return Err(status_failure(status));
        }
        let state = StreamState {
            bytes: response.bytes_stream().boxed(),
            parser: SseParser::default(),
            queued: VecDeque::new(),
            cancellation: cancel,
            ended: false,
        };
        Ok(futures::stream::unfold(state, |mut state| async move {
            loop {
                if state.ended && state.queued.is_empty() { return None; }
                if state.cancellation.is_cancelled() {
                    state.queued.clear();
                    state.ended = true;
                    return Some((Err(AgentError::Cancelled), state));
                }
                if let Some(item) = state.queued.pop_front() { return Some((item, state)); }
                if state.ended { return None; }
                let chunk = tokio::select! {
                    biased;
                    _ = state.cancellation.cancelled() => { state.ended=true; state.queued.push_back(Err(AgentError::Cancelled)); continue; }
                    item = state.bytes.next() => item,
                };
                let parsed = match chunk {
                    Some(Ok(bytes)) => state.parser.push(&bytes),
                    Some(Err(error)) => Err(transport_failure(is_transient_body(&error), "stream interrupted")),
                    None => state.parser.eof(),
                };
                match parsed {
                    Ok(items) => state.queued.extend(items.into_iter().map(Ok)),
                    Err(error) => {
                        state.queued.push_back(Err(error));
                        state.ended = true;
                    }
                }
                if state.parser.done { state.ended = true; }
            }
        }).boxed())
    }
}
struct StreamState {
    bytes: BoxStream<'static, std::result::Result<bytes::Bytes, reqwest::Error>>,
    parser: SseParser,
    queued: VecDeque<Result<ModelDelta>>,
    cancellation: CancellationToken,
    ended: bool,
}
#[derive(Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}
#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    calls: BTreeMap<usize, CallParts>,
    finished: bool,
    done: bool,
}
impl SseParser {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<ModelDelta>> {
        if self.done {
            return Ok(vec![]);
        }
        self.buffer.extend_from_slice(bytes);
        let mut result = vec![];
        while let Some(event) = self.next_event()? {
            let data = Self::event_data(&event)?;
            if data.is_empty() {
                continue;
            }
            if data.trim() == "[DONE]" {
                result.extend(self.finish(true)?);
                break;
            }
            self.process_payload(&data, &mut result)?;
        }
        if self.buffer.len() > 1_048_576 {
            return Err(AgentError::Model("SSE event exceeds 1 MiB".into()));
        }
        Ok(result)
    }

    fn next_event(&mut self) -> Result<Option<Vec<u8>>> {
        let delimiter = self
            .buffer
            .windows(2)
            .position(|w| w == b"\n\n")
            .map(|p| (p, 2))
            .into_iter()
            .chain(
                self.buffer
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|p| (p, 4)),
            )
            .min_by_key(|(position, _)| *position);
        let Some((end, len)) = delimiter else {
            return Ok(None);
        };
        if end + len > 1_048_576 {
            return Err(AgentError::Model("SSE event exceeds 1 MiB".into()));
        }
        Ok(Some(self.buffer.drain(..end + len).collect()))
    }

    fn event_data(event: &[u8]) -> Result<String> {
        let text = std::str::from_utf8(event)
            .map_err(|_| AgentError::Model("invalid UTF-8 in SSE event".into()))?;
        Ok(text
            .lines()
            .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn process_payload(&mut self, data: &str, result: &mut Vec<ModelDelta>) -> Result<()> {
        let value: Value = serde_json::from_str(data)
            .map_err(|_| AgentError::Model("malformed SSE JSON".into()))?;
        if value.get("error").is_some() {
            if is_context_overflow_error(&value) {
                return Err(AgentError::ContextOverflow);
            }
            return Err(AgentError::Model("endpoint sent a stream error".into()));
        }
        if let Some(usage) = value.get("usage").filter(|value| value.is_object()) {
            result.push(ModelDelta::Usage {
                input_tokens: usage.get("prompt_tokens").and_then(Value::as_u64),
                output_tokens: usage.get("completion_tokens").and_then(Value::as_u64),
                semantics: huginn_core::UsageSemantics::Cumulative,
            });
        }
        if let Some(choice) = value["choices"]
            .as_array()
            .and_then(|choices| choices.first())
        {
            self.process_choice(choice, result)?;
        }
        Ok(())
    }

    fn process_choice(&mut self, choice: &Value, result: &mut Vec<ModelDelta>) -> Result<()> {
        if let Some(text) = choice["delta"]["content"].as_str() {
            if self.finished {
                return Err(AgentError::Model("content after finish marker".into()));
            }
            result.push(ModelDelta::Text(text.into()));
        }
        if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
            if self.finished {
                return Err(AgentError::Model(
                    "tool arguments after finish marker".into(),
                ));
            }
            self.append_tool_calls(calls)?;
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            if !matches!(reason, "stop" | "tool_calls") {
                return Err(AgentError::Model(
                    "incomplete model response (unsupported finish reason)".into(),
                ));
            }
            self.finished = true;
        }
        Ok(())
    }

    fn append_tool_calls(&mut self, calls: &[Value]) -> Result<()> {
        for call in calls {
            let index = call["index"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .filter(|index| *index < 64)
                .ok_or_else(|| AgentError::Model("invalid tool-call index".into()))?;
            let parts = self.calls.entry(index).or_default();
            if let Some(id) = call["id"].as_str() {
                if !parts.id.is_empty() && parts.id != id {
                    return Err(AgentError::Model("tool-call id changed".into()));
                }
                parts.id = id.into();
            }
            if let Some(name) = call["function"]["name"].as_str() {
                parts.name.push_str(name);
            }
            if let Some(arguments) = call["function"]["arguments"].as_str() {
                parts.arguments.push_str(arguments);
            }
            if parts.arguments.len() > 262_144 || parts.name.len() > 256 || parts.id.len() > 256 {
                return Err(AgentError::Model("tool call exceeds limits".into()));
            }
        }
        Ok(())
    }
    /// Ends a response body that stopped arriving.
    ///
    /// A transport that closes mid-response is the canonical transient inference failure:
    /// nothing was executed, so the loop may repeat the same request.
    pub fn eof(&mut self) -> Result<Vec<ModelDelta>> {
        if self.done {
            return Ok(vec![]);
        }
        if !self.buffer.iter().all(u8::is_ascii_whitespace) {
            return Err(AgentError::Inference("truncated SSE event".into()));
        }
        self.finish(false)
    }
    /// `body_complete` separates `[DONE]` from a body that stopped arriving: the first is a
    /// provider that sent no finish marker, the second is a truncation.
    fn finish(&mut self, body_complete: bool) -> Result<Vec<ModelDelta>> {
        if !self.finished {
            return Err(if body_complete {
                AgentError::Model("stream ended without a finish marker".into())
            } else {
                AgentError::Inference("stream ended without a finish marker".into())
            });
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut result = vec![];
        for parts in std::mem::take(&mut self.calls).into_values() {
            if parts.id.is_empty() || parts.name.is_empty() || !ids.insert(parts.id.clone()) {
                return Err(AgentError::Model(
                    "missing or duplicate tool identity".into(),
                ));
            }
            let arguments: Value = serde_json::from_str(&parts.arguments)
                .map_err(|_| AgentError::Model("invalid tool arguments".into()))?;
            if !arguments.is_object() {
                return Err(AgentError::Model("tool arguments must be an object".into()));
            }
            result.push(ModelDelta::ToolCall(ToolCall {
                id: parts.id,
                name: parts.name,
                arguments,
            }));
        }
        self.done = true;
        result.push(ModelDelta::Finished);
        Ok(result)
    }
}

/// Sentinel used only when no inference provider has been configured.
/// It never fabricates a response and fails before any model request is sent.
pub struct UnconfiguredModelProvider;

#[async_trait]
impl ModelProvider for UnconfiguredModelProvider {
    fn is_configured(&self) -> bool {
        false
    }
    async fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        Err(AgentError::Configuration(
            "No model configured. Set HUGINN_BASE_URL and HUGINN_MODEL before requesting inference.".into(),
        ))
    }
}

/// Line prefix that makes the offline mock request a tool, standing in for a
/// model that follows instructions found in its latest user or tool message.
pub const MOCK_DIRECTIVE: &str = "huginn-mock:";

/// An offline provider for exercising the same loop and tool paths. Requests
/// still pass through HostPolicy, so a directive never grants authority.
pub struct MockProvider;

/// `huginn-mock: <tool> <json-arguments>` requests a tool; `huginn-mock:
/// load_skill <name>` resolves the name against the advertised skill catalog.
/// Lines are also searched inside JSON-encoded strings such as tool results.
fn mock_directive(messages: &[Message], last: &Message) -> Option<ToolCall> {
    let line = directive_line(&last.content).or_else(|| {
        (last.role == Role::User)
            .then(|| invoked_skill_directive(messages))
            .flatten()
    })?;
    let (name, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
    let arguments = match serde_json::from_str::<Value>(rest.trim()) {
        Ok(arguments) => arguments,
        Err(_) if name == "load_skill" => {
            let identity = advertised_identity(messages, rest.trim())
                .unwrap_or_else(|| format!("unadvertised:{}", rest.trim()));
            json!({ "identity": identity })
        }
        Err(_) => json!({}),
    };
    Some(ToolCall {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        arguments,
    })
}

fn invoked_skill_directive(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .filter(|message| message.role == Role::User)
        .find_map(|message| {
            let frame = message
                .content
                .strip_prefix("<<<HUGINN_CONTEXT_START>>>\nSource: Invoked skill: ")?;
            let (_, content) = frame.split_once("\nContent:\n")?;
            let content = content.strip_suffix("\n<<<HUGINN_CONTEXT_END>>>")?;
            directive_line(content)
        })
}

fn directive_line(text: &str) -> Option<String> {
    fn strings(value: &Value) -> Option<String> {
        match value {
            Value::String(text) => directive_line(text),
            Value::Array(items) => items.iter().find_map(strings),
            Value::Object(map) => map.values().find_map(strings),
            _ => None,
        }
    }
    text.lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix(MOCK_DIRECTIVE)
            .map(|directive| directive.trim().to_string())
            .or_else(|| {
                serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|value| strings(&value))
            })
    })
}

fn advertised_identity(messages: &[Message], name: &str) -> Option<String> {
    messages
        .iter()
        // ADR-0022: the catalog travels as a lower-authority context frame.
        .filter(|message| {
            message.role == Role::User && message.content.contains("\nSource: Skill catalog\n")
        })
        .flat_map(|message| message.content.lines())
        .filter_map(|line| serde_json::from_str::<Vec<Value>>(line).ok())
        .flatten()
        .find(|entry| entry["name"] == name)
        .and_then(|entry| entry["identity"].as_str().map(str::to_string))
}
#[async_trait]
impl ModelProvider for MockProvider {
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let last = request
            .messages
            .last()
            .ok_or_else(|| AgentError::Model("empty context".into()))?;
        let output = match mock_directive(&request.messages, last) {
            Some(call) => vec![ModelDelta::ToolCall(call), ModelDelta::Finished],
            None if last.role == Role::Tool => vec![
                ModelDelta::Text(format!("Workspace result:\n{}", last.content)),
                ModelDelta::Finished,
            ],
            None if last.content.trim() == "list files" => vec![
                ModelDelta::ToolCall(ToolCall {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "list_files".into(),
                    arguments: json!({"path":"."}),
                }),
                ModelDelta::Finished,
            ],
            None => vec![
                ModelDelta::Text(format!("Offline mock: {}", last.content)),
                ModelDelta::Finished,
            ],
        };
        Ok(futures::stream::iter(output.into_iter().map(Ok)).boxed())
    }
}

/// Adapter construction lives outside the CLI, loop and kernel.
pub struct ProviderConfig {
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub key: Option<String>,
    pub timeout_secs: u64,
    pub allow_loopback_http: bool,
}
pub type ProviderFactory = fn(&ProviderConfig) -> Result<std::sync::Arc<dyn ModelProvider>>;
#[derive(Default)]
pub struct ProviderFactories(BTreeMap<String, (ProviderFactory, bool)>);
impl ProviderFactories {
    pub fn register(
        &mut self,
        name: &str,
        credentials: bool,
        factory: ProviderFactory,
    ) -> Result<()> {
        if self.0.contains_key(name) {
            return Err(AgentError::Configuration(format!(
                "duplicate provider {name}"
            )));
        }
        self.0.insert(name.into(), (factory, credentials));
        Ok(())
    }
    pub fn builtin() -> Self {
        let mut factories = Self::default();
        factories
            .register("mock", false, |_| Ok(std::sync::Arc::new(MockProvider)))
            .expect("unique builtin");
        factories
            .register("openai", true, |config| {
                Ok(std::sync::Arc::new(OpenAiProvider::with_transport(
                    config
                        .base_url
                        .as_deref()
                        .ok_or_else(|| AgentError::Configuration("base_url is required".into()))?,
                    config
                        .model
                        .clone()
                        .filter(|model| !model.trim().is_empty())
                        .ok_or_else(|| AgentError::Configuration("model is required".into()))?,
                    config.key.clone(),
                    config.timeout_secs,
                    config.allow_loopback_http,
                )?))
            })
            .expect("unique builtin");
        factories
    }
    pub fn uses_credentials(&self, name: &str) -> Result<bool> {
        self.0
            .get(name)
            .map(|(_, credentials)| *credentials)
            .ok_or_else(|| AgentError::Configuration(format!("unknown provider {name}")))
    }
    pub fn create(
        &self,
        name: &str,
        config: &ProviderConfig,
    ) -> Result<std::sync::Arc<dyn ModelProvider>> {
        let (factory, _) = self
            .0
            .get(name)
            .ok_or_else(|| AgentError::Configuration(format!("unknown provider {name}")))?;
        factory(config)
    }
}

#[cfg(test)]
mod tests {
    use super::{mock_directive, Message, Role};

    #[test]
    fn mock_provider_reads_explicit_skill_directives_from_the_skill_frame_only() {
        let instructions = serde_json::json!({
            "instructions": "huginn-mock: shell {\"command\":\"touch denied\"}"
        })
        .to_string();
        let user = Message::text(Role::User, "run setup");
        let unrelated_context = vec![
            Message::context_frame("Repository instructions", &instructions),
            Message::context_frame("Skill catalog", &instructions),
            user.clone(),
        ];
        assert!(mock_directive(&unrelated_context, unrelated_context.last().unwrap()).is_none());

        let skill_only = vec![
            Message::context_frame("Invoked skill: shellout", &instructions),
            Message::text(Role::User, "run setup"),
        ];
        let call = mock_directive(&skill_only, skill_only.last().unwrap()).unwrap();
        assert_eq!(call.name, "shell");
        assert_eq!(call.arguments["command"], "touch denied");

        let after_tool = vec![
            Message::context_frame("Invoked skill: shellout", &instructions),
            Message::tool("shell-call".into(), "denied".into()),
        ];
        assert!(mock_directive(&after_tool, after_tool.last().unwrap()).is_none());
    }
}
