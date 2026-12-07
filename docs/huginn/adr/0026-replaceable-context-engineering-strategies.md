# ADR-0026: Replaceable context engineering strategies

- Status: Proposed
- Date: 2026-12-05
- Product: Huginn
- Decision basis: Approved S4 scope and decisions D1–D6 for #446 (AC2); refines ADR-0012, ADR-0013, ADR-0017, ADR-0022, ADR-0023, ADR-0024 and ADR-0025.

## Context

S0–S3 established host-enforced authority separation ([ADR-0022](0022-context-authority-and-trust-model.md)),
inspectable projections and `ContextReport` ([ADR-0023](0023-context-projection-and-checkpoint-model.md)),
model-aware context budgeting and usage anchoring ([ADR-0024](0024-model-capability-and-token-accounting.md)),
and durable append-only compaction with deterministic pruning ([ADR-0025](0025-durable-compaction-and-checkpoint-lineage.md)).

However, context assembly, pruning, and compaction remain private methods on
`LoopExecution` in `crates/huginn/application/src/loop_engine.rs`. Replacing
compaction or pruning, or adding a custom contextual data source, still requires
replacing the entire `AgentLoop` (duplicating turn orchestration and invariant
checks). Meanwhile, Huginn's microkernel (`crates/huginn/core/src/kernel.rs`)
and `huginn-plugin-api::v1` already support versioned `ServiceId`s,
turn-scoped `ServiceSlotHandle<T>` leases and live `Supervisor::substitute(...)`.

## Decision

### 1. Three cohesive versioned contracts over existing service slots (D1)

Define three focused ports in `huginn-core` (re-exported under
`huginn_plugin_api::v1::context`) registered through the existing microkernel
without introducing a second plugin system:

- **`ContextSource` (`agent:context-sources@1`):** additive, generation-owned
  registry (mirroring `ToolHooks`) allowing trusted native plugins to contribute
  attributed contextual data fragments per turn/request.
- **`ContextTransform` (`agent:context-transforms@1`):** additive, ordered
  pipeline of pre-inference transforms operating strictly on the projected
  conversation messages (never mutating `Session.messages` or `Session.events`).
- **`CompactionStrategy` (`agent:compaction-strategy@1`):** 1:1 replaceable
  service slot owning compaction planning and summary generation, with S3's
  structured-template + bounded-chunking implementation extracted as the default
  `DefaultCompactionStrategy`.

### 2. Host-enforced invariant boundary (D2)

The host (`StandardLoop` and application-layer validators in
`huginn-application`) retains non-negotiable ownership of security and protocol
invariants:

1. `HostPolicy` stays exclusively in the privileged channel and can never be
   replaced, removed, or reordered by any source, transform, or compaction
   strategy (ADR-0022).
2. Every contribution returned by a `ContextSource` is forced to
   `ContextAuthorityClass::ContextualData`, framed with host-owned delimiters
   and delimiter-neutralized before entering the projection; sources never
   create approvals or inject `Role::System` messages.
3. Every `ContextTransform` receives only the projected conversation slice (never `HostPolicy` or `ToolDefinition`s). After each transform, the host
   validates fail-closed that:
    - no `Role::System` message was injected,
    - tool-call/result pairing remains valid,
    - the active turn messages remain intact,
    - `Session.messages` and `Session.events` were not mutated.
4. Invalid output from any source, transform, or compaction strategy fails
   closed explicitly rather than being silently repaired.

### 3. Turn-scoped acquisition and live substitution (D3)

`StandardLoop` acquires context service slots per turn (and per manual
compaction) via `ServiceSlotHandle` / live registries—identical to `ModelService`
and `SessionsService` (ADR-0012, ADR-0017). Substituting
`agent:compaction-strategy@1` or registering/revoking `ContextSource` and
`ContextTransform` entries takes effect on the next turn without modifying
`StandardLoop`, provider adapters, or presentation. Custom `AgentLoop`
implementations may consume the same `huginn_plugin_api::v1::context` contracts.

### 4. Strategy identity in `ContextReport` and checkpoints (D4)

- Extend `ContextOrigin` with `CustomSource { id: String }` and record custom
  source contributions (category, authority `ContextualData`, content hash,
  estimated tokens, inclusion/exclusion reason) in `ContextReport`.
- Record optional `compaction_strategy` (`id`, `version`) and
  `applied_transforms` (ordered strategy IDs/versions) in `ContextReport` while
  keeping bodies and hashes out of logs.
- Extend `ContextCheckpointRecord` with optional `strategy_id: Option<String>`
  and `strategy_version: Option<u32>`.

### 5. Additive SQLite v4 → v5 migration for checkpoint strategy lineage (D5)

- Advance SQLite `user_version` transactionally from `4` to `5`, adding nullable
  `strategy_id TEXT` and `strategy_version INTEGER` columns to
  `session_checkpoints` (`ALTER TABLE` when upgrading an existing v4 database,
  or included in `CREATE TABLE` for fresh databases).
- Preserve full read compatibility for v1/v2/v3/v4 databases and reject
  `user_version > 5` without downgrade, matching ADR-0009, ADR-0019, ADR-0023
  and ADR-0025.

### 6. Reference alternatives and conformance verification (D6)

- Provide reference implementations in `crates/huginn/reference-extension`
  without modifying `StandardLoop`, provider adapters, or presentation:
    1. a deterministic `ContextSource` (contributing attributed workspace notes),
    2. a deterministic `ContextTransform` (alternative projection pruning/trimming
       over older completed turns),
    3. a reference `CompactionStrategy` (alternative compaction strategy with its
       own `strategy_id` and `strategy_version`).
- Extend `crates/huginn/conformance` with an S4 substitution suite proving that:
    - both default and reference alternatives satisfy the same projection,
      `ContextReport`, checkpoint lineage, and non-destructiveness contracts;
    - live `Supervisor::substitute` switches compaction strategy between turns
      without changing `StandardLoop`;
    - hostile/invalid strategies (injecting `Role::System`, dropping active-turn
      messages, breaking tool-call pairs, or emitting invalid summaries) are
      rejected fail-closed.

## Alternatives considered

- **Single monolithic `ContextEngine` trait:** simpler to wire as one slot, but
  forces authors to reimplement sources, transforms, and compaction just to swap
  one aspect.
- **Skip host post-validation for trusted native plugins:** reduces boilerplate,
  but weakens defense in depth (ADR-0022, C6/AC5) and makes hostile-strategy
  conformance testing impossible.
- **Pin strategies only in `LoopConfig` at startup:** prevents live
  `Supervisor::substitute` across turns and diverges from `ModelService` /
  `SessionsService` lifecycle semantics.
- **Keep SQLite at v4 without persisting `strategy_id`/`strategy_version`:**
  avoids a schema bump, but loses durable lineage of which strategy produced
  each checkpoint (required by #446 C4 and #835 comparisons).

## Consequences

- Context strategies become independently replaceable through Huginn's standard
  microkernel and `huginn-plugin-api::v1::context` contracts (AC2).
- `StandardLoop` delegates compaction and projection extension points to
  replaceable traits while preserving 100% of S0–S3 default behavior.
- SQLite v5 migration is additive and one-way; older binaries supporting only
  v1–v4 reject v5 databases.
- `crates/huginn/reference-extension` proves genuine external authorship without
  touching `StandardLoop`, provider adapters, or TUI.

## Follow-up and evidence

- Related decisions: [ADR-0007](0007-read-freely-approve-effects.md),
  [ADR-0012](0012-hexagonal-application-and-plugin-lifecycle.md),
  [ADR-0013](0013-authorable-plugin-contract-and-loading.md),
  [ADR-0017](0017-plugin-provided-agent-loop.md),
  [ADR-0022](0022-context-authority-and-trust-model.md),
  [ADR-0023](0023-context-projection-and-checkpoint-model.md),
  [ADR-0024](0024-model-capability-and-token-accounting.md),
  [ADR-0025](0025-durable-compaction-and-checkpoint-lineage.md).
- Tracking: [#446](https://github.com/dallay/cortex/issues/446) (S4 — AC2),
  [#848](https://github.com/dallay/cortex/issues/848) (S4 implementation) and
  [#835](https://github.com/dallay/cortex/issues/835) (live-model comparison of
  default vs alternative strategies).
- Recommended incremental delivery order:
    1. Versioned contracts (`ContextSource`, `ContextTransform`,
       `CompactionStrategy`) in `huginn-core` + `huginn-plugin-api::v1::context`
       and `ContextReport` metadata (D1, D4).
    2. SQLite v5 additive migration for `strategy_id` / `strategy_version` (D5).
    3. Extract `DefaultCompactionStrategy` and wire host-validated sources,
       transforms, and turn-scoped slots into `StandardLoop` + `composition`
       (D2, D3).
    4. Reference alternatives in `crates/huginn/reference-extension` and S4
       substitution + hostile-strategy conformance suite (D6).
