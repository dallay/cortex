# Verify Report: muninn-existing-graph-adoption

**Date**: 2026-12-27 · **Verdict**: PASS WITH WARNINGS · **Context**: E0 slice 6 triage (`muninn-parity-0-9-foundation`)

All tasks in `tasks.md` are complete. `schema_migrations::graph_adoption_plan_matches_apply_with_overlapping_labels` (`GM-10`) ran live.

Ignored live targets ran on a fresh disposable `neo4j:5.26-community` container per test (loopback-only port, random password in a mode-600 env file, removed after the run), with `MUNINN_REQUIRE_NEO4J=1`, `--include-ignored --exact <test> --test-threads=1`.

| Check | Result | Evidence |
|---|---|---|
| Unit suite | PASS | `cargo test --locked -p muninn-core -p muninn-application -p muninn-neo4j --lib`: exit 0 (92 + 94 + 104 passed, 0 failed, 5 ignored). |
| `graph_adoption_plan_matches_apply_with_overlapping_labels` (live GM-10) | PASS | 1 passed, exit 0 |

## Warnings

- `schema_migrations::schema_migration_contract` fails deterministically (3/3 runs, `DDL is unfinished`, version 2 instead of 0 while DDL is blocked). It covers migration locking, not adoption, and no recipe or CI job runs it. Tracked in #942.

No operator acceptance is asserted; there is no `qa-report.md` for this change.
