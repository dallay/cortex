# Acceptance QA Report: muninn-sdk

## Identity

- Change: `muninn-sdk` (E1 of the Muninn ↔ agent-memory 0.9.0 parity plan)
- Mode: openspec
- QA phase: `sdd-qa`, after `verify` (PASS WITH WARNINGS)
- Date: 2026-12-29

## Sources of Truth

- Proposal: `proposal.md` (In Scope 1–9, Success Criteria)
- Specifications: `specs/muninn-sdk/spec.md`
- Design: `design.md`
- Tasks: `tasks.md` (16/16)
- Technical verification: `verify-report.md`. QA does not repeat the crate's tests; it uses the SDK the way an
  external user would.

## Target and Environment

- Target: `muninn-sdk` consumed by an external program, `sdk-consumer`, written for QA in the scratch directory.
  - The program depends on the crate by path, has its own `[workspace]`, and is driven only by `NAM_*` variables.
  - It prints the settings `Debug`, backend, stats and conversation, and the error kind from `is_not_supported`,
    `is_not_implemented` and `is_operational`.
- Environment: macOS. The program was built `--offline` with a copy of the repository `Cargo.lock`, so no new
  crate versions were resolved. Neo4j was a disposable `neo4j:5.26-community` container on a random loopback port
  with a random password, stopped after the run. Each negative run used `env -i`, so no stray `NAM_*` variable
  could leak in.
- Credentials/permissions: only the throwaway container password. Every output was filtered for it, and it never
  appeared.
- Limitations:
  - The OpenAI and MiniLM providers were not exercised with real endpoints or bundles. Only their configuration
    errors were checked.
  - `SchemaPolicy::ValidateOnly` and builder embedder injection were not driven by the consumer.

## Capability Inventory

| Capability | Availability | Selected? | Rationale / rejection reason |
|---|---|---|---|
| External consumer program (library API) | available | selected | The SDK's user is a Rust program; this is its real interface |
| Live Neo4j 5.26 (Docker) | available | selected | Connect, schema, write, read and stats need a real database |
| Environment-variable configuration | available | selected | `MemorySettings::from_env` is the documented entry point |
| Output inspection for secret leakage | available | selected | The spec requires that secrets never print |
| Remote embedding endpoint (OpenAI) | unavailable | rejected | No credentials; the identity requirement was tested instead |
| MiniLM bundle | unavailable | rejected | Not present locally; the feature-off path is covered by tests |
| Browser / API / accessibility / locale | n/a | rejected | Library with no UI or HTTP surface |

## Scenario Matrix

| ID | Capability | Acceptance scenario | Result | Evidence or reason |
|---|---|---|---|---|
| QA-1 | consumer + Neo4j | Connect from env, write two messages, read them back, stats, close | PASS | `BACKEND bolt nams=false connected=true`; `STATS_BEFORE` all zero; `CONVERSATION 2 messages: ["QA hello", "QA reply"]`; `STATS_AFTER conversations: 1, messages: 2`; `CLOSED`; exit 0 |
| QA-2 | consumer + Neo4j | Second run on the same database: schema setup is idempotent and data accumulates | PASS | `STATS_BEFORE 1/2` → `STATS_AFTER 2/4`; exit 0 |
| QA-3 | consumer + Neo4j | Wrong password gives an operational connection error without echoing it | PASS | `CONNECT_ERROR kind=operational msg=connection error: The client is unauthorized due to authentication failure.`; no password in output |
| QA-4 | env | Extraction setting is refused as not-implemented with its epic | PASS | `kind=not_implemented … extraction settings (NAM_EXTRACTION__EXTRACTOR_TYPE) (planned in E3)` |
| QA-5 | env | `NAM_BACKEND=nams` and a lone `NAM_NAMS__API_KEY` are refused (E12), without echoing the key | PASS | Both `kind=not_implemented … (planned in E12)`; `sk-nams-secret` absent |
| QA-6 | env | A typo in a variable name is a caller error naming the variable | PASS | `kind=caller msg=configuration error: unknown setting NAM_NEO4J__URL` |
| QA-7 | env | Remote embeddings without an identity are refused before any network call | PASS | `kind=caller … remote embeddings require an identity … (NAM_EMBEDDING__IDENTITY)` |
| QA-8 | consumer + Neo4j | Changing embedder dimensions on an existing database is a caller-side dimension mismatch | PASS after fix | First run: `kind=operational msg=schema error: …` (finding F-1). After the fix (`d90cc5e7`): `kind=caller msg=embedding dimension mismatch: required vector index message_embedding_idx …` |
| QA-9 | consumer + Neo4j | `NAM_MEMORY__MULTI_TENANT=true` is honored: a write without a user is rejected | PASS | `InvalidInput("multi_tenant is enabled but no user_identifier was supplied")` (the panic comes from the consumer's `unwrap`) |
| QA-10 | consumer | Unreachable database gives an operational connection error | PASS | `kind=operational msg=connection error: … Connection refused` |
| QA-11 | env | An invalid number is a caller error naming the variable, not echoing the value | PASS | `kind=caller msg=configuration error: NAM_EMBEDDING__DIMENSIONS must be a positive integer` |
| QA-12 | consumer | The settings `Debug` output redacts the password | PASS | `password: Secret(***)` in every `SETTINGS` line; the container password never appeared |
| QA-13 | consumer + Neo4j | After the QA-8 fix, matching dimensions still connect and write | PASS | `STATS_AFTER conversations: 3, messages: 6`; `CLOSED` |

## Untested Scope

- Scope: real OpenAI-compatible and MiniLM embedders through the SDK.
  - Reason: no endpoint credentials or local bundle in this environment.
  - Re-run prerequisite: a pinned remote identity and key, or a verified MiniLM bundle with `--features minilm-cpu`.
- Scope: `SchemaPolicy::ValidateOnly` and `.embedder(...)` injection from an external program.
  - Reason: not driven by the consumer. Both are small builder paths, the first covered by the design and the
    shared schema code.
  - Re-run prerequisite: extend the consumer with a builder mode.

## Findings

| ID | Severity | Scenario / location | Evidence | Status |
|---|---|---|---|---|
| F-1 | P2 | QA-8; `crates/muninn/neo4j/src/schema.rs` `validate_vector_metadata` | A dimension-only difference surfaced as `Storage`, so SDK callers saw `Schema`/operational and could retry indefinitely | Fixed in `d90cc5e7` (apply round 2, unit test `only_a_dimension_difference_is_a_dimension_mismatch`); QA-8 rerun passes |
| F-2 | P3 | Untested Scope | Real remote/MiniLM embedders not exercised | Open; environment limitation |

## Verdict

`PASS WITH WARNINGS`

### Rationale

All 13 acceptance scenarios pass with observable output. The one behavior defect found (F-1) was fixed and
re-tested in this phase. The remaining item (F-2) is an environment limitation; the scenarios it would cover sit
outside the accepted ones.

## Limitations and Handoff

- QA does not fix code. F-1 was handed back to implementation, fixed in a separate commit, and only then re-run.
- No parity claim beyond the overlay rows linked to SDK tests.
- Follow-up: exercise the remote embedder with a pinned identity when credentials are available (E4).
