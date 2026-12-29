# Archive Report: muninn-parity-0-9-foundation

**Date**: 2026-12-29

## Acceptance gate

| Report | Verdict | Blocking findings |
|---|---|---|
| `verify-report.md` | PASS WITH WARNINGS (31/31 tasks, 26/26 spec scenarios) | None |
| `qa-report.md` | PASS WITH WARNINGS (27/27 acceptance scenarios) | None; two P3 deferrals to E16 |

## Specs synced

| Domain | Action | Details |
|---|---|---|
| `muninn-parity-gate` | Created | New domain; full spec copied to `.agents/sdd/specs/muninn-parity-gate/spec.md` |
| `muninn-parity-inventory` | Created | New domain; full spec copied to `.agents/sdd/specs/muninn-parity-inventory/spec.md` |

## Warnings carried forward

- `ci-muninn-parity` is not run by CI. It lives in the `parity` group because CI does not fetch the pinned
  checkouts (QA F-1). E16 wires it in and switches it to `enforce`.
- The oracle image, `requirements-oracle.txt` and `coverage.yaml` remain at 0.8.0 (QA F-2, deferred to E16).
- Open issues #942 and #943 (latent live Neo4j failures) and the open or blocked changes left by triage, listed in
  `qa-report.md` QA-27.
- No curated `no_aplica` rules yet. Measured parity is a 7.0% baseline, not a parity claim.

## Next

E1: `muninn-sdk` (Rust SDK crate with the Bolt backend).
