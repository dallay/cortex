use super::{
    engine::{load_component_bytes, new_engine},
    WasmActivity, DEADLINE_SECS, FUEL, MAX_COMPONENT_BYTES, MEMORY_BYTES, YIELD_FUEL,
};
use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::providers::catalog_id;
use huginn_core::{
    connections::{valid_identifier, ConnectionMaterial},
    kernel::{Manifest, Plugin, PluginContext},
    providers::{
        AuthenticationMethod, ModelDescriptor, ModelSelection, ProviderAdapter,
        ProviderCatalogService, ProviderDescriptor, ProviderError,
    },
    AgentError, CancellationToken, ModelDelta, ModelProvider, ModelRequest, Result, ToolCall,
    UsageSemantics,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use wasmtime::{component::Component, Engine};

const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;
const MAX_MODELS: usize = 1024;
const MAX_DISPLAY_NAME_BYTES: usize = 256;
const MAX_ROUTE_BYTES: usize = 512;
const MAX_REQUEST_BYTES: usize = 24 * 1024 * 1024;
const MAX_ENCODED_BODY_BYTES: usize = 24 * 1024 * 1024;
const MAX_SSE_DATA_BYTES: usize = 1024 * 1024;
const MAX_SSE_DATA_EVENTS: usize = 16_384;
const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_DECODED_EVENT_BYTES: usize = 1024 * 1024;
const MAX_DECODED_STREAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOOL_CALLS: u64 = 64;
const MAX_TOOL_ID_BYTES: usize = 256;
const MAX_TOOL_NAME_BYTES: usize = 256;
const MAX_TOOL_ARGUMENTS_BYTES: usize = 256 * 1024;

pub(super) mod bindings {
    wasmtime::component::bindgen!({
        path: "../plugin-api/wit/experimental-providers",
        world: "external-provider",
        exports: { default: async },
    });
}

pub struct WasmProviderPlugin {
    runtime: Arc<WasmProviderRuntime>,
    metadata: Arc<ValidatedProviderMetadata>,
    id: String,
    timeout_secs: u64,
}

impl WasmProviderPlugin {
    pub async fn load(path: &Path) -> Result<Self> {
        Self::load_with_timeout_secs(path, 120).await
    }

    pub async fn load_with_timeout_secs(path: &Path, timeout_secs: u64) -> Result<Self> {
        if !(1..=3600).contains(&timeout_secs) {
            return Err(error("provider timeout must be between 1 and 3600 seconds"));
        }
        let path = path.to_path_buf();
        let compiled = tokio::task::spawn_blocking(move || compile_component(&path))
            .await
            .map_err(|_| error("provider component compilation task failed"))??;
        let runtime = Arc::new(compiled.runtime);
        let descriptor = runtime.descriptor().await?;
        let metadata = Arc::new(parse_metadata(&descriptor)?);
        Ok(Self {
            runtime,
            metadata,
            id: compiled.id,
            timeout_secs,
        })
    }

    pub fn activity(&self) -> WasmActivity {
        self.runtime.activity.clone()
    }
}

#[async_trait]
impl Plugin for WasmProviderPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id.clone(),
            provides: vec![],
            requires: vec![catalog_id()],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        ctx.resolve::<ProviderCatalogService>(&catalog_id())?
            .0
            .register(ctx, Arc::new(self.clone_adapter()))?;
        Ok(())
    }
}

impl WasmProviderPlugin {
    fn clone_adapter(&self) -> WasmProviderAdapter {
        WasmProviderAdapter {
            runtime: self.runtime.clone(),
            metadata: self.metadata.clone(),
            timeout_secs: self.timeout_secs,
        }
    }
}

struct ValidatedProviderMetadata {
    descriptor: ProviderDescriptor,
    inference_path: String,
}

struct WasmProviderRuntime {
    engine: Engine,
    pre: bindings::ExternalProviderPre<ProviderState>,
    activity: WasmActivity,
    slots: Arc<tokio::sync::Semaphore>,
}

struct ProviderState {
    limits: wasmtime::StoreLimits,
    activity: WasmActivity,
}

impl Drop for ProviderState {
    fn drop(&mut self) {
        self.activity.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

struct CompiledProvider {
    runtime: WasmProviderRuntime,
    id: String,
}

fn compile_component(path: &Path) -> Result<CompiledProvider> {
    let bytes = load_component_bytes(path)?;
    if bytes.len() as u64 > MAX_COMPONENT_BYTES {
        return Err(error("provider component exceeds 16 MiB"));
    }
    let digest = Sha256::digest(&bytes);
    let id = format!(
        "wasm.external-provider.{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let engine = new_engine()?;
    let component = Component::new(&engine, bytes)
        .map_err(|_| error("invalid external provider WASM component"))?;
    let component_type = component.component_type();
    if component_type.imports(&engine).next().is_some() {
        return Err(error(
            "external provider components cannot import host interfaces",
        ));
    }
    if component_type.exports(&engine).count() != 1 {
        return Err(error(
            "external provider component must export only huginn:external-providers/provider@0.1.0",
        ));
    }
    let linker = wasmtime::component::Linker::new(&engine);
    let pre = bindings::ExternalProviderPre::new(
        linker
            .instantiate_pre(&component)
            .map_err(|_| error("external provider component has incompatible imports"))?,
    )
    .map_err(|_| error("external provider component has incompatible exports or version"))?;
    Ok(CompiledProvider {
        runtime: WasmProviderRuntime {
            engine,
            pre,
            activity: WasmActivity::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(1)),
        },
        id,
    })
}

impl WasmProviderRuntime {
    async fn descriptor(&self) -> Result<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS);
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("external provider component is busy"))?;
        let mut store = self.store()?;
        let call = async {
            let instance = self.pre.instantiate_async(&mut store).await.map_err(|_| {
                error("external provider initialization trapped or exceeded limits")
            })?;
            instance
                .huginn_external_providers_provider()
                .call_descriptor(&mut store)
                .await
                .map_err(|_| error("external provider descriptor call failed"))
        };
        tokio::time::timeout_at(deadline, call)
            .await
            .map_err(|_| error("external provider descriptor exceeded deadline"))?
    }

    async fn encode_request(
        &self,
        request_json: &str,
        total_deadline: tokio::time::Instant,
    ) -> Result<String> {
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("external provider component is busy"))?;
        let mut store = self.store()?;
        let call = async {
            let instance = self
                .pre
                .instantiate_async(&mut store)
                .await
                .map_err(|_| error("external provider initialization failed"))?;
            instance
                .huginn_external_providers_provider()
                .call_encode_request(&mut store, request_json)
                .await
                .map_err(|_| error("external provider request codec failed"))?
                .map_err(|_| error("external provider rejected the request"))
        };
        let deadline =
            total_deadline.min(tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS));
        tokio::time::timeout_at(deadline, call)
            .await
            .map_err(|_| error("external provider request codec exceeded deadline"))?
    }

    async fn decode_event(
        &self,
        event_json: &str,
        total_deadline: tokio::time::Instant,
    ) -> Result<String> {
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("external provider component is busy"))?;
        let mut store = self.store()?;
        let call = async {
            let instance = self
                .pre
                .instantiate_async(&mut store)
                .await
                .map_err(|_| error("external provider initialization failed"))?;
            instance
                .huginn_external_providers_provider()
                .call_decode_event(&mut store, event_json)
                .await
                .map_err(|_| error("external provider event codec failed"))?
                .map_err(|_| error("external provider rejected the event"))
        };
        let deadline =
            total_deadline.min(tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS));
        tokio::time::timeout_at(deadline, call)
            .await
            .map_err(|_| error("external provider event codec exceeded deadline"))?
    }

    fn store(&self) -> Result<wasmtime::Store<ProviderState>> {
        self.activity.0.active.fetch_add(1, Ordering::AcqRel);
        let state = ProviderState {
            limits: wasmtime::StoreLimitsBuilder::new()
                .memory_size(MEMORY_BYTES)
                .table_elements(10_000)
                .instances(16)
                .tables(4)
                .memories(1)
                .trap_on_grow_failure(true)
                .build(),
            activity: self.activity.clone(),
        };
        let mut store = wasmtime::Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(FUEL)
            .map_err(|_| error("cannot set external provider fuel"))?;
        store
            .fuel_async_yield_interval(Some(YIELD_FUEL))
            .map_err(|_| error("cannot set external provider yield budget"))?;
        Ok(store)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProviderMetadata {
    id: String,
    display_name: String,
    inference_path: String,
    authentication: Vec<String>,
    models: Vec<RawModelMetadata>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModelMetadata {
    id: String,
    supports_tools: bool,
}

fn parse_metadata(descriptor: &str) -> Result<ValidatedProviderMetadata> {
    if descriptor.len() > MAX_DESCRIPTOR_BYTES {
        return Err(error("external provider descriptor exceeds 64 KiB"));
    }
    let raw: RawProviderMetadata = serde_json::from_str(descriptor)
        .map_err(|_| error("external provider descriptor is malformed"))?;
    if !valid_identifier(&raw.id)
        || raw.display_name.is_empty()
        || raw.display_name.len() > MAX_DISPLAY_NAME_BYTES
        || raw.display_name.chars().any(char::is_control)
        || raw.models.is_empty()
        || raw.models.len() > MAX_MODELS
        || !valid_relative_route(&raw.inference_path)
    {
        return Err(error(
            "external provider descriptor violates metadata limits",
        ));
    }
    let mut model_ids = HashSet::with_capacity(raw.models.len());
    if raw
        .models
        .iter()
        .any(|model| !valid_identifier(&model.id) || !model_ids.insert(model.id.as_str()))
    {
        return Err(error(
            "external provider model metadata is invalid or duplicated",
        ));
    }
    if raw.authentication.is_empty() {
        return Err(error("external provider authentication methods are empty"));
    }
    let mut authentication = Vec::with_capacity(raw.authentication.len());
    for method in &raw.authentication {
        let method = match method.as_str() {
            "none" => AuthenticationMethod::None,
            "api_key" => AuthenticationMethod::ApiKey,
            _ => {
                return Err(error(
                    "external provider authentication method is unsupported",
                ))
            }
        };
        if authentication.contains(&method) {
            return Err(error(
                "external provider authentication method is duplicated",
            ));
        }
        authentication.push(method);
    }
    let models = raw
        .models
        .into_iter()
        .map(|model| ModelDescriptor {
            id: model.id,
            supports_tools: model.supports_tools,
        })
        .collect();
    Ok(ValidatedProviderMetadata {
        descriptor: ProviderDescriptor {
            id: raw.id,
            display_name: raw.display_name,
            models,
            authentication,
        },
        inference_path: raw.inference_path,
    })
}

fn valid_relative_route(route: &str) -> bool {
    !route.is_empty()
        && route.len() <= MAX_ROUTE_BYTES
        && route.is_ascii()
        && !route.starts_with('/')
        && !route
            .chars()
            .any(|character| matches!(character, '%' | '\\' | '?' | '#'))
        && route.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-')
                })
        })
}

struct WasmProviderAdapter {
    runtime: Arc<WasmProviderRuntime>,
    metadata: Arc<ValidatedProviderMetadata>,
    timeout_secs: u64,
}

#[async_trait]
impl ProviderAdapter for WasmProviderAdapter {
    fn descriptor(&self) -> ProviderDescriptor {
        self.metadata.descriptor.clone()
    }

    async fn create_model(
        &self,
        _selection: &ModelSelection,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn ModelProvider>> {
        Err(ProviderError::Unavailable.into())
    }

    async fn create_connection_model(
        &self,
        selection: &ModelSelection,
        material: ConnectionMaterial,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn ModelProvider>> {
        let endpoint = validate_connection(selection, &material, &self.metadata)?;
        Ok(Arc::new(WasmProviderModel {
            runtime: self.runtime.clone(),
            model: selection.model.clone(),
            endpoint,
            allow_loopback_http: material.settings.allow_loopback_http,
            timeout_secs: self.timeout_secs,
            secret: if material.settings.requires_secret {
                material.secret
            } else {
                None
            },
        }))
    }
}

fn validate_connection(
    selection: &ModelSelection,
    material: &ConnectionMaterial,
    metadata: &ValidatedProviderMetadata,
) -> Result<reqwest::Url> {
    material.settings.validate()?;
    let provider = &metadata.descriptor.id;
    if material.settings.provider != *provider
        || selection.connection.adapter.provider != *provider
        || selection.model != material.settings.model
        || !metadata
            .descriptor
            .models
            .iter()
            .any(|model| model.id == selection.model)
    {
        return Err(ProviderError::InvalidModel.into());
    }
    let authentication = &metadata.descriptor.authentication;
    if material.settings.requires_secret {
        if !authentication.contains(&AuthenticationMethod::ApiKey)
            || material
                .secret
                .as_ref()
                .is_none_or(|secret| secret.expose().is_empty())
        {
            return Err(ProviderError::Unavailable.into());
        }
    } else if !authentication.contains(&AuthenticationMethod::None) {
        return Err(ProviderError::Unavailable.into());
    }
    let endpoint = material
        .settings
        .endpoint
        .as_deref()
        .ok_or_else(|| error("provider connection endpoint is required"))?;
    let mut url = reqwest::Url::parse(endpoint)
        .map_err(|_| error("provider connection endpoint is invalid"))?;
    let origin = url.origin();
    let base_path = url.path().trim_end_matches('/');
    let path = if base_path.is_empty() {
        format!("/{0}", metadata.inference_path)
    } else {
        format!("{base_path}/{0}", metadata.inference_path)
    };
    url.set_path(&path);
    if url.origin() != origin {
        return Err(error(
            "provider route changed the configured endpoint origin",
        ));
    }
    Ok(url)
}

struct WasmProviderModel {
    runtime: Arc<WasmProviderRuntime>,
    model: String,
    endpoint: reqwest::Url,
    allow_loopback_http: bool,
    timeout_secs: u64,
    secret: Option<huginn_core::connections::Secret>,
}

#[async_trait]
impl ModelProvider for WasmProviderModel {
    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        if cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(self.timeout_secs);
        let client = crate::model::transport_client(
            self.endpoint.as_str(),
            self.timeout_secs,
            self.allow_loopback_http,
        )?;
        let request_json = canonical_request(&self.model, &request)?;
        if request_json.len() > MAX_REQUEST_BYTES {
            return Err(error("external provider request exceeds 24 MiB"));
        }
        let encoded = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(AgentError::Cancelled),
            result = self.runtime.encode_request(&request_json, deadline) => result?,
        };
        let encoded = validate_encoded_body(encoded)?;
        let mut http_request = client
            .post(self.endpoint.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .body(encoded);
        if let Some(secret) = &self.secret {
            http_request = http_request.bearer_auth(secret.expose());
        }
        let response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(AgentError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => {
                return Err(error("external provider request exceeded deadline"));
            }
            result = http_request.send() => {
                result.map_err(|_| error("external provider HTTP request failed"))?
            }
        };
        if !response.status().is_success() {
            return Err(error(
                "external provider returned an unsuccessful HTTP status",
            ));
        }
        if !response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value.split(';').next().is_some_and(|media_type| {
                    media_type.trim().eq_ignore_ascii_case("text/event-stream")
                })
            })
        {
            return Err(error("external provider response is not an event stream"));
        }
        for value in response.headers().get_all(reqwest::header::CONTENT_LENGTH) {
            let content_length = value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| error("external provider Content-Length is invalid"))?;
            if content_length > MAX_HTTP_RESPONSE_BYTES as u64 {
                return Err(error("external provider response exceeds 16 MiB"));
            }
        }
        Ok(futures::stream::unfold(
            WasmStreamState {
                runtime: self.runtime.clone(),
                body: response.bytes_stream().boxed(),
                framer: SseFramer::default(),
                received_bytes: 0,
                decoded_output_bytes: 0,
                deadline,
                cancellation,
                tool_calls: BTreeMap::new(),
                queue: VecDeque::new(),
                finished: false,
                done_seen: false,
                ended: false,
            },
            |mut state| async move { state.next_delta().await.map(|delta| (delta, state)) },
        )
        .boxed())
    }
}

fn canonical_request(model: &str, request: &ModelRequest) -> Result<String> {
    let mut body = serde_json::json!({
        "model": model,
        "messages": request
            .messages
            .iter()
            .map(crate::model::wire_message)
            .collect::<Vec<_>>(),
        "max_tokens": request.max_tokens,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if !request.tools.is_empty() {
        body["tools"] = serde_json::Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    serde_json::json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.input_schema,
                        }
                    })
                })
                .collect(),
        );
    }
    serde_json::to_string(&body)
        .map_err(|_| error("external provider request serialization failed"))
}

fn validate_encoded_body(encoded: String) -> Result<String> {
    if encoded.len() > MAX_ENCODED_BODY_BYTES {
        return Err(error("external provider encoded body exceeds 24 MiB"));
    }
    let body: Value = serde_json::from_str(&encoded)
        .map_err(|_| error("external provider request body is invalid JSON"))?;
    if !body.is_object() {
        return Err(error("external provider request body must be an object"));
    }
    Ok(encoded)
}

fn record_http_bytes(received: &mut usize, chunk_bytes: usize) -> Result<()> {
    let total = received
        .checked_add(chunk_bytes)
        .filter(|total| *total <= MAX_HTTP_RESPONSE_BYTES)
        .ok_or_else(|| error("external provider response exceeds 16 MiB"))?;
    *received = total;
    Ok(())
}

fn validate_decoded_output_budget(output: &str, aggregated: &mut usize) -> Result<()> {
    if output.len() > MAX_DECODED_EVENT_BYTES {
        return Err(error("external provider decoded event exceeds 1 MiB"));
    }
    let total = aggregated
        .checked_add(output.len())
        .filter(|total| *total <= MAX_DECODED_STREAM_BYTES)
        .ok_or_else(|| error("external provider decoded stream exceeds 16 MiB"))?;
    *aggregated = total;
    Ok(())
}

#[derive(Default)]
struct SseFramer {
    line: Vec<u8>,
    data: String,
    has_data: bool,
    data_event_count: usize,
    skip_lf: bool,
}

impl SseFramer {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Option<String>>> {
        let mut events = Vec::new();
        for byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if *byte == b'\n' {
                    continue;
                }
            }
            match *byte {
                b'\r' => {
                    self.process_line(&mut events)?;
                    self.skip_lf = true;
                }
                b'\n' => self.process_line(&mut events)?,
                byte => self.line.push(byte),
            }
        }
        Ok(events)
    }

    fn process_line(&mut self, events: &mut Vec<Option<String>>) -> Result<()> {
        let line = std::str::from_utf8(&self.line)
            .map_err(|_| error("external provider sent invalid SSE text"))?;
        if line.is_empty() {
            if self.has_data {
                if self.data_event_count == MAX_SSE_DATA_EVENTS {
                    return Err(error("external provider SSE exceeds 16384 data events"));
                }
                self.data_event_count += 1;
                events.push(Some(std::mem::take(&mut self.data)));
            } else {
                events.push(None);
            }
            self.has_data = false;
        } else if !line.starts_with(':') {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            if field == "data" {
                let value = value.strip_prefix(' ').unwrap_or(value);
                let separator_len = usize::from(self.has_data);
                let event_size = self
                    .data
                    .len()
                    .saturating_add(separator_len)
                    .saturating_add(value.len());
                if event_size > MAX_SSE_DATA_BYTES {
                    return Err(error("external provider SSE data event exceeds 1 MiB"));
                }
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
        }
        self.line.clear();
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        if !self.line.is_empty() || self.has_data {
            return Err(error(
                "external provider ended with an incomplete SSE event",
            ));
        }
        Ok(())
    }
}

struct WasmStreamState {
    runtime: Arc<WasmProviderRuntime>,
    body: BoxStream<'static, std::result::Result<bytes::Bytes, reqwest::Error>>,
    framer: SseFramer,
    received_bytes: usize,
    decoded_output_bytes: usize,
    deadline: tokio::time::Instant,
    cancellation: CancellationToken,
    tool_calls: BTreeMap<u64, ToolCallAccumulator>,
    queue: VecDeque<Result<ModelDelta>>,
    finished: bool,
    done_seen: bool,
    ended: bool,
}

#[derive(Default)]
struct ToolCallAccumulator {
    id: Option<String>,
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum DecodedDelta {
    Text {
        text: String,
    },
    ToolCallFragment {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
    },
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        #[serde(default, deserialize_with = "deserialize_usage_semantics")]
        semantics: Option<String>,
    },
    Finish {
        reason: String,
    },
}

fn deserialize_usage_semantics<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

impl WasmStreamState {
    async fn next_delta(&mut self) -> Option<Result<ModelDelta>> {
        loop {
            if self.cancellation.is_cancelled() {
                self.ended = true;
                self.queue.clear();
                return Some(Err(AgentError::Cancelled));
            }
            if tokio::time::Instant::now() >= self.deadline {
                self.ended = true;
                self.queue.clear();
                return Some(Err(error("external provider stream exceeded deadline")));
            }
            if let Some(delta) = self.queue.pop_front() {
                return Some(delta);
            }
            if self.ended {
                return None;
            }
            let next_chunk = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => {
                    self.ended = true;
                    self.queue.clear();
                    return Some(Err(AgentError::Cancelled));
                }
                _ = tokio::time::sleep_until(self.deadline) => {
                    self.ended = true;
                    self.queue.clear();
                    return Some(Err(error("external provider stream exceeded deadline")));
                }
                chunk = self.body.next() => chunk,
            };
            match next_chunk {
                Some(Ok(bytes)) => {
                    if let Err(failure) = record_http_bytes(&mut self.received_bytes, bytes.len()) {
                        self.ended = true;
                        return Some(Err(failure));
                    }
                    match self.framer.push(&bytes) {
                        Ok(events) => {
                            for event in events.into_iter().flatten() {
                                if let Err(failure) = self.process_event(&event).await {
                                    self.ended = true;
                                    self.queue.clear();
                                    return Some(Err(failure));
                                }
                            }
                        }
                        Err(failure) => {
                            self.ended = true;
                            return Some(Err(failure));
                        }
                    }
                }
                Some(Err(_)) => {
                    self.ended = true;
                    return Some(Err(error("external provider response stream failed")));
                }
                None => {
                    if let Err(failure) = self.framer.finish() {
                        self.ended = true;
                        return Some(Err(failure));
                    }
                    if !self.finished {
                        self.ended = true;
                        return Some(Err(error("external provider stream ended without finish")));
                    }
                    if let Err(failure) = self.complete() {
                        self.ended = true;
                        self.queue.clear();
                        return Some(Err(failure));
                    }
                    return self.queue.pop_front();
                }
            }
        }
    }

    async fn process_event(&mut self, event: &str) -> Result<()> {
        if self.ended {
            return Err(error(
                "external provider sent data after stream termination",
            ));
        }
        if self.done_seen {
            return Err(error(
                "external provider sent data after stream termination",
            ));
        }
        if event == "[DONE]" {
            if !self.finished {
                return Err(error("external provider stream ended without finish"));
            }
            self.done_seen = true;
            return Ok(());
        }
        serde_json::from_str::<Value>(event)
            .map_err(|_| error("external provider sent invalid SSE JSON"))?;
        let output = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(AgentError::Cancelled),
            _ = tokio::time::sleep_until(self.deadline) => {
                return Err(error("external provider stream exceeded deadline"));
            }
            output = self.runtime.decode_event(event, self.deadline) => output?,
        };
        validate_decoded_output_budget(&output, &mut self.decoded_output_bytes)?;
        let deltas: Vec<DecodedDelta> = serde_json::from_str(&output)
            .map_err(|_| error("external provider decoder returned invalid JSON"))?;
        let mut pending = Vec::new();
        for delta in deltas {
            match delta {
                DecodedDelta::Text { text } if !self.finished => {
                    pending.push(Ok(ModelDelta::Text(text)));
                }
                DecodedDelta::Usage {
                    input_tokens,
                    output_tokens,
                    semantics,
                } => pending.push(Ok(ModelDelta::Usage {
                    input_tokens,
                    output_tokens,
                    semantics: parse_usage_semantics(semantics.as_deref())?,
                })),
                DecodedDelta::Finish { reason } if !self.finished => {
                    if !matches!(reason.as_str(), "stop" | "tool_calls") {
                        return Err(error("external provider returned an invalid finish reason"));
                    }
                    self.finished = true;
                }
                DecodedDelta::ToolCallFragment {
                    index,
                    id,
                    name,
                    arguments,
                } if !self.finished => {
                    self.add_tool_call_fragment(index, id, name, arguments)?;
                }
                DecodedDelta::ToolCallFragment { .. }
                | DecodedDelta::Text { .. }
                | DecodedDelta::Finish { .. } => {
                    return Err(error("external provider returned data after finish"));
                }
            }
        }
        self.queue.extend(pending);
        Ok(())
    }

    fn add_tool_call_fragment(
        &mut self,
        index: u64,
        id: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
    ) -> Result<()> {
        if index >= MAX_TOOL_CALLS {
            return Err(error("external provider returned too many tool calls"));
        }
        let call = self.tool_calls.entry(index).or_default();
        if let Some(id) = id {
            if id.len() > MAX_TOOL_ID_BYTES || call.id.as_ref().is_some_and(|prior| prior != &id) {
                return Err(error("external provider returned an invalid tool call ID"));
            }
            call.id = Some(id);
        }
        if let Some(name) = name {
            if call.name.len().saturating_add(name.len()) > MAX_TOOL_NAME_BYTES {
                return Err(error("external provider tool name exceeds 256 bytes"));
            }
            call.name.push_str(&name);
        }
        if let Some(arguments) = arguments {
            if call.arguments.len().saturating_add(arguments.len()) > MAX_TOOL_ARGUMENTS_BYTES {
                return Err(error("external provider tool arguments exceed 256 KiB"));
            }
            call.arguments.push_str(&arguments);
        }
        Ok(())
    }

    fn complete(&mut self) -> Result<()> {
        let mut calls = Vec::with_capacity(self.tool_calls.len());
        let mut ids = HashSet::with_capacity(self.tool_calls.len());
        for (_, fragments) in std::mem::take(&mut self.tool_calls) {
            let id = fragments
                .id
                .filter(|id| !id.is_empty())
                .ok_or_else(|| error("external provider tool call has no ID"))?;
            if !ids.insert(id.clone()) {
                return Err(error("external provider returned duplicate tool call IDs"));
            }
            if fragments.name.is_empty() {
                return Err(error("external provider tool call has no name"));
            }
            let arguments: Value = serde_json::from_str(&fragments.arguments)
                .map_err(|_| error("external provider tool arguments are invalid JSON"))?;
            if !arguments.is_object() {
                return Err(error("external provider tool arguments must be an object"));
            }
            calls.push(ModelDelta::ToolCall(ToolCall {
                id,
                name: fragments.name,
                arguments,
            }));
        }
        self.queue.extend(calls.into_iter().map(Ok));
        self.queue.push_back(Ok(ModelDelta::Finished));
        self.ended = true;
        Ok(())
    }
}

fn parse_usage_semantics(semantics: Option<&str>) -> Result<UsageSemantics> {
    match semantics {
        None | Some("cumulative") => Ok(UsageSemantics::Cumulative),
        Some(_) => Err(error(
            "external provider returned unsupported usage semantics",
        )),
    }
}

fn error(message: &str) -> AgentError {
    AgentError::Configuration(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use huginn_core::{
        connections::ConnectionSettings,
        providers::{ConnectionIdentity, ProviderRegistration},
    };

    mod wasm_component {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/wasm_component.rs"
        ));
    }

    fn encoded_json_body(size: usize) -> String {
        let empty_body = r#"{"padding":""}"#;
        let padding = "x".repeat(size - empty_body.len());
        format!(r#"{{"padding":"{padding}"}}"#)
    }

    #[test]
    fn encoded_body_limit_accepts_exact_size_and_rejects_one_byte_over() {
        let exact = validate_encoded_body(encoded_json_body(MAX_ENCODED_BODY_BYTES)).unwrap();
        assert_eq!(exact.len(), MAX_ENCODED_BODY_BYTES);

        let oversized = validate_encoded_body(encoded_json_body(MAX_ENCODED_BODY_BYTES + 1));
        assert!(oversized.is_err(), "oversized encoded body was accepted");
    }

    #[test]
    fn encoded_body_must_be_a_json_object() {
        assert!(validate_encoded_body("not-json".into()).is_err());
        assert!(validate_encoded_body("[]".into()).is_err());
        assert_eq!(validate_encoded_body("{}".into()).unwrap(), "{}");
    }

    #[test]
    fn usage_delta_accepts_optional_cumulative_semantics_and_rejects_other_values() {
        let omitted: DecodedDelta =
            serde_json::from_str(r#"{"type":"usage","input_tokens":10,"output_tokens":5}"#)
                .expect("omitted semantics must be accepted");
        let DecodedDelta::Usage { semantics, .. } = omitted else {
            panic!("expected usage delta");
        };
        assert_eq!(
            parse_usage_semantics(semantics.as_deref()).unwrap(),
            UsageSemantics::Cumulative
        );

        let cumulative: DecodedDelta = serde_json::from_str(
            r#"{"type":"usage","input_tokens":10,"output_tokens":5,"semantics":"cumulative"}"#,
        )
        .expect("explicit cumulative semantics must be accepted");
        let DecodedDelta::Usage { semantics, .. } = cumulative else {
            panic!("expected usage delta");
        };
        assert_eq!(
            parse_usage_semantics(semantics.as_deref()).unwrap(),
            UsageSemantics::Cumulative
        );

        let incremental: DecodedDelta = serde_json::from_str(
            r#"{"type":"usage","input_tokens":10,"output_tokens":5,"semantics":"incremental"}"#,
        )
        .expect("usage delta with string semantics deserializes before validation");
        let DecodedDelta::Usage { semantics, .. } = incremental else {
            panic!("expected usage delta");
        };
        assert!(parse_usage_semantics(semantics.as_deref()).is_err());

        assert!(
            serde_json::from_str::<DecodedDelta>(
                r#"{"type":"usage","input_tokens":10,"output_tokens":5,"semantics":null}"#
            )
            .is_err(),
            "explicit null semantics must be rejected"
        );
    }

    #[test]
    fn sse_data_event_limit_accepts_exact_size_and_rejects_one_byte_over() {
        let exact_data = "x".repeat(MAX_SSE_DATA_BYTES);
        let exact_event = format!("data: {exact_data}\n\n");
        let mut framer = SseFramer::default();
        let events = framer.push(exact_event.as_bytes()).unwrap();
        assert_eq!(events[0].as_deref(), Some(exact_data.as_str()));

        let oversized_data = "x".repeat(MAX_SSE_DATA_BYTES + 1);
        let oversized_event = format!("data: {oversized_data}\n\n");
        assert!(
            SseFramer::default()
                .push(oversized_event.as_bytes())
                .is_err(),
            "oversized SSE data event was accepted"
        );
    }

    #[test]
    fn http_body_limit_accepts_exact_size_and_rejects_one_byte_over() {
        let mut exact_received = 0;
        record_http_bytes(&mut exact_received, MAX_HTTP_RESPONSE_BYTES).unwrap();
        assert_eq!(exact_received, MAX_HTTP_RESPONSE_BYTES);

        let mut oversized_received = 0;
        assert!(
            record_http_bytes(&mut oversized_received, MAX_HTTP_RESPONSE_BYTES + 1).is_err(),
            "oversized HTTP body was accepted"
        );
    }

    #[test]
    fn sse_data_event_count_accepts_exact_limit_and_rejects_one_over() {
        let exact_input = "data: x\n\n".repeat(MAX_SSE_DATA_EVENTS);
        let events = SseFramer::default().push(exact_input.as_bytes()).unwrap();
        assert_eq!(events.len(), MAX_SSE_DATA_EVENTS);

        let oversized_input = "data: x\n\n".repeat(MAX_SSE_DATA_EVENTS + 1);
        assert!(
            SseFramer::default()
                .push(oversized_input.as_bytes())
                .is_err(),
            "too many SSE data events were accepted"
        );
    }

    #[test]
    fn http_body_and_sse_event_limits_accept_their_exact_combined_boundary() {
        let mut body = "data: x\n\n".repeat(MAX_SSE_DATA_EVENTS);
        let padding_bytes = MAX_HTTP_RESPONSE_BYTES - body.len();
        let comment = format!(":{}\n", "x".repeat(4094));
        assert_eq!(padding_bytes % comment.len(), 0);
        for _ in 0..padding_bytes / comment.len() {
            body.push_str(&comment);
        }
        assert_eq!(body.len(), MAX_HTTP_RESPONSE_BYTES);

        let mut received = 0;
        let mut framer = SseFramer::default();
        let mut events = Vec::new();
        for chunk in body.as_bytes().chunks(8192) {
            record_http_bytes(&mut received, chunk.len()).unwrap();
            events.extend(framer.push(chunk).unwrap());
        }
        framer.finish().unwrap();

        assert_eq!(received, MAX_HTTP_RESPONSE_BYTES);
        assert_eq!(events.len(), MAX_SSE_DATA_EVENTS);
        assert!(events.iter().all(|event| event.as_deref() == Some("x")));

        let mut over_limit_received = 0;
        assert!(record_http_bytes(&mut over_limit_received, MAX_HTTP_RESPONSE_BYTES).is_ok());
        assert!(record_http_bytes(&mut over_limit_received, 1).is_err());
    }

    #[test]
    fn sse_framer_joins_data_lines_and_ignores_comments_across_chunks() {
        let mut framer = SseFramer::default();
        let first = framer
            .push(b": keepalive\n\nid: 1\nevent: message\ndata: {\"ok\":\n")
            .unwrap();
        assert_eq!(first, vec![None]);

        let second = framer.push(b"data: true}\n\n").unwrap();
        assert_eq!(second, vec![Some("{\"ok\":\ntrue}".into())]);
        assert!(serde_json::from_str::<Value>(second[0].as_deref().unwrap()).is_ok());

        assert_eq!(
            framer.push(b"data:\n\n").unwrap(),
            vec![Some(String::new())]
        );
        assert_eq!(framer.push(b"event: ping\n\n").unwrap(), vec![None]);

        let mut split_crlf = SseFramer::default();
        assert!(split_crlf.push(b"data: split\r").unwrap().is_empty());
        assert_eq!(
            split_crlf.push(b"\n\r\n").unwrap(),
            vec![Some("split".into())]
        );
        split_crlf.finish().unwrap();
    }

    #[test]
    fn sse_framer_rejects_incomplete_lines_and_events_at_eof() {
        let mut line = SseFramer::default();
        line.push(b"data: payload").unwrap();
        assert!(line.finish().is_err());

        let mut event = SseFramer::default();
        event.push(b"data: payload\n").unwrap();
        assert!(event.finish().is_err());
    }

    #[tokio::test]
    async fn stream_cancellation_interrupts_a_pending_response_body() {
        let compiled =
            compile_component(&wasm_component::provider_component_variant("stream-basic")).unwrap();
        let cancellation = CancellationToken::new();
        let mut state = WasmStreamState {
            runtime: Arc::new(compiled.runtime),
            body: futures::stream::pending().boxed(),
            framer: SseFramer::default(),
            received_bytes: 0,
            decoded_output_bytes: 0,
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            cancellation: cancellation.clone(),
            tool_calls: BTreeMap::new(),
            queue: VecDeque::new(),
            finished: false,
            done_seen: false,
            ended: false,
        };
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancellation.cancel();
        });

        let result = tokio::time::timeout(Duration::from_millis(250), state.next_delta()).await;
        assert!(matches!(result, Ok(Some(Err(AgentError::Cancelled)))));
        cancel_task.await.unwrap();
    }

    #[test]
    fn decoded_output_event_limit_accepts_exact_size_and_rejects_one_byte_over() {
        let exact_output = format!("[]{}", " ".repeat(MAX_DECODED_EVENT_BYTES - 2));
        let mut exact_aggregate = 0;
        validate_decoded_output_budget(&exact_output, &mut exact_aggregate).unwrap();
        assert_eq!(exact_aggregate, MAX_DECODED_EVENT_BYTES);

        let oversized_output = format!("[]{}", " ".repeat(MAX_DECODED_EVENT_BYTES - 1));
        let mut aggregate = 0;
        assert!(
            validate_decoded_output_budget(&oversized_output, &mut aggregate).is_err(),
            "oversized decoded event was accepted"
        );
    }

    #[test]
    fn decoded_output_stream_limit_accepts_exact_size_and_rejects_one_byte_over() {
        let event_output = format!("[]{}", " ".repeat(MAX_DECODED_EVENT_BYTES - 2));
        let mut exact_aggregate = 0;
        for _ in 0..MAX_DECODED_STREAM_BYTES / MAX_DECODED_EVENT_BYTES {
            validate_decoded_output_budget(&event_output, &mut exact_aggregate).unwrap();
        }
        assert_eq!(exact_aggregate, MAX_DECODED_STREAM_BYTES);

        assert!(
            validate_decoded_output_budget(" ", &mut exact_aggregate).is_err(),
            "decoded output beyond aggregate limit was accepted"
        );
    }

    #[test]
    fn relative_route_preserves_the_configured_endpoint_origin() {
        let metadata = ValidatedProviderMetadata {
            descriptor: ProviderDescriptor {
                id: "fixture-provider".into(),
                display_name: "Fixture Provider".into(),
                models: vec![ModelDescriptor {
                    id: "fixture-model".into(),
                    supports_tools: true,
                }],
                authentication: vec![AuthenticationMethod::None],
            },
            inference_path: "chat/completions".into(),
        };
        let selection = ModelSelection {
            connection: ConnectionIdentity {
                id: "fixture-connection".into(),
                adapter: ProviderRegistration::new("fixture-provider".into(), 1),
                revision: 1,
            },
            model: "fixture-model".into(),
            reasoning_effort: None,
        };
        let material = ConnectionMaterial {
            origin: None,
            settings: ConnectionSettings {
                provider: "fixture-provider".into(),
                endpoint: Some("https://provider.test:8443/base/v1".into()),
                model: "fixture-model".into(),
                requires_secret: false,
                allow_loopback_http: false,
                reasoning_effort: None,
            },
            secret: None,
        };

        let endpoint = validate_connection(&selection, &material, &metadata).unwrap();
        assert_eq!(
            endpoint.as_str(),
            "https://provider.test:8443/base/v1/chat/completions"
        );
        assert_eq!(
            endpoint.origin(),
            reqwest::Url::parse("https://provider.test:8443/base/v1")
                .unwrap()
                .origin()
        );
    }
}
