# Verification Report: muninn-sdk (E1)

## Completeness

| Metric | Value |
|---|---|
| Tasks total | 16 |
| Tasks complete | 16 |
| Tasks incomplete | 0 |

## Build, tests and artifact checks

| Check | Command | Result |
|---|---|---|
| SDK tests | `cargo test -p muninn-sdk` | ✅ 28 unit, 4 integration (live `neo4j:5.26-community` via Docker), 2 doctests |
| Binary after refactor | `cargo test -p muninn` | ✅ all targets pass |
| Touched adapters | `cargo test -p muninn-core -p muninn-neo4j --lib` | ✅ 94 + 104 passed (5 ignored, pre-existing) |
| Lints | `cargo clippy -p muninn-sdk -p muninn -p muninn-neo4j -p muninn-core --all-targets -- -D warnings` | ✅ clean |
| Parity gate | `just ci-muninn-parity` (pinned checkouts at `4ea5fb21` / `b6c72c36`) | ✅ exit 0; 7.7% (159/2057) |
| Repo invariants | `check-repo-invariants.py`, `check-workspace-deps.py` | ✅ exit 0 |
| Markdown | `markdownlint-cli2` on the SDD artifacts and `docs/muninn/sdk.md`, `README.md` | ✅ 0 issues |
| Hooks | pre-commit on both commits | ✅ passed |

## Spec compliance matrix

| Requirement | Scenario | Evidence | Result |
|---|---|---|---|
| Settings defaults | Default settings | `settings_tests::defaults_match_upstream_where_muninn_has_the_field` | ✅ |
| Environment settings | Honored variables | `honored_variables_override_only_their_fields`, `every_honored_variable_is_read_case_insensitively` | ✅ |
| Environment settings | Unrelated variables are ignored | `unrelated_variables_are_ignored` | ✅ |
| Environment settings | Unknown NAM variable | `unknown_nam_variable_is_rejected_by_name` | ✅ |
| Environment settings | Invalid value | `invalid_values_are_rejected_by_name` | ✅ |
| Not-implemented settings | Extraction section | `deferred_sections_name_their_epic` (12 keys, 6 epics), `neo4j_driver_tuning_is_not_implemented` | ✅ |
| Not-implemented settings | NAMS backend | `nams_backend_is_not_implemented` | ✅ |
| Settings from a dictionary | Nested dictionary | `from_dict_reads_nested_sections` | ✅ |
| Settings from a dictionary | Unknown top-level key | `from_dict_applies_the_same_rules` | ✅ |
| Secrets are redacted | Debug output | `debug_output_redacts_secrets`, `errors_never_echo_values`, `secret::debug_output_never_contains_the_value`, doctest | ✅ |
| Typed errors | Not supported stays distinct | `error::not_supported_stays_distinct`, `every_memory_error_maps_to_one_variant`, `operational_kinds_exclude_caller_mistakes` | ✅ |
| Client lifecycle on Bolt | Round trip | `bolt_client::client_round_trip_over_bolt` (live) | ✅ |
| Client lifecycle on Bolt | Unreachable database | `bolt_client::unreachable_database_is_a_connection_error` | ✅ |
| Client lifecycle on Bolt | Embedder dimensions differ from the stored indexes (added after QA finding F-1) | `muninn-neo4j` `schema::only_a_dimension_difference_is_a_dimension_mismatch`; QA-8 rerun | ✅ |
| Memory statistics | Empty database | `client_round_trip_over_bolt` asserts zero counts right after connect and schema setup | ✅ |
| Single embedder factory | Remote embeddings without identity | `embedding::openai_requires_an_identity`; the binary's `remote_provider_requires_explicit_revision_identity` still passes through the SDK factory | ✅ |

16/16 scenarios are backed by passing tests (one added after QA).

## Design coherence

| Decision | Followed? | Notes |
|---|---|---|
| Facade over the application layer; no backend trait | ✅ | `#[non_exhaustive] Backend` with `Bolt` only |
| Shared classifier for env and dict | ✅ | `Reader::apply`/`check_section`, used by both readers |
| One table of deferred sections and fields | ✅ | `DEFERRED_SECTIONS`, `DEFERRED_FIELDS`, `DEFERRED_TOP_LEVEL` |
| No new third-party dependency | ✅ | Only workspace-inherited crates; `tempfile` as a dev-dependency for the shared fixture |
| Single embedder factory used by the binary | ✅ | `apps/muninn` maps its CLI flags onto `EmbeddingSettings` |
| Overlay rows per design table | ⚠️ Adjusted | Exception rows recorded as `parcial`, not `implementado`; the design was updated to match |

## TDD compliance

RED→GREEN evidence is recorded in `apply-progress.md`. Settings and the live client have real failing runs. `secret.rs`
and `error.rs` were written together with their tests. `embedding.rs` is moved behavior, guarded by the binary's
existing tests.

## Issues found

**CRITICAL**: None.

**WARNING**:

- `secret.rs` and `error.rs` have no recorded RED run; they were written together with their tests.
- The live test is not in the `muninn-bolt-parity` runner, which only drives `muninn-neo4j` targets. It runs with
  `cargo test -p muninn-sdk` and skips without Docker.

- The live `schema_vectors` target fails `concurrent_schema_setup_requires_equivalent_schema` with
  `EquivalentSchemaRuleAlreadyExists` on a POINT index. It fails the same way with the `main` version of `schema.rs` (2/2
  runs), so it predates this change. `vector_schema_is_idempotent_and_rejects_wrong_dimensions` passes with the change.

**SUGGESTION**: When E12 adds the REST backend, revisit `is_nams()` and `close(self)`, which are trivial today.

## Verdict

**PASS WITH WARNINGS**: every task and spec scenario is backed by passing evidence.
