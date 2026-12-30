# Archive Report: muninn-short-term-0-9

**Date**: 2026-12-30

## Acceptance gate

| Report | Verdict | Blocking findings |
|---|---|---|
| `verify-report.md` | PASS WITH WARNINGS (17/17 scenarios, 17/17 tasks) | None |
| `qa-report.md` | PASS WITH WARNINGS (7/7 acceptance scenarios) | None; P3 F-1 depends on E3 |

## Specs synced

| Domain | Action | Details |
|---|---|---|
| `muninn-short-term` | Created | New domain; full spec copied to `.agents/sdd/specs/muninn-short-term/spec.md` (9 requirements, 17 scenarios) |

## Warnings carried forward

- E3: `extraction_drops`, deferred entity embeddings (`generate_embeddings=False`, `generate_entity_embeddings_batch`)
  and extractor settings in the SDK.
- `ShortTermMemory.__init__` stays open, because upstream's extractor, ontology and resolver parameters are wired
  through `MemoryClient`.

## Next

E3: extraction, resolution and enrichment (resumes `muninn-extraction-resolution-enrichment`).

## Addendum: PR #974 review follow-up (2026-12-30)

The reports above record the state at archive time. The CodeRabbit review on PR #974 changed the following, each with
a test:

- **Test names.** The two live tests now run as one, `short_term_0_9_live_scenarios`, under a single fixture setup
  (`window_index_and_timestamp`, then `extraction_backfill_isolation_and_users`). The Coverage CI job gets a dedicated
  `shortterm` service (`MUNINN_SHORT_TERM_0_9_URI`), because `connect_fresh` needs an empty database.
- **Users tests.** They move from an inline module to the `tests/users.rs` target. The overlay links follow both
  changes.
- **Backfill count.** `generate_embeddings_batch` counts only messages it updated (a message deleted mid-backfill
  is not counted). Progress still reports handled messages. Test: `backfill_counts_only_messages_it_updated`.
- **Append order.** Session extraction and backfill read unindexed (pre-E2) messages before indexed ones. Before,
  Neo4j sorted `null` last. A live assertion covers it.
- **Window size.** The extraction window size uses `saturating_mul`, so a huge `max_concurrency` cannot panic.
- **Kept upstream behavior.** `upsert_user` with an empty map keeps the stored attributes, as upstream does. The port
  doc, spec and SDK guide now say so, and a live assertion pins it.
