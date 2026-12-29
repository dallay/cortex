# Tasks: Muninn Rust SDK with a Bolt backend (E1)

## Review Workload Forecast

| Field | Value |
|-------|-------|
| Review budget | 400 changed lines |
| Estimated workload | High: about 1200 lines of code and tests plus a regenerated CSV |
| Chained PRs recommended | No. On 2026-12-29 the user asked for a single PR at the end, even if it is large |
| Work-unit balance | One commit per slice so reviewers can step through |

## Slice 1: Crate, secrets and errors

- [x] 1.1 Add `crates/muninn/sdk` to the workspace with inherited lints and dependencies.
- [x] 1.2 RED: tests for `Secret` redaction and for `SdkError` mapping, predicates and constructors.
- [x] 1.3 GREEN: `secret.rs`, `error.rs`.

## Slice 2: Settings

- [x] 2.1 RED: defaults; honored variables; unrelated variables; unknown NAM variable; invalid values; not-implemented
  sections with epic; NAMS backend resolution; `from_dict` nested and unknown key; Debug redaction.
- [x] 2.2 GREEN: `settings.rs` with the shared classifier.
- [x] 2.3 REFACTOR: one table of not-implemented sections.

## Slice 3: Embedder factory

- [x] 3.1 RED: `none`, `hash` dimensions, `openai` without identity, `minilm` without bundle.
- [x] 3.2 GREEN: `embedding.rs`.
- [x] 3.3 Move `apps/muninn` to `muninn_sdk::embedding::build_embedder`, forward `minilm-cpu`, keep binary tests green.

## Slice 4: Stats and client

- [x] 4.1 `MemoryStats` in core and `muninn_neo4j::stats::memory_stats`.
- [x] 4.2 RED: live `tests/bolt_client.rs`: round trip, stats on empty and written database, unreachable URI.
- [x] 4.3 GREEN: `client.rs` (`Backend`, `SchemaPolicy`, builder, facade).
- [x] 4.4 Crate docs and doctests (`no_run` quick start).

## Slice 5: Parity and docs

- [x] 5.1 Overlay entries for the rows in `design.md`, matrix regenerated, `ci-muninn-parity` green.
- [x] 5.2 `docs/muninn/sdk.md`, link from `docs/muninn/README.md`.
- [x] 5.3 VERIFY: `cargo test -p muninn-sdk`, `cargo test -p muninn`, `cargo clippy` with `-D warnings`, invariants.
