# Archive Report: muninn-providers-0-9

- Change: `muninn-providers-0-9` (Muninn parity epic E4, LLM and embedding providers)
- Archived: 2027-01-01
- Branch: `feat/muninn-parity-e4-providers`

## Acceptance Gate

| Report | Verdict | Blocking findings |
|---|---|---|
| `verify-report.md` | PASS WITH WARNINGS | none; P2-1 accepted as a deviation in `apply-progress.md`, P3-1..P3-4, S-1 and S-2 fixed (follow-up addendum) |
| `qa-report.md` | PASS WITH WARNINGS after the re-test (original run FAIL on F-1) | none; F-1 and F-4 fixed, F-2 and F-3 documented (re-test addendum) |

Untested scope, accepted as warnings: live Bedrock and Vertex AI services, a binary built with the cloud
features, Vertex through settings with a real token, `just ci-local`, and `bazel test` runs (generation and
inventory were checked).

## Specs Synced

| Domain | Action | Details |
|---|---|---|
| `muninn-llm-providers` | Created | 15 requirements |
| `muninn-cloud-providers` | Created | 8 requirements |
| `muninn-embedding-providers` | Created | 5 requirements |
| `muninn-sdk` | Updated | 5 modified (environment settings, not-implemented settings, secrets, typed errors, embedder factory), 4 added (shorthand strings, LLM settings, client usage, binary embedding flags) |

## Archive Contents

- `exploration.md`, `proposal.md`, `design.md`, `tasks.md` (56 of 56 complete)
- `specs/` (4 delta specs)
- `apply-progress.md`, `verify-report.md`, `qa-report.md`, `archive-report.md`, `state.yaml`

## Outcome

Measured parity with agent-memory 0.9.0 goes from 17.7% to 22.3% (459 of 2057 rows). Divergences D-1..D-29
are listed in `docs/muninn/providers.md`.
