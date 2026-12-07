# Huginn architecture decision records

These records capture decisions accepted during the Huginn MVP planning on
2026-10-06 and the product-naming decision accepted on 2026-10-10.
Accepted means the direction was chosen; it does not mean the agent is
implemented or its behavior has been verified.

[ADR-0011](0011-huginn-product-naming.md) sets the product's official
name: **Huginn** (the autonomous coding agent) and reserves **Muninn**
for the future persistent memory subsystem. The previous "provisional
internal identifier" wording in earlier ADRs is preserved on those
records so the historical decisions remain readable; only this index and
living documentation treat Huginn as the canonical name.

## Decision index

`Accepted` indicates that a direction was chosen; it does not by itself confirm that it is implemented or verified. The relationships below summarize refinements and partial supersessions. See each delivery's documents for implementation evidence.

| ADR                                                                 | Decision                                                        | Current status and relationship                                                                                                                                                                                                              |
|---------------------------------------------------------------------|-----------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| [ADR-0001](0001-agent-product-and-documentation-boundaries.md)      | Agent product and documentation boundaries                      | Accepted; ADR-0011 resolved the provisional name, and `docs/agent` was replaced by the current location `docs/huginn`                                                                                                                        |
| [ADR-0002](0002-own-rust-core-with-selective-reuse.md)              | Own Rust core with selective reuse                              | Accepted                                                                                                                                                                                                                                     |
| [ADR-0003](0003-minimal-service-composition-kernel.md)              | Minimal service composition kernel                              | Accepted; ADR-0010 refined the timing for investing in plugins/UI and ADR-0012 refined the architecture                                                                                                                                      |
| [ADR-0004](0004-personal-coding-agent-with-cli.md)                  | Personal coding agent with CLI                                  | Accepted for the original MVP; ADR-0010 partially replaced the TUI deferral and the choice of a long-term, line-oriented interactive interface                                                                                               |
| [ADR-0005](0005-openai-compatible-model-boundary.md)                | OpenAI-compatible model boundary                                | Accepted; ADR-0014 extended the decision with a provider catalog and turn-scoped routing                                                                                                                                                     |
| [ADR-0006](0006-native-tools-and-trusted-mcp-stdio.md)              | Native tools and trusted MCP stdio                              | Accepted                                                                                                                                                                                                                                     |
| [ADR-0007](0007-read-freely-approve-effects.md)                     | Read freely, approve effects                                    | Accepted                                                                                                                                                                                                                                     |
| [ADR-0008](0008-repository-instructions-and-durable-context.md)     | Repository instructions and durable context                     | Accepted; ADR-0009 made the storage and runtime contracts concrete                                                                                                                                                                           |
| [ADR-0009](0009-sqlite-config-and-mvp-runtime-contracts.md)         | SQLite, configuration, and MVP runtime contracts                | Accepted                                                                                                                                                                                                                                     |
| [ADR-0010](0010-ratatui-plugin-first-interactive-terminal.md)       | Ratatui-first, plugin-first interactive terminal                | Accepted; ADR-0012 refined the interactive architecture                                                                                                                                                                                      |
| [ADR-0011](0011-huginn-product-naming.md)                           | Huginn product name and identity                                | Accepted; resolves the provisional name from ADR-0001–0010                                                                                                                                                                                   |
| [ADR-0012](0012-hexagonal-application-and-plugin-lifecycle.md)      | Hexagonal application and capabilities with their own lifecycle | Accepted; implementation and its validation evidence are recorded separately                                                                                                                                                                 |
| [ADR-0013](0013-authorable-plugin-contract-and-loading.md)          | Extensible plugin contract and future loading strategy          | Accepted for the in-process contract; runtime loading, hot reload, and sandboxing remain deferred                                                                                                                                            |
| [ADR-0014](0014-builtin-providers-and-turn-scoped-model-routing.md) | Built-in providers and turn-scoped model routing                | Direction Accepted; delivery status and its acceptance are recorded separately                                                                                                                                                               |
| [ADR-0015](0015-separate-product-releases-from-cargo-publishing.md) | Separate product releases from Cargo publishing                 | Accepted; Huginn's publication remains conditioned on product acceptance                                                                                                                                                                     |
| [ADR-0016](0016-restrict-only-tool-hooks.md)                        | Restrict-only tool hooks                                        | Proposed; complements ADR-0007 and ADR-0013 without ceding approval authority                                                                                                                                                                |
| [ADR-0018](0018-macos-run-shell-seatbelt-isolation.md)              | Mandatory Seatbelt isolation for macOS shell commands           | Accepted for implementation; verification scope and deprecation risk are recorded in the ADR                                                                                                                                                 |
| [ADR-0019](0019-session-branch-snapshots.md)                        | Fork complete session turns as independent snapshots            | Accepted; historical cuts require aligned message and event boundaries                                                                                                                                                                       |
| [ADR-0020](0020-context-overflow-recovery.md)                       | One-shot recovery for structured context overflow               | Accepted; only an explicit structured overflow code triggers compaction and retry                                                                                                                                                            |
| [ADR-0021](0021-external-wasm-provider-adapters.md)                 | Adaptadores experimentales de providers WASM externos           | Accepted; carga explícita, sin imports y con codecs controlados por el host; la compilación conserva CPU sin límite temporal                                                                                                                 |
| [ADR-0022](0022-context-authority-and-trust-model.md)               | Context authority and trust model                               | Accepted; privileged channels carry only host policy and host-validated agent guidance; repository guidance, skills and summaries travel as framed lower-authority context; refined by ADR-0023 for S1 projection and checkpoint persistence |
| [ADR-0023](0023-context-projection-and-checkpoint-model.md)         | Modelo de proyección de contexto y checkpoint de sesión         | Accepted; define informes de contexto efímeros, linaje del checkpoint activo y migración del formato de sesión para S1                                                                                                                       |
| [ADR-0024](0024-model-capability-and-token-accounting.md)           | Model capability source and token accounting policy             | Proposed; per-model context window and output limits, single token accounting with provider-usage anchoring, explicit budget formula for S2                                                                                                  |
| [ADR-0025](0025-durable-compaction-and-checkpoint-lineage.md)       | Durable compaction and checkpoint lineage                       | Proposed; append-only SQLite v4 checkpoints, deterministic projection pruning, structured template v1, bounded chunking and verifiable branch continuity for S3                                                                              |
| [ADR-0026](0026-replaceable-context-engineering-strategies.md)      | Replaceable context engineering strategies                      | Proposed; versioned ContextSource, ContextTransform and CompactionStrategy contracts over kernel slots, host-enforced invariants, SQLite v5 strategy lineage and reference alternatives for S4                                               |
| [ADR-0027](0027-advanced-instruction-and-resource-composition.md)   | Advanced instruction and resource composition                   | Proposed; global, repository and nested-on-access instruction precedence, structured per-document provenance, broadest-first budgeted omission and configurable non-protected agent guidance for S5                                          |

## Record format

Use the [template](template.md) for new records. Each ADR covers a coherent decision,
its context, alternatives, consequences and follow-up evidence.
Keep implementation tasks and API specifications in separate documents linked to
the relevant ADRs.

Use Proposed for a choice still awaiting a decision, Accepted for an agreed choice,
Rejected for an evaluated choice not selected, and Superseded for a replaced decision.
Accepted decisions are replaced by a new ADR referencing the old record; preserve
the old rationale and add a supersession link rather than rewriting its history.

Number new ADRs sequentially. Do not change their identity when the product gets a name.

## Documentation authority and research

This directory is the canonical versioned decision log for the agent in Cortex.
The Obsidian rust-agent-harness-research collection remains the research home;
its DEC and R decision entries provide historical context.

Implementation: [`apps/huginn`](../../../apps/huginn/), [`core`](../../../crates/huginn/core/), [`runtime`](../../../crates/huginn/runtime/).

The repository placement and MCP trust decisions here refine earlier research
that left placement undecided or assumed stronger external-runtime isolation.
The external research notes now link to these canonical MVP decisions; their older
alternatives are preserved as research history.

## Current interactive architecture

[ADR-0010](0010-ratatui-plugin-first-interactive-terminal.md) controls interactive UI development and partially supersedes ADR-0004's TUI deferral. The Ratatui presentation plugin is the interactive implementation; the line-oriented CLI remains a supported recovery adapter. The agent core stays UI-agnostic and functional capabilities remain replaceable via plugin services. PTY tests determine necessary terminal workarounds; they are not a prerequisite for selecting Ratatui.

## Remaining decisions

- Public product name and final crate/configuration namespaces — **decided** by [ADR-0011](0011-huginn-product-naming.md) (Huginn).
  Historical ADRs still mention the legacy identifiers; those records
  are preserved unchanged.
- Supported real endpoint combinations and Rook compatibility.
- Release tags and public distribution after personal MVP acceptance.
- Runtime loading strategy for extensions — deferred by [ADR-0013](0013-authorable-plugin-contract-and-loading.md).

Concrete contracts and limits are in the [implementation specification](../implementation-specification.md).
ADR-0009 records the storage and configuration choices made for implementation.

## MVP validation boundary

The personal MVP targets macOS and Linux and the complete coding workflow described
in ADR-0004. Kernel lifecycle, tool-call streaming, approvals, MCP failures, context
compaction and interruption/recovery need focused acceptance checks.

Implementation follows the repository quality gates, including just ci-local.
Writing an ADR does not satisfy those gates or constitute an implemented feature.
