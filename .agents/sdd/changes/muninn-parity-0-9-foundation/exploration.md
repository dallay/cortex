## Exploration: muninn-parity-0-9-foundation

Epic E0 of the Muninn ↔ neo4j-agent-memory 0.9.0 parity plan. Goal: a single, generated,
CI-checked parity measure pinned to 0.9.0, so later epics (E1–E16) can close rows against it.

### Current State

**Parity bookkeeping is fragmented across five registries:**

| Registry | Content | State |
|---|---|---|
| `docs/muninn/specs/parity-matrix.csv` (by `dev/muninn/reference.py`) | 1335 rows: oracle `9d45af55` (0.8.0) API/type/MCP/DDL rows + TCK `SPEC.md` at **historical** `e60b410f` | All rows hardcoded to `no_implementado` / `por_verificar` in `source_rows()`; no input for real status |
| `docs/muninn/specs/inventory-test-traceability.json` | Maps SPEC ids → upstream TCK test node ids | `execution: not_run`, `parity_claim: false`; hashes the matrix |
| `tests/parity/coverage.yaml` | Living TCK tier registry (Bronze PASS; Silver/Gold `IMPLEMENTED_UNVERIFIED`) | Last updated 2026-11-20, stale vs. Dec 19 receipt |
| `docs/muninn/specs/bolt-parity-operation-map.csv` + `bolt-parity-capabilities.md` + `bolt-parity-final-closure.md` | 161 Bolt operations, 92 `BOLT-XX-YY` capabilities, 4 non-averaged ≥95% gates | Validated by `dev/muninn/parity_evidence_validator.py` in `ci-muninn-evidence` |
| `docs/muninn/specs/api-test-traceability.json` | 49 curated API rows | `parity_claim: false` |

Latest real evidence (closure doc, 2026-12-19, build `897558da`): TCK normative pin `b6c72c36`
**178/178 Bolt** (Bronze 93, Silver LT 38, Silver reasoning 29, Gold 18) and native Platinum 10/11.

**Pins:**
- Oracle `dev/muninn/references.json` → `9d45af55` (0.8.0). Also referenced in ~60 files
  (`source-integrity.json`, `reference.lock.yaml` comments, query modules' provenance comments, docs, tests).
- Upstream release tag `python-v0.9.0` = **`4ea5fb21`**. The local checkout `tmp/project_examples/memory/agent-memory`
  is at `d41556f1` = tag + 9 commits (docs/tutorials and dependabot bumps only, no `src/` API changes).
  → Pin the **tag commit `4ea5fb21`**, not `d41556f1` (correction to the plan).
- TCK: upstream HEAD `545185c0` has **no changes to `tck/` or `SPEC.md`** since normative `b6c72c36`
  (only Java client examples, E2E workspace prep, Node CVE fix). The TCK pin stays `b6c72c36`; 0.9.0
  features (distillation, hybrid context, communities, judges) have **no TCK coverage** and must be
  measured by inventory + differential runs.
- The matrix still reads SPEC from historical `e60b410f` while the normative pin is `b6c72c36` — inconsistent.

**Inventory size at 0.9.0** (measured by running `build_inventory` against the tag, read-only):

| Sources | Rows (excluding TCK) |
|---|---|
| Current `sources` list @ 0.8.0 | 1100 |
| Same list @ 0.9.0 | 1199 (+110 / −11) |
| + `cli`, `integrations`, `judge.py`, `integration.py`, `testing` @ 0.9.0 | 1454 |

The TypeScript SDK (`typescript/src`, `typescript/packages/vercel-ai-provider`) is not inventoried:
`reference.py` only parses `.py`/`.md`.

**CI wiring:** `dev/ci/pipeline.py` step `ci-muninn-evidence` runs `api_test_traceability.py`,
`parity_evidence_validator.py` and their tests; `justfile`/`Makefile` both expose it (`task-parity`
invariant). No step regenerates or checks `parity-matrix.csv`.

**Open Muninn SDD changes** (all tasks but one done, none archived):
`eval-memory-api` (5B.4 live bridge), `spatial-retrieval` (5C.4 live Neo4j), `integrity-ci-and-evidence-foundation`
(1A.3 OSV triage), `mcp-production-parity` (5A.4 → epic E10), `h5-acceptance-protocol` (B.1/B.2 blocked by
protocol approval); `buffered-memory-writer`, `consolidation-hardening`, `existing-graph-adoption` have all
tasks done but sit in `verify`; `extraction-resolution-enrichment` is only `proposed` (→ epic E3).

### Affected Areas

- `dev/muninn/references.json`, `dev/muninn/source-integrity.json`, `dev/muninn/reference.lock.yaml` — repin.
- `dev/muninn/reference.py` — status merge from traceability; TS source extraction; new sources.
- `docs/muninn/specs/parity-matrix.csv` — regenerated.
- New `docs/muninn/specs/parity-status.yaml` (or extension of `inventory-test-traceability.json`) — per-row status source.
- `dev/muninn/requirements-oracle*.txt`, `dev/muninn/Dockerfile.oracle*` — oracle 0.9.0 deps (new: tiktoken?, GDS client).
- `dev/ci/pipeline.py`, `justfile`, `Makefile` — new `ci-muninn-parity` step.
- `tests/parity/coverage.yaml`, `docs/muninn/reference-lock.md`, `docs/muninn/README.md` — reconcile.
- `dev/muninn/tests/` — tests for the new merge/gate logic.
- Open `.agents/sdd/changes/muninn-*` — verify/archive or hand off.

### Approaches

1. **Add a 6th registry** (new traceability file only for the matrix).
    - Pros: isolated, fast.
    - Cons: worsens fragmentation; two sources of truth for the same API rows (`api-test-traceability.json` already maps 49).
    - Effort: Low.

2. **Single status overlay keyed by matrix row id, fed by existing registries** — `reference.py` keeps
   generating the upstream rows; a new `parity-status.yaml` holds only Muninn-side facts per row id
   (`status ∈ {implementado, no_aplica, parcial, no_implementado}`, `muninn_location`, `test_id`, `reason`),
   with glob/prefix rules for bulk `no_aplica` (dunder methods, pydantic validators, Python-only helpers).
   The generator joins the overlay; the gate validates that every `test_id` resolves to a real Rust/Python/TS
   test and every `muninn_location` path exists. `api-test-traceability.json` and the Bolt operation map are
   imported as inputs, not duplicated.
    - Pros: one generated truth; upstream rows stay byte-reproducible; overlay diff is reviewable per epic.
    - Cons: needs a resolver for test ids across cargo/pytest/vitest.
    - Effort: Medium.

3. **Replace everything with a database-backed tracker.**
    - Pros: queryable.
    - Cons: out of proportion; breaks existing validators and receipts.
    - Effort: High.

### Recommendation

Approach 2. Pin oracle to tag `python-v0.9.0` (`4ea5fb21`); keep TCK at `b6c72c36` and switch the
matrix's SPEC source from `e60b410f` to it. Extend inventory sources to cli/integrations/judge/testing and
add a TS extractor (exports from `typescript/src/index.ts` and package entry points). Gate in report mode
now, blocking in E16. Triage open changes in E0 only as bookkeeping: archive the three fully-done ones after a
verify run; hand off `mcp-production-parity` → E10 and `extraction-resolution-enrichment` → E3; leave
`h5-acceptance-protocol` open (blocked on a human protocol decision, unrelated to API parity);
`eval-memory-api` 5B.4 and `spatial-retrieval` 5C.4 need a live Neo4j run.

### Risks

- **Row-id churn:** ids embed file paths (`api:src/...:Name`); 0.9.0 moved/split modules, so overlay entries
  must be re-keyed on every repin. Mitigation: overlay validation fails on unknown ids.
- **`no_aplica` abuse:** bulk rules could hide real gaps. Mitigation: every rule carries a reason and a
  row count; the gate reports `no_aplica` totals per module for review.
- **Oracle deps for 0.9.0:** new optional extras (GDS, tiktoken, typesafe) may not install with `--require-hashes`;
  differential runs for those features may need a separate image.
- **Live evidence needs Docker + Neo4j** (closing 5B.4/5C.4); unavailable runs must be reported, not claimed.
- **PR size:** the regenerated CSV alone is >1400 lines; it is generated data, but must be called out as such
  to stay within the review budget (separate commit, reviewed via the generator test).

### Ready for Proposal

Yes. Tell the user: TCK pin unchanged (no upstream changes), oracle pin should be the release tag `4ea5fb21`
rather than the local HEAD, and E0 will unify the five registries behind one generated matrix + overlay
instead of adding another file.
