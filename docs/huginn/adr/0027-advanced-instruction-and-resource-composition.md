# ADR-0027: Advanced instruction and resource composition

- Status: Proposed
- Date: 2026-12-05
- Product: Huginn
- Decision basis: Approved S5 scope and decisions D1–D6 for #446 (AC1, AC5) and #851; amends ADR-0008 and refines ADR-0022, ADR-0023, ADR-0024 and ADR-0026.

## Context

S0–S4 established host-enforced authority separation ([ADR-0022](0022-context-authority-and-trust-model.md)),
inspectable projections and `ContextReport` ([ADR-0023](0023-context-projection-and-checkpoint-model.md)),
model-aware budgeting ([ADR-0024](0024-model-capability-and-token-accounting.md)),
durable append-only compaction ([ADR-0025](0025-durable-compaction-and-checkpoint-lineage.md)),
and replaceable context engineering strategies ([ADR-0026](0026-replaceable-context-engineering-strategies.md)).

However, instruction loading and prompt composition still have five gaps called out in #446:

1. `InstructionSource::load(&Path) -> Result<String>` flattens all instruction files into one opaque string, losing per-file scope, origin, content hash, and inclusion state in `ContextReport`.
2. User-global instructions do not exist, even though Huginn already anchors user configuration under `~/.cortex/huginn/`.
3. Nested instructions below the workspace (promised in [ADR-0008](0008-repository-instructions-and-durable-context.md)) are never discovered when tools access subdirectories.
4. Exceeding the `128 KiB` instruction ceiling aborts startup instead of applying a deterministic budget with visible omission.
5. Non-protected agent guidance cannot be customized via configuration (`override` or `append`) without modifying host code.

## Decision

### 1. Global location and deterministic precedence (D1)

Instruction resolution follows a fixed, deterministic order from most general to most specific:

1. **Global (user-level):** `~/.cortex/huginn/AGENTS.md` and optional `~/.cortex/huginn/rules/*.md` (depth <= 2, `.md` only), with an optional explicit directory override in configuration (`instructions.global_dir`).
2. **Repository ancestor chain:** `AGENTS.md` from `project_root` (nearest `.git` ancestor, bounded to 64 levels) down to `workspace`, followed by sorted `.agents/rules/*.md` (depth <= 2) under `workspace`.
3. **Nested-on-access:** `AGENTS.md` files discovered in subdirectories strictly between `workspace` and a project-local path touched by a tool during the session.

Documents are deduplicated by canonical filesystem path so symlinked aliases are never loaded twice. Every resolved file must remain inside its respective trust root (the global instructions directory for global files; `project_root` for repository and nested files).

### 2. Backward-compatible structured instruction contract (D2)

Preserve `InstructionSource::load(&Path) -> Result<String>` unchanged for existing callers and plugins, and add defaulted methods on `InstructionSource`:

- `load_structured(&self, workspace: &Path) -> Result<ResolvedInstructions>`
- `discover_nested(&self, workspace: &Path, accessed_path: &Path) -> Result<Vec<InstructionDocument>>`

Each `InstructionDocument` carries:

- `scope`: `InstructionScope::{Global, Repository, Nested}`
- `label`: single-line escaped relative path label
- `canonical_key`: canonical deduplication key (not exposed raw in untrusted framing)
- `content`: document body
- `content_hash`: `sha256:<hex>` digest
- `bytes`: UTF-8 byte length
- `state`: `ContextContributionState::{Included, Excluded(ContextExclusionReason)}`

Each document is recorded as an individual contribution in `ContextReport` under `ContextAuthorityClass::DelegatedGuidance` (never `Role::System`), using `ContextOrigin::{GlobalInstruction, RepositoryInstruction, NestedInstruction}` with its escaped label.

### 3. Fail-closed security invariants vs budgeted visible omission (D3)

Security and structural integrity checks remain strictly fail-closed:

- symlink escape outside the permitted root,
- non-regular files (directories, FIFOs, sockets, devices),
- invalid UTF-8,
- single file exceeding `64 KiB`,
- more than `512` discovered instruction files.

For the **total instruction byte budget** (default `128 KiB`, configurable via `instructions.max_total_bytes`), `load_structured` applies **broadest-first visible omission** instead of silently dropping or aborting:

- When total bytes exceed the budget, documents are omitted from most general to most specific (`Global` → outer repository ancestors → `workspace` → `.agents/rules` → `Nested`).
- Omitted documents remain listed in `ResolvedInstructions` and `ContextReport` with `ContextContributionState::Excluded(ContextExclusionReason::BudgetExceeded)` and their content hash/size.
- The framed instruction envelope includes an explicit omission notice naming the omitted labels so neither the model nor the developer sees silent truncation.
- Legacy `instructions::load(&Path)` retains its strict `> 128 KiB` error behavior for backward compatibility.

### 4. Nested-on-access discovery and mid-session deltas (D4)

When a tool call executes against a path inside `project_root` below `workspace` (e.g., `read_file`, `edit_file`, `create_file`, `list_dir`, `search_files`, `grep`, or any tool argument exposing a `path` / `file_path` / `directory` field):

- After the tool executes, the host invokes `InstructionSource::discover_nested(&session.workspace, &target_path)`.
- Newly discovered `AGENTS.md` documents whose `canonical_key` has not yet been loaded in the current session are recorded as session-scoped nested deltas (deduplicated per canonical path, subject to the same per-file and total instruction budget).
- On subsequent inferences in the session, nested deltas are projected inside the host-framed lower-authority context envelope (`ContextAuthorityClass::DelegatedGuidance`), never mutating `Session.messages` or `Role::System`, and are reported individually in `ContextReport`.

### 5. Configurable non-protected agent guidance (D5)

Expose an optional `prompt` configuration block (`guidance_override: Option<String>` and `guidance_append: Option<String>`) in `LoopConfig` and `config.toml`:

- `HostPolicy` (system authority boundary, tool-use discipline, and safety invariants) remains host-owned, immutable, and always placed first in the privileged channel (`ContextAuthorityClass::HostPolicy`).
- Agent guidance (`ContextAuthorityClass::AgentGuidance`) is separated from `HostPolicy`: `guidance_override` replaces only the default non-protected agent guidance text, and `guidance_append` appends to it.
- Setting both `guidance_override` and `guidance_append` simultaneously is allowed (override followed by append) or rejected only if the configured text is empty/invalid; oversized guidance is bounded by the existing context budget and reported explicitly in `ContextReport` under `ContextOrigin::AgentGuidance`.
- Configured guidance cannot remove, reorder, or weaken `HostPolicy`.

### 6. Verification and conformance (D6)

Validate S5 with deterministic unit, integration, and conformance tests covering:

- deterministic ordering `global → repository → .agents/rules → nested`,
- canonical deduplication across symlinks,
- broadest-first visible omission when exceeding total budget (both in framed envelope and `ContextReport`),
- fail-closed rejection of symlink escapes, non-regular files, invalid UTF-8, and `> 64 KiB` single files across global and nested roots,
- mid-session nested-on-access discovery, deduplication, and `ContextReport` attribution when tools touch subdirectories,
- adversarial `guidance_override` and nested `AGENTS.md` inputs verifying `HostPolicy` immutability and no permission escalation,
- Bazel `BUILD.bazel` and `dev/bazel/cargo_inventory.json` parity.

## Consequences

### Positive

- Closes the remaining ADR-0008 promise (nested-on-access instructions) without scanning unrelated subtrees at startup.
- Eliminates opaque single-blob instruction reporting: every global, repository, and nested document is individually attributable and hash-verified in `ContextReport` (AC1).
- Prevents large multi-layer instruction setups from silently truncating or crashing startup while keeping security checks fail-closed (AC5).
- Gives developers clean prompt customization (`guidance_override` / `guidance_append`) without risking `HostPolicy` tampering.

### Negative / Trade-offs

- Adds a small amount of per-session runtime state (set of loaded nested canonical keys / nested documents) in `LoopExecution`, which stays in-memory and derived per session rather than widening the SQLite schema.
- Broadest-first omission means a very large workspace instruction set can crowd out global instructions; the omission is always explicitly surfaced in `ContextReport` and the framed envelope.

## References

- Epic #446 (`[HUGINN][EPIC 05] Context Engineering & Prompt Composition`)
- Issue #851 (`[HUGINN][EPIC 05][S5] Advanced Instruction & Resource Composition`)
- [ADR-0008](0008-repository-instructions-and-durable-context.md)
- [ADR-0022](0022-context-authority-and-trust-model.md)
- [ADR-0023](0023-context-projection-and-checkpoint-model.md)
- [ADR-0026](0026-replaceable-context-engineering-strategies.md)
