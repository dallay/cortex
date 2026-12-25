# Design: Muninn parity foundation for agent-memory 0.9.0 (E0)

## Technical Approach

`dev/muninn/reference.py` remains the only producer of upstream rows. A new module `dev/muninn/parity_status.py` owns
all Muninn-side logic:

- loading and validating the overlay;
- matching rules;
- resolving test ids and paths;
- joining the overlay into rows;
- producing the report.

`reference.py` calls `parity_status.apply(rows, overlay, repo_root)` between `build_inventory` and `render_inventory`.
A new `dev/muninn/ts_inventory.py` adds static TypeScript rows. One pipeline step, `ci-muninn-parity`, runs the generator
in check mode followed by the report. Everything is standard-library Python; the overlay is JSON so no YAML dependency is added to `dev/muninn`. Nothing executes upstream code.

## Architecture Decisions

| Decision | Choice | Rejected | Rationale |
|---|---|---|---|
| Where Muninn status lives | `docs/muninn/specs/parity-status.json` overlay keyed by row id | Editing the CSV; extending `inventory-test-traceability.json` | Upstream rows stay byte-reproducible from Git objects; overlay diffs show per-epic progress; the traceability JSON already has its own declared-only semantics (`parity_claim: false`) |
| Bulk classification | Rules with `match` (glob on id), `reference_mode` filter, `reason`, `expected_count` | Implicit heuristics in code | Explicit, reviewable and count-pinned, so drift after a repin fails loudly |
| Rule precedence | Exact entry > single rule; ≥2 rules matching one row is an error | Rule ordering ("first wins") | Ordering-dependent semantics hide overlaps |
| Test-id resolution | Static: Rust AST-lite scan, Python `ast`, vitest string scan, TCK receipt lookup | Running test runners | The gate must run without Docker or Neo4j and stay fast; execution evidence stays in receipts |
| TS extraction | Regex/brace scanner over `export` statements and the public methods of exported classes, following `package.json` `exports` subpaths | `tsc`/TypeScript compiler API | Adding node tooling to a Python generator would mean running upstream package code; the TS surface uses simple, consistent syntax |
| Oracle pin | Tag commit `4ea5fb21` | Local HEAD `d41556f1` | The release tag is the published contract; the 9 later commits are docs and dependency bumps only |
| TCK pin | `b6c72c36`, unchanged | Upstream HEAD `545185c0` | No `tck/` or `SPEC.md` changes since; this also fixes the matrix's stale `e60b410f` SPEC source |
| Gate mode | Hardcoded `--mode report` in the `Step` definition | Environment variable | The spec forbids CI overrides; E16 flips it in code review |

## Data Flow

```
$MUNINN_REFERENCE_ROOT/{agent-memory@4ea5fb21, agent-memory-tck@b6c72c36}
        │ git ls-tree / git show (verify_repository)
        ▼
reference.build_inventory ──► python rows (+ cli, integrations, judge, integration, testing)
ts_inventory.build_rows   ──► ts rows (index.ts + package.json exports + packages/*/src/index.ts)
        │
        ▼
parity_status.apply(rows, overlay)  ── validates overlay (ids, rules, counts, fields)
        │                              resolves muninn_location / test_id against repo tree
        ▼
render_inventory ──► parity-matrix.csv   (--check: byte compare)
parity_status.report ──► stdout + optional --report-json
```

## Overlay Format (`docs/muninn/specs/parity-status.json`)

```json
{
  "schema_version": 1,
  "oracle_commit": "4ea5fb216b3e236e7b7080d126f75b4b50ee8466",
  "tck_commit": "b6c72c36bb7486881b87053ee1610f2caf972fb6",
  "rules": [
    {
      "id": "python-dunder-context-managers",
      "match": "api:src/neo4j_agent_memory/*:*.__a*__",
      "reference_mode": "declaracion_estatica",
      "status": "no_aplica",
      "reason": "Python context-manager protocol; Rust uses explicit close/Drop",
      "expected_count": 12
    }
  ],
  "entries": {
    "SPEC-1.1.1": {
      "status": "implementado",
      "muninn_location": ["crates/muninn/application/src/short_term.rs"],
      "test_id": ["tck:.agents/sdd/changes/muninn-integrity-ci-and-evidence-foundation/evidence/tck-2026-12-19.json#v1/test_schema.py::TestSchemaConversationCreation::test_first_message_creates_conversation"]
    }
  }
}
```
`oracle_commit`/`tck_commit` must equal `references.json`; `match` uses `fnmatch` on the row id; serialization is
`json.dumps(indent=2, sort_keys=True)` and the gate rejects non-canonical formatting.

CSV columns are unchanged. `muninn_location` and `test_id` are joined with `;`. `parity_level` derives from status:
`implementado` → `verificado_estatico`, `parcial` → `parcial`, `no_aplica` → `no_aplica`, `no_implementado` → `por_verificar`.
`gap_reason` comes from the entry or rule `reason`, or from the existing default text.

## Test-ID Resolution

| Form | Resolution |
|---|---|
| `cargo:<path>::<fn>` | The file exists under `crates/` or `apps/` and matches `#[(tokio::)?test…]` followed by `fn <fn>` within the next 5 lines (attribute scan, no Rust parser) |
| `pytest:<path>::<Class>::<fn>` | `ast` finds the class and function (or the function at module level) |
| `vitest:<file>#<name>` | The file exists and contains `it(`/`test(` with that exact string literal |
| `tck:<receipt>#<nodeid>` | The receipt JSON exists and its `tck_commit` equals the pinned TCK. The node's tier comes from its module and pytest markers in the pinned TCK source (AST: `pytest.mark.bronze`/`silver` decorators or `pytestmark`; `test_cross_memory.py` → `gold-cross-memory`; `test_platinum.py` → `platinum`). The receipt's `native.profiles[tier]` must have `valid: true`, `failed: 0` and the node absent from `nonpassing_cases`. `diagnostic` results never count. |

Path validation rejects absolute paths, `..` segments and paths outside the repository root. The same pattern appears in
`verify_source_tree` in `reference.py`.

## Seeding

A one-shot script, `dev/muninn/seed_parity_status.py`, is committed for reproducibility but is not part of CI. It builds the
initial overlay from these sources:

1. **TCK SPEC rows:** take the SPEC→node mapping from `inventory-test-traceability.json`, keep nodes that pass in the
   2026-12-19 receipt, and emit an `implementado` entry with a `tck:` test id. The location comes from the Bolt
   capability map when one exists; otherwise the row stays `parcial` with the location left for manual review.
2. **API rows:** take `api-test-traceability.json` entries whose tests resolve and emit `implementado`. Entries with
   failing resolution are skipped and reported.
3. **No-aplica rules:** write an initial curated set (dunders, pydantic validators, `__init__` re-exports, NAMS-only
   private helpers), each with a pinned count.

The seeding output is reviewed by hand before commit. The script never upgrades a row without a resolvable test.

## File Changes

| File | Action | Description |
|---|---|---|
| `dev/muninn/references.json` | Modify | Oracle commit `4ea5fb21`; TCK commit `b6c72c36`; new sources; `typescript` source block |
| `dev/muninn/reference.py` | Modify | Calls `ts_inventory` and `parity_status.apply`; `--overlay` and `--report-json` arguments; removes the hardcoded status |
| `dev/muninn/ts_inventory.py` | Create | Static TS export and public-method extraction from Git objects |
| `dev/muninn/parity_status.py` | Create | Overlay schema, rules, resolvers, join, report, `--mode report|enforce` |
| `dev/muninn/seed_parity_status.py` | Create | One-shot seeding (not in CI) |
| `docs/muninn/specs/parity-status.json` | Create | Overlay |
| `docs/muninn/specs/parity-matrix.csv` | Regenerate | 0.9.0 rows plus status (separate commit) |
| `docs/muninn/specs/inventory-test-traceability.json` | Regenerate | `matrix_sha256` and `references_sha256` follow the new inputs (`inventory_test_traceability.py`) |
| `dev/muninn/source-integrity.json` | Regenerate | `--integrity-output` at the new oracle pin |
| `dev/muninn/requirements-oracle.txt`, `Dockerfile.oracle` | Modify | Export from `uv.lock` at `4ea5fb21` with hashes |
| `dev/ci/pipeline.py` | Modify | `Step("ci-muninn-parity", …)`, added to the same aggregate lists as `ci-muninn-evidence` |
| `justfile`, `Makefile` | Modify | `ci-muninn-parity` targets delegating to `pipeline.py step` |
| `dev/muninn/tests/test_parity_status.py`, `test_ts_inventory.py`; `test_reference.py` | Create/Modify | Unit tests built on temporary git repos and overlay fixtures |
| `tests/parity/coverage.yaml`, `docs/muninn/reference-lock.md`, `docs/muninn/README.md` | Modify | Pins, the 2026-12-19 tiers and the measured percentage |

## Testing Strategy

| Layer | What | How |
|---|---|---|
| Unit | Overlay validation: unknown id, overlapping rules, count drift, missing fields, precedence | `unittest` with in-memory rows |
| Unit | Each resolver form, including path traversal and the failed-node TCK case | Temporary trees and receipt fixtures |
| Unit | TS extractor: named, type-only, `export *` and re-exports; public and private methods; `exports` subpaths | Fixture TS sources inside a temporary git repo |
| Integration | Pin mismatch, dirty checkout, missing source, determinism and check mode | Temporary git repos (same pattern as the existing `test_reference.py`) |
| CI | `ci-muninn-parity` from `just` and `make`; `check-repo-invariants.py` | Local run |

TDD order: overlay join and validation → resolvers → TS extractor → reference.py wiring → pipeline step → repin and
regenerate → seed.

## Migration / Rollout

1. Land the code and the tests while still on the old pins, with an empty overlay. The gate goes into the pipeline in report mode, and the matrix
   is still all `no_implementado`, so the regenerated output matches except for the fixed TCK SPEC commit.
2. Repin and regenerate. Generated data goes in a separate commit.
3. Add the seeded overlay in its own commit, reviewed by hand.
4. Reconcile the documentation, then triage the open changes.

## Open Questions

- [ ] Does the TCK's 189-node collection need markers to be read from `conftest.py` hooks rather than decorators? This is
      checked during the resolver task; if markers are dynamic, fall back to the existing profile inventories committed under
      `dev/muninn/fixtures/`.
- [ ] Do the 0.9.0 oracle optional extras need a separate image? The base install is validated during the repin task.
