# ADR-0025: Durable compaction and checkpoint lineage

- Status: Proposed
- Date: 2026-12-05
- Product: Huginn
- Decision basis: Approved S3 scope and decisions D1–D6 (with alignment adjustments) for #446; refines ADR-0008, ADR-0009, ADR-0019, ADR-0020, ADR-0022, ADR-0023 and closes the deferral in ADR-0024 D4.

## Context

S1 ([ADR-0023](0023-context-projection-and-checkpoint-model.md)) introduced
`ContextReport`, session format v3 and active checkpoint lineage metadata (`checkpoint_id`, `parent_checkpoint_id`, `source_session_id`, `source_from`,
`source_through`, `source_digest`). S2 ([ADR-0024](0024-model-capability-and-token-accounting.md)) replaced the global
context limit with per-model budgets, unified `TokenCounter` accounting and
in-memory provider-usage anchoring.

Four gaps remain before compaction is durable and recoverable across long
sessions, model switches and historical branches:

1. **Single overwritten checkpoint.** `crates/huginn/runtime/src/sessions.rs`
   persists SQLite format v3 with a single `sessions (id, data, updated_at)`
   table. Each compaction overwrites `context_checkpoint` inside `sessions.data`,
   discarding earlier checkpoint bodies and preventing historical recovery or
   branch continuity.
2. **No deterministic pruning before summarization.** In
   `crates/huginn/application/src/loop_engine.rs`, reaching `input_budget` calls
   `summarize()` immediately, even when pruning old tool outputs (`Role::Tool`,
   up to 64 KiB each in `crates/huginn/application/src/output.rs`) from the
   projection would restore headroom without a model call. If the unsummarized
   range exceeds `summary_budget`, `summarize()` fails immediately with
   `"history exceeds compaction budget"`.
3. **Unstructured summary prompt and fixed output cap.** `summarize()` uses a
   single-sentence system prompt, caps summary output at `1024.min(max_output)`,
   and records neither template version nor format compliance.
4. **Branch and event discontinuities.** `Session::fork_completed_turn()` in
   `crates/huginn/core/src/lib.rs` clears the checkpoint whenever
   `summary_through > message_end` and rejects branching if any `Event::Compacted`
   exceeds `message_end`. `Event::Compacted` records only `through`, without
   `checkpoint_id` or compaction trigger.

## Decision

### 1. Append-only checkpoint storage and SQLite v4 migration (D1)

- Advance the SQLite session database format transactionally from `user_version = 3`
  to `user_version = 4`, adding an append-only `session_checkpoints` table keyed
  by `(session_id, checkpoint_id)` with monotonic sequence ordering per session.
- **Single source of truth.** `session_checkpoints` is the authoritative store
  for persisted checkpoint bodies, lineage and metadata. In v4, `sessions.data`
  persists only `active_checkpoint_id: Option<String>` and does not duplicate the
  checkpoint body.
- **Atomic persistence.** Creating a checkpoint and updating the session record (`active_checkpoint_id`, events, metadata) execute in a single SQLite
  transaction (`BEGIN IMMEDIATE ... COMMIT`) before mutating in-memory session
  state.
- **Compatibility.** Readers continue to accept v1, v2 and v3 records (hydrating
  legacy `summary`/`summary_through` or v3 `context_checkpoint` on load) and
  reject databases with `user_version > 4` without downgrade support, matching
  ADR-0009, ADR-0019 and ADR-0023. The public Rust fields `Session.summary` and
  `Session.summary_through` remain synchronized with the active checkpoint.

### 2. Non-destructive deterministic pruning before summarization (D2)

- Before invoking model-based summarization when accounted input reaches
  `input_budget`, the projection applies deterministic, non-destructive pruning
  to large `Role::Tool` payloads from completed turns strictly older than the
  protected window.
- **Protected window.** The active turn and the immediately preceding completed
  turn are never pruned.
- **Configurable budget-derived threshold.** The payload threshold is derived
  from `input_budget` rather than hardcoded to a fixed byte size, and can be
  overridden via configuration.
- **Non-destructive and byte-stable.** `Session.messages` and `Session.events`
  are never mutated, and tool-call/result pairing is preserved. Pruned tool
  messages are replaced in the projection by a deterministic, byte-stable
  placeholder containing `tool_call_id`, original byte size, content digest, and
  an explicit notice that the original output remains in session history (models
  may only re-inspect via read-only tools and never replay effects, preserving
  ADR-0007).
- **Prefix-cache stability and usage anchoring.** Once a completed turn's tool
  output is pruned in the projection, subsequent steps emit the exact same
  placeholder bytes until a checkpoint covers that message, preserving provider
  prefix caching. Because pruning alters projected bytes for messages before
  `anchor.message_count`, the projection digest incorporates the active pruning
  state so `ContextUsageAnchor` is invalidated cleanly when pruning activates and
  re-anchored on the next provider response.
- **Short-circuit and reporting.** If deterministic pruning brings accounted
  input below `input_budget`, summarization is skipped. `ContextReport` records
  pruned contributions distinctly from checkpoint-excluded contributions.

### 3. Structured compaction template and validation (D3)

- Introduce a versioned structured compaction template (`template_version = 1`)
  requiring explicit sections:
    1. Goal & User Constraints
    2. Decisions & Rationale
    3. Workspace State & Files
    4. Tool & Verification Outcomes
    5. Open Issues & Next Steps
    6. Non-Authorization Notice (explicit reminder that no past approval grants
       future permission)
- **Authority boundary.** The non-authorization notice is defense in depth only;
  enforcement remains strictly governed by ADR-0007 and ADR-0022 (checkpoints
  travel as framed lower-authority contextual data and never create or replay
  approvals).
- **Budget-derived output cap.** Replace the fixed `1024`-token summary output
  cap with a cap derived from the turn model's resolved `output_reserve` and
  context budget so the structured template has adequate room while leaving
  headroom for input.
- **Validation and telemetry.** Empty responses or responses containing
  `tool_calls` fail closed. Missing template headings are handled fail-soft: the
  non-empty summary is accepted and persisted with `template_version` and
  `format_compliance` (`structured` vs `unstructured_fallback`) recorded on the
  checkpoint for evaluation in the #835 live-model corpus.

### 4. Bounded multi-round chunked summarization (D4)

- When `[summary_through..through]` still exceeds `summary_budget` after
  deterministic pruning of the summarization input, compact progressively across
  prefixes aligned to `complete_turn_ends`, up to a bounded maximum of 3 rounds.
- **Chained durable progress.** Each completed round persists an append-only
  checkpoint linked via `parent_checkpoint_id` before starting the next round, so
  cancellation or failure between rounds retains valid progress without
  replaying effects.
- **Actionable failure diagnostic.** If the range still cannot be covered within
  the round limit, fail explicitly reporting the number of completed rounds, the
  covered range and the remaining uncovered range.

### 5. Verifiable checkpoint continuity in historical branching (D5)

- **Canonical domain digest.** For v4 checkpoints, `source_digest` is computed
  deterministically in `huginn-core` over the canonical tuple
  `(parent_checkpoint_id, template_version, normalized messages[source_from..source_through))`,
  decoupling lineage verification from application prompt wording. Legacy v3
  checkpoints without a v4 canonical digest continue to pass format and boundary
  validation on load.
- **Branch selection.** In `Session::fork_completed_turn(N)`, select the latest
  checkpoint in the append-only chain with `covered_through <= message_end`,
  verify its `source_digest` (for v4 checkpoints), and copy only checkpoints
  whose `covered_through <= message_end` into the branch while preserving their
  `checkpoint_id`, `parent_checkpoint_id` and `source_session_id`.
- **Event alignment.** Historical branching succeeds even when the source
  session underwent later compactions after `message_end`, because those later
  `Event::Compacted` records lie beyond `event_end` and are excluded from the
  branch.

### 6. Turn-pinned model compaction and additive event contract (D6)

- **Close ADR-0024 D4.** Compaction always runs against the model pinned for the
  current turn. Huginn does not invoke a previous turn's model or connection
  during a model switch, avoiding surprise billing, authentication or availability
  failures. When switching to a smaller context window causes the unsummarized
  history to exceed `summary_budget`, bounded chunking (D4) absorbs the
  transition.
- **Additive `Event::Compacted`.** Extend `Event::Compacted` only with optional,
  `#[serde(default, skip_serializing_if = "Option::is_none")]` fields (`checkpoint_id`, `trigger`: `auto` | `overflow` | `manual`) so historical
  events remain readable and `--json` consumers are not broken.
- **No new interactive checkpoint CLI.** Dedicated checkpoint browsing/restoration
  commands remain out of scope for S3; observability is exposed through
  `ContextReport`, enriched `Event::Compacted` and fit diagnostics.

## Alternatives considered

- **Embed `context_checkpoints` array in `sessions.data`:** Simpler `SessionStore`
  contract, but rewrites all historical checkpoint bodies on every turn save and
  bloats the primary session JSON row.
- **Duplicate active checkpoint in `sessions.data` alongside `session_checkpoints`:**
  Rejected because dual storage creates drift risk between the session snapshot
  and the checkpoint table.
- **Hardcoded 1 KiB pruning threshold:** Rejected because a static threshold does
  not scale across small (8k–32k) and large (200k+) model windows.
- **Fail-closed on missing template headings:** Rejected because smaller or local
  models may omit a heading while producing a valid summary; fail-soft with
  recorded `format_compliance` preserves recovery while enabling measurement in
  #835.
- **Compact with the previous model on model switch:** Rejected because the prior
  connection may be unavailable, unauthenticated or billed differently than the
  user's explicit turn selection.

## Consequences

- Long-running sessions avoid unnecessary summarization calls via deterministic
  pruning while keeping provider prefix caches stable.
- Every compaction is durable, auditable and recoverable, including partial
  progress during multi-round chunking and historical branching across multiple
  compactions.
- SQLite v4 migration is one-way; older binaries that only support v1–v3 reject
  v4 databases.
- `SessionStore` implementations (including in-memory test doubles) must support
  atomic checkpoint persistence and checkpoint chain queries.

## Follow-up and evidence

- Related decisions: [ADR-0007](0007-read-freely-approve-effects.md),
  [ADR-0008](0008-repository-instructions-and-durable-context.md),
  [ADR-0009](0009-sqlite-config-and-mvp-runtime-contracts.md),
  [ADR-0019](0019-session-branch-snapshots.md),
  [ADR-0020](0020-context-overflow-recovery.md),
  [ADR-0022](0022-context-authority-and-trust-model.md),
  [ADR-0023](0023-context-projection-and-checkpoint-model.md),
  [ADR-0024](0024-model-capability-and-token-accounting.md).
- Tracking: [#446](https://github.com/dallay/cortex/issues/446) (S3 — AC4, AC6),
  [#845](https://github.com/dallay/cortex/issues/845) (S3 implementation)
  and [#835](https://github.com/dallay/cortex/issues/835) (live-model quality
  corpus for `format_compliance` and compaction quality).
- Recommended incremental delivery order:
    1. Deterministic pruning (D2) and `ContextReport` / anchor integration.
    2. Checkpoint domain types and SQLite v4 append-only migration (D1).
    3. Structured template v1, validation and bounded chunking (D3, D4).
    4. Historical branch continuity with digest verification and additive
       `Event::Compacted` (D5, D6).
    5. Conformance suite expansion (`crates/huginn/conformance`).
