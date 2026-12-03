# Huginn inference adapters and local verification

## Boundary and transport

`BuiltinInferencePlugin` registers `openai` and `ollama` in the existing provider
catalog. It publishes no service: `ProvidersPlugin` remains the single
`agent:model@1` publisher. Compose the core with `ConnectionAccess` credentials,
activate the adapter plugin, then open `ConnectionManager`. The adapter receives
only the pinned `ConnectionMaterial`; it never reads environment credentials.

Every endpoint requires validated HTTPS, except when that connection explicitly
sets `allow_loopback_http = true` for a literal loopback IP. Neither DNS names (including `localhost`) nor private/LAN addresses qualify. Local HTTP bypasses
environment proxies. URL credentials, query strings, fragments, zero timeouts,
and remote HTTP are rejected. Certificate validation is never disabled.
Redirects, including same-origin and HTTPS-to-HTTP redirects, are rejected.

The OpenAI-compatible endpoint includes its API prefix, for example
`https://api.example.com/v1`. Local Ollama uses a root endpoint, for example
`http://127.0.0.1:11434`, with explicit HTTP opt-in. The latter is deliberately
local-only, not an Ollama cloud adapter.

See [OAuth support decisions and official evidence](oauth.md) for the per-target
authorization matrix and current interactive OAuth blocker. API-key and local
no-auth connection forms remain available; OAuth is unsupported in Huginn.

## Experimental external WASM provider

Build Huginn with `experimental-wasm` and explicitly pass one local component
with `--experimental-wasm-provider PATH` for `chat`, `run`, or `resume`. Huginn
loads and validates the component before it opens a session or starts
interaction. It does not load a saved component path, discover components, or
install/update packages. To use a persisted provider connection, pass the
component path again on each invocation. An explicitly configured static model
keeps precedence over a persisted dynamic selection. Create and select a
connection through the existing provider UI before using it from a headless
`run` or `resume` invocation.

The contract is
[`huginn:external-providers/provider@0.1.0`](../../crates/huginn/plugin-api/wit/experimental-providers/provider.wit).
The component exports provider metadata and codecs that translate the
canonical Huginn request to JSON and each SSE event to bounded model deltas.
It has no host imports, filesystem, process, network, environment, or secret
access. The guest receives the conversation context, tool definitions/results,
images, and response event contents needed by the codec. Treat the component as
trusted with that data: prompts and responses can contain sensitive content.
The endpoint, API key, host authorization state, and workspace path are not
passed to the guest.

Huginn owns the HTTP client, endpoint validation, TLS, redirects, Bearer API-key
header, timeout, cancellation, and connection lifecycle. HTTPS is supported;
plain HTTP requires explicit opt-in and a literal loopback address.
Authentication is limited to `none` or a host-supplied Bearer API key. The
component cannot make network requests or change the configured origin. No
OAuth, arbitrary auth headers, non-SSE transport, model discovery, or generic
egress is provided. An unavailable persisted connection is not loaded or used
unless its component is explicitly selected; Huginn does not fall back to
another provider.

The host limits the component to 16 MiB, metadata to 64 KiB and 1,024 models,
canonical and encoded requests to 24 MiB each, HTTP response data to 16 MiB,
each SSE event and decoded event to 1 MiB, 16,384 SSE data events, and decoded
stream output to 16 MiB. Guest memory is limited to 64 MiB and execution to 100
million fuel units, with cooperative yields every 10,000 units. Guest calls
have a five-second deadline and one concurrent invocation per component.
`timeout_secs` controls host HTTP work (default 120 seconds, range `1..=3600`).
Compilation runs on a blocking worker but has no hard CPU or time limit.
Explicit selection and the 16 MiB file limit do not make compilation
cancellable or make the component an OS process sandbox.

Revocation and cancellation stop local work and prevent later deltas from an
invalidated generation. They do not confirm that the remote server stopped
processing or billing. See [ADR-0021](adr/0021-external-wasm-provider-adapters.md)
for the trust boundary and accepted compilation risk.

## Discovery, capabilities, and failures

OpenAI-compatible discovery uses `GET /models`; Ollama discovery uses
`GET /api/tags`, then `POST /api/show` for the selected model. Static descriptor
model lists are empty for these connection-scoped adapters. A stored selection
is only a candidate: turn pinning must validate the exact model against the
connection's live catalog. It never selects the first model or another endpoint.
An explicit router selection can choose another catalog model on the same
connection; the stored connection model is a default, not a replacement for the
turn's pinned choice.

`ModelCatalog` explicitly distinguishes `Available` (including an empty list),
`Unsupported`, `Unavailable`, and `Invalid`. No absent or failed catalog permits
inference. Discovery is bounded by a total timeout, 1 MiB, and 1,024 models.
Errors do not include remote bodies, URLs, credentials, or remote finish reasons.
Successful model text/tool arguments are content, not sanitized diagnostic data;
an untrusted model can still generate sensitive content supplied in its prompt.

An OpenAI-format model listing does not establish tool support: discovery reports
`ToolSupport::Unknown` and the remote model may explicitly reject a tool request.
For Ollama, `/api/show` must advertise `completion`; missing capability metadata
fails pinning. Absence of `tools` causes a tool-bearing request to fail before
inference, with no fallback. Advertised support is not proof of model quality:
the real-server probe below tests usable calls and result continuation.

Ollama uses the documented OpenAI-compatible `/v1/chat/completions` SSE transport,
not a guessed native NDJSON translation. Both adapters share Huginn's fragmented
text/tool parser, finish validation, tool-result serialization, and sanitized
transport errors. For verified OpenAI API reasoning models on
`https://api.openai.com/v1`, an explicitly selected `reasoning_effort` (`low`,
`medium`, or `high`) is pinned per turn and serialized in the Chat Completions
request body (omitted when unset/`off`), and the request specifies
`max_completion_tokens` instead of `max_tokens`. Compatible non-official endpoints
preserve `max_tokens`. Unsupported models and non-OpenAI endpoints reject reasoning
configuration explicitly. A model can consume its output budget reasoning without
producing usable text, and a `length` finish fails explicitly rather than
returning a successful partial result.

The router keeps connection/model/generation fixed across tool continuation and
compaction. Selection changes affect subsequent turns only. Manager revocation
invalidates later inference within an already pinned turn. Dropping/cancelling
an in-flight stream is best effort and local only: it does **not** confirm remote
cancellation, credential revocation, or that billing stopped.

## Reported turn usage accounting

Huginn aggregates reported token usage across all inference requests belonging to
a turn, including tool continuations, in-turn context compaction, and retries.

- **Cumulative vs. incremental semantics**: OpenAI-compatible `/v1/chat/completions`
  SSE `usage` objects are treated as request-cumulative snapshots
  (`UsageSemantics::Cumulative`), so multiple usage chunks within one response
  stream supersede earlier snapshots for that request rather than double-counting.
  Incremental deltas (`UsageSemantics::Incremental`) are summed within a request.
  This incremental-delta behavior does not apply to external WASM guests, which
  must report cumulative usage; see
  [Providers](providers.md#experimental-external-wasm-providers).
- **Failed and interrupted attempts**: If an inference attempt reports usage before
  failing, being interrupted, or being cancelled, that reported consumption is
  retained and persisted.
- **Completeness and explicit zero**: Missing or unparseable fields remain `None`
  rather than becoming `0`. An explicitly reported `0` (`Some(0)`) stays
  distinguishable from missing data (`UsageCompleteness::Unknown` or
  `UsageCompleteness::Partial`). Partial subtotals are never presented as complete
  totals.
- **Attribution**: Each usage event records the pinned inference identity
  (`provider`, `connection`, `model`, excluding secrets and endpoints). Changing
  the model selection mid-turn applies to the next turn and never reattributes
  consumption already produced by the active turn.
- **Scope**: Reported usage reflects transport-reported token counts only; it is
  not a provider invoice or billing reconciliation.

## Reproducible real Ollama checks

Verified locally on October 14, 2026, using Ollama client/server **0.40.3**, macOS,
the existing installed GGUF models, and loopback HTTP without credentials. No
model downloads or paid credentials were used. These observations do not certify
other versions, quantizations, templates, or remote servers.

Start a local server and inspect its actual inventory:

```bash
OLLAMA_HOST=127.0.0.1:11434 ollama serve
curl http://127.0.0.1:11434/api/version
curl http://127.0.0.1:11434/api/tags
cargo run -p huginn-runtime --example verify_ollama -- \
  qcwind/qwen3-8b-instruct-Q4-K-M:latest
```

The probe invokes the actual Huginn adapter, validates the installed model and
capabilities, then checks streamed text/completion, a streamed `list_files` call
with parsed JSON arguments, an actual read-only listing of a temporary workspace,
and continuation that names `verified_fixture.rs` from the tool result. It does
not execute generated shell commands or write into the user's repository.

### Verified coding-flow model

- `qcwind/qwen3-8b-instruct-Q4-K-M:latest`, 8.2B, Q4_K_M.
- Installed digest:
  `500a1f067a9f782620b40bee6f7b0c89e17ae61f686b92c24933e4ca4b2b8b41`.
- `/api/show`: `completion`, `tools`, `thinking`.
- Probe: **PASS** streamed text/completion, tool call/JSON, local tool execution,
  and tool-result continuation.
- Limitation: a preliminary 64-token request without `/no_think` exhausted its
  budget in reasoning (`finish_reason: length`) with no usable text. The passing
  probe uses `/no_think` and 1,024/2,048-token budgets. Those hints are probe
  prompts, not adapter-injected behavior or a guarantee for arbitrary prompts.

### Model not verified for the coding flow

- `qwen2.5-coder:14b`, 14.8B, Q4_K_M.
- Installed digest:
  `9ec8897f747e246e970bc5cfdda85d22f1123dc2e3d34978a010a75968716849`.
- Inventory advertises `completion`, `tools`, `insert`.
- Same probe: streamed text/completion **PASS**; tool stage **FAIL** with
  `probe expected one valid list_files tool call`. Continuation was not run.
- This combination is **not certified** for Huginn's coding flow despite its
  advertised capabilities. The adapter does not silently substitute a model.

## Deterministic evidence and remaining integration

Run independently of Ollama or paid credentials:

```bash
cargo test -p huginn-runtime
cargo test -p huginn-application
```

Controlled fixtures cover fragmented SSE/tools, catalog failure/absence, missing
models, unsupported tools, bounded waits/cancellation, real router pinning and
connection-manager revocation, cross-origin redirects, authorization capture,
untrusted TLS, and trusted-fixture HTTPS downgrade rejection. Fixtures are not
evidence of compatibility with any actual Ollama model.

The headless registration API is available; the existing CLI factory remains a
legacy compatibility path rather than a second model publisher. Generic package
discovery and installation remain outside this delivery; the explicit WASM
provider adapter above is the bounded exception. See
[Providers integration and safe recovery](providers-integration.md) for P0.5
automated composition paths and their verification boundaries. OAuth, ChatGPT
credentials, Rook, and the separate onboarding QA issues are outside this
delivery. This document does not close those QA gates.

Protocol references:

- [Ollama OpenAI compatibility](https://docs.ollama.com/api/openai-compatibility)
- [Ollama tool calling](https://docs.ollama.com/capabilities/tool-calling)
- [Ollama model information](https://docs.ollama.com/api/show)
