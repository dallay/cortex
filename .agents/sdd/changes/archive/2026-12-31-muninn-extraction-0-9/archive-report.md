# Archive Report: muninn-extraction-0-9

**Date**: 2026-12-31

## Acceptance gate

| Report | Verdict | Blocking findings |
|---|---|---|
| `verify-report.md` | PASS WITH WARNINGS (30/30 scenarios, all tasks) | None; three warnings fixed with regression tests |
| `qa-report.md` | PASS WITH WARNINGS (17/17 acceptance checks) | None; P2 F-1 and P3 F-3 fixed after QA, P3 F-2 documented |

## Specs synced

| Domain | Action | Details |
|---|---|---|
| `muninn-extraction` | Created | `.agents/sdd/specs/muninn-extraction/spec.md` (10 requirements, 14 scenarios) |
| `muninn-resolution` | Created | `.agents/sdd/specs/muninn-resolution/spec.md` (8 requirements); the delta's one MODIFIED requirement (surface keys format) had no base spec and is kept as a requirement |
| `muninn-enrichment` | Created | `.agents/sdd/specs/muninn-enrichment/spec.md` (5 requirements, 6 scenarios) |

The superseded 0.8.0-era change `muninn-extraction-resolution-enrichment` is archived alongside this one.

## Warnings carried forward

- No test for the equal-score tie-break, or for an ontology drop through `extract_entities_from_session`.
- The opt-in GM-H4 harness still declares `gm06-no-fuzzy-fallback`; update its contract before the next re-run
  (`docs/muninn/h4-measurement.md`).
- The `muninn` binary starts no background enrichment worker; only the SDK does.
- LLM structured output and LLM settings (E4); GLiNER2 and spaCy model settings stay with their sidecars.
- Measured parity: 17.7% of 2057 rows (from 8.6% after E2).

## Next

E4: embeddings and LLM providers.
