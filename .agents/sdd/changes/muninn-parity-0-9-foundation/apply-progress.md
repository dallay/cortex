# Apply progress: muninn-parity-0-9-foundation

## Slice 1: Overlay join and validation (2026-12-24)

Layer: `feat/muninn-parity-e0-1-overlay`, position 1 of 6. Trunk is `main` and so is its base and parent. No issue or Linear reference yet.

### Files

| File | Action | Lines |
|---|---|---|
| `dev/muninn/parity_status.py` | Created | 355 |
| `dev/muninn/tests/test_parity_status.py` | Created | 338 |

### TDD evidence

| Task | RED | GREEN |
|---|---|---|
| 1.1/1.2 overlay join | 5 errors: module missing (`FileNotFoundError`) | 5/5 OK |
| 1.3/1.4 integrity and canonical load | 9 failures and 4 errors (validation and `load_overlay` missing) | 18/18 OK |
| 1.5/1.6 resolvers | 11 errors (`resolve_test_id` missing) and 2 failures | 31/31 OK |
| 1.7 refactor, plus 2 new cases (link types; overlaps reported with the other errors) | 2 failures | 33/33 OK |

### Commands run

- `python3 -m unittest dev/muninn/tests/test_parity_status.py`: exit 0, 33 tests OK.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 910 tests, exit 1, with 20 failures, 30 errors and 10 skips.
  The failures are **pre-existing**. The same run with this slice's files stashed gives an identical set of 14 failing modules
  (`test_gm01_runner_review` 22, `test_minilm_cpu_oracle` 8, `test_api_test_traceability` 3, `test_ddl_inventory_audit` 3,
  among others). None touch `parity_status`.

### Design notes

- The open question on TCK tiers is resolved. Markers are static class decorators in the pinned TCK
  (`@pytest.mark.bronze`, `silver`, `gold` and `platinum`), so the AST lookup suffices and no fallback is needed.
- Two TCK receipt rules are enforced. A node counts only from `native` profiles: a `valid` profile in which the node does not appear in
  `nonpassing_cases`. A profile that reports `failed > 0` without listing the failing cases is rejected.
- Diagnostic results never count.
- Every status except `implementado` requires a `reason`, `no_implementado` entries included.

### Budget

The slice comes to 693 lines, against a 400-line budget; about half of them are tests. A split is proposed in the report: resolvers in their own layer.

## Slice 2: TypeScript inventory (2026-12-25)

Layer: `feat/muninn-parity-e0-2-ts`, position 2 of 6. Layer 1 (#931) was merged before this layer started, so the base is `main`. No issue or Linear reference yet.

### Files

| File | Action | Lines |
|---|---|---|
| `dev/muninn/ts_inventory.py` | Created | 439 |
| `dev/muninn/tests/test_ts_inventory.py` | Created | 243 |

### TDD evidence

| Task | RED | GREEN |
|---|---|---|
| 2.1/2.2 named, type-only, `export *`, aliased and local re-exports; public vs. private members; overloads; `exports` subpaths; missing entry point and manifest; unresolved re-export; Git-object reading | 15 errors: module missing | 15/15 OK |
| 2.2 tsup `entry` map (found in the dry run: `./eve` → `src/vercel-ai-provider-eve.ts`) | 1 error: entry point not found | 16/16 OK |
| 2.2 signatures with inline object types and `= {}` defaults (found in the dry run) | 1 failure: signature truncated at the first `{` | 17/17 OK |
| 2.2 multi-line `extends` headers (found in the dry run: `Neo4jMemoryStoreOptions`) | 1 failure: fields missing | 18/18 OK |
| 2.3 refactor (memoized resolution, shared source lookup, one tsup parse per package) | n/a | 18/18 OK |

### Commands run

- `python3 -m unittest dev/muninn/tests/test_ts_inventory.py dev/muninn/tests/test_parity_status.py`: exit 0, 61 tests OK.
- Dry run against `4ea5fb21`, packages `typescript` and `typescript/packages/vercel-ai-provider`: 53 source files, **368 rows**
  (203 `declaracion_estatica`, 165 `tipo_estatico`), unique ids, identical on a second run, every `source_ref` on the pinned commit.
  All 97 names exported by `typescript/src/index.ts` resolve to a declaration. Three interfaces have no fields; they are empty (`{}`) upstream.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 938 tests, exit 1, with 8 failures, 17 errors and 10 skips.
  All of them are in the 11 modules that already failed before this layer (`test_minilm_cpu_oracle` 8, `test_api_test_traceability` 3,
  `test_ddl_inventory_audit` 3, among others). None touch `ts_inventory` or `parity_status`.

### Design notes

- Row ids use the declaring file (`ts:<file>:<Symbol[.member]>`), not the entry point, so a symbol re-exported from several subpaths is one row.
  Aliases and the exporting `package:subpath` labels go in `capability`.
- `dist/` outputs are mapped to sources through the `entry` block of `tsup.config.ts`, read as text with comments masked; the config is never executed.
  Without a mapping the generator falls back to `dist/X` → `src/X.ts`, `src/X.tsx` or `src/X/index.ts`.
- Comments, strings, template literals and regex literals are masked before brace counting. A file whose braces or parentheses do not
  balance fails generation instead of yielding silently wrong rows.
- Test files, `examples/`, `__tests__/`, `dist/` and `.d.ts` files are never read.

## Slice 3: Generator wiring and `ci-muninn-parity` gate (2026-12-25)

Layer: `feat/muninn-parity-e0-3-gate`, position 3 of 6. Layer 2 (#933) was merged before this layer started, so the base is `main`.

### Files

| File | Action |
|---|---|
| `dev/muninn/reference.py` | Modified: `--overlay`, `--report-json`, `--mode report` or `enforce`, `--references`, `--repo-root`; `--sources` defaults to `$MUNINN_REFERENCE_ROOT` or `dev/muninn/.cache/sources`; TS rows from a `typescript.packages` block; missing-checkout error; report printing |
| `dev/muninn/parity_status.py` | Modified: `report(rows, module_of)` |
| `dev/muninn/tests/test_reference.py` | Modified: 10 tests on temporary pinned checkouts |
| `dev/muninn/tests/test_parity_status.py` | Modified: 2 report tests |
| `docs/muninn/specs/parity-status.json` | Created: empty overlay on the current pins (`9d45af55`, `e60b410f`) |
| `dev/ci/pipeline.py`, `justfile`, `Makefile` | Modified: `ci-muninn-parity` step, hardcoded `--mode report` |
| `docs/development.md`, `dev/muninn/README.md` | Modified: gate usage and prerequisites |

### TDD evidence

| Task | RED | GREEN |
|---|---|---|
| 3.1/3.2 overlay join, idempotence, hand-edit detection in check mode, missing checkout, dirty checkout, TS rows | 6 errors: argparse rejected `--references`/`--overlay` (SystemExit 2) | 6/6 OK |
| 3.3/3.4 report mode tolerates open rows, enforce lists them, integrity error fails in report mode, report JSON; 400/1700 → 23.5% | 4 errors (SystemExit 2) and 2 errors (`report` missing) | 6/6 OK |

### Commands run

- `PYTHONPATH=dev/muninn python3 -m unittest dev/muninn/tests/test_reference.py dev/muninn/tests/test_parity_status.py`: 66 tests OK.
- `just ci-muninn-parity` and `make ci-muninn-parity` with `MUNINN_REFERENCE_ROOT` pointing to local clones at `9d45af55` and `e60b410f`
  (cloned from existing local checkouts, no network): both exit 0. The committed matrix matches byte for byte; 1335 rows, measured parity 0.0%.
- Same step with an empty `MUNINN_REFERENCE_ROOT`: exit 1, `Checkout ausente: …/agent-memory; clónalo en el commit 9d45af55… como indica dev/muninn/README.md`.
- `just ci-muninn-evidence`: passes, unchanged.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 950 tests, exit 1, with 8 failures, 17 errors and 10 skips,
  all in the same 11 modules and with the same counts as before this layer. None touch `reference.py`, `parity_status` or the gate.
- `python3 .github/scripts/check-repo-invariants.py`: 7 rules passed.
- `node --test .github/scripts/ci-local.test.cjs .github/scripts/ci-repo-invariants.test.cjs`: 43/43.
- `pnpm exec markdownlint-cli2 docs/development.md dev/muninn/README.md`: 0 issues.

### Deviations from design

- The step is in a new `parity` group, not in the `local` and `ci` groups beside `ci-muninn-evidence`. Neither suite nor the GitHub
  workflow provisions the pinned reference checkouts, so adding it there would fail `just ci` for everyone. Wiring it into CI needs a
  workflow change that fetches both pins; that is deferred to the repin layer or E16.
- `--sources` became optional (env default) so the step's argv stays static. The variable only selects where inputs live; the gate mode
  is still fixed in the pipeline definition.

## Slice 4: Repin the parity matrix to 0.9.0

Branch `feat/muninn-parity-e0-4-repin` from `main` at `7bc6dc01` (#934 merged).

### Decision (user, 2026-12-25)

Only the parity matrix moves to 0.9.0. Sixteen evidence scripts (oracle, TCK runner, MCP probe, GM-01/05/08, H4, API and DDL
traceability, artifact lock) read `references.json` and `source-integrity.json`, and several receipts pin the SHA-256 of those
files and of the matrix. They stay byte-identical as the frozen 0.8.0 evidence; re-certification against 0.9.0 belongs to E16.

### Files

| File | Change |
|---|---|
| `dev/muninn/reference.py` | `checkout_path`: a pin may declare its own checkout directory, validated as a single safe name |
| `dev/muninn/parity-references.json` | New: oracle `4ea5fb21`, TCK `b6c72c36`, new sources (`cli`, `integration.py`, `integrations`, `judge.py`, `testing`), TS packages |
| `docs/muninn/specs/parity-status.json` | Pins moved to `4ea5fb21` / `b6c72c36` |
| `docs/muninn/specs/parity-matrix.csv` | Regenerated at 0.9.0 (data commit): 2057 rows |
| `docs/muninn/specs/parity-matrix-0.8.0.csv` | New: byte copy of the previous matrix |
| `dev/muninn/{api_test_traceability,ddl_inventory_audit,inventory_test_traceability}.py`, their tests, `api-test-traceability.json`, `ddl-inventory-audit.json` | Path repointed to the frozen matrix; digests unchanged |
| `dev/ci/pipeline.py` | Gate passes `--references dev/muninn/parity-references.json` |
| `dev/muninn/README.md`, `docs/development.md`, `docs/muninn/reference-lock.md` | Split pins documented, fetch commands for the 0.9.0 checkouts |

### TDD evidence

| Behavior | RED | GREEN |
|---|---|---|
| Declared `checkout` directory keeps repository identity in ids and links; default and unsafe names | 1 failure (`Checkout ausente: …/agent-memory`) and 1 error (`checkout_path` missing) | 23/23 OK |

### Commands run

- `PYTHONPATH=dev/muninn python3 -m unittest dev/muninn/tests/test_reference.py dev/muninn/tests/test_parity_status.py dev/muninn/tests/test_ts_inventory.py`: 86 OK.
- Local clones without network: `agent-memory-0.9.0` at `4ea5fb21` (from `tmp/project_examples/memory/agent-memory`) and
  `agent-memory-tck-b6c72c36` (from `dev/muninn/.cache/sources/agent-memory-tck`).
- Regeneration: 2057 rows, measured parity 0.0%. Modes: DDL 13, MCP 20, declaracion 1290, normativo_TCK 145, tabla_TCK 90, tipo 499.
- `just ci-muninn-parity` and `make ci-muninn-parity` against those clones: exit 0. Without checkouts: exit 1.
- `parity-matrix-0.8.0.csv` is byte-identical to the matrix at `HEAD`.
- `just ci-muninn-evidence`: exit 0 before and after. The three repointed validator test modules: same 3 failures and 3 errors before
  and after (pre-existing).
- `python3 -m unittest discover -s dev -p "test_*.py"`: 36 OK. Repository invariants: 7 rules passed. CI contract tests: 43/43.
- `pnpm exec markdownlint-cli2` on the three docs: 0 issues.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 952 tests, exit 1, with 8 failures, 17 errors
  and 10 skips, in the same 11 modules and with the same counts as before this layer.

### Deviations from design

- Pin split instead of a full repin (decision above). Tasks 4.2 (oracle requirements and image) and the `coverage.yaml` pin are
  deferred to E16 with the evidence re-certification.
- The gate still runs only in the `parity` group: CI does not fetch the 0.9.0 checkouts yet.

## Slice 5: Seeded overlay

Branch `feat/muninn-parity-e0-5-seed` from `main` at `c5a257b0` (after #936).

### Files

| File | Change |
|---|---|
| `dev/muninn/seed_parity_status.py` | One-shot seeding (not in CI): TCK SPEC rows from `inventory-test-traceability.json` plus the 2026-12-19 native receipt; API rows from `api-test-traceability.json` as `parcial`; curated rules with pinned counts |
| `dev/muninn/tests/test_seed_parity_status.py` | 9 tests; the seed never writes `implementado` or `parcial` without a resolving test |
| `docs/muninn/specs/parity-status.json` | 165 entries: 145 `implementado` (SPEC), 20 `parcial` (API); no rules |
| `docs/muninn/specs/parity-matrix.csv` | Regenerated with the overlay (separate data commit) |
| `docs/muninn/README.md` | "Compatibility status": measured 7.0% and what it does and does not mean |
| `evidence/parity-report-2026-12-26.json` | Gate report (`--report-json`) |

### Manual review

- The 145 SPEC entries each cite one TCK node. At `b6c72c36`, the source of every cited node declares the same SPEC id
  (145/145), so the mapping inherited from `e60b410f` still holds. Each node's profile passed in the native receipt
  (Bronze 93/93, Silver 38/38 and 29/29, Gold 18/18); Platinum nodes are excluded upstream.
- Locations map the TCK module to the Muninn code it exercises through the bridge (application and Neo4j adapter files).
- The 20 API entries stay `parcial`: the TCK reaches them only through its `ReferenceAdapter` and does not cover every
  0.9.0 option. Their reason is written for Muninn; the oracle-only coverage notes from the traceability file are not
  copied, because they describe the oracle baseline.
- No `no_aplica` rule was seeded. The only candidates were Python context managers (18 rows). `MemoryClient`,
  `integrations/*` and `integration.py` get a real `async with` in the planned Python REST client (E14), and
  `StreamingTraceRecorder.__aexit__` closes the trace on exit, so a blanket rule would hide real gaps.

### TDD evidence

| Behavior | RED | GREEN |
|---|---|---|
| SPEC rows, partial SPEC rows, orphan links, API rows only `parcial`, unknown module, rule counts | 9 errors (`seed_parity_status.py` missing) | 9/9 OK |

### Commands run

- `python3 dev/muninn/seed_parity_status.py --sources <refs>`: 165 entries, 0 rules, nothing discarded.
- Regeneration with `--report-json`: 2057 rows; implementado 145, parcial 20, no_implementado 1892; measured 7.0%.
- `just ci-muninn-parity` and `make ci-muninn-parity` with `MUNINN_REFERENCE_ROOT` set: exit 0.
- `python3 -m unittest` on the seed, parity_status, reference and ts_inventory tests: 95 OK.
- `python3 -m unittest discover -s dev -p "test_*.py"`: OK. `just ci-muninn-evidence`: exit 0.
- `.github/scripts/check-repo-invariants.py`: 7 rules passed. markdownlint on `docs/muninn/README.md`: 0 issues.
- `PYTHONPATH=dev/muninn python3 -m unittest discover -s dev/muninn/tests -p 'test_*.py'`: 961 tests, exit 1, with 8 failures,
  17 errors and 10 skips, in the same 11 pre-existing modules and with the same counts as before this layer.

### Deviations from design

- Task 5.3: no curated `no_aplica` rules (reason above). `CURATED_RULES` stays empty and is the place to add reviewed ones.
- The design maps SPEC locations from the Bolt capability catalog; that catalog lists SPEC ranges in prose, so the seed uses
  the TCK module → Muninn module map instead.

## Slice 6: Triage of the open Muninn changes (2026-12-27)

Branch `chore/muninn-parity-e0-6-triage` from `main` at `0e8331f2`. Documentation and SDD state only; no product code.

### Live runs

Ignored live targets ran on a fresh disposable `neo4j:5.26-community` container per test (loopback port,
random password in a mode-600 env file, container removed afterwards) with `MUNINN_REQUIRE_NEO4J=1`,
`--include-ignored --exact <test> --test-threads=1`. `just muninn-bolt-parity-target` cannot run these
targets: it does not provide `MUNINN_SCHEMA_*` or `MUNINN_FIXTURE_*`, and no CI job runs them.

| Target | Result |
|---|---|
| `spatial_locations::spatial_queries_support_session_and_coordinate_filters` | PASS |
| `schema_migrations::graph_adoption_plan_matches_apply_with_overlapping_labels` (GM-10) | PASS |
| `consolidation::consolidation_persists_mutations_and_audit_nodes` (GM09-C11) | PASS |
| `preference_superseded::superseded_preferences_are_hidden_from_every_live_read_path` | PASS |
| `schema_migrations::schema_migration_contract` | FAIL 3/3: `DDL is unfinished` (version 2, expected 0) |
| `preference_superseded::a_changed_preference_value_is_stored_and_supersedes_the_old_record` | FAIL 3/3: `Storage("unknown message b\"\\xb0~\"")` |

Both failures are pre-existing (no Rust change on this branch) and outside the triaged changes' tasks.
Tracked in #942 (`schema_migration_contract`) and #943 (changed preference, Bolt `IGNORED`).

### Final states

| Change | State |
|---|---|
| `muninn-buffered-memory-writer` | Kept open (`verify`, blocked): the proposal requires live Neo4j tests for `GM09-B01..B08` and `crates/muninn/neo4j/tests/buffered_writer.rs` does not exist |
| `muninn-consolidation-hardening` | Archived; warning: failing atomic-preference live test above |
| `muninn-existing-graph-adoption` | Archived; warning: failing migration-contract live test above |
| `muninn-spatial-retrieval` | Archived; 5C.4 passed live |
| `muninn-eval-memory-api` | Open, `status: blocked`: 5B.4 needs a `client.eval.run` bridge route (code, not environment) |
| `muninn-mcp-production-parity` | Handed off to E10 |
| `muninn-extraction-resolution-enrichment` | Handed off to E3 |
| `muninn-h5-acceptance-protocol` | Open, blocker: B.1/B.2 protocol-run approval |
| `muninn-integrity-ci-and-evidence-foundation` | Open for verify; 1A.3 closed from OSV CI evidence (5/5 green on main, `No issues found`) |

Not in the original list and left untouched: `muninn-memory-evaluation-benchmarking` (tasks complete,
`next: apply`, its own notes say no PR is intended).

### Commands run

- `cargo test --locked -p muninn-core -p muninn-application -p muninn-neo4j --lib`: exit 0 (92 + 94 + 104 passed, 5 ignored).
- `cargo test --locked -p muninn-neo4j --test consolidation --test consolidation_queries` (DockerFixture): exit 0.
- Live targets above.
- `just ci-muninn-evidence`: exit 0 after repointing three paths in `docs/muninn/specs/bolt-parity-final-closure.md`.
