# Acceptance QA Report: muninn-short-term-0-9

## Identity

- Change: `muninn-short-term-0-9` (E2 of the Muninn ↔ agent-memory 0.9.0 parity plan)
- Mode: openspec
- QA phase: `sdd-qa`, after `verify` (PASS WITH WARNINGS)
- Date: 2026-12-30

## Sources of Truth

- Proposal: `proposal.md`
- Specifications: `specs/muninn-short-term/spec.md`
- Design: `design.md`
- Tasks: `tasks.md` (17/17)
- Technical verification: `verify-report.md`. QA does not repeat the crate tests; it drives the SDK as an external
  program would.

## Target and Environment

- Target: `muninn-sdk` at `0afaf191`, used by `sdk-consumer-e2`, an external crate in the scratch directory.
  - It depends on the SDK by path and has its own `[workspace]`.
  - It is configured only through `NAM_*` variables, and `QA_SCENARIO` selects the scenario.
- Environment: macOS.
  - The consumer was built `--offline` with a copy of the repository `Cargo.lock`, so no new crate versions were
    resolved.
  - Neo4j was a disposable `neo4j:5.26-community` container on a random loopback port, with a random password,
    stopped after the run.
  - Every run used `env -i`, so no stray `NAM_*` variable could leak in.
- Credentials/permissions: only the throwaway Neo4j password, plus a fake `sk-qa-…` key for the outage scenario.
  Neither appeared in any output.
- Limitations:
  - The consumer installs no `tracing` subscriber, so the outage warning is not observed here. Its fixed text is
    covered by design and code review.
  - The SDK does not configure an entity extractor yet (E3), so batch and session extraction are not reachable from
    settings.

## Capability Inventory

| Capability | Availability | Selected? | Rationale / rejection reason |
|---|---|---|---|
| External consumer program (library API) | available | selected | The SDK's user is a Rust program |
| Live Neo4j 5.26 (Docker) | available | selected | Window, index, users and backfill need a real database |
| Unreachable OpenAI-compatible endpoint | available | selected | Produces a real embedding outage (connection refused at `127.0.0.1:9`) without credentials |
| Output inspection for secret leakage | available | selected | Outage path must not echo the key or content |
| Entity extractor through settings | unavailable | rejected | Extractor settings are E3 scope; extraction ordering is covered by the live crate test |
| Log capture | unavailable | rejected | No subscriber in the consumer; the warning text is fixed in code |

## Scenario Matrix

| ID | Capability | Acceptance scenario | Result | Evidence or reason |
|---|---|---|---|---|
| QA-1 | consumer + Neo4j | `get_conversation(limit=2)` over m0..m4 returns the newest two, oldest first; `get_context` shows the same | PASS | `WINDOW ["m3", "m4"]`; `CONTEXT ### Recent Conversation \| **user**: m3 \| **user**: m4` |
| QA-2 | consumer + Neo4j | An imported message keeps its historical timestamp | PASS | `TIMESTAMP 2020-01-01T00:00:00+00:00` |
| QA-3 | consumer + unreachable endpoint | An embedder outage keeps single and batch messages without vectors | PASS | `OUTAGE_KEPT embedding_none=true`; `OUTAGE_BATCH_KEPT 2 all_none=true`; 0 lines with the key or content |
| QA-4 | consumer + Neo4j | Backfill embeds the three unembedded messages, which become searchable | PASS | `BACKFILLED 3`; `SEARCH_HITS 3` |
| QA-5 | consumer + Neo4j, multi-tenant | Own upsert works; another user's record, and a listing without identity, are refused as caller errors; listing returns only the caller | PASS | `UPSERT_OWN Ok("alice")`; `GET_OTHER Err("caller: … only access their own user")`; `LIST_NO_ID Err("caller")`; `LIST_AS_ME Ok(["alice"])` |
| QA-6 | consumer + Neo4j, single-tenant | Users behave as upstream | PASS | `GET_OTHER Ok(false)`; `LIST_NO_ID Ok(1)` |
| QA-7 | consumer | `get_reflections` is reported as not supported, not as an operational failure | PASS | `REFLECTIONS kind=not_supported` |

## Untested Scope

- Scope: batch and session extraction (`extract_entities`, `max_concurrency`, `skip_existing`) from an external program.
  - Reason: no extractor can be configured through SDK settings until E3.
  - Re-run prerequisite: E3 extractor settings. Until then the live crate test
    `short_term_0_9_extraction_backfill_isolation_and_users` covers ordering, overlap and owner isolation.
- Scope: the outage warning text in logs.
  - Reason: the consumer has no `tracing` subscriber.
  - Re-run prerequisite: add `tracing-subscriber` to the consumer.

## Findings

| ID | Severity | Scenario / location | Evidence | Status |
|---|---|---|---|---|
| F-1 | P3 | Untested Scope | Extraction is not reachable from SDK settings (E3) | Open; scheduled in E3 |

## Verdict

`PASS WITH WARNINGS`

### Rationale

All 7 acceptance scenarios that an external program can reach pass with observable output, and no defect was found.
The untested extraction surface depends on E3 settings and is covered by a live crate test.

## Limitations and Handoff

- QA does not fix code; no fixes were needed.
- No parity claim beyond the overlay rows linked to tests.
