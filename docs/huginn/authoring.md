# Huginn extension authoring

This guide describes the supported **in-process, statically linked** extension
path and the experimental, explicitly selected WASM tool and pre-tool hook
slices. These WASM contracts are not a stable SDK and do not provide a
general-purpose plugin loader, dynamic UI extensions, auto-discovery,
installation, or hot reload.

## The boundary

The kernel owns service discovery, dependency ordering, generation identity,
transactional publication, approval authority, and cleanup. A presentation host
owns the TTY, raw mode, focus, keymap, layout, and final rendering.

An extension uses `huginn-plugin-api::v1`. It does not import Ratatui,
Crossterm, `huginn-presentation`, or terminal input APIs. Contributions are
declarative and host-rendered:

- commands receive a string of arguments and return a bounded `View` or the ID
  of a host-mediated selection dialog;
- tool-result renderers select an exact tool name, with one optional `*` fallback;
- dialogs expose bounded text and choices, never an approval response;
- widgets publish text into a named host-owned status slot.

The host sanitizes returned text, applies size limits, converts callback panics
into errors, and decides whether a contribution is visible. The plugin API
exposes no terminal input, ANSI output, key handling, tool-permission grants, or
approval-policy mutation. That boundary is contractual and API-surface only:
in-process native extensions share the host process and are trusted code, not
sandboxed or isolated. Authors must not use process or OS I/O (spawning
processes, opening the TTY, writing escape sequences) to bypass it.

## Reference extension

`crates/huginn/reference-extension` is a separately authored example. It
depends on `huginn-plugin-api` and `async-trait`, not on the TUI crate. It
registers two commands, a dialog, a tool-result renderer, and a widget.

The application statically composes it by default:

```bash
cargo run -p huginn --features reference-extension -- chat
cargo run -p huginn --no-default-features -- chat
```

The second command demonstrates disabling the extension at build time without
editing TUI rendering code. A separately developed native extension currently
follows the same pattern: add it as a Cargo dependency and register its
`Plugin` from the application composition root.

## Minimal shape

```rust
use huginn_plugin_api::{
    kernel::{Manifest, Plugin, PluginContext},
    v1::{contributions_id, CommandResult, Contribution, UiService, View},
    Result,
};
use std::sync::Arc;

pub struct MyExtension;

#[async_trait::async_trait]
impl Plugin for MyExtension {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "example.my-extension".into(),
            provides: vec![],
            requires: vec![contributions_id()],
        }
    }

    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        let ui = ctx.resolve::<UiService>(&contributions_id())?.0.clone();
        ui.register(
            ctx,
            "example.my-extension.info".into(),
            Contribution::Command {
                name: "/my-info".into(),
                handler: Arc::new(|arguments| {
                    Ok(CommandResult::Notice(View::text(format!(
                        "Arguments: {arguments}"
                    ))))
                }),
            },
        )?;
        Ok(())
    }
}
```

Registration is generation-owned. The host publishes it only after activation
and manifest validation succeed. On activation failure, removal, shutdown, or
supervisor drop, every registration and owned task is revoked and cleaned up.
Retained handles therefore fail closed after teardown.

## Tool hooks

An extension that requires `agent:tool-hooks@1` can register a `ToolHook` from
`huginn_plugin_api::v1::hooks`. A hook inspects each tool call before preparation
and approval. It can let the call continue or block it with a reason; it cannot
approve anything. An `after` method may append a short note to the result the
model sees.

```rust
let hooks = ctx.resolve::<ToolHooksService>(&tool_hooks_id())?.0.clone();
hooks.register(ctx, "example.deny-shell".into(), Arc::new(DenyShell))?;
```

Hooks run in hook-id order and the first block wins. Errors, panics and
timeouts block the call. Reasons and notes are sanitized and limited to 4 KiB.
The loop limits the combined annotation block to 16 KiB of content plus a visible
truncation marker. It trims the body when needed to keep notes visible and the
combined result within 64 KiB plus the marker's 19 bytes. Each `after` hook still
receives the original bounded tool result and error status. Plain tool output
keeps its existing 64 KiB content budget plus a marker when truncated.
Registrations follow the plugin generation like other contributions. See
[ADR-0016](adr/0016-restrict-only-tool-hooks.md).

## Registering tools from plugin-api

A native author can implement `Tool` and register tools through
`huginn_plugin_api::v1::tools`, without depending on `huginn-runtime`:

```rust
use huginn_plugin_api::v1::tools::{tool_registration_id, ToolRegistrationService};

// In manifest(): requires: vec![tool_registration_id()].
// In activate(), with a tool implementing Tool:
let service = ctx.resolve::<ToolRegistrationService>(&tool_registration_id())?;
service.register(ctx, tool)?;
```

The module also exposes `Tool`, `ToolDefinition`, `ToolCall`, `ToolContext`,
`PreparedAction`, and `ApprovalRequest`. The author can build
`PreparedAction { approval: Some(ApprovalRequest { id, action, preview }), payload }`
to request approval for an effect; the request does not equal authorization.
The service requires the declared dependency and the same instance
published by the host; retaining a different instance does not substitute that declaration.
`ToolRegistration` is the port implemented by the host's adapters, not a
grant of permissions to the author.

The host builds the service with `ToolRegistrationService::new(port)`, where
`port` is an `Arc<dyn ToolRegistration>`, and publishes it with
`ctx.provide(tool_registration_id(), service)`. The port field is private:
the author's API only allows registration via `service.register(ctx, tool)`.
The public implementation of `ToolRegistration` for `Registry` remains a
host adapter API; this encapsulation does not turn native code into a
sandbox.

`agent:tool-registration@1` shares storage with the previous services
`agent:tool-registrations@1` and `agent:tools@1`. Names are reserved upon registration;
tools become visible only after activation and manifest validation succeed.
Collisions produce an error. If activation fails, the context revokes the
reservations. When the plugin is retired, or the supervisor is shut down or dropped, its leases
revoke the tools, and retained handles reject preparation and execution.

Registration does not authorize effects: the host retains the approval decision, and
hooks can only restrict. Native code remains trusted and shares
the process; this API does not add isolation or dynamic loading. The legacy path
`Registry::register` requires declaring its `registry_id()` service and using the
registry published by the host; `Registry::native` and `insert` keep their existing API.

## Experimental external WASM tools

Build Huginn with `experimental-wasm` and select each component explicitly with
`--experimental-wasm-tool`. The option is available in `chat`, `run`, and
`resume`; component parsing, compilation, and manifest validation finish before
Huginn opens a session or starts interaction. Without the option, Huginn does
not load an external component. The existing `--experimental-wasm-outline`
remains a separate headless-only experiment.

The contract is
[`huginn:external-tools/tools@0.1.0`](../../crates/huginn/plugin-api/wit/experimental-tool-extension/tools.wit).
The `extension` world exports that `tools` interface, which exports
`tool-definitions: func() -> string`. That function returns a JSON array of
records with `name`, `description`, and `input_schema` string fields. The
interface also exports `invoke(name, arguments)`, which receives the selected
tool name as a routing key plus only that tool's JSON arguments. It returns a
result string or an error. A component must export only that interface and no
imports.

Example manifest value:

```json
[
  {
    "name": "echo",
    "description": "Return the supplied value.",
    "input_schema": "{\"type\":\"object\",\"properties\":{\"value\":{\"type\":\"string\"}},\"required\":[\"value\"],\"additionalProperties\":false}"
  }
]
```

`input_schema` is a bounded JSON object schema. It requires `type: "object"`,
`properties`, and `additionalProperties: false`; `required` and `description`
are optional. Properties support only `string`, `integer`, `number`, or
`boolean`, with an optional description. Unknown schema fields are rejected.
Names must start with a lowercase ASCII letter and contain only lowercase
ASCII letters, digits, or underscores (maximum 64 bytes). Native tool names,
`rust_file_outline`, and the `mcp_` namespace are reserved. Duplicate names
within a manifest or across explicitly selected components fail before agent
startup.

The host limits selection to 8 components of at most 16 MiB each; each
component may declare 1–16 tools, with a 64 KiB manifest, 1,024-byte tool
descriptions, 16 KiB schemas and arguments, 32 schema properties, and 48 KiB
results. Each component invocation uses a fresh Wasmtime store with 16 MiB
memory, 100 million fuel, a five-second execution deadline, and one concurrent
invocation per component. Component compilation is synchronous and is not
covered by the invocation deadline. The component receives no filesystem,
process, network, environment, secret, tool-registry, or UI imports. The host
does not pass workspace paths, permissions, or approval decisions. Tool output
is untrusted input to the model. This boundary is not an OS process sandbox.

The repository fixture demonstrates the Rust build and Component Model
packaging steps:

```bash
rustup target add wasm32-unknown-unknown
cargo build -p huginn-tool-component --release --target wasm32-unknown-unknown
wasm-tools component new target/wasm32-unknown-unknown/release/huginn_tool_component.wasm \
  --output ./external-tools.component.wasm
cargo run -p huginn --features experimental-wasm -- \
  --experimental-wasm-tool ./external-tools.component.wasm chat
cargo run -p huginn --features experimental-wasm -- \
  --experimental-wasm-tool ./external-tools.component.wasm run "Use the extension"
cargo run -p huginn --features experimental-wasm -- \
  --experimental-wasm-tool ./external-tools.component.wasm resume SESSION_ID --prompt "Continue"
```

The fixture uses the WIT bindings in `crates/huginn/tool-bindings`; external
authors can generate their own bindings from the versioned WIT contract. These
crates are examples, not a stable SDK. The host accepts only the contract above
and does not link WASI or other host capabilities.

## Experimental external WASM tool hooks

Build Huginn with `experimental-wasm` and select each hook component explicitly
with `--experimental-wasm-tool-hook`. The option is available in `chat`, `run`,
and `resume`. Huginn loads and validates selected components before it opens a
session or starts interaction. Without the option, Huginn does not load a hook
component.

The contract is
[`huginn:external-tool-hooks@0.1.0`](../../crates/huginn/plugin-api/wit/experimental-tool-hooks/hooks.wit).
The `extension` world exports only `hooks.before(tool-name, arguments)`, which
returns `continue` or `block(reason)`. Components must have no imports and must
export only the expected `hooks` interface. This contract has no `after` hook.

The host passes only the tool name and serialized JSON arguments. Tool arguments
can contain sensitive user or workspace data, so select only components you
trust to receive that data. Components do not receive workspace paths, skills,
conversation context, tool results, approval state, or `HostPolicy` APIs. They
have no filesystem, process, network, environment, secret, tool-registry, or UI
imports. `continue` follows the normal preparation and approval flow and never
authorizes an effect. `block` stops the call before preparation, approval, or
execution. Traps, runtime errors, invalid outputs, resource-limit violations,
and cancellation fail closed. Registrations use the host `ToolHooks` registry
and are revoked with the component's supervisor generation.

The host limits selection to 8 components of at most 16 MiB each. Each hook
receives at most 16 KiB of combined tool-name and JSON input and can return a
block reason of at most 4 KiB. Each invocation uses a fresh Wasmtime store with
16 MiB memory, 100 million fuel, a one-second execution deadline, and one
concurrent invocation per component. The one-second WASM deadline is below the
native hook registry's two-second deadline. Component compilation is synchronous
and is not covered by the invocation deadline. These limits do not make a WASM
component an OS process sandbox.

Example:

```bash
cargo run -p huginn --features experimental-wasm -- \
  --experimental-wasm-tool-hook ./tool-hook.component.wasm chat
```

This is a narrow experimental pre-tool hook contract. It does not provide
general plugin parity or a stable SDK.

## Experimental external WASM inference providers

Build Huginn with `experimental-wasm` and pass a trusted local component with
`--experimental-wasm-provider PATH` for `chat`, `run`, or `resume`. Huginn loads
the component only when explicitly selected and does so before session startup.
It does not install packages or discover components. The guest codec receives
conversation context, tool definitions/results, images, and response event
contents; prompts and responses can contain sensitive data. It does not receive
the endpoint, credentials, workspace path, authorization state, or host imports.

The provider uses the versioned
[`huginn:external-providers/provider@0.1.0` contract](../../crates/huginn/plugin-api/wit/experimental-providers/provider.wit).
The host retains endpoint validation, HTTPS/TLS, authentication, HTTP transport,
connection selection, and revocation. Guest calls and payloads are bounded, but
the synchronous component compilation has no hard CPU/time limit. Cancellation
only stops local work; it does not prove that the remote service stopped.
The full trust boundary, quotas, CLI lifecycle, and known residual risk are in
[the inference adapter guide](inference-adapters.md#experimental-external-wasm-provider)
and [ADR-0021](adr/0021-external-wasm-provider-adapters.md).

## Conflicts and dependencies

`huginn-guards` offers [path and shell protections](guardrails.md) active in
run/chat/resume. It does not grant permissions or alter the hooks registered by authors;
other hosts must explicitly select the plugin and the protected builder.

Contribution IDs and capability keys must be unique. Commands reserve their
command name; renderers reserve their tool selector; widgets reserve their
slot; dialogs reserve their contribution ID. Reserved host commands such as
`/quit`, `/exit`, `/compact`, and `/summarize` are rejected. Duplicate providers,
unsupported `name@major` dependencies, cycles, and missing dependencies are
reported through supervisor diagnostics; a missing UI service leaves the
extension blocked and does not affect headless operation.

## Trust and future loading

Native Rust extensions are trusted code in this release. The API boundary
reduces coupling and preserves host authority; it is **not** a sandbox. The
experimental external WASM tool, pre-tool hook, and inference-provider slices
have separate, import-free WIT boundaries with bounded memory and execution.
They do not add WASI, process/IPC isolation, a stable SDK, generic WASM plugin
loading, native hot reload, or component discovery/install flow. The provider
loader is explicit and limited to the selected inference component.

The compatibility, discovery, lifecycle, sandbox, and versioning analysis for
WASM, IPC/process, and native-loader options is recorded in
[ADR-0013](adr/0013-authorable-plugin-contract-and-loading.md). A future loader
must be selected explicitly before claiming any of those properties.
