## Exploration: huginn-external-wasm-providers

### Current State

Huginn already separates the relevant responsibilities: `huginn-core` owns `ModelProvider`, `ModelRequest`, `ModelDelta`, connection and provider contracts; `huginn-application` owns the provider catalog, turn-scoped router and revocation; `huginn-runtime` owns HTTP and WASM adapters; `apps/huginn` composes CLI and TUI. The app's `experimental-wasm` feature already enables optional Wasmtime in the runtime.

`ProviderAdapter` and `ProviderCatalog` in `crates/huginn/core/src/providers.rs` support static `ProviderDescriptor` model metadata, connection-scoped model creation and generation-bound registration. `Providers::register` stages adapters through `PluginContext`; `RegistrationLease` revokes the adapter on teardown. The model router tracks active requests and propagates cancellation on connection or adapter revocation. This is a suitable existing host-side seam; the guest does not need to publish `agent:model@1`.

`ConnectionSettings::validate` in `crates/huginn/core/src/connections.rs` already rejects URL credentials, queries and fragments, requires HTTPS except explicit literal-loopback HTTP, and carries a model and provider ID. `ConnectionMaterial` contains the host-held `Secret`. `runtime/src/model.rs` builds HTTP clients with redirects disabled and handles cancellation while sending and consuming response streams. The current descriptor auth enum is `None`, `ApiKey`, or `OAuth`; the connection layer represents secret presence, not a wire-level Bearer mode.

`ModelRequest` is not directly serializable, and `Message.images` is skipped by serde. Existing `wire_message` explicitly encodes images, tool calls and tool results. The external codec therefore needs a defined, bounded JSON representation that includes the selected model and the request data the approved design allows, including images. `ModelDelta` includes text, completed tool calls, usage with cumulative/incremental semantics, and completion. Existing SSE handling frames events, bounds an event to 1 MiB, aggregates fragmented tool calls and validates completion. The new decoder must preserve these observable semantics.

The current external WASM paths are separate, versioned tool and hook contracts in `plugin-api/wit/experimental-tool-extension/tools.wit` and `experimental-tool-hooks/hooks.wit`. Their loaders reject host imports; components receive no WASI, filesystem or network capability. Component loading rejects non-regular files and files over 16 MiB. The external-tool runtime uses a 16 MiB memory cap, 100,000,000 fuel, 10,000-fuel async yields, a 5-second call deadline and a single invocation slot. The common WASM engine also limits stack and enables fuel. A provider decoder needs explicit bounds for request JSON, SSE event input, codec output and concurrent calls; existing limits do not define these provider-specific payload limits.

The temporary design at `tmp/plans/2026-11-29-huginn-wasm-providers-design.md` is present and confirms the proposed package `huginn:external-providers/provider@0.1.0`, static metadata, host-owned SSE framing and HTTP, host-only `none`/Bearer authentication, and opt-in `--experimental-wasm-provider` for `chat`, `run` and `resume`. TUI connection/model flows already use the catalog. CLI `run`/`resume` can use a persisted selection when the selected component is loaded and dynamic connection management is active; explicit static configuration keeps its current precedence. The separate `huginn auth login` composition in `apps/huginn/src/auth.rs` currently loads only built-in adapters, so it will not include an external provider under the stated command scope.

### Affected Areas

- `crates/huginn/plugin-api/wit/experimental-providers/` — add the versioned provider codec contract for metadata, JSON request encoding and SSE event decoding; do not extend the tool or hook WIT packages.
- `crates/huginn/runtime/src/wasm/provider.rs` and `wasm/mod.rs` — load and validate the component, enforce bounds, and expose a host `Plugin`/`ProviderAdapter` wrapper. Reuse shared engine facilities where their limits fit.
- `crates/huginn/runtime/src/model.rs` and `runtime/src/providers.rs` — likely reuse or factor host transport validation, request handling and stream cancellation. Keep the provider-specific WIT codec and network I/O on the runtime side.
- `crates/huginn/application/src/providers.rs` — existing adapter registration, catalog publication, pinning and revocation should be reused; change only if a concrete contract gap is found.
- `apps/huginn/src/main.rs` — add the feature-gated explicit path option, load before interaction/network use, reject invalid commands or duplicate provider IDs, and register the component before provider connection management.
- `apps/huginn/Cargo.toml` and `crates/huginn/runtime/Cargo.toml` — existing `experimental-wasm` feature wiring is present; change only if the new binding or test fixture needs additional declarations.
- `crates/huginn/runtime/tests/wasm_providers.rs`, `runtime/tests/support/wasm_component.rs`, and `apps/huginn/tests/wasm_providers.rs` — cover codec/runtime and composed CLI behavior using local fixtures. A guest fixture may require a new workspace component crate and a root `Cargo.toml` member.
- `apps/huginn/src/auth.rs` — only affected if standalone `huginn auth login` is intentionally brought into scope; the approved temporary design limits the new flag to `chat`, `run` and `resume` and relies on TUI flows for connection setup.
- `justfile`, `docs/huginn/authoring.md`, `docs/huginn/inference-adapters.md`, and a proposed `docs/huginn/adr/0021-*.md` — update the focused validation recipe, user-facing trust/usage guidance and architecture record. The temporary design says ADR-0021 should record the bounded exception while keeping ADR-0013/0014 as historical context.
- `crates/huginn/core/src/providers.rs` — no change appears necessary for static models and adapter registration. A typed Bearer variant is an open contract choice: current public auth metadata says `ApiKey`, while the wire behavior required here is Bearer.

### Approaches

1. **Separate host-backed provider WIT contract (recommended)** — each explicitly selected component declares one provider and supplies static metadata plus request/event codecs. A host wrapper registers it with `ProviderCatalog`; Huginn validates the endpoint and relative route, owns HTTP/SSE framing and Bearer injection, and validates codec outputs.
    - Pros: matches the existing adapter/catalog/lifecycle boundaries; secrets and network stay in the host; preserves a narrow versioned guest API and existing turn pinning/revocation.
    - Cons: adds a new experimental WIT contract and requires a canonical JSON schema, per-event decoder lifecycle and provider-specific resource limits.
    - Effort: Medium.

2. **Extend or reuse the external-tools component contract** — add provider exports to the existing tool component or treat a tool component as a provider.
    - Pros: superficially shares the component loader and selected-component workflow.
    - Cons: mixes unrelated capabilities and lifecycle semantics; the current tool contract only exports tools, and ADR-0013 explicitly says other WASM capabilities need a separate contract. It also risks changing the existing WIT surface without solving request streaming, endpoint validation or adapter registration.
    - Effort: High, with avoidable compatibility risk.

### Recommendation

Proceed with a separate experimental `huginn:external-providers/provider@0.1.0` contract and a host-side `WasmProviderPlugin` in `huginn-runtime`. The component should export static provider metadata and bounded request/event codec functions, with no imports. The host should frame SSE, pass only each bounded event payload to the guest, validate typed deltas, build the request against the configured endpoint plus a validated relative path, and apply `none` or Bearer authentication itself. Register the host adapter through the existing `ProviderCatalog` so generation revocation and cancellation remain authoritative. Do not add OAuth, dynamic discovery, non-SSE transport, automatic loading, or guest network access.

Before implementation, define the canonical request JSON and image encoding, codec state across fragmented tool-call events, usage semantics, metadata limits and route grammar. Decide whether Bearer is represented as a new public authentication method or mapped from the existing `ApiKey` UI method. Document that a selected component can read prompt, images, tool data and provider response content even though it cannot access credentials or network. Follow the temporary design's proposed ADR-0021 to record the narrow exception to the accepted architecture decisions.

For CLI/TUI integration, use the existing TUI provider connection and model selection flows; explicit component selection must be required on each invocation that uses a persisted external connection. Keep the new flag limited to `chat`, `run` and `resume` unless the scope is intentionally expanded to standalone `auth login`. No source code or tests were changed in this exploration.

### Risks

- **Architecture decision conflict:** ADR-0013 defers WASM capabilities beyond tools/hooks and broader loading; ADR-0014 excludes dynamic loading and external runtimes. The proposed provider capability needs an explicit ADR-0021 decision before implementation; it must not be presented as already authorized by the older ADR text.
- **Sensitive conversation data:** the guest codec processes prompt/context, images, tool definitions/results and provider response data. No secrets or endpoint are to cross WIT, and user-facing help must explain the content boundary.
- **Request/response correctness:** request serialization must not silently omit images (serde skips them); fragmented SSE/tool calls, `Finished`, usage semantics and decoder failures need a defined contract and strict host-side output validation.
- **Transport boundary:** a static relative route must reject absolute URLs, traversal, query/fragment and origin changes. Keep existing TLS/loopback rules and redirect rejection; never let guest metadata choose the endpoint or auth destination.
- **Resource exhaustion and cancellation:** existing WASM caps are per-component invocation, while request/event/output bounds and stream-wide lifetime are not yet specified. Cancellation/revocation is local best effort and does not prove remote cancellation or stopped billing.
- **Connection setup path:** TUI catalog workflows can expose the adapter, but standalone `auth login` uses a separate built-in-only composition. Supporting that command would require deliberate scope and tests.
- **Test prerequisites:** actual component tests build independent `wasm32-unknown-unknown` fixtures. The focused feature-enabled runtime/app tests and `just huginn-architecture` are available; no tests were run during this read-only exploration.

### Ready for Proposal

Yes, with the proposal explicitly recording the ADR-0013/0014 conflict and the required ADR-0021 decision, and closing the request schema, streaming decoder state, Bearer mapping, resource limits and `auth login` scope. This exploration does not start the proposal phase.
