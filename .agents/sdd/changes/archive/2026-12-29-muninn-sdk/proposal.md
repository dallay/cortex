# Proposal: Muninn Rust SDK with a Bolt backend (E1)

## Intent

Muninn has no public Rust entry point. Building a Bolt-backed client means copying the composition root in
`apps/muninn`. E1 adds `muninn-sdk`, the primary public surface of the parity plan:

- typed settings equivalent to upstream `MemorySettings` for the parts Muninn can honor;
- a typed error that keeps the ADR 0001 distinctions;
- a `MemoryClient` facade that connects to Neo4j, applies the schema policy and hands out the memory tiers.

## Scope

### In Scope

1. New crate `crates/muninn/sdk` (`muninn-sdk`, `publish = false`), added to the workspace.
2. `MemorySettings` with these sections:
   - `backend`: `bolt` only;
   - `neo4j`: `uri`, `username`, secret `password`, `database`, `max_connection_pool_size`;
   - `embedding`: provider `openai`/`hash`/`minilm`/`none`, plus `model`, `dimensions`, secret `api_key`,
     `base_url`, `identity`, `bundle_path` and `bundle_id`;
   - `memory`: `multi_tenant`.

   Construction paths:
   - Defaults match upstream where Muninn has the same field.
   - `MemorySettings::from_env()` and `from_vars()` use the `NAM_` prefix with the `__` nested delimiter, the
     same variable names the `muninn` binary already reads.
   - `MemorySettings::from_dict()` builds the settings from a JSON object.

   Validation:
   - Unknown keys are rejected (`extra="forbid"`).
   - Known upstream settings that Muninn cannot honor yet fail as not-implemented and name their epic.
     Examples: `NAM_EXTRACTION__*` (E3), `NAM_LLM__*` (E4), `NAM_BACKEND=nams` or a NAMS API key (E12), and the
     neo4j timeouts.
   - Secrets never appear in `Debug` output.
3. `SdkError`, a `#[non_exhaustive]` enum with these variants:
   - `Configuration`, `Connection`, `Schema`, `Embedding`, `Validation`, `NotFound`, `Storage`,
     `DimensionMismatch`;
   - `NotSupported { operation }`;
   - `NotImplemented { feature, epic }`;
   - `RateLimited { retry_after }`.

   Every `MemoryError` maps to one variant, and the SDK provides classification helpers.
4. `MemoryClient` in the SDK:
   - Construction: `MemoryClient::connect(settings)` or `MemoryClient::builder(settings)`. The builder accepts an
     optional injected embedder and a schema policy (`SetupAll` by default, or `ValidateOnly`).
   - Accessors: `backend()`, `is_nams()`, `is_connected()`, `short_term()`, `long_term()`, `reasoning()`, and
     `memory()`, which returns the full application client.
   - `get_stats()` returns `MemoryStats`.
   - `close(self)` consumes the client. Use after close cannot compile, which replaces upstream
     `NotConnectedError`.
5. `MemoryStats` in `muninn-core` and a Neo4j stats query in `muninn-neo4j`, equivalent to upstream
   `GET_MEMORY_STATS`.
6. A single embedder factory in the SDK (`embedding::build_embedder`). `apps/muninn` calls it instead of its
   private copy, and its `minilm-cpu` feature forwards to `muninn-sdk/minilm-cpu`.
7. Unit tests and doctests, plus a live Neo4j test of connect, tier round trip, stats and close. The live test
   skips without Docker unless `MUNINN_REQUIRE_NEO4J=1`.
8. Overlay entries in `docs/muninn/specs/parity-status.json` for the rows E1 closes, each with a resolvable
   `cargo:` test id. Then regenerate the matrix.
9. `docs/muninn/sdk.md` (usage, settings table, error kinds) and links from `docs/muninn/README.md`.

### Out of Scope

- REST/NAMS backend (E12); extraction, resolution and enrichment settings (E3); LLM settings (E4); judge (E6);
  search settings and context assembly (E8); geocoding settings.
- Neo4j driver timeouts and keep-alive, which neo4rs 0.8 does not expose through `Neo4jClient`.
- Refactoring the rest of `apps/muninn` onto the SDK. Only the embedder factory moves.
- Publishing the crate.

## Approach

The facade is a composition root that the application layer does not depend on, so dependencies keep pointing
inward. A `#[non_exhaustive] Backend` enum with only `Bolt` reserves the E12 extension point without a trait.
Settings parsing works on an explicit variable map, so tests never mutate the process environment.

## Affected Areas

| Area | Impact | Description |
|---|---|---|
| `crates/muninn/sdk/**` | New | Settings, errors, embedder factory, client facade, tests |
| `Cargo.toml` | Modified | Workspace member |
| `crates/muninn/core/src/model.rs` | Modified | `MemoryStats` |
| `crates/muninn/neo4j/src/stats.rs` | New | Stats query |
| `apps/muninn/{Cargo.toml,src/main.rs}` | Modified | Uses the SDK embedder factory |
| `docs/muninn/sdk.md`, `docs/muninn/README.md` | New/Modified | SDK documentation |
| `docs/muninn/specs/parity-status.json`, `parity-matrix.csv` | Modified/Regenerated | Rows closed by E1 |

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| Settings accepted but silently ignored | Medium | Every known upstream key is classified as honored, not-implemented (with epic) or unknown; tests cover each class |
| Secret leakage through `Debug` or errors | Low | `Secret` newtype with a redacting `Debug`; tests assert redaction |
| Embedder refactor changes binary behavior | Low | Same error messages, and the binary tests keep passing |
| Overlay marks rows `implementado` on weak evidence | Medium | Only rows whose behavior a named SDK test exercises; partial coverage is `parcial` with a reason |

## Rollback Plan

Revert the E1 commits. The new crate is removed from the workspace, `apps/muninn` gets its private embedder
factory back, and the overlay entries are dropped so the matrix regenerates. There is no persistent data change:
the stats query is read-only.

## Success Criteria

- [ ] `cargo test -p muninn-sdk` passes, including doctests, and the live test passes against Neo4j 5.26.
- [ ] Each settings class is covered by a test: honored, not-implemented with epic, and unknown key rejected.
- [ ] `cargo test -p muninn` passes after the embedder refactor, and clippy stays clean with `-D warnings`.
- [ ] `ci-muninn-parity` passes with the new overlay entries, and measured parity rises above the 7.0% baseline.
