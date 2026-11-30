# ADR-0016: Restrict-only tool hooks

- Status: Accepted
- Date: 2026-10-27
- Product: Huginn
- Relates to: [ADR-0007](0007-read-freely-approve-effects.md), [ADR-0012](0012-hexagonal-application-and-plugin-lifecycle.md), [ADR-0013](0013-authorable-plugin-contract-and-loading.md)
- Decision basis: Implemented with lifecycle, fail-closed and loop-integration tests; accepted during the RPI-005 continuation on 2026-11-29.

## Context

Plugins can replace the whole loop or contribute UI, but they cannot react to an
individual tool call. Guards such as destructive-command detection, sensitive
path protection or context-budget notices would otherwise require replacing the
loop or wrapping every tool. ADR-0007 makes `HostPolicy` the only authority over
effects, so any interception point must not become a second approval path.

## Decision

1. `huginn-core::hooks` defines `ToolHook` with two optional methods:
    - `before(call, ctx)` returns `ToolVerdict::Continue` or `ToolVerdict::Block(reason)`.
    - `after(call, outcome, ctx)` may return a note for the model-visible result.
2. No verdict authorizes an action. Hooks can only restrict, observe or annotate.
3. The loop evaluates `before` hooks after tool lookup and **before**
   `prepare`, approval and execution. A blocked call produces no preview, no
   approval prompt and no effect. It is returned to the model as a tool error.
4. Hooks run sequentially in hook-id order and the first block wins.
5. A hook error, panic or timeout (default 2 s per hook) blocks the call (fail closed). After an effect has run, a failure becomes a visible note
   instead, because it cannot undo the effect.
6. Hook reasons and notes are stripped of control and bidi characters and are
   bounded to 4 KiB each.
7. `ToolHooks` is a live registry published as `agent:tool-hooks@1` by the
   host-owned `core.hooks` plugin. Registrations are owned by the plugin
   generation: they become visible on commit and are removed on failure,
   removal or shutdown.
8. Authors use `huginn_plugin_api::v1::hooks`. The trust model of ADR-0013 is
   unchanged: native hooks are trusted in-process code and this is not a sandbox.
9. The experimental WASM adapter implements only `before` through the same
   registry and supervisor lifecycle. Explicit selection uses the separate
   `huginn:external-tool-hooks@0.1.0` WIT contract, with no imports and only the
   `before(tool-name, arguments)` export returning `Continue` or `Block(reason)`.
   The component receives the tool name and JSON arguments, which can contain
   sensitive data; it receives no workspace, context, result, approval, or
   `HostPolicy` APIs. A block stops before preparation and approval; continue
   does not authorize. The runtime fails closed on traps, errors, limits, and
   cancellation, with 16 KiB input, 4 KiB output, 16 MiB memory, 100 million
   fuel, one concurrent invocation, and a one-second deadline. This experimental
   adapter does not change native hook behavior or claim general plugin parity
   or a stable SDK.

## Alternatives considered

- **Allow hooks to approve.** Rejected: it would bypass ADR-0007 and turn every
  plugin into a policy authority.
- **Run hooks after `prepare`.** Rejected for now: preparation can read files
  and build previews, and a guard should be able to stop a call before any of that.
- **Concurrent hook evaluation.** Rejected: ordering would become
  nondeterministic and a block could race with other hooks' side effects.

## Consequences

- Guards (destructive commands, sensitive paths) and annotations (context
  budget, commit-size signals) can ship as independent plugins.
- Every hook adds latency to every tool call. The per-hook timeout bounds a
  stuck hook, not the cost of a slow one.
- A panic in a native hook is contained by the loop, but the process panic hook
  still runs. Hooks must not panic, as with other native callbacks.

## Follow-up and evidence

- Tests: `crates/huginn/core/tests/tool_hooks.rs`,
  `crates/huginn/application/tests/tool_hooks.rs` and
  `crates/huginn/plugin-api/tests/hooks.rs`; the WASM adapter is exercised by
  `crates/huginn/runtime/tests/wasm_hooks.rs` and
  `apps/huginn/tests/wasm_hooks.rs`.
- Still open: turn-level hooks, context contributors, plugin-originated
  follow-up messages and a dedicated audit event for blocks.

## Subsequent decision — turn-level inference hooks (2026-11-03)

The follow-up list above named turn-level hooks. They are now implemented with the same
restrict-only rule:

1. `huginn_core::hooks::InferenceHook` exposes `before(turn, step, ctx)` returning
   `Continue` or `Block(reason)`, and `after(turn, step, response, ctx)` returning an
   optional bounded note.
2. No verdict authorizes anything: `before` can only stop the model call and `after` can
   only annotate the answer.
3. The registry is published as `agent:inference-hooks@1` by the host-owned
   `core.inference-hooks` plugin, generation-owned like tool hooks and with the same
   per-hook timeout and fail-closed behavior.
4. A block emits `Event::InferenceBlocked { turn, step, hook, reason }` — the audit event
   this ADR asked for — and ends the turn with a diagnostic *before* any request is made,
   so a blocked step costs no model call.
5. Notes are appended to the model-visible answer inside the same 4 KiB budget.

Evidence: `crates/huginn/conformance` case `inference_hook_blocks_the_call`, which every
certified loop must pass.
