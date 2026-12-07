# ADR-0013: Authorable plugin contract and partial WASM tool loading

- Status: Accepted for the in-process contract and experimental opt-in WASM tool and hook slices; broader runtime loading deferred
- Date: 2026-10-11
- Product: Huginn
- Decision basis: User-selected experimental slices for explicitly selected WASM components that provide tools or pre-tool hooks; no complete Pi parity or stable SDK is authorized.
- Relates to: [ADR-0003](0003-minimal-service-composition-kernel.md), [ADR-0010](0010-ratatui-plugin-first-interactive-terminal.md), [ADR-0012](0012-hexagonal-application-and-plugin-lifecycle.md)

## Context

The plugin-first kernel is useful only if built-in capabilities and separately
authored extensions use the same seams. The first interactive implementation
must support authoring without moving terminal, focus, or approval authority
into extensions. Rust dynamic loading, however, introduces an ABI, discovery,
trust, upgrade, and teardown problem that is larger than the current MVP.

## Decision

1. The supported authoring path is a versioned `huginn-plugin-api::v1` contract
   composed into the application as a native Rust dependency.
2. UI contributions are declarative and host-rendered. The host owns TTY input,
   layout, focus, keymaps, and approval policy.
3. `PluginContext` owns generation-scoped registrations and tasks. Publication is
   transactional; activation failure and teardown revoke all owned effects.
4. Native extensions are trusted in-process code. The contract does not claim a
   stable native ABI, dynamic discovery, hot reload, or sandboxing.
5. The experimental external-tool path uses explicitly selected WebAssembly
   components with separate, versioned WIT contracts. Tool providers use
   `huginn:external-tools/tools@0.1.0`; they receive a tool-name routing key and
   JSON arguments and have no host imports. A separate pre-tool hook contract,
   `huginn:external-tool-hooks@0.1.0`, exports only `before` with a
   `Continue`/`Block(reason)` verdict. Hook components receive only the tool
   name and JSON arguments, which may contain sensitive data; they receive no
   workspace, conversation, result, approval, or policy APIs and have no host
   imports. `HostPolicy` remains the only authority for effectful host tools.
   The hook runs through the existing `ToolHooks` registry and supervisor
   lifecycle; a block stops before preparation and approval, while continue
   follows the normal flow without granting authorization. Both component
   contracts remain experimental. They do not establish a stable SDK, general
   plugin parity, automatic discovery or installation, hot reload, UI
   contributions, WASI access, or process isolation.
6. IPC/process isolation and a native loader remain alternatives for a future
   decision. Broader loading and capabilities are not selected here.

## Compatibility and lifecycle analysis

| Option                    | Compatibility surface                       | Lifecycle                                           | Isolation                                   | Current decision               |
|---------------------------|---------------------------------------------|-----------------------------------------------------|---------------------------------------------|--------------------------------|
| Static native composition | Rust/Cargo types; rebuild required          | Supervisor generation cleanup                       | Trusted process                             | Selected                       |
| Native dynamic loader     | ABI, symbol, platform and allocator rules   | Hard unload and foreign tasks are difficult         | Usually trusted process                     | Deferred                       |
| WASM external tools       | Versioned WIT; JSON manifest and arguments  | Supervisor-owned tool registration and revocation   | No host imports; bounded Wasmtime execution | Selected, experimental, opt-in |
| WASM external tool hooks  | Versioned WIT; tool name and JSON arguments | `ToolHooks` registration and supervisor revocation  | No host imports; bounded Wasmtime execution | Selected, experimental, opt-in |
| Other WASM capabilities   | Host ABI and serialized values              | Requires separate lifecycle and capability contract | Not selected                                | Deferred                       |
| IPC/process               | Protocol and deployment compatibility       | Process restart and protocol cancellation           | OS/process boundary                         | Deferred                       |

Any broader loading decision must define discovery and installation trust,
semver/major compatibility, capability negotiation, state migration, crash
handling, and additional resource limits. This slice uses explicit selection,
bounded JSON, fuel, memory, deadlines, concurrency, and supervisor revocation;
it does not grant further capabilities. Compatibility with `v1` contribution
types should be preserved through an adapter where practical, but not by freezing
a Rust ABI.

## Consequences

Native authors can develop an extension in a separate crate and exercise
commands, renderers, dialogs, and widgets without importing TUI internals. The
experimental external-tool slice publishes tools through the existing `Tool`
adapter and `Supervisor` lifecycle. The separate hook slice implements only
pre-tool `before` and receives tool arguments, a sensitive-data boundary that
must be considered before selecting a component. Neither slice receives host
capabilities or alters approval policy; tool output remains untrusted. Both
WIT contracts and implementations are experimental, not a stable SDK or a
claim of full parity with Pi.

## Rejected claims

This ADR does not provide auto-discovery, installation, marketplace, hot reload,
WASI or other ambient host capabilities, a stable SDK, or a stable ABI for
arbitrary Rust shared libraries. It does not select other WASM capabilities or
claim full Pi parity.
