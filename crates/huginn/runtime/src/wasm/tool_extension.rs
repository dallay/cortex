use super::{
    engine::{load_component_bytes, new_engine},
    WasmActivity, DEADLINE_SECS, FUEL, MAX_OUTPUT_BYTES, YIELD_FUEL,
};
use huginn_core::{
    kernel::{Manifest, Plugin, PluginContext},
    tools::{tool_registration_id, ToolRegistrationService},
    AgentError, CancellationToken, PreparedAction, Result, Tool, ToolCall, ToolContext,
    ToolDefinition,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use wasmtime::{component::Component, Engine};

const MAX_TOOLS: usize = 16;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_TOOL_NAME_BYTES: usize = 64;
const MAX_TOOL_DESCRIPTION_BYTES: usize = 1_024;
const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const MAX_SCHEMA_PROPERTIES: usize = 32;
const MAX_PROPERTY_NAME_BYTES: usize = 64;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
const MAX_PROPERTY_DESCRIPTION_BYTES: usize = 512;
const EXTERNAL_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const RESERVED_TOOL_NAMES: &[&str] = &[
    "list_files",
    "find_files",
    "read_file",
    "search_files",
    "write_file",
    "edit_file",
    "shell",
    "rust_file_outline",
];

pub(super) mod bindings {
    wasmtime::component::bindgen!({
        path: "../plugin-api/wit/experimental-tool-extension",
        world: "extension",
        exports: { default: async },
    });
}

pub struct WasmToolPlugin {
    runtime: Arc<ToolRuntime>,
    tools: Vec<Arc<ExternalTool>>,
    id: String,
}

impl WasmToolPlugin {
    pub fn activity(&self) -> WasmActivity {
        self.runtime.activity.clone()
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| tool.spec.name.clone())
            .collect()
    }

    pub async fn load(path: &Path) -> Result<Self> {
        let bytes = load_component_bytes(path)?;
        let engine = new_engine()?;
        let component = Component::new(&engine, &bytes)
            .map_err(|_| error("invalid external tools WASM component"))?;
        let component_type = component.component_type();
        if component_type.imports(&engine).next().is_some() {
            return Err(error(
                "external tools components cannot import host interfaces",
            ));
        }
        if component_type.exports(&engine).count() != 1 {
            return Err(error(
                "external tools component must export only huginn:external-tools/tools",
            ));
        }
        let linker = wasmtime::component::Linker::new(&engine);
        let pre = bindings::ExtensionPre::new(
            linker
                .instantiate_pre(&component)
                .map_err(|_| error("external tools component has incompatible imports"))?,
        )
        .map_err(|_| error("external tools component has incompatible exports"))?;
        let digest = Sha256::digest(&bytes);
        let digest = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let id = format!("wasm.external-tools.{digest}");
        let runtime = Arc::new(ToolRuntime {
            engine,
            pre,
            activity: WasmActivity::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let manifest = runtime.discover().await?;
        if manifest.len() > MAX_MANIFEST_BYTES {
            return Err(error("external tools manifest exceeds 64 KiB"));
        }
        let definitions: Vec<RawToolDefinition> = serde_json::from_str(&manifest)
            .map_err(|_| error("external tools manifest is malformed"))?;
        let tools = validate_manifest(definitions)?
            .into_iter()
            .map(|spec| {
                Arc::new(ExternalTool {
                    runtime: runtime.clone(),
                    spec,
                })
            })
            .collect();
        Ok(Self { runtime, tools, id })
    }
}

#[async_trait::async_trait]
impl Plugin for WasmToolPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id.clone(),
            provides: vec![],
            requires: vec![tool_registration_id()],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        let registration = ctx.resolve::<ToolRegistrationService>(&tool_registration_id())?;
        for tool in &self.tools {
            registration.register(ctx, tool.clone())?;
        }
        Ok(())
    }
}

struct ToolRuntime {
    engine: Engine,
    pre: bindings::ExtensionPre<ToolState>,
    activity: WasmActivity,
    slots: Arc<tokio::sync::Semaphore>,
}

struct ToolState {
    limits: wasmtime::StoreLimits,
    activity: WasmActivity,
}

impl Drop for ToolState {
    fn drop(&mut self) {
        self.activity.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ToolRuntime {
    fn store(&self) -> Result<wasmtime::Store<ToolState>> {
        self.activity.0.active.fetch_add(1, Ordering::AcqRel);
        let state = ToolState {
            limits: wasmtime::StoreLimitsBuilder::new()
                .memory_size(EXTERNAL_MEMORY_BYTES)
                .table_elements(2_000)
                .instances(4)
                .tables(2)
                .memories(1)
                .trap_on_grow_failure(true)
                .build(),
            activity: self.activity.clone(),
        };
        let mut store = wasmtime::Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(FUEL)
            .map_err(|_| error("cannot set WASM fuel"))?;
        store
            .fuel_async_yield_interval(Some(YIELD_FUEL))
            .map_err(|_| error("cannot set WASM yield budget"))?;
        Ok(store)
    }

    async fn discover(&self) -> Result<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS);
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("external tools component is busy"))?;
        let mut store = self.store()?;
        let run = async {
            let instance = self
                .pre
                .instantiate_async(&mut store)
                .await
                .map_err(|_| error("external tools component initialization failed"))?;
            instance
                .huginn_external_tools_tools()
                .call_tool_definitions(&mut store)
                .await
                .map_err(|_| error("external tools manifest call failed"))
        };
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => Err(error("external tools manifest exceeded deadline")),
            result = run => result,
        }
    }

    async fn invoke(
        &self,
        name: &str,
        arguments: &Value,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS);
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("external tools component invocation already active"))?;
        let arguments = serde_json::to_string(arguments)?;
        if arguments.len() > MAX_ARGUMENT_BYTES {
            return Err(error("external tool arguments exceed 16 KiB"));
        }
        let mut store = self.store()?;
        let run = async {
            let instance = self
                .pre
                .instantiate_async(&mut store)
                .await
                .map_err(|_| error("external tools component initialization failed"))?;
            let output = instance
                .huginn_external_tools_tools()
                .call_invoke(&mut store, name, &arguments)
                .await
                .map_err(|_| error("external tools component invocation failed"))?;
            match output {
                Ok(output) if output.len() <= MAX_OUTPUT_BYTES => Ok(output),
                Ok(_) => Err(error("external tool result exceeds 48 KiB")),
                Err(message) if message.len() <= MAX_OUTPUT_BYTES => {
                    Err(error("external tool returned an error"))
                }
                Err(_) => Err(error("external tool error exceeds 48 KiB")),
            }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(error("external tool invocation exceeded deadline")),
            result = run => result,
        }
    }
}

#[derive(Clone)]
struct ToolSpec {
    name: String,
    description: String,
    schema: Value,
    properties: BTreeMap<String, PropertyKind>,
    required: BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum PropertyKind {
    String,
    Integer,
    Number,
    Boolean,
}

struct ExternalTool {
    runtime: Arc<ToolRuntime>,
    spec: ToolSpec,
}

#[async_trait::async_trait]
impl Tool for ExternalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.spec.name.clone(),
            description: self.spec.description.clone(),
            input_schema: self.spec.schema.clone(),
        }
    }

    async fn prepare(&self, call: &ToolCall, ctx: &ToolContext) -> Result<PreparedAction> {
        if call.name != self.spec.name {
            return Err(error("external tool name does not match the call"));
        }
        validate_arguments(&self.spec, &call.arguments)?;
        if ctx.cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        Ok(PreparedAction {
            approval: None,
            payload: call.arguments.clone(),
            resource: None,
        })
    }

    async fn execute(&self, action: PreparedAction, ctx: &ToolContext) -> Result<String> {
        if action.approval.is_some() {
            return Err(error("external tool cannot execute a prepared effect"));
        }
        if ctx.cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        validate_arguments(&self.spec, &action.payload)?;
        self.runtime
            .invoke(&self.spec.name, &action.payload, &ctx.cancellation)
            .await
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputSchema {
    #[serde(rename = "type")]
    kind: String,
    properties: BTreeMap<String, PropertySchema>,
    #[serde(default)]
    required: Vec<String>,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PropertySchema {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToolDefinition {
    name: String,
    description: String,
    input_schema: String,
}

fn validate_manifest(definitions: Vec<RawToolDefinition>) -> Result<Vec<ToolSpec>> {
    if definitions.is_empty() || definitions.len() > MAX_TOOLS {
        return Err(error("external tools manifest must declare 1 to 16 tools"));
    }
    let mut total_bytes = 0usize;
    let mut names = BTreeSet::new();
    let mut tools = Vec::with_capacity(definitions.len());
    for definition in definitions {
        total_bytes = total_bytes
            .saturating_add(definition.name.len())
            .saturating_add(definition.description.len())
            .saturating_add(definition.input_schema.len());
        if total_bytes > MAX_MANIFEST_BYTES {
            return Err(error("external tools manifest exceeds 64 KiB"));
        }
        validate_tool_name(&definition.name)?;
        if RESERVED_TOOL_NAMES.contains(&definition.name.as_str()) {
            return Err(error("external tool name is reserved by Huginn"));
        }
        if definition.name.starts_with("mcp_") {
            return Err(error("external tool name uses the reserved MCP namespace"));
        }
        if !names.insert(definition.name.clone()) {
            return Err(error("external tools manifest contains a duplicate name"));
        }
        if definition.description.trim().is_empty()
            || definition.description.len() > MAX_TOOL_DESCRIPTION_BYTES
            || definition.description.chars().any(char::is_control)
        {
            return Err(error("external tool description is invalid or too long"));
        }
        if definition.input_schema.len() > MAX_SCHEMA_BYTES {
            return Err(error("external tool schema exceeds 16 KiB"));
        }
        tools.push(validate_schema(definition)?);
    }
    Ok(tools)
}

fn validate_tool_name(name: &str) -> Result<()> {
    let mut characters = name.chars();
    let first = characters
        .next()
        .is_some_and(|character| character.is_ascii_lowercase());
    if name.is_empty()
        || name.len() > MAX_TOOL_NAME_BYTES
        || !first
        || !characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
    {
        return Err(error("external tool name must be 1 to 64 lowercase ASCII letters, digits or underscores and start with a letter"));
    }
    Ok(())
}

fn validate_schema(definition: RawToolDefinition) -> Result<ToolSpec> {
    let schema: InputSchema = serde_json::from_str(&definition.input_schema)
        .map_err(|_| error("external tool input schema is malformed or unsupported"))?;
    if schema.kind != "object"
        || schema.additional_properties
        || schema.properties.len() > MAX_SCHEMA_PROPERTIES
        || schema.description.as_ref().is_some_and(|description| {
            description.len() > MAX_TOOL_DESCRIPTION_BYTES
                || description.chars().any(char::is_control)
        })
    {
        return Err(error("external tool input schema must be a bounded object schema with additionalProperties false"));
    }
    let mut properties = BTreeMap::new();
    for (name, property) in schema.properties {
        if name.is_empty()
            || name.len() > MAX_PROPERTY_NAME_BYTES
            || name.chars().any(char::is_control)
            || property.description.as_ref().is_some_and(|description| {
                description.len() > MAX_PROPERTY_DESCRIPTION_BYTES
                    || description.chars().any(char::is_control)
            })
        {
            return Err(error(
                "external tool schema property is invalid or too long",
            ));
        }
        let kind = match property.kind.as_str() {
            "string" => PropertyKind::String,
            "integer" => PropertyKind::Integer,
            "number" => PropertyKind::Number,
            "boolean" => PropertyKind::Boolean,
            _ => return Err(error("external tool schema property type is unsupported")),
        };
        properties.insert(name, kind);
    }
    let mut required = BTreeSet::new();
    for name in schema.required {
        if !properties.contains_key(&name) || !required.insert(name) {
            return Err(error("external tool schema required fields are invalid"));
        }
    }
    let schema_value: Value = serde_json::from_str(&definition.input_schema)
        .map_err(|_| error("external tool input schema is malformed"))?;
    Ok(ToolSpec {
        name: definition.name,
        description: definition.description,
        schema: schema_value,
        properties,
        required,
    })
}

fn validate_arguments(spec: &ToolSpec, arguments: &Value) -> Result<()> {
    let object = arguments
        .as_object()
        .ok_or_else(|| error("external tool arguments must be a JSON object"))?;
    let encoded = serde_json::to_vec(arguments)?;
    if encoded.len() > MAX_ARGUMENT_BYTES {
        return Err(error("external tool arguments exceed 16 KiB"));
    }
    if object
        .keys()
        .any(|name| !spec.properties.contains_key(name))
        || spec.required.iter().any(|name| !object.contains_key(name))
    {
        return Err(error(
            "external tool arguments do not match the declared schema",
        ));
    }
    for (name, value) in object {
        let valid = match spec.properties.get(name) {
            Some(PropertyKind::String) => value.is_string(),
            Some(PropertyKind::Integer) => value.as_i64().is_some() || value.as_u64().is_some(),
            Some(PropertyKind::Number) => value.is_number(),
            Some(PropertyKind::Boolean) => value.is_boolean(),
            None => false,
        };
        if !valid {
            return Err(error(
                "external tool argument value does not match its schema",
            ));
        }
    }
    Ok(())
}

fn error(message: &str) -> AgentError {
    AgentError::Tool(message.into())
}

#[cfg(test)]
mod tests {
    use super::{validate_manifest, RawToolDefinition};

    fn definition(name: &str, input_schema: &str) -> RawToolDefinition {
        RawToolDefinition {
            name: name.into(),
            description: "A test external tool".into(),
            input_schema: input_schema.into(),
        }
    }

    const VALID_SCHEMA: &str = r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"],"additionalProperties":false}"#;

    #[test]
    fn rejects_reserved_mcp_and_malformed_tool_metadata() {
        assert!(validate_manifest(vec![definition("shell", VALID_SCHEMA)]).is_err());
        assert!(validate_manifest(vec![definition("find_files", VALID_SCHEMA)]).is_err());
        assert!(validate_manifest(vec![definition("mcp_custom_0", VALID_SCHEMA)]).is_err());
        assert!(validate_manifest(vec![definition("BadName", VALID_SCHEMA)]).is_err());
        assert!(validate_manifest(vec![definition("valid", "not-json")]).is_err());
    }

    #[test]
    fn rejects_duplicate_tool_names_and_invalid_required_fields() {
        assert!(validate_manifest(vec![
            definition("same", VALID_SCHEMA),
            definition("same", VALID_SCHEMA),
        ])
        .is_err());
        let schema = r#"{"type":"object","properties":{},"required":["missing"],"additionalProperties":false}"#;
        assert!(validate_manifest(vec![definition("valid", schema)]).is_err());
    }

    #[test]
    fn rejects_unbounded_or_unsupported_schema_properties() {
        let allows_extra = r#"{"type":"object","properties":{},"additionalProperties":true}"#;
        let unsupported = r#"{"type":"object","properties":{"value":{"type":"array"}},"additionalProperties":false}"#;
        assert!(validate_manifest(vec![definition("extra", allows_extra)]).is_err());
        assert!(validate_manifest(vec![definition("unsupported", unsupported)]).is_err());
    }
}
