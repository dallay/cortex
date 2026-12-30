# Verification Report: muninn-short-term-0-9 (E2)

**Verdict: PASS WITH WARNINGS**: all 17 spec scenarios, plus the alias requirement, are backed by passing tests, and 17/17 tasks are complete.

## Checks executed

| Check | Result |
|---|---|
| `MUNINN_REQUIRE_NEO4J=1 cargo test` on the 10 Muninn crates | 940 passed, 0 failed, 32 ignored |
| `cargo clippy` on the same crates (`--all-targets -D warnings`) | clean |
| `cargo fmt --all --check` | clean |
| `bazel test` application, bridge, sdk, `apps/muninn`, neo4j unit and `short_term_0_9` (`--lockfile_mode=error`) | 17/17 pass |
| `dev/bazel/sync_lockfiles.sh --check`, `generate_build_files.py --check`, `check_inventory.py` | clean; 340/346 mapped |
| `just ci-muninn-parity` (pinned checkouts) | exit 0; 8.6% (177/2057) |
| `just ci-muninn-evidence`, `check-repo-invariants.py`, `check-workspace-deps.py`, markdownlint | clean |

## Spec compliance

| Requirement | Scenario | Test | Result |
|---|---|---|---|
| Newest-N window | Window over a long conversation | live `short_term_0_9_window_index_and_timestamp`; `conversation_window_keeps_the_newest_messages_oldest_first` | ✅ |
| Newest-N window | Recent context uses the newest messages | live `short_term_0_9_window_index_and_timestamp` (context assertions) | ✅ |
| Append index | Index in append order | live window/index test | ✅ |
| Append index | Index after a historical timestamp | live window/index test | ✅ |
| Append index | Index continues a pre-change conversation | live window/index test (`REMOVE m.index`) | ✅ |
| Caller timestamp | Historical timestamp is preserved | `caller_timestamp_reaches_the_stored_record`; live; bridge timestamp test | ✅ |
| Non-fatal embedding | Single message survives an outage | `embedder_outage_keeps_single_message_without_vector`; bridge message-embedding test | ✅ |
| Non-fatal embedding | Batch survives an outage | `embedder_outage_keeps_batch_in_order_and_reports_progress` | ✅ |
| Batch extraction | Concurrent extraction keeps write order | live `short_term_0_9_extraction_backfill_isolation_and_users` | ✅ |
| Batch extraction | Extraction is off by default | live extraction test (`calls == 0`) | ✅ |
| Session extraction | Extract a session loaded without extraction | live extraction test (stats, `skip_existing`) | ✅ |
| Session extraction | Another owner's session is invisible | live extraction test (`owner-b` → 0) | ✅ |
| Backfill | Backfill after a deferred load | `backfill_embeds_unembedded_messages_with_identity_and_scope`; live (search finds 2) | ✅ |
| Backfill | Backfill does not cross owners | live extraction test (`owner-b` → 0) | ✅ |
| Users | Upsert is idempotent | `single_tenant_upsert_is_idempotent_and_lists_everyone`; live; SDK `bolt_client` | ✅ |
| Users | Multi-tenant enumeration is refused | `multi_tenant_callers_only_reach_their_own_user` | ✅ |
| Thin surface | Reflections are not supported on Bolt | `add_alias_defaults_to_a_user_message_and_reflections_are_unsupported` | ✅ |
| Thin surface | `add` / `search` aliases | same test | ✅ |

## Findings

### Warnings

- Several tasks (session queries, user store, `extract_entities_from_session` stats) have no recorded RED run. Their
  tests were written with the code. The three critical behaviors (window, non-fatal embedding, ordered writes) were
  each mutation-checked.
- Under Bazel the live `short_term_0_9` target skips, because the sandbox does not reach Docker. Live evidence comes
  from cargo with `MUNINN_REQUIRE_NEO4J=1`.

### Suggestions

- `ShortTermMemory::new` still lacks upstream's extractor, ontology and resolver parameters (they are wired through
  `MemoryClient`). Its `__init__` row stays open.
