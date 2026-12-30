# Archive Report: muninn-sdk

**Date**: 2026-12-29

## Acceptance gate

| Report | Verdict | Blocking findings |
|---|---|---|
| `verify-report.md` | PASS WITH WARNINGS (16/16 tasks and spec scenarios) | None |
| `qa-report.md` | PASS WITH WARNINGS (13/13 acceptance scenarios) | None; P2 F-1 fixed and re-tested, P3 F-2 is an environment limitation |

## Specs synced

| Domain | Action | Details |
|---|---|---|
| `muninn-sdk` | Created | New domain; full spec copied to `.agents/sdd/specs/muninn-sdk/spec.md` (9 requirements, 16 scenarios) |

## Warnings carried forward

- Real remote and MiniLM embedders were not exercised through the SDK (QA F-2); revisit with E4.
- `secret.rs` and `error.rs` have no recorded RED run (verify warning).
- The live `schema_vectors` target fails `concurrent_schema_setup_requires_equivalent_schema` on `main` as well;
  this is pre-existing and not caused by E1.

## Next

E2: short-term memory deltas of 0.9.0 (`Message.index`, `timestamp`, `search_messages` session scoping, the
`get_conversation(limit)` window, batch concurrency, `extraction_drops`, users).
