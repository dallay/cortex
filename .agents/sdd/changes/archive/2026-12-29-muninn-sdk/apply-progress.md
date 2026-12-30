# Apply progress: muninn-sdk (E1)

## TDD evidence

| Task | RED | GREEN |
|---|---|---|
| 1.2–1.3 `secret.rs`, `error.rs` | The tests were written with the modules; there was no prior failing run | 7/7 pass |
| 2.1–2.2 `settings.rs` | 13 tests against a stub returning defaults: 5 failed (defaults, honored variables, case-insensitive variables, invalid values, `from_dict`) | 20/20 pass after the implementation and the empty-section fix |
| 3.1–3.2 `embedding.rs` | Not applicable: moved behavior; the six tests mirror the binary's existing embedder tests, which stayed green as the regression guard | 6/6 pass |
| 3.3 `apps/muninn` refactor | — | `cargo test -p muninn`: all targets pass (36 binary unit tests) |
| 4.2–4.3 live client | `tests/bolt_client.rs` failed to compile: unresolved `MemoryClient`, `Backend`, `AddMessageOptions`, `model` | 4/4 pass, including `client_round_trip_over_bolt` against a disposable `neo4j:5.26-community` (29.5 s) |
| 4.4 doctests | — | 2/2 pass (`no_run` quick start compiles; redaction example runs) |

## Decisions during apply

- `from_dict` validates section names before their fields, so an empty unknown section (`{"schema": {}}`) is rejected.
  This was found by the RED run.
- The live test uses one container for the whole lifecycle (zero stats, write, read, stats, close) to keep the run
  under a minute. The design table was updated to match.
- Three exception rows are `parcial`, not `implementado`: upstream `NotSupportedError`, `ValidationError` and
  `RateLimitError` carry structured fields that `SdkError` does not mirror.
- The client re-exports the application tier types and `muninn_core::model`, so SDK users need no other Muninn crate.

## Checks

- `cargo test -p muninn-sdk`: 28 unit, 4 integration (live Neo4j), 2 doctests.
- `cargo test -p muninn`, `cargo test -p muninn-core -p muninn-neo4j --lib`: pass.
- `cargo clippy -p muninn-sdk -p muninn -p muninn-neo4j -p muninn-core --all-targets -- -D warnings`: clean.
- `just ci-muninn-parity`: exit 0; measured parity 7.7% (159/2057).
- `check-repo-invariants.py`, `check-workspace-deps.py`, markdownlint: clean.
