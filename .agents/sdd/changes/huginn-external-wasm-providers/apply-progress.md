# Apply Progress: huginn-external-wasm-providers

## Current remediation — CLI disclosure and persisted-provider diagnostic

The two new CLI expectations were tested against the original implementation before the final
implementation was reapplied:

| Behavior                                                      | RED                                                                                                                                                                                                                                                                                              | GREEN                                                                                                                                                                                |
|---------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Help discloses the full guest/host data boundary              | `cargo test --locked -p huginn --features experimental-wasm --test wasm_providers provider_cli_help_discloses_guest_visible_conversation_data -- --exact --nocapture` failed because help omitted `conversation messages`; after the first fix, it failed again because help omitted `endpoint`. | The same command passed after adding both the guest-visible data and host-only exclusion disclosures.                                                                                |
| Missing persisted external provider gives an actionable error | `cargo test --locked -p huginn --features experimental-wasm --test wasm_providers persisted_external_provider_is_not_loaded_without_explicit_component -- --exact --nocapture` failed with the generic `No model configured` error.                                                              | The same command passed after detecting the selected unavailable adapter and reporting explicit component loading instructions. The test also confirms no inference request is made. |

The implementation was first applied before running RED. To restore the test-first cycle, only those
two implementation changes were removed, the failures above were observed, and the changes were
reapplied. This initial ordering deviation is recorded and is not represented as a clean first-pass
TDD cycle.

## Runtime characterization

The following tests characterize already-implemented runtime behavior; they passed without changes
to runtime production logic:

- `wasm_provider_keeps_tool_fragments_isolated_between_interleaved_streams` verifies independent
  tool-call state across interleaved streams.
- `wasm_provider_stops_after_aggregate_decoder_output_limit` verifies the compact-event decoder
  amplification limit, no later deltas, and local HTTP body closure after propagation. It connects
  a second provider, asserts that the alternate endpoint receives no request, and verifies that the
  selected primary provider remains unchanged.
- `guest_load_enforces_confirmed_memory_fuel_yield_and_call_limits` now checks a guest that grows to
  exactly 64 MiB and a separate guest that attempts one additional 64 KiB page.

The `wasm_provider` integration target passed 33/33 tests. The CLI target passed 7/7 tests with
`experimental-wasm` and 2/2 without the feature.

## Final validation

- `just huginn-wasm-test` passed after the alternate provider was connected, including runtime outline (16/16), output validation (9/9), provider runtime (33/33), Huginn outline (5/5), provider CLI
  with feature (7/7), provider CLI without feature (2/2), and the architecture check.
- `cargo fmt --all -- --check` passed.
- `cargo clippy --locked -p huginn-runtime -p huginn --features experimental-wasm --all-targets -- -D warnings` passed.
- `git diff --check` passed.
- Markdownlint passed for the changed authoring/inference docs, ADR index and ADR-0021, task list,
  and this apply-progress artifact (0 issues).

## Historical TDD limitations

- Slice 1 task 1.10 explicitly records that the symlink-path RED was observed after the initial
  loader implementation had started. This is an ordering deviation.
- Slice 2 task notes record RED→GREEN for CR-only SSE framing, host Bearer auth, and direct stream
  cancellation. Request/quota tests existed before the resumed Slice 2 work and were treated as
  characterization; no new RED was claimed for those tests.
- Slice 3's earlier explicit-load test was reported RED→GREEN in the prior session, but its RED
  output was not persisted. Other lifecycle tests are characterization of pre-existing runtime
  behavior.

This artifact records available evidence and known deviations. It does not claim complete TDD
compliance for the entire change; `sdd-verify` must retain that limitation in its audit.
