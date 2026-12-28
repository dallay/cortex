# Verification Report

**Change**: muninn-parity-0-9-foundation (E0 of the Muninn ↔ agent-memory 0.9.0 parity plan)
**Date**: 2026-12-28 · **Base**: `main` at `92aaec87` (after #931, #933, #934, #936, #938, #944, #946)

## Completeness

| Metric | Value |
|---|---|
| Tasks total | 31 |
| Tasks complete | 31 |
| Tasks incomplete | 0 |

## Build, tests and artifact checks

Pinned reference checkouts were cloned offline from local copies into a scratch directory
(`agent-memory-0.9.0` at `4ea5fb21`, `agent-memory-tck-b6c72c36` at `b6c72c36`) and exposed with `MUNINN_REFERENCE_ROOT`.

| Check | Command | Result |
|---|---|---|
| Parity modules | `python3 -m unittest dev/muninn/tests/test_parity_status.py dev/muninn/tests/test_ts_inventory.py dev/muninn/tests/test_reference.py dev/muninn/tests/test_seed_parity_status.py` | ✅ 96 passed |
| Gate via just | `just ci-muninn-parity` | ✅ exit 0; 2057 rows verified, measured parity 7.0% |
| Gate via make | `make ci-muninn-parity` | ✅ exit 0; identical totals |
| Gate without checkouts | `just ci-muninn-parity` with an empty reference root | ✅ fails naming `agent-memory-0.9.0`, the expected commit and `dev/muninn/README.md` |
| Evidence gate | `just ci-muninn-evidence` | ✅ exit 0 |
| CI pipeline tests | `python3 -m unittest discover -s dev -p "test_*.py"` | ✅ 36 passed |
| Repo invariants | `python3 .github/scripts/check-repo-invariants.py` | ✅ exit 0 |
| Full Muninn tooling suite | `python3 -m unittest discover -s dev/muninn/tests` | ⚠️ 962 run, 8 failures, 17 errors, 10 skipped |

The full-suite failures are the same 11 pre-existing modules recorded in `apply-progress.md` since slice 1, with the same counts:
`test_api_test_traceability`, `test_ddl_inventory_audit`, `test_export_minilm_c0`, `test_export_minilm_c1`, `test_gm_h4_runner`,
`test_gm01_compose`, `test_gm01_runner_review`, `test_minilm_cpu_oracle`, `test_minilm_cpu_requirements`,
`test_oracle_spacy_image`, `test_retrieval_h5_runner`. None of them imports the E0 modules.

Coverage: not configured. Build: no compiled artifact in this change (Python tooling and data); Rust workspace was built and
tested by the pre-push hooks of every layer.

## Spec compliance matrix

### muninn-parity-inventory

| Requirement | Scenario | Evidence | Result |
|---|---|---|---|
| Pinned reference sources | Matching pins | Gate run against `4ea5fb21` / `b6c72c36`: "Inventario verificado: 2057 filas" | ✅ |
| Pinned reference sources | Wrong commit | `test_reference > test_verification_rejects_wrong_commit_and_modified_sources` | ✅ |
| Pinned reference sources | Dirty checkout | `test_reference > test_dirty_checkout_is_rejected` | ✅ |
| Inventoried surfaces | TypeScript exports appear as rows | `test_reference > test_typescript_rows_come_from_the_declared_packages`; `test_ts_inventory` (18); gate report: `typescript` 276 and `vercel-ai-provider` 92 rows | ✅ |
| Inventoried surfaces | Missing declared source | `test_reference > test_inventory_requires_every_declared_source_and_is_deterministic`; `test_ts_inventory > test_missing_entry_point_is_named`, `test_missing_package_manifest_is_named` | ✅ |
| Status overlay join | Unlisted row | `test_parity_status > test_unlisted_row_is_not_implemented_with_empty_links` | ✅ |
| Status overlay join | Exact entry overrides rule | `test_parity_status > test_exact_entry_overrides_matching_rule` | ✅ |
| Status overlay join | Overlapping rules | `test_parity_status > test_overlapping_rules_fail_naming_row_and_rules` | ✅ |
| Overlay integrity | Stale id after repin | `test_parity_status > test_entry_for_unknown_row_is_orphaned` | ✅ |
| Overlay integrity | Rule count drift | `test_parity_status > test_rule_count_drift_reports_expected_and_actual` | ✅ |
| Overlay integrity | Implemented without test | `test_parity_status > test_implemented_entry_without_test_is_rejected` | ✅ |
| Reproducible output | Check mode detects hand edits | `test_reference > test_check_mode_rejects_a_hand_edited_matrix` | ✅ |
| Reproducible output | Idempotent regeneration | `test_reference > test_generation_is_idempotent` | ✅ |
| Evidence-backed seeding | TCK clause with receipt | `test_seed_parity_status > test_spec_row_with_passing_tck_node_is_implemented` | ✅ |
| Evidence-backed seeding | API declaration without test | `test_seed_parity_status > test_api_row_covered_through_the_adapter_is_only_partial`, `test_row_is_never_implemented_without_a_resolvable_test` | ✅ |

### muninn-parity-gate

| Requirement | Scenario | Evidence | Result |
|---|---|---|---|
| Task exposure | Same result from both interfaces | `just` and `make ci-muninn-parity`: both exit 0 with identical totals | ✅ |
| Task exposure | Missing reference checkouts | Gate run without checkouts (above); `test_reference > test_missing_checkout_names_it_and_how_to_fetch_it` | ✅ |
| Integrity failures | Missing test function | `test_parity_status > test_missing_cargo_function_is_reported`, `test_unresolved_test_fails_overlay` | ✅ |
| Integrity failures | Missing location | `test_parity_status > test_missing_location_fails_overlay` | ✅ |
| Integrity failures | TCK node failed in receipt | `test_parity_status > test_tck_node_failed_in_receipt_is_rejected_even_if_diagnostic_passed` | ✅ |
| Integrity failures | Unknown test-id form | `test_parity_status > test_unknown_test_id_form_is_rejected` | ✅ |
| Progress report | Report printed on success | Gate output (per status, mode and module); `test_reference > test_report_json_is_written` | ✅ |
| Enforcement mode | Report mode tolerates open rows | `test_reference > test_report_mode_tolerates_open_rows`; gate exit 0 with 1892 open rows | ✅ |
| Enforcement mode | Enforce mode rejects open rows | `test_reference > test_enforce_mode_lists_open_rows` | ✅ |
| Enforcement mode | Integrity error in report mode | `test_reference > test_integrity_error_fails_in_report_mode` | ✅ |
| No regression of existing evidence checks | Evidence step unaffected | `just ci-muninn-evidence` exit 0 | ✅ |

**Compliance summary**: 26/26 scenarios compliant.

## Proposal success criteria

| Criterion | Status |
|---|---|
| `reference.py --check` passes against `4ea5fb21` and `b6c72c36`; Python, TS and TCK rows | ✅ |
| `ci-muninn-parity` from `just` and `make`; fails on unknown id, rule count, missing path, unresolvable test (tests) | ✅ |
| Real measured percentage; every `implementado` row has a resolvable test | ✅ 7.0%; the gate resolves all 145 |
| `check-repo-invariants.py` and `ci-muninn-evidence` green | ✅ |
| Open Muninn changes each end archived, handed off, or open with a recorded blocker | ✅ archived: consolidation-hardening, existing-graph-adoption, spatial-retrieval; handed off: mcp-production-parity (E10), extraction-resolution-enrichment (E3); open with blocker: buffered-memory-writer (missing live test), eval-memory-api (bridge route), h5-acceptance-protocol (B.1/B.2 approval), integrity-ci-and-evidence-foundation (full live run) |

## Coherence (design)

| Decision | Followed? | Notes |
|---|---|---|
| Overlay `parity-status.json` keyed by row id | ✅ | |
| Rules with glob, `reference_mode`, reason, `expected_count` | ✅ | The seed counts rules with the validator's own predicate (#938 review fix) |
| Exact entry beats rule; overlapping rules fail | ✅ | |
| Static test-id resolution | ✅ | |
| TS extraction without `tsc` | ✅ | Also reads `tsup.config.ts` as text to map renamed subpaths |
| Oracle pin `4ea5fb21`, TCK pin `b6c72c36` | ⚠️ Deviated | Pin split: only the matrix moved to 0.9.0 (`dev/muninn/parity-references.json`); evidence stays at 0.8.0. Approved by the user |
| Gate mode hardcoded `report` | ✅ | |
| Gate in the `local`/`ci` pipeline groups | ⚠️ Deviated | Lives in a separate `parity` group because CI does not fetch the pinned checkouts |

## TDD compliance

| Metric | Status |
|---|---|
| Applicability | Slices 1, 2, 3 and 5 change tooling behavior; slices 4 (data regeneration) and 6 (SDD triage) are not applicable |
| RED → GREEN evidence | ✅ Recorded per task in `apply-progress.md` (RED/GREEN tables for slices 1, 2, 3, 4 code part, and 5) |
| Refactor evidence | ✅ 2.3 refactor rerun 18/18 |

## Issues found

**CRITICAL**: None.

**WARNING**:

- `ci-muninn-parity` is not run by CI: it lives in the `parity` group and needs the pinned checkouts. Wiring it in (and flipping
  to `enforce`) is E16 work.
- Oracle image, `requirements-oracle.txt` and `coverage.yaml` remain at 0.8.0; re-certification against 0.9.0 is deferred to E16.
- The full `dev/muninn` suite still has 11 failing modules unrelated to this change; they hide new regressions in those modules.
- Latent live Neo4j failures found during triage are open: #942 and #943.
- No curated `no_aplica` rules yet; every non-implemented row counts as open until an epic classifies it.
- `design.md` has two unchecked open questions; the first was answered (TCK tiers are static decorators) and the second is
  deferred with the oracle image to E16. `design.md` line 115 also has a pre-existing markdownlint MD056 table error.

**SUGGESTION**: Run the gate in a scheduled CI job that fetches the two pins, before E16 makes it blocking.

## Verdict

**PASS WITH WARNINGS** — every task and spec scenario is backed by passing evidence; remaining gaps are deferred to E16 or tracked
as issues.
