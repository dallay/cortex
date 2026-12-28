# Tasks: Muninn parity foundation for agent-memory 0.9.0 (E0)

## Review Workload Forecast

| Field | Value |
|-------|-------|
| Review budget | 400 changed lines |
| Estimated workload | High: about 1500 lines of logic and tests, plus a regenerated CSV of more than 1400 lines |
| Chained PRs recommended | Yes. The user approved stacked PRs in the plan |
| Chain strategy | `github-stacked-prs`. Trunk is `main`; each layer's `parent_branch` is the layer below |
| Work-unit balance | Six layers, one per slice. The S4 data commit is generated output and is reviewed through its generator tests |

Layer 1 size exception: approved by the user on 2026-12-24 to ship as a single PR (693 lines: 355 of code, 338 of tests).
Layer 2 size exception: approved by the user on 2026-12-25 to ship as a single PR (682 lines: 439 of code, 243 of tests).

Layer branches: `feat/muninn-parity-e0-{1-overlay,2-ts,3-gate,4-repin,5-seed,6-triage}`. Only layer 1 targets `main`.

## Slice 1: Overlay join and validation (`dev/muninn/parity_status.py`)

- [x] 1.1 RED: in `dev/muninn/tests/test_parity_status.py`, cover the overlay-join scenarios: unlisted row, exact entry over rule, overlapping rules.
- [x] 1.2 GREEN: implement `load_overlay` and `apply(rows, overlay)` with fnmatch rules and the derived `parity_level`.
- [x] 1.3 RED: cover the integrity scenarios: stale id, rule count drift, implemented without test, missing reason, commits that differ from `references.json`, non-canonical JSON.
- [x] 1.4 GREEN: add the validation and the aggregated error report.
- [x] 1.5 RED: cover the test-id resolvers (`cargo:`, `pytest:`, `vitest:`, `tck:`), including path traversal, an unknown form and a TCK node that failed.
- [x] 1.6 GREEN: implement the resolvers and path checks. TCK tiers come from module and markers; if markers are dynamic, resolve the design's open question.
- [x] 1.7 REFACTOR, then VERIFY: run `python3 -m unittest dev/muninn/tests/test_parity_status.py`.

## Slice 2: TypeScript inventory (`dev/muninn/ts_inventory.py`)

- [x] 2.1 RED: in `test_ts_inventory.py`, cover named, type-only, `export *` and re-exports, public vs. private methods, `exports` subpaths, and a missing entry point.
- [x] 2.2 GREEN: implement the static extraction from Git objects. Row ids use the form `ts:<path>:<Symbol[.method]>`.
- [x] 2.3 REFACTOR, then VERIFY: run the unit tests and a dry run against `4ea5fb21` (row count recorded).

## Slice 3: Generator wiring and `ci-muninn-parity` gate

- [x] 3.1 RED: extend `dev/muninn/tests/test_reference.py` with check-mode hand-edit detection, idempotence, a missing source and a dirty checkout.
- [x] 3.2 GREEN: wire `reference.py` to `ts_inventory` and `parity_status.apply`. Add `--overlay`, `--report-json` and `--mode report|enforce`, and remove the hardcoded status.
- [x] 3.3 RED: cover the gate modes: report tolerates open rows, enforce lists them, an integrity error fails in both modes, and the report percentages are correct.
- [x] 3.4 GREEN: implement the report output and exit codes.
- [x] 3.5 Add `Step("ci-muninn-parity")` with hardcoded `--mode report` in `dev/ci/pipeline.py`, plus `justfile` and `Makefile` targets. Update `docs/development.md`.
- [x] 3.6 VERIFY: run `just ci-muninn-parity`, `make ci-muninn-parity`, `check-repo-invariants.py` and `just ci-muninn-evidence`. All must pass, still on the old pins with an empty overlay.

## Slice 4: Repin to 0.9.0 and regenerate

- [x] 4.1 Pin the parity target in a new `dev/muninn/parity-references.json` (oracle `4ea5fb21`, TCK SPEC `b6c72c36`, new Python and TS sources, own `checkout` dirs). `references.json` stays the frozen 0.8.0 evidence pin (user decision, 2026-12-25).
- [x] 4.2 Deferred to E16: the oracle image is 0.8.0 evidence infrastructure and stays unchanged until re-certification.
- [x] 4.3 Regenerate `parity-matrix.csv` at 0.9.0 in a separate data commit; freeze the 0.8.0 matrix as `parity-matrix-0.8.0.csv` for the three evidence validators. `source-integrity.json` and the traceability JSONs keep their 0.8.0 bytes.
- [x] 4.4 Document the split pins in `docs/muninn/reference-lock.md`, `dev/muninn/README.md` and `docs/development.md`. `tests/parity/coverage.yaml` keeps the 0.8.0 evidence pin.
- [x] 4.5 VERIFY: `reference.py --check`, the gate via just and make, and `ci-muninn-evidence`. Oracle image build not needed (unchanged).

## Slice 5: Seeded overlay

- [x] 5.1 RED: in `test_seed_parity_status.py`, show that seeding never marks a row `implementado` without a resolvable test.
- [x] 5.2 GREEN: implement `dev/muninn/seed_parity_status.py` (TCK receipt plus API traceability).
- [x] 5.3 Write the curated `no_aplica` rules with reasons and pinned counts, then review the generated overlay by hand. Deviation: no rules seeded; the only candidates (Python context managers) have a planned surface or their own semantics.
- [x] 5.4 Regenerate the matrix. Put the measured percentage in the "Compatibility status" section of `docs/muninn/README.md`.
- [x] 5.5 VERIFY: the gate passes and the report JSON is attached to `.agents/sdd/changes/muninn-parity-0-9-foundation/evidence/`.

## Slice 6: Triage of the open Muninn changes

- [x] 6.1 Run `sdd-verify` on `buffered-memory-writer`, `consolidation-hardening` and `existing-graph-adoption`, then archive the ones that pass. *(Consolidation and existing-graph archived; buffered kept open: its proposal requires live Neo4j tests that do not exist.)*
- [x] 6.2 Run live Neo4j for `eval-memory-api` 5B.4 and `spatial-retrieval` 5C.4 with `MUNINN_REQUIRE_NEO4J=1`. Archive only if they pass; otherwise record the blocker. *(Spatial archived; eval 5B.4 is unimplemented bridge wiring, recorded as blocked.)*
- [x] 6.3 Hand off `mcp-production-parity` to E10 and `extraction-resolution-enrichment` to E3 in their `state.yaml`.
- [x] 6.4 Record the blockers of `h5-acceptance-protocol` and of `integrity-ci-and-evidence-foundation` 1A.3. Leave both open. *(Deviation: OSV 1A.3 resolved from CI evidence and closed; the change stays open for its live bolt-parity run.)*
- [x] 6.5 VERIFY: every one of the eight changes is in one of the three final states (archived, handed off, or open with a recorded blocker).
