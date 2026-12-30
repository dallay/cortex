# Acceptance QA Report: muninn-parity-0-9-foundation

## Identity

- Change: `muninn-parity-0-9-foundation` (E0 of the Muninn ↔ agent-memory 0.9.0 parity plan)
- Mode: openspec
- QA phase: `sdd-qa`, after `verify` (PASS WITH WARNINGS, #959)
- Date: 2026-12-29

## Sources of Truth

- Proposal: `proposal.md` (In Scope items 1–7, Success Criteria)
- Specifications: `specs/muninn-parity-inventory/spec.md`, `specs/muninn-parity-gate/spec.md`
- Design: `design.md`
- Tasks: `tasks.md` (31/31 complete)
- Technical verification: `verify-report.md` (26/26 scenarios backed by tests). QA does not repeat those unit tests;
  it drives the operator surfaces end to end.

## Target and Environment

- Target: the operator surfaces delivered by E0. These are `just ci-muninn-parity`, `make ci-muninn-parity` and
  `dev/muninn/reference.py` (generation, `--check`, `--mode`, `--report-json`), plus the overlay
  `docs/muninn/specs/parity-status.json` and the matrix `docs/muninn/specs/parity-matrix.csv` on `main` at `cd54424c`.
- Environment: macOS, Python 3, `just`, GNU make. The pinned checkouts were cloned offline from local copies into
  the QA scratch directory: `agent-memory-0.9.0` at `4ea5fb21` and `agent-memory-tck-b6c72c36` at `b6c72c36`, both
  clean. `MUNINN_REFERENCE_ROOT` or `--sources` pointed at them.
- Credentials/permissions: none needed. Nothing was fetched from the network.
- Limitations:
  - Negative scenarios used mutated overlay and reference copies in the scratch directory, serialized with the
    module's canonical `serialize()`.
  - One transient TCK receipt copy was written under the gitignored `tmp/` and then removed.
  - The repository working tree stayed clean throughout (`git status --short` empty after every run).

## Capability Inventory

| Capability | Availability | Selected? | Rationale / rejection reason |
|---|---|---|---|
| CLI execution (`just`, `make`, `reference.py`) | available | selected | The gate and generator are CLI tools; this is the operator's real interface |
| Data checks (CSV and report JSON inspection) | available | selected | Acceptance covers generated row status, `source_ref` pins and report contents |
| Git state manipulation of scratch reference clones | available | selected | Needed for the wrong-commit and dirty-checkout scenarios without touching the repository |
| Browser / Playwright | unavailable (n/a) | rejected | There is no web surface |
| API/client requests | unavailable (n/a) | rejected | There is no HTTP surface |
| Accessibility / responsive / locale | n/a | rejected | Developer CLI with no UI. Messages are in Spanish by repository tooling convention, not by locale |
| Live Neo4j / Docker | available | rejected | Live Neo4j belongs to the triaged changes' own scopes (5B.4, 5C.4, GM09); E0 only records their end state |
| Oracle 0.9.0 image build | available | rejected | Deferred to E16 (see `verify-report.md` warnings); E0 kept the oracle image at 0.8.0 |
| CI execution of the gate | unavailable | rejected | By design the gate is in the `parity` group, which is not wired into CI (E16) |

## Scenario Matrix

| ID | Capability | Acceptance scenario | Result | Evidence or reason |
|---|---|---|---|---|
| QA-01 | CLI | Operator runs `just ci-muninn-parity` with pinned checkouts | PASS | exit 0; 2057 rows; per-module report; `✓ Muninn parity matrix and status overlay` |
| QA-02 | CLI | Same result from `make ci-muninn-parity` | PASS | exit 0; output identical to `just` except the elapsed-time line (5s vs 4s) |
| QA-03 | CLI | Gate without checkouts gives an actionable error | PASS | exit 1: `Checkout ausente: …/agent-memory-0.9.0; clónalo en el commit 4ea5fb21… como indica dev/muninn/README.md` |
| QA-04 | CLI | Report mode tolerates open rows | PASS | QA-01 exits 0 with 1912 open rows |
| QA-05 | CLI | Enforce mode rejects open rows | PASS | `--mode enforce`: exit 1, `Filas abiertas (1912):` followed by row ids |
| QA-06 | CLI+data | Success report written as JSON | PASS | `--report-json` keys: `by_module`, `by_reference_mode`, `by_status`, `measured_percent`, `no_aplica_by_module`, `open_rows`, `total` |
| QA-07 | CLI | Unknown (orphan) overlay id fails | PASS | exit 1: `api:…/does_not_exist.py:Ghost: entrada sin fila en el inventario (id huérfano)` |
| QA-08 | CLI | Missing `muninn_location` fails naming the path | PASS | exit 1: `SPEC-1.1.1: muninn_location inexistente o fuera del repositorio: crates/muninn/core/src/nope_qa.rs` |
| QA-09 | CLI | Missing cargo test function fails (spec example) | PASS | exit 1: `cargo: no hay test \`does_not_exist\` en crates/muninn/neo4j/tests/bolt.rs` |
| QA-10 | CLI | TCK node recorded as failed in its receipt fails | PASS | exit 1: `tck: v1/test_schema.py::…::test_first_message_creates_conversation no pasó en el perfil bronze` |
| QA-11 | CLI | Unknown test-id form fails | PASS | exit 1: `junit:Foo#bar: forma de test_id no soportada` |
| QA-12 | CLI | `implementado` without a test fails | PASS | exit 1: `SPEC-1.1.1: implementado requiere test_id`. `parcial` without a test is also rejected (`parcial requiere test_id`) |
| QA-13 | CLI | Rule count drift fails | PASS | exit 1: `regla qa-dunders: expected_count 99999, coinciden 108`; a negative count is also rejected |
| QA-14 | CLI | Overlapping rules fail, naming the row and both rules | PASS | exit 1: `…/cli/main.py:stats: varias reglas coinciden (qa-cli, qa-cli-2)` |
| QA-15 | CLI+data | Exact entry overrides a matching rule | PASS | Generated CSV: exact row → `parcial`; the other 17 rule rows → `no_aplica` with the rule reason |
| QA-16 | data | Unlisted row stays open with empty links | PASS | `MemoryClient.__aenter__`: `no_implementado`, empty `muninn_location` and `test_id` |
| QA-17 | CLI | Overlay with a stale oracle pin fails | PASS | exit 1: `oracle_commit: '9d45af55…' no coincide con el pin 4ea5fb21…` |
| QA-18 | CLI | Hand-edited matrix is detected by `--check` | PASS | Changing one `implementado` cell to `no_implementado` gives exit 1: `El inventario no coincide con las fuentes fijadas` |
| QA-19 | CLI | Regeneration is idempotent and matches the committed matrix | PASS | Two regenerations are byte-identical to each other and to `parity-matrix.csv` |
| QA-20 | CLI | Wrong commit (`d41556f1`, the spec example) fails and writes nothing | PASS | exit 1: `El commit no coincide …`; output file not created |
| QA-21 | CLI | Modified tracked file in the agent-memory checkout fails | PASS | exit 1: `Hay archivos modificados en …/agent-memory-0.9.0` |
| QA-22 | CLI | Modified tracked file in the TCK checkout (spec example) fails | PASS | exit 1: `Hay archivos modificados en …/agent-memory-tck-b6c72c36` |
| QA-23 | CLI+data | Untracked files in a checkout cannot inject rows (exploratory) | PASS | An untracked `core/qa_injected.py` adds 0 rows and `--check` still passes, because the inventory reads Git objects, as the spec requires |
| QA-24 | CLI | Missing declared source fails | PASS | exit 1: `Fuente obligatoria ausente: agent-memory/src/neo4j_agent_memory/qa_missing` |
| QA-25 | data | Matrix covers Python, TypeScript and TCK rows at the 0.9.0 pins | PASS | 368 `ts:` rows (e.g. `vercel-ai-provider/src/index.ts:NamsMode`); `tck-spec` module present; 0 occurrences of `9d45af55` or `e60b410f` |
| QA-26 | CLI | Evidence gate unaffected | PASS | `just ci-muninn-evidence`: exit 0, `✓ Muninn traceability and parity evidence` |
| QA-27 | data | Every triaged change ends archived, handed off or open with a recorded blocker | PASS | 3 archived (`2026-12-27-*`); `mcp-production-parity` and `extraction-resolution-enrichment` `handed-off`; `buffered-memory-writer` and `eval-memory-api` `blocked` with reasons; `h5-acceptance-protocol` and `integrity-ci-and-evidence-foundation` open with blockers in `state.yaml`; live failures tracked in open issues #942 and #943 |

## Untested Scope

- Scope: building the agent-memory 0.9.0 oracle image (`Dockerfile.oracle`, `requirements-oracle.txt`).
  - Reason: E0 deferred it to E16 and the image remains at 0.8.0, as recorded in `verify-report.md`. There is no
    0.9.0 image to accept.
  - Re-run prerequisite: E16 repins the oracle image.
- Scope: gate execution inside GitHub Actions.
  - Reason: by design the gate is in the `parity` pipeline group, which CI does not run, because CI does not fetch
    the pinned checkouts.
  - Re-run prerequisite: a scheduled job that fetches the pins, or E16.
- Scope: live Neo4j runs of the triaged changes.
  - Reason: outside E0 acceptance; E0 only had to leave each change in a recorded end state (QA-27).

## Findings

| ID | Severity | Scenario / location | Evidence | Status |
|---|---|---|---|---|
| F-1 | P3 | `ci-muninn-parity` is not run by CI | `dev/ci/pipeline.py` `"parity": ("ci-muninn-parity",)` is outside the `local`/`ci` groups. An overlay regression can merge unnoticed until someone runs the gate by hand | Open, already a verify warning; planned for E16 |
| F-2 | P3 | Oracle image still at 0.8.0 | Untested Scope above | Open, deferred to E16 |

No behavior failures were observed. Neither finding affects an accepted scenario.

## Verdict

`PASS WITH WARNINGS`

### Rationale

All 27 acceptance scenarios were exercised through the real operator interfaces and passed with observable output.
These cover every spec scenario of both domains plus one exploratory adversarial case (QA-23). The two P3 findings
are known, scoped deferrals to E16. Neither leaves an accepted scenario failed, blocked or untested.

## Limitations and Handoff

- QA does not fix code.
- Product acceptance is not claimed without a target and observable evidence; E0 changes no Muninn product
  behavior.
- The parity percentage (7.0% measured) is a baseline, not a parity claim.
- Follow-up for implementation: wire the gate into a scheduled CI job that fetches the pins (F-1), before E16 makes
  it blocking.
