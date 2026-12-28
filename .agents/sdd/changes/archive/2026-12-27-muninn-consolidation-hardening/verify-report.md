# Verify Report: muninn-consolidation-hardening

**Date**: 2026-12-27 · **Verdict**: PASS WITH WARNINGS · **Context**: E0 slice 6 triage (`muninn-parity-0-9-foundation`)

All tasks in `tasks.md` are complete. `consolidation` (DockerFixture, `GM09-C11` audit persistence) and `preference_superseded::superseded_preferences_are_hidden_from_every_live_read_path` ran live.

Ignored live targets ran on a fresh disposable `neo4j:5.26-community` container per test (loopback-only port, random password in a mode-600 env file, removed after the run), with `MUNINN_REQUIRE_NEO4J=1`, `--include-ignored --exact <test> --test-threads=1`.

| Check | Result | Evidence |
|---|---|---|
| Unit suite | PASS | `cargo test --locked -p muninn-core -p muninn-application -p muninn-neo4j --lib`: exit 0 (92 + 94 + 104 passed, 0 failed, 5 ignored). |
| `consolidation::consolidation_persists_mutations_and_audit_nodes` (live) | PASS | 3 passed, exit 0 |
| `consolidation_queries` (3 query-shape tests) | PASS | 3 passed |
| `preference_superseded::superseded_preferences_are_hidden_from_every_live_read_path` (live) | PASS | 1 passed, exit 0 |

## Warnings

- `preference_superseded::a_changed_preference_value_is_stored_and_supersedes_the_old_record` fails deterministically (3/3 runs) with `Storage("unknown message b\"\\xb0~\"")` on the second atomic `add_preference`. It belongs to the atomic preference path (commit 2772233a), not to F-05..F-09, and no recipe or CI job runs it. Tracked in #943.

No operator acceptance is asserted; there is no `qa-report.md` for this change.
