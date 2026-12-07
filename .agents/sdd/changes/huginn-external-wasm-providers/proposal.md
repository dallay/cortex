# Proposal: External WASM Providers for Huginn

## Intent

Authorize a narrow, experimental path for an explicitly selected WASM component to translate Huginn model requests and provider SSE events. The existing provider catalog and host-owned transport, credentials, authorization, and lifecycle remain authoritative. This proposal describes future work; it does not claim that the capability is implemented.

## Scope

### In Scope

- Add a separate, versioned WIT contract, `huginn:external-providers/provider@0.1.0`, for static provider metadata and models, bounded JSON request encoding, and decoding individual SSE event payloads. The component has no host imports, WASI, filesystem, or network access; do not extend the tool or hook contracts.
- Load an explicitly selected component through the experimental runtime and expose it as a host `ProviderAdapter` registered with the existing `ProviderCatalog`. Preserve generation-scoped registration, duplicate-ID rejection, turn pinning, revocation, and cancellation behavior.
- Keep endpoint selection, route validation, HTTP, TLS policy, redirect rejection, SSE framing, and authentication in the host. Support only no authentication or the existing API-key connection material sent by the host as a Bearer token. Never pass the endpoint or secret through WIT or codec JSON.
- Add the feature-gated `--experimental-wasm-provider <path>` option only to `chat`, `run`, and `resume`. Reuse existing connection and TUI model-selection flows. The option explicitly loads code; it does not change precedence: explicit static configuration retains its existing priority over persisted selection. Require explicit loading when a persisted selection uses this component.
- Document the data boundary and opt-in trust requirements in CLI help and Huginn authoring/provider documentation. Add ADR-0021 as a new record for this bounded exception to ADR-0013 and ADR-0014; leave both older ADRs unchanged and retain their historical rationale.
- Develop executable behavior using RED → GREEN → REFACTOR. Before implementation, specifications and design must fix the canonical request representation, decoder semantics, metadata validation, route grammar, and exact numeric limits.

### Out of Scope

- `huginn auth login`, OAuth, arbitrary authentication headers, or credentials in WIT.
- Dynamic model discovery, non-SSE transports, automatic installation or discovery, marketplaces, hot reload, or general WASM plugin parity.
- Guest network, filesystem, WASI, or other ambient host capabilities; changes to TUI authority or existing tool approval policy.
- Changing explicit static configuration precedence, adding automatic provider fallback, or modifying ADR-0013/0014 to make the new capability appear previously accepted.

## Approach

Use the existing host-side provider seam rather than extending tools or hooks. A new provider WIT package exports static metadata and bounded codecs; a runtime wrapper validates and registers the component through the existing catalog. Resolve the endpoint from the selected host connection and combine it only with a validated relative route. Reject absolute or authority-bearing routes, traversal (including encoded traversal), query/fragment components, and any route that changes the origin. Retain the existing HTTPS requirement, explicit literal-loopback HTTP exception, and disabled redirects.

The host serializes `ModelRequest` to a canonical bounded JSON form that includes the selected model and the allowed messages, images, tool definitions, and tool results. The guest processes these conversation and response contents, which may be sensitive; selection and help text must state this clearly. The endpoint, secret, workspace paths, approval state, and host capabilities are not guest inputs. The host frames SSE and passes each bounded event payload to the guest decoder, then validates every decoded delta before the model loop can consume it.

The specification and design must define how decoder state spans fragmented tool-call events, how fragments are assembled before a tool call is emitted, the exact usage accounting semantics (cumulative or incremental), and the single valid completion/finish behavior. Invalid, oversized, malformed, or incomplete output fails closed; the host must not expose partial invalid tool calls as executable calls. Metadata must have explicit limits and validation for provider/model identifiers, names, model counts, authentication mode, and route. Duplicate provider IDs and unsupported metadata fail before interaction or network use.

Reuse applicable existing WASM execution bounds: a 16 MiB component file, 16 MiB guest memory, 100,000,000 fuel, 10,000-fuel async yield cadence, a five-second guest-call deadline, and one concurrent invocation per component. Keep the existing 1 MiB maximum SSE event bound. Before implementation, set explicit numeric ceilings in the spec/design for request JSON (including image data), codec output, metadata strings and model count, route length, and aggregate stream/response consumption; tests must cover each boundary and overflow. The host must frame and consume SSE incrementally rather than buffer an unbounded response. Component compilation is currently synchronous and outside invocation deadlines, so the design must bound its input and assess this remaining CPU-exhaustion risk.

Continue using the existing request cancellation and generation revocation path. Cancellation or revocation must stop local HTTP consumption and guest work, reject later deltas, and never adopt a replacement generation or silently fall back. Describe cancellation as best effort: it does not prove that the remote service stopped processing or billing.

ADR-0021 must record this as a deliberate, narrow experimental exception to the deferrals in ADR-0013 and ADR-0014, with explicit selection, no-import isolation, host-owned transport and authorization, and bounded resource use. It must reference rather than rewrite those records. The ADR decision and resolved numeric/codec contracts are prerequisites to implementation.

## Affected Areas

| Area                                                                                                                                                                  | Impact               | Description                                                                                                           |
|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------|-----------------------------------------------------------------------------------------------------------------------|
| `crates/huginn/plugin-api/wit/experimental-providers/`                                                                                                                | New                  | Versioned metadata and codec WIT contract, separate from tools and hooks.                                             |
| `crates/huginn/runtime/src/wasm/provider.rs`, `crates/huginn/runtime/src/wasm/mod.rs`, `crates/huginn/runtime/src/model.rs`, `crates/huginn/runtime/src/providers.rs` | New/Modified         | Component loading and validation, host adapter, bounded codecs, host HTTP/SSE flow, and cancellation.                 |
| `crates/huginn/core/src/providers.rs`, `crates/huginn/application/src/providers.rs`                                                                                   | Reuse/Conditional    | Existing adapter/catalog and registration lifecycle; modify only if implementation finds a demonstrated contract gap. |
| `apps/huginn/src/main.rs`, `apps/huginn/Cargo.toml`, `crates/huginn/runtime/Cargo.toml`                                                                               | Modified/Conditional | Feature-gated CLI option and composition; preserve existing static configuration precedence.                          |
| `crates/huginn/runtime/tests/wasm_providers.rs`, `crates/huginn/runtime/tests/support/wasm_component.rs`, `apps/huginn/tests/wasm_providers.rs`                       | New/Modified         | Host codec, transport, limits, lifecycle, and CLI coverage with local fixtures. A fixture crate may be needed.        |
| `docs/huginn/authoring.md`, `docs/huginn/inference-adapters.md`, `justfile`                                                                                           | Modified             | Trust boundary, usage guidance, and focused validation recipe.                                                        |
| `docs/huginn/adr/0021-*.md`, `docs/huginn/adr/README.md`                                                                                                              | New/Modified         | Record and index the bounded exception without changing ADR-0013 or ADR-0014.                                         |

## Risks

| Risk                                                                                                                                          | Likelihood | Mitigation                                                                                                                                                                                               |
|-----------------------------------------------------------------------------------------------------------------------------------------------|------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| The new capability conflicts with the explicit deferrals in ADR-0013 and ADR-0014.                                                            | High       | Record the narrow exception in a new ADR-0021 before implementation; preserve the old ADR text and scope.                                                                                                |
| A component can inspect prompts, images, tool definitions/results, and provider response content passed to its codecs.                        | High       | State this before opt-in and in authoring documentation; pass no credentials, endpoint, workspace paths, or host capability; test the WIT boundary.                                                      |
| A malicious route could cause SSRF, origin changes, or credential leakage.                                                                    | Medium     | Host-only endpoint composition; reject absolute/authority routes, traversal, query/fragment and origin changes; retain TLS/loopback rules and redirect rejection; test adversarial route forms.          |
| Codec or stream behavior can corrupt tool calls, usage, completion, or response data.                                                         | Medium     | Specify fragment assembly, usage semantics, completion invariants, and output validation; fail closed on malformed or incomplete events and test boundary cases.                                         |
| Guest execution, compilation, large payloads, or long streams can exhaust resources; local cancellation cannot guarantee remote cancellation. | Medium     | Reuse documented Wasmtime caps, preserve the 1 MiB event bound, set and test all remaining numeric quotas before coding, incrementally consume SSE, and report remote cancellation limits.               |
| CLI loading could alter persisted-provider behavior or static configuration precedence.                                                       | Medium     | Limit the option to `chat`, `run`, and `resume`; load only by explicit selection; retain existing connection/TUI flows and precedence; reject conflicts rather than replacing providers or falling back. |

## Rollback Plan

Because loading is opt-in and the capability is experimental, rollback can remove the provider flag and host registration path, then disable or remove the provider WIT/runtime integration. Do not auto-load components or silently redirect existing connections to another provider. If persisted selections refer to a removed component, return an actionable unavailable-provider error without deleting connection records or credentials. Preserve ADR-0021 as history; if the decision is later reversed, add a follow-up ADR rather than rewriting the record. Existing built-in providers and explicit static configuration remain available under their current precedence.

## Dependencies

- Existing `experimental-wasm`/Wasmtime runtime support and its resource controls.
- Existing `ProviderAdapter`, `ProviderCatalog`, host connection material, turn-scoped router, and cancellation/revocation lifecycle.
- An explicit ADR-0021 decision and spec/design closure of the codec, metadata, route, and numeric-limit contracts before implementation.

## Success Criteria

- [ ] ADR-0021 records the bounded capability and its relationship to ADR-0013/0014 without modifying their history.
- [ ] The provider contract is versioned, separate from tools/hooks, import-free, and exposes no network, filesystem, WASI, endpoint, or credential capability.
- [ ] Explicitly selected components publish static models through the existing catalog; unsupported commands, invalid metadata, route attacks, ID collisions, and over-limit inputs fail before unsafe use.
- [ ] Host-owned endpoint validation, Bearer injection, SSE framing, typed delta validation, turn pinning, cancellation, revocation, and static configuration precedence have deterministic local tests.
- [ ] Fragmented tool-call, usage, finish, and metadata semantics and all numeric ceilings are documented and boundary-tested.
- [ ] CLI help and documentation explain that codec guests receive conversation, image, tool, and provider-response content; no credential or endpoint is passed to the guest.
- [ ] Behavior changes follow RED → GREEN → REFACTOR and focused runtime/CLI checks pass; this proposal phase makes no implementation or test-pass claim.
