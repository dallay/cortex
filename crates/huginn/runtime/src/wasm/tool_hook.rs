use super::{
    engine::{load_component_bytes, new_engine},
    WasmActivity,
};
use bindings::exports::huginn::external_tool_hooks::hooks::Verdict;
use huginn_core::{
    hooks::{tool_hooks_id, ToolHook, ToolHooksService, ToolVerdict},
    kernel::{Manifest, Plugin, PluginContext},
    AgentError, CancellationToken, Result, ToolCall, ToolContext,
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use wasmtime::{component::Component, Engine};

const MAX_HOOK_INPUT_BYTES: usize = 16 * 1024;
const MAX_TOOL_NAME_BYTES: usize = 128;
const MAX_HOOK_OUTPUT_BYTES: usize = 4 * 1024;
const HOOK_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const HOOK_FUEL: u64 = 100_000_000;
const HOOK_YIELD_FUEL: u64 = 10_000;
const HOOK_DEADLINE: Duration = Duration::from_secs(1);

pub(super) mod bindings {
    wasmtime::component::bindgen!({
        path: "../plugin-api/wit/experimental-tool-hooks",
        world: "extension",
        exports: { default: async },
    });
}

pub struct WasmToolHookPlugin {
    runtime: Arc<HookRuntime>,
    id: String,
}

impl WasmToolHookPlugin {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = load_component_bytes(path)?;
        let engine = new_engine()?;
        let component = Component::new(&engine, &bytes)
            .map_err(|_| error("invalid tool hook WASM component"))?;
        let component_type = component.component_type();
        if component_type.imports(&engine).next().is_some() {
            return Err(error("tool hook components cannot import host interfaces"));
        }
        if component_type.exports(&engine).count() != 1 {
            return Err(error(
                "tool hook component must export only huginn:external-tool-hooks/hooks@0.1.0",
            ));
        }

        let linker = wasmtime::component::Linker::new(&engine);
        let pre = bindings::ExtensionPre::new(
            linker
                .instantiate_pre(&component)
                .map_err(|_| error("tool hook component has incompatible imports"))?,
        )
        .map_err(|_| error("incompatible hook export contract"))?;

        let digest = Sha256::digest(&bytes);
        let id = format!(
            "wasm.external-tool-hooks.{}",
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        Ok(Self {
            runtime: Arc::new(HookRuntime {
                engine,
                pre,
                activity: WasmActivity::default(),
                slots: Arc::new(tokio::sync::Semaphore::new(1)),
            }),
            id,
        })
    }

    pub fn plugin_id(&self) -> &str {
        &self.id
    }

    pub fn activity(&self) -> WasmActivity {
        self.runtime.activity.clone()
    }
}

#[async_trait::async_trait]
impl Plugin for WasmToolHookPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id.clone(),
            provides: vec![],
            requires: vec![tool_hooks_id()],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        let hooks = ctx.resolve::<ToolHooksService>(&tool_hooks_id())?;
        hooks.0.register(
            ctx,
            self.id.clone(),
            Arc::new(ExternalToolHook {
                runtime: self.runtime.clone(),
            }),
        )
    }
}

struct ExternalToolHook {
    runtime: Arc<HookRuntime>,
}

#[async_trait::async_trait]
impl ToolHook for ExternalToolHook {
    async fn before(&self, call: &ToolCall, ctx: &ToolContext) -> Result<ToolVerdict> {
        self.runtime
            .before(&call.name, &call.arguments, &ctx.cancellation)
            .await
    }
}

struct HookRuntime {
    engine: Engine,
    pre: bindings::ExtensionPre<HookState>,
    activity: WasmActivity,
    slots: Arc<tokio::sync::Semaphore>,
}

struct HookState {
    limits: wasmtime::StoreLimits,
    activity: WasmActivity,
}

impl Drop for HookState {
    fn drop(&mut self) {
        self.activity.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

impl HookRuntime {
    async fn before(
        &self,
        tool_name: &str,
        arguments: &serde_json::Value,
        cancellation: &CancellationToken,
    ) -> Result<ToolVerdict> {
        let deadline = tokio::time::Instant::now() + HOOK_DEADLINE;
        check_invocation(cancellation, deadline)?;
        if tool_name.is_empty() || tool_name.len() > MAX_TOOL_NAME_BYTES {
            return Err(error("tool name exceeds 128 bytes or is empty"));
        }
        let arguments = serialize_arguments(arguments, MAX_HOOK_INPUT_BYTES - tool_name.len())?;
        let _permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("tool hook component invocation already active"))?;

        self.activity.0.active.fetch_add(1, Ordering::AcqRel);
        let state = HookState {
            limits: wasmtime::StoreLimitsBuilder::new()
                .memory_size(HOOK_MEMORY_BYTES)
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
            .set_fuel(HOOK_FUEL)
            .map_err(|_| error("cannot set tool hook fuel"))?;
        store
            .fuel_async_yield_interval(Some(HOOK_YIELD_FUEL))
            .map_err(|_| error("cannot set tool hook yield budget"))?;

        let run = async {
            let instance = self
                .pre
                .instantiate_async(&mut store)
                .await
                .map_err(|_| error("tool hook initialization trapped or exceeded limits"))?;
            let verdict = instance
                .huginn_external_tool_hooks_hooks()
                .call_before(&mut store, tool_name, &arguments)
                .await
                .map_err(|_| error("tool hook execution trapped or exceeded limits"))?;
            match verdict {
                Verdict::Continue => Ok(ToolVerdict::Continue),
                Verdict::Block(reason) if reason.len() <= MAX_HOOK_OUTPUT_BYTES => {
                    Ok(ToolVerdict::Block(reason))
                }
                Verdict::Block(_) => Err(error("tool hook output exceeds 4 KiB")),
            }
        };

        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(AgentError::Cancelled),
            result = tokio::time::timeout_at(deadline, run) => {
                result.map_err(|_| error("tool hook invocation exceeded its deadline"))?
            }
        }
    }
}

struct BoundedWriter {
    bytes: Vec<u8>,
    maximum: usize,
    exceeded: bool,
}

impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.bytes.len().saturating_add(bytes.len()) > self.maximum {
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "serialized arguments exceed the input limit",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn serialize_arguments(arguments: &serde_json::Value, maximum: usize) -> Result<String> {
    let mut writer = BoundedWriter {
        bytes: Vec::with_capacity(maximum),
        maximum,
        exceeded: false,
    };
    if serde_json::to_writer(&mut writer, arguments).is_err() {
        if writer.exceeded {
            return Err(error("tool hook input exceeds 16 KiB"));
        }
        return Err(error("tool hook arguments are not valid JSON"));
    }
    String::from_utf8(writer.bytes).map_err(|_| error("serialized tool hook arguments are invalid"))
}

fn check_invocation(
    cancellation: &CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<()> {
    if cancellation.is_cancelled() {
        return Err(AgentError::Cancelled);
    }
    if tokio::time::Instant::now() >= deadline {
        return Err(error("tool hook invocation exceeded its deadline"));
    }
    Ok(())
}

fn error(message: &str) -> AgentError {
    AgentError::Tool(format!("experimental WASM tool hook: {message}"))
}
