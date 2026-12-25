# Proposal: Muninn parity foundation for agent-memory 0.9.0 (E0)

## Intent

Full parity between Muninn and `neo4j-labs/agent-memory` 0.9.0 is the target of epics E1–E16.
None of them can show progress today:

- `docs/muninn/specs/parity-matrix.csv` is pinned to the 0.8.0 oracle (`9d45af55`). It reads `SPEC.md` from the historical TCK
  commit (`e60b410f`), not the normative one (`b6c72c36`). `dev/muninn/reference.py` hardcodes every row
  to `no_implementado`, so the matrix cannot reflect implemented work.
- Parity facts are split across five registries with no join, and no CI step checks the matrix.
- Eight Muninn SDD changes sit unarchived in `verify`, `tasks`, or `propose`.

E0 makes one generated, CI-checked parity measure the acceptance criterion: the matrix reaches 100%. It also clears the
change backlog so later epics start from a clean baseline.

## Scope

### In Scope

1. **Repin the oracle** to tag `python-v0.9.0` (`4ea5fb21`). Update `dev/muninn/references.json`,
   `dev/muninn/source-integrity.json`, the oracle requirements and Dockerfiles, and `docs/muninn/reference-lock.md`.
   Keep the TCK at `b6c72c36` and switch the matrix's SPEC source from `e60b410f` to `b6c72c36`.
2. **Widen the inventory sources** to `cli`, `integrations`, `judge.py`, `integration.py`, `testing`, and the
   TypeScript SDK (`typescript/src` exports and `typescript/packages/*`). The TS rows come from a static export
   extractor in `reference.py`; it never executes upstream code.
3. **Single status overlay** `docs/muninn/specs/parity-status.json`, keyed by matrix row id. Each entry or rule holds `status`
   (`implementado` | `parcial` | `no_aplica` | `no_implementado`), `muninn_location`, `test_id`, and `reason`.
   Bulk rules for `no_aplica` (Python dunders, pydantic validators, Python-only helpers) must declare a reason
   and their expected match count. `reference.py` joins the overlay into the generated CSV. Rows not covered stay
   `no_implementado`.
4. **Seed the overlay from existing evidence**: `api-test-traceability.json`, `bolt-parity-operation-map.csv`,
   `inventory-test-traceability.json` (TCK node ids), and the 2026-12-19 TCK receipt (178/178 Bolt). Only
   rows with a resolvable test are marked `implementado`.
5. **`ci-muninn-parity` gate** in `dev/ci/pipeline.py`, exposed through both `justfile` and `Makefile`. It:
   - regenerates the matrix and compares it with the committed copy;
   - rejects unknown overlay ids and rules whose match counts differ from the expected ones;
   - checks that every `muninn_location` path exists and that every `test_id` resolves to a real cargo, pytest, or vitest test;
   - reports totals by status and module.
   The gate runs in **report mode**: integrity errors fail, open rows do not. E16 makes open rows blocking too.
6. **Reconcile the dependent docs**:
   - `tests/parity/coverage.yaml`: bring it up to date with the 2026-12-19 receipt and point it at the overlay.
   - `docs/muninn/README.md`: update the "Compatibility status" section with the measured percentage.
7. **Triage the open Muninn changes**:
   - Verify and archive `buffered-memory-writer`, `consolidation-hardening`, and `existing-graph-adoption`.
   - Run the live Neo4j tasks: `eval-memory-api` 5B.4 and `spatial-retrieval` 5C.4. Archive each one only if its run passes.
   - Hand off `mcp-production-parity` to E10 and `extraction-resolution-enrichment` to E3.
   - Leave `h5-acceptance-protocol` and `integrity-ci-and-evidence-foundation` 1A.3 open, with their blockers recorded.

### Out of Scope

- Any Muninn product behavior (E1–E15).
- New TCK cases for 0.9.0 features. The upstream TCK has no 0.9.0 coverage.
- Running the oracle differential for 0.9.0 features (E16). E0 only makes the 0.9.0 oracle image build.
- Making open rows blocking in CI (E16).
- Removing the existing registries. They become overlay inputs and validators; deleting them is a separate cleanup.

## Approach

Exploration approach 2 is the starting point. `reference.py` stays the only producer of upstream rows, and those rows stay byte-reproducible from
pinned Git objects. All Muninn facts live in the overlay, so each later epic closes rows by editing the
overlay and adding tests. The CSV is regenerated, never hand-edited.

A small Python resolver checks test ids:
- `cargo:<crate>::<path>::<test>`: matched against `#[test]` and `#[tokio::test]` functions in the files.
- `pytest:<nodeid>`: checked with AST lookup.
- `vitest:<file>#<name>`: string match in the named file.

The resolver checks existence only. Execution evidence stays with the TCK and GM receipts that already exist.

The work follows TDD in `dev/muninn/tests/`, with tests for the overlay join, the rule-count checks, the id resolver, and the TS extractor.
Regenerated data goes in its own commit.

## Affected Areas

| Area | Impact | Description |
|------|--------|-------------|
| `dev/muninn/references.json`, `dev/muninn/source-integrity.json`, `dev/muninn/reference.lock.yaml` | Modified | Oracle `4ea5fb21`; SPEC from `b6c72c36`; wider sources |
| `dev/muninn/reference.py` | Modified | Overlay join, TS export extractor, status no longer hardcoded |
| `dev/muninn/parity_status.py` (new) | New | Overlay loading, rule matching, test-id and path resolution, report |
| `docs/muninn/specs/parity-status.json` | New | Muninn-side status per row |
| `docs/muninn/specs/parity-matrix.csv`, `inventory-test-traceability.json` | Regenerated | 0.9.0 rows with joined status |
| `dev/muninn/requirements-oracle*.txt`, `dev/muninn/Dockerfile.oracle*` | Modified | 0.9.0 oracle dependencies, hash-locked |
| `dev/ci/pipeline.py`, `justfile`, `Makefile` | Modified | `ci-muninn-parity` step (task-parity and ci-delegation-parity invariants) |
| `dev/muninn/tests/test_parity_status.py`, `test_reference_inventory*.py` | New/Modified | Generator and gate tests |
| `tests/parity/coverage.yaml`, `docs/muninn/reference-lock.md`, `docs/muninn/README.md` | Modified | Reconciled pins and status |
| `.agents/sdd/changes/muninn-*` | Archived/Updated | Backlog triage |

## Risks

| Risk | Likelihood | Mitigation |
|------|------------|------------|
| Row ids embed upstream paths and churn on every repin | High | Overlay validation fails on unknown ids; the regeneration diff lists orphaned entries |
| Bulk `no_aplica` rules hide real gaps | Medium | Each rule declares a reason and an expected count; the report shows `no_aplica` totals by module |
| The 0.9.0 oracle extras (GDS, tiktoken, typesafe) do not install with `--require-hashes` | Medium | Base image stays minimal; extras go in separate optional images; build failures are recorded, not hidden |
| Seeding marks rows `implementado` on weak evidence | Medium | Only rows with a resolvable test id are seeded; a TCK node id alone does not count without the Muninn receipt |
| Live Neo4j runs for 5B.4 and 5C.4 are unavailable | Medium | The changes stay open with the blocker recorded; they are not archived on assumed results |
| A regenerated CSV of more than 1400 lines exceeds the review budget | High | Generated data goes in a separate commit, reviewed through the generator tests; logic PRs stay within 400 lines |

## Rollback Plan

Revert the E0 commits. `references.json` returns to `9d45af55`, and the previous `parity-matrix.csv` and
`source-integrity.json` come back from Git. Remove the `ci-muninn-parity` step from `pipeline.py`, `justfile`, and `Makefile`
in the same revert so the task-parity invariants hold. Archived changes can be moved back from
`.agents/sdd/changes/archive/` with `git revert` of the archive commit. No product code or persistent data is touched.

## Dependencies

- Network access to `github.com/neo4j-labs/agent-memory` (tag `python-v0.9.0`) and `agent-memory-tck`
  (`b6c72c36`) under `$MUNINN_REFERENCE_ROOT`, as described in `dev/muninn/README.md`.
- Docker and Neo4j 5.26 for the live tasks of the triage (5B.4, 5C.4).

## Success Criteria

- [ ] `reference.py --check` passes against `4ea5fb21` and `b6c72c36`, and the matrix covers Python, TS, and TCK rows.
- [ ] `ci-muninn-parity` runs from both `just` and `make`. It fails on an unknown overlay id, a wrong rule count, a missing path, or an unresolvable `test_id` (shown by tests).
- [ ] The matrix reports a real measured percentage. Every `implementado` row has a resolvable test.
- [ ] `check-repo-invariants.py` passes, and `ci-muninn-evidence` stays green.
- [ ] Each of the eight open Muninn changes ends in one of three states: archived, handed off to its epic, or open with a recorded blocker.
