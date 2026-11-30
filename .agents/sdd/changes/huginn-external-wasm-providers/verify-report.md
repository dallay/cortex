# Verification Report — Current Rerun

**Change**: `huginn-external-wasm-providers`\
**Version**: WIT contract `huginn:external-providers/provider@0.1.0`\
**Date**: 2026-11-30\
**Verification status**: `partial`\
**Verdict**: `FAIL`

## Executive summary

This rerun inspected the current proposal, delta spec, design, tasks, apply progress, prior report, state, implementation, and tests. The current CLI disclosure and the aggregate-overflow no-fallback test pass; all focused tests, the runtime library suite, the feature-enabled build, and applicable format/lint checks passed. Verification still fails because the recorded implementation-before-RED and missing RED evidence violate the mandatory TDD requirement; do not proceed to QA or archive.

### Completeness

| Metric | Value |
|---|---:|
| Tasks total | 27 |
| Tasks complete | 27 |
| Tasks incomplete | 0 |

All 27 checkboxes in `tasks.md` are complete (12 in Slice 1, 7 in Slice 2, and 8 in Slice 3). `state.yaml` remains `current_phase: apply`, lists `explore`, `propose`, `spec`, `design`, `tasks`, and `apply` as completed, and has `next: verify`; it does not mark this failed verification complete. No state or task changes were made.

### Build, tests & artifact checks

**Build**: PASS

```text
Command: cargo build --locked -p huginn --features experimental-wasm
Exit code: 0
Output: Compiling huginn v0.0.1; Finished `dev` profile in 2.95s.
```

**Focused tests**: PASS; 78 tests passed across the recipe targets, with no failures or ignored tests.

```text
Command: just huginn-wasm-test
Exit code: 0
```

| Target | Result |
|---|---:|
| `huginn-rust-outline-component` outline integration | 6 passed |
| `huginn-runtime` `wasm_outline` | 16 passed |
| `huginn-runtime` `wasm_output_validation` | 9 passed |
| `huginn-runtime` `wasm_providers` | 33 passed |
| `huginn` `wasm_outline` | 5 passed |
| `huginn` `wasm_providers` with `experimental-wasm` | 7 passed |
| `huginn` `wasm_providers` without `experimental-wasm` | 2 passed |
| `just huginn-architecture` | Passed, including negative control |

The provider test output includes `provider_cli_help_discloses_guest_visible_conversation_data`, `persisted_external_provider_is_not_loaded_without_explicit_component`, and `wasm_provider_stops_after_aggregate_decoder_output_limit`; each passed.

**Additional real execution**:

| Command | Result |
|---|---|
| `cargo test --locked -p huginn-runtime --features experimental-wasm --lib` | Exit 0; 95 passed, 0 failed, 0 ignored. Includes loader symlink/path tests and provider quota helper tests. |
| `cargo fmt --all -- --check` | Exit 0; passed. |
| `cargo clippy --locked -p huginn-runtime -p huginn --features experimental-wasm --all-targets -- -D warnings` | Exit 0; passed with no warnings. |
| `pnpm exec markdownlint-cli2 "docs/huginn/authoring.md" "docs/huginn/inference-adapters.md" "docs/huginn/adr/README.md" "docs/huginn/adr/0021-external-wasm-provider-adapters.md" ".agents/sdd/changes/huginn-external-wasm-providers/tasks.md" ".agents/sdd/changes/huginn-external-wasm-providers/apply-progress.md"` | Exit 0; 6 files linted, 0 issues. |
| `pnpm exec markdownlint-cli2` over the same six files plus `.agents/sdd/changes/huginn-external-wasm-providers/verify-report.md` | Exit 0; 7 files linted, 0 issues. |
| `git diff --check` | Exit 0; passed. |
| `git diff --quiet -- docs/huginn/adr/0013-authorable-plugin-contract-and-loading.md docs/huginn/adr/0014-builtin-providers-and-turn-scoped-model-routing.md` | Exit 0; historical ADR-0013 and ADR-0014 are unchanged. |

**Coverage**: Not configured; `.agents/sdd/config.yaml` has no `testing.coverage_threshold`.

**Runner evidence**: `.agents/sdd/quality-runner.json` is absent. This is an explicit `fallback` limitation; the local commands above are real execution, not deterministic runner enforcement.

**Not run**: Full-workspace CI and independent acceptance QA were not run. QA is outside this verification phase and is blocked by the critical TDD finding. The initial worktree inspection showed existing changes in source, tests, docs, tasks, and configuration; this verification left them unchanged and modified only this report.

### Spec compliance matrix

`COMPLIANT` means the relevant runtime test or artifact check passed. `PARTIAL` means passing evidence covers only part of the scenario. `FAILING` records a known violation of a normative requirement.

| Requirement / scenario | Evidence / validation | Result |
|---|---|---|
| R1-S1 — Load explicitly selected component and publish static models before use. | `selected_component_publishes_its_static_provider_models`; CLI restoration tests; `just huginn-wasm-test`. | COMPLIANT |
| R1-S2 — Reject duplicate provider ID without replacement, network request, or partial publication. | `provider_catalog_collision_does_not_replace_the_existing_adapter` verifies rejection and existing adapter preservation; no listener asserts zero network use. | PARTIAL |
| R1-S3 — Reject unsupported commands and disabled feature before load/network. | `provider_component_option_is_unavailable_without_experimental_feature` passes; unsupported-command branch has no dedicated passing test. | PARTIAL |
| R2-S1 — Reject symlink in an ancestor directory. | `wasm::engine::tests::component_loading_rejects_symlink_ancestor` passes in the 95-test runtime library suite. | COMPLIANT |
| R2-S2 — Reject symlink as the final component. | `wasm::engine::tests::component_loading_rejects_symlink_final_component` passes in the 95-test runtime library suite. | COMPLIANT |
| R3-S1 — Reject incompatible imports, exports, or WIT version before publication/network. | `loader_rejects_incompatible_worlds_and_accepts_only_provider_exports` passes. | COMPLIANT |
| R3-S2 — Keep endpoint, API key, workspace path, and host authorization out of guest inputs. | `wasm_provider_request_uses_canonical_wire_json_without_host_secrets`, host Bearer test, and source decoder input path. | COMPLIANT |
| R3-S3 — Valid component load and publication cause no HTTP request. | Loader and catalog tests pass; no successful-load test uses a listener to assert zero requests. | PARTIAL |
| R4-S1 — Accept descriptor at exactly 64 KiB. | `metadata_accepts_inclusive_descriptor_and_catalog_limits`. | COMPLIANT |
| R4-S2 — Accept and publish exactly 1024 models. | `metadata_accepts_inclusive_descriptor_and_catalog_limits`. | COMPLIANT |
| R4-S3 — Accept 256-byte IDs and visible name without truncation. | `metadata_accepts_inclusive_descriptor_and_catalog_limits`. | COMPLIANT |
| R4-S4 — Reject descriptor/model/ID/name limits at +1. | `metadata_rejects_values_outside_the_contract`. | COMPLIANT |
| R4-S5 — Reject malformed, duplicate, control, unsupported, or contradictory metadata/auth. | `metadata_rejects_values_outside_the_contract`; `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket`. | COMPLIANT |
| R5-S1 — Combine valid route with endpoint, preserve origin, disable redirects. | Relative-route origin test, route grammar test, and redirect test pass. | COMPLIANT |
| R5-S2 — Allow HTTP only for literal loopback with explicit opt-in. | `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket`. | COMPLIANT |
| R5-S3 — Reject traversal, URL syntax, and routes over 512 bytes before connect. | `relative_route_grammar_is_validated_before_any_socket_is_opened` covers adversarial routes. | COMPLIANT |
| R5-S4 — Accept 512-byte route and reject 513 bytes. | Route grammar test exercises `max-route` and `overlong-route`. | COMPLIANT |
| R6-S1 — Send required API key only as host Bearer auth. | `wasm_provider_sends_api_key_as_bearer_auth_from_the_host`; guest request test excludes the secret. | COMPLIANT |
| R6-S2 — Reject missing required API key before HTTP without credential disclosure. | `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket`. | COMPLIANT |
| R6-S3 — Use `None` without auth header and ignore optional secret material. | Pinning with optional secret passes before a socket is opened; no HTTP assertion checks that the header is absent. | PARTIAL |
| R7-S1 — Serialize canonical model/messages/images/tools/results and exclude host-only fields. | `wasm_provider_request_uses_canonical_wire_json_without_host_secrets`. | COMPLIANT |
| R7-S2 — Accept request and encoded body independently at exactly 24 MiB. | Exact request integration test and encoded-body limit unit test pass. | COMPLIANT |
| R7-S3 — Reject each 24 MiB payload at +1 before guest/HTTP as applicable. | Oversized request no-network test and encoded-body limit unit test pass. | COMPLIANT |
| R8-S1 — Accept 16 MiB HTTP response with exactly 16384 data events incrementally. | HTTP-byte and event-count helpers pass exact-boundary tests separately; no integration fixture combines both stream maxima. | PARTIAL |
| R8-S2 — Accept decoder outputs totaling exactly 16 MiB, independent of HTTP input. | Aggregate helper exact-boundary test passes; no full-stream exact-limit integration test. | PARTIAL |
| R8-S3 — Accept exact 1 MiB SSE input event and decoded output event. | SSE input and decoded output event helper tests pass exact/+1. | COMPLIANT |
| R8-S4 — Reject stream quota +1, stop, return safe error, reject later deltas, and do not fallback. | Helpers cover quota arithmetic; aggregate integration covers error, local body closure, no later deltas, and alternate-provider behavior, but not every quota end-to-end. | PARTIAL |
| R8-S5 — Reject aggregate at exactly 16 MiB + 1 before exposing that event. | Helper exact/+1 passes; integration crosses the aggregate with repeated near-1-MiB outputs, not an exact one-byte crossing. | PARTIAL |
| R8-S6 — Reject compact SSE amplification beyond 16 MiB decoder output. | `wasm_provider_stops_after_aggregate_decoder_output_limit` exercises compact events and observes the aggregate error. | COMPLIANT |
| R8-S7 — Abort local SSE, cancel pending guest work, reject later deltas on aggregate overflow. | Aggregate integration asserts local body closure and no later deltas; it does not cross the quota while a guest call is pending. | PARTIAL |
| R8-S8 — Do not fall back to another provider after aggregate overflow. | Aggregate integration connects a second provider at an independent local server, asserts its request counter stays zero, and confirms selection remains `fixture-provider`. | COMPLIANT |
| R9-S1 — Assemble tool fragments before emitting one validated call. | `wasm_provider_assembles_tool_call_fragments_before_emitting_calls` passes. | COMPLIANT |
| R9-S2 — Preserve cumulative usage and complete only on valid finish. | Usage and normal stream tests pass. | COMPLIANT |
| R9-S3 — Accept `[DONE]` or EOF only after valid finish; complete once. | Normal stream test covers finish then `[DONE]`; valid finish followed by EOF is not directly tested. | PARTIAL |
| R9-S4 — Reject missing/unknown/duplicate finish, post-finish data, and incomplete tool fragments. | Duplicate terminator and unknown-delta tests pass; the full set of invalid finish/post-finish/incomplete-fragment cases is not covered. | PARTIAL |
| R9-S5 — Isolate tool-call state across interleaved streams. | `wasm_provider_keeps_tool_fragments_isolated_between_interleaved_streams` passes and asserts independent completed calls. | COMPLIANT |
| R9-S6 — Reject invalid SSE JSON, decoded output over 1 MiB, and invalid typed deltas before exposure. | Unknown decoded fields and output-budget helper tests pass; malformed SSE and all invalid delta classes are not covered end-to-end. | PARTIAL |
| R10-S1 — Apply memory/fuel/yield/concurrency/deadline/component limits. | Resource-limit test exercises fuel, yield, memory, timeout and component size; explicit concurrent-call exclusion test is absent. | PARTIAL |
| R10-S2 — Permit exactly 64 MiB guest memory and reject growth beyond it. | `guest_load_enforces_confirmed_memory_fuel_yield_and_call_limits` accepts the 64 MiB fixture and rejects a guest attempting one additional 64 KiB page. | COMPLIANT |
| R10-S3 — Accept 16 MiB component and reject 16 MiB + 1 before loading. | `component_file_size_limit_is_inclusive` passes exact and +1 fixtures. | COMPLIANT |
| R10-S4 — Distinguish guest deadline from compilation deadline and document residual CPU risk. | Source uses `spawn_blocking`; design, ADR-0021, and docs record no hard compilation CPU/time limit. | COMPLIANT |
| R10-S5 — Bound total HTTP/stream duration and reject invalid timeout before request. | Total-timeout and timeout-range tests pass. | COMPLIANT |
| R10-S6 — Test all numeric quotas at exact/+1, including memory, IDs, names, routes, and component. | Exact/+1 tests cover descriptor, request/body, event/output/HTTP/aggregate helpers, IDs/names, route, memory growth, and component size. | COMPLIANT |
| R10-S7 — Accept timeout 1 and 3600; reject 0 and 3601. | `wasm_provider_timeout_configuration_accepts_only_one_to_3600_seconds` passes all four values. | COMPLIANT |
| R11-S1 — Cancel HTTP/guest work locally without claiming remote cancellation. | HTTP cancellation, non-cooperative guest decode, cancellation tests, and docs pass. | COMPLIANT |
| R11-S2 — Revoke generation without late deltas, adoption, or fallback. | `unloading_wasm_provider_cancels_stream_and_does_not_adopt_reloaded_generation` passes. | COMPLIANT |
| R11-S3 — Sanitize transport and guest errors. | HTTP status, non-SSE, and unknown decoded delta tests pass without exposing arbitrary response/guest content. | COMPLIANT |
| R11-S4 — Keep provider transport tests on loopback. | Inspected provider fixtures bind `127.0.0.1`; focused suite passes. | COMPLIANT |
| R12-S1 — Require explicit load for persisted provider and return actionable error without auto-load/fallback. | `persisted_external_provider_is_not_loaded_without_explicit_component` asserts the actionable instruction and no HTTP request; RED/GREEN is recorded in `apply-progress.md`. | COMPLIANT |
| R12-S2 — Preserve explicit static configuration priority. | `explicit_static_configuration_wins_over_persisted_external_provider` passes. | COMPLIANT |
| R12-S3 — Keep `auth login`, discovery, and automatic installation out of scope. | CLI source limits use to chat/run/resume and contains no auto-discovery/install path; no dedicated auth-login/discovery CLI test. | PARTIAL |
| R12-S4 — Disclose guest-visible/host-withheld data in help/docs; preserve ADR history. | CLI help test asserts conversation messages, images, tool definitions/results, provider responses, endpoint/credentials/workspace/authorization/host capabilities, and “do not receive”; docs disclose the boundary; ADR diff check passes. | COMPLIANT |
| R13-S1 — Demonstrate RED → GREEN → REFACTOR before each behavior implementation. | `apply-progress.md` records implementation-before-RED for Slice 1 task 1.10 and the initial CLI fixes, pre-existing Slice 2 request/quota characterization, and missing persisted RED output for earlier Slice 3 explicit-load work. | FAILING — CRITICAL |
| R13-S2 — Cover positive, exact-boundary, +1, malformed, cancel/revoke, and no-fallback cases as applicable. | Many cases pass, including the latest alternate-provider overflow case; combined exact stream boundaries, pending-guest overflow cancellation, and other listed composite cases remain partial. | PARTIAL |

**Compliance summary**: 38/54 scenarios compliant; 15/54 partial; 1/54 failing. The current help disclosure and alternate-provider no-fallback scenario are compliant. Historical TDD ordering/evidence remains the sole critical finding.

### Correctness (static source-to-spec evidence)

| Requirement area | Status | Evidence |
|---|---|---|
| Explicit loading/catalog lifecycle | Implemented | Feature-gated flag and command checks in `apps/huginn/src/main.rs`; provider registers through the existing catalog; tests cover publication, explicit restore, and static precedence. |
| Secure component file loading | Implemented for supported macOS/Linux | `engine::load_component_bytes` uses descriptor-relative no-follow traversal, validates a regular file, and reads at most 16 MiB + 1; runtime library tests cover ancestor, pre-`..`, and final symlinks. Non-Unix targets fail closed. |
| Isolated WIT contract | Implemented | Versioned provider WIT; component validation rejects imports and incompatible/missing/additional exports. |
| Metadata, route, auth, canonical request | Implemented | Host-side validation and explicit size limits are present; tests cover metadata, route attacks, Bearer auth, canonical content, and request quotas. |
| Host SSE and decoder validation | Implemented structurally | Incremental body stream, separated quotas, finish/tool/usage validation, per-stream decoder state, and aggregate budget are present; composite test gaps are listed in the matrix. |
| WASM resource limits and lifecycle | Implemented structurally | Limited stores, shared single-slot semaphore, fuel/yield/memory bounds, deadlines, cancellation, and generation revocation are present; explicit concurrency test remains absent. |
| CLI trust disclosure and persisted selection | Implemented | `Cli` help text now states both guest-visible and host-withheld data; persisted missing provider produces an actionable explicit-load diagnostic. Both current CLI tests pass. |
| TDD evidence | Non-compliant | `apply-progress.md` preserves historical ordering deviations and missing RED evidence; `.agents/sdd/config.yaml` sets `strict_tdd: true`. |

### Coherence (design)

| Design decision | Followed? | Notes |
|---|---|---|
| Separate versioned, import-free provider WIT; do not extend tools/hooks | Yes | WIT and component validation match. |
| Reuse `ProviderAdapter`, catalog, generation, turn pinning, and revocation | Yes | Existing registration/lifecycle contracts are used; collision and revocation tests pass. |
| Keep endpoint, TLS/HTTP, redirects, and credentials host-side | Yes | Host transport and Bearer injection are used; current CLI help and documentation state the boundary. |
| Canonical requests, independent quotas, incremental SSE, per-stream decoder state | Yes, with partial integrated test coverage | Implementation matches design; matrix lists remaining combined-boundary and pending-call test gaps. |
| Descriptor-relative, no-follow component path traversal | Yes for supported macOS/Linux | Source and runtime tests cover symlink ancestors, `..`, final symlink, regular file, and size bounds. |
| Compile validated bytes on `spawn_blocking`; do not claim a compile deadline | Yes | Source, design, ADR-0021, and docs record no hard CPU/time limit. |
| Preserve static configuration priority; do not auto-load persisted component | Yes | CLI tests cover precedence, explicit restore, and actionable unavailable-provider behavior. |

The inspected implementation follows the design’s host/guest boundary and existing provider seam. No implementation mismatch was found in the latest remediation.

### TDD compliance audit

| Metric | Finding |
|---|---|
| TDD applicability | Required for all changed business/product behavior; documentation-only edits are not behavior changes. |
| RED → GREEN → REFACTOR evidence | Partial and non-compliant for the complete change; not confirmed for each behavior task. |
| Behavior-preserving characterization | Slice 2 request/quota tests were pre-existing characterization and provide no new RED evidence for those cases. |
| Persisted evidence | `apply-progress.md` records current RED/GREEN results and historical deviations; it does not prove a clean first-pass TDD sequence or a complete refactor phase. |
| Configuration | `strict_tdd: true`; this is mandatory and is not an opt-out. |

The current help test’s RED run is recorded after removing the host-exclusion sentence: it exited 101 because the help omitted `endpoint`; restoring the sentence made the test pass (1/1). The persisted-provider diagnostic has recorded RED/GREEN evidence; the RED observed the generic `No model configured` error, and the passing test asserts the actionable instruction and no inference request. However, the initial implementations of both current fixes preceded RED, were removed, and were reapplied after RED. This does not erase the ordering deviation. Separately, Slice 1 task 1.10 records RED after implementation had started; Slice 2 request/quota tests were pre-existing characterization; and the earlier Slice 3 explicit-load RED output is not persisted. These historical facts are critical under the spec and cannot be waived by the latest passing tests.

### Issues found

#### CRITICAL

1. **CRIT-TDD-01 — Mandatory TDD ordering/evidence is violated or unavailable for the full change.** The records above document implementation-before-RED in Slice 1 and the initial current CLI attempts, pre-existing Slice 2 characterization, and missing earlier Slice 3 RED output. `strict_tdd: true` and spec R13 require RED before implementation. Passing current tests do not clear this finding.

#### WARNING

1. Partial composite coverage remains for unsupported CLI-command rejection; no-network assertions during successful load/collision; actual no-auth request header absence; combined HTTP/event maxima; exact aggregate 16 MiB and +1 through full inference; pending-guest cancellation during aggregate overflow; valid finish followed by EOF; the full malformed/post-finish/incomplete-tool matrix; explicit guest-call concurrency exclusion; and auth-login/discovery exclusion.
2. No deterministic quality runner or configured coverage threshold exists. The local execution evidence does not establish runner enforcement or coverage compliance.
3. Full-workspace CI and independent acceptance QA were not run. QA and archive remain blocked by the critical finding.

**SUGGESTION**: None. No new fixable functional gap was found in this rerun.

### Verdict

**FAIL** — Current CLI disclosure, persisted-provider diagnostic, and alternate-provider no-fallback behavior pass. All executed build/test/artifact checks pass, but the recorded mandatory TDD deviations remain critical. Do not proceed to QA or archive. No further verification rerun is recommended unless the SDD owner authorizes a new remediation scope; historical ordering cannot be retroactively changed.

### Next recommendation and risks

**Next**: None. Stop before `sdd-qa` and archive; preserve the failed verdict and do not mark verification successful in `state.yaml`. Historical TDD ordering cannot be retroactively repaired or waived by this verification.

**Risks**: The change remains blocked from archive by TDD non-compliance. Remaining partial scenario coverage and the absent deterministic runner/coverage threshold are also recorded above. The implementation’s documented compile-time CPU risk and best-effort remote cancellation remain as designed, not new mismatches.

> The following snapshot is the prior verification report. It is retained for audit and superseded by the current rerun above.

## Executive summary

All 27 tasks are checked. Fresh focused tests, the runtime library suite, the feature-enabled Huginn build, formatting, Clippy, architecture validation, and historical ADR checks passed. The previous actionable-error finding is resolved, and the former runtime coverage gaps for interleaved streams, memory boundary growth, aggregate amplification, body closure, and later deltas now have passing tests. Verification still finds mandatory TDD violations recorded in `apply-progress.md`, an incomplete pre-opt-in disclosure in CLI help, and partial evidence for no-fallback behavior; do not proceed to QA or archive.

## Completeness

| Metric | Value |
|---|---:|
| Tasks total | 27 |
| Tasks complete | 27 |
| Tasks incomplete | 0 |

`tasks.md` contains 12 Slice 1 tasks, 7 Slice 2 tasks, and 8 Slice 3 tasks; all are checked. Task 1.10 records that the symlink-path RED was observed after loader implementation had started. Slice 2 records pre-existing characterization tests without new RED evidence for request/quota behavior. Slice 3 records the earlier RED output as unpersisted and says the first CLI implementation attempt preceded RED before being removed and reapplied.

`state.yaml` was read without modification. It currently has `current_phase: apply`, includes `verify` in `completed`, and sets `next: verify`; these fields do not describe a single consistent phase state. The requested rerun does not authorize changing state.

## Build, tests, and artifact checks

**Build**: PASS

```text
Command: cargo build --locked -p huginn --features experimental-wasm
Exit code: 0
Result: Finished dev profile; compiled huginn.
```

**Focused tests**: PASS; 78 tests passed in the targets below, with no failures or ignored tests.

```text
Command: just huginn-wasm-test
Exit code: 0
```

| Target | Result |
|---|---:|
| `huginn-rust-outline-component` outline integration | 6 passed |
| `huginn-runtime` `wasm_outline` | 16 passed |
| `huginn-runtime` `wasm_output_validation` | 9 passed |
| `huginn-runtime` `wasm_providers` | 33 passed |
| `huginn` `wasm_outline` | 5 passed |
| `huginn` `wasm_providers` with `experimental-wasm` | 7 passed |
| `huginn` `wasm_providers` without `experimental-wasm` | 2 passed |
| `just huginn-architecture` (including negative control) | Passed |

Additional execution:

| Command | Result |
|---|---|
| `cargo test --locked -p huginn-runtime --features experimental-wasm --lib` | Exit 0; 95 passed, 0 failed. Includes symlink/parent-path loader tests and quota helper tests. |
| `cargo build --locked -p huginn --features experimental-wasm` | Exit 0. |
| `cargo fmt --all -- --check` | Exit 0. |
| `cargo clippy --locked -p huginn-runtime -p huginn --features experimental-wasm --all-targets -- -D warnings` | Exit 0. |
| `git diff --check` | Exit 0. |
| `git diff --quiet -- docs/huginn/adr/0013-authorable-plugin-contract-and-loading.md docs/huginn/adr/0014-builtin-providers-and-turn-scoped-model-routing.md` | Exit 0; both historical ADRs are unchanged. |
| `target/debug/huginn --help` | Exit 0; lists guest-visible data categories, but omits the required statement that endpoint, credentials, and host capabilities are not passed. See `CRIT-05`. |

Markdown artifact validation:

```text
Command: pnpm exec markdownlint-cli2 "docs/huginn/authoring.md" "docs/huginn/inference-adapters.md" "docs/huginn/adr/README.md" "docs/huginn/adr/0021-external-wasm-provider-adapters.md" ".agents/sdd/changes/huginn-external-wasm-providers/tasks.md" ".agents/sdd/changes/huginn-external-wasm-providers/apply-progress.md" ".agents/sdd/changes/huginn-external-wasm-providers/verify-report.md"
Exit code: 0
Output: markdownlint-cli2 v0.24.1 (markdownlint v0.42.1); 7 files linted; 0 issues.
```

**Coverage**: Not configured. `.agents/sdd/config.yaml` has no `testing.coverage_threshold`.

**Runner evidence**: `.agents/sdd/quality-runner.json` is absent. This is an explicit `fallback` limitation: local commands were executed, but deterministic runner enforcement is not configured.

**Not run**: Full-workspace CI and independent acceptance QA were not run. The focused command from the change tasks was used; `sdd-qa` owns the separate acceptance gate. The initial `git status --short` showed pre-existing edits to product/tests and SDD inputs. This verification modified none of those; only this report is being updated.

## Spec compliance matrix

`COMPLIANT` means the applicable runtime test or artifact check passed. `PARTIAL` means a passing check covers only part of the scenario. `FAILING` means recorded implementation order violates the required outcome.

| Requirement / scenario | Evidence / validation | Result |
|---|---|---|
| R1-S1 — Load selected component and publish static models before use. | `selected_component_publishes_its_static_provider_models`; CLI restoration test; `just huginn-wasm-test`. | COMPLIANT |
| R1-S2 — Reject duplicate provider ID without replacement, network request, or partial publication. | `provider_catalog_collision_does_not_replace_the_existing_adapter` verifies collision and existing adapter preservation; no listener asserts zero network use. | PARTIAL |
| R1-S3 — Reject unsupported commands and a disabled feature before load/network. | `provider_component_option_is_unavailable_without_experimental_feature` passes; unsupported-command branch has no dedicated test. | PARTIAL |
| R2-S1 — Reject symlink ancestor. | `wasm::engine::tests::component_loading_rejects_symlink_ancestor` passes in runtime library suite. | COMPLIANT |
| R2-S2 — Reject symlink final component. | `wasm::engine::tests::component_loading_rejects_symlink_final_component` passes in runtime library suite. | COMPLIANT |
| R3-S1 — Reject incompatible imports, exports, or WIT version before publication/network. | `loader_rejects_incompatible_worlds_and_accepts_only_provider_exports` passes. | COMPLIANT |
| R3-S2 — Keep endpoint, API key, workspace path, and host authorization out of guest inputs. | `wasm_provider_request_uses_canonical_wire_json_without_host_secrets`, Bearer test, and `decode_event` source path pass. | COMPLIANT |
| R3-S3 — Valid component load and publication cause no HTTP request. | Loader and catalog are offline in source; no successful-load test asserts zero requests with a listener. | PARTIAL |
| R4-S1 — Accept descriptor at exactly 64 KiB. | `metadata_accepts_inclusive_descriptor_and_catalog_limits` passes. | COMPLIANT |
| R4-S2 — Accept and publish exactly 1024 models. | `metadata_accepts_inclusive_descriptor_and_catalog_limits` passes. | COMPLIANT |
| R4-S3 — Accept 256-byte ID and visible name without truncation. | `metadata_accepts_inclusive_descriptor_and_catalog_limits` passes. | COMPLIANT |
| R4-S4 — Reject descriptor/model/ID/name limits at +1. | `metadata_rejects_values_outside_the_contract` passes. | COMPLIANT |
| R4-S5 — Reject malformed, duplicate, control, unsupported, or contradictory metadata/auth. | `metadata_rejects_values_outside_the_contract` and `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` pass. | COMPLIANT |
| R5-S1 — Combine valid route with endpoint, preserve origin, disable redirects. | `relative_route_preserves_the_configured_endpoint_origin`, route grammar, and redirect tests pass. | COMPLIANT |
| R5-S2 — Allow HTTP only for literal loopback with explicit opt-in. | `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` passes. | COMPLIANT |
| R5-S3 — Reject traversal, URL syntax, and route over 512 bytes before connect. | `relative_route_grammar_is_validated_before_any_socket_is_opened` passes adversarial route cases. | COMPLIANT |
| R5-S4 — Accept 512-byte route and reject 513 bytes. | Route grammar test accepts `max-route` and rejects `overlong-route`. | COMPLIANT |
| R6-S1 — Send required API key only as host Bearer auth. | `wasm_provider_sends_api_key_as_bearer_auth_from_the_host`; guest request test excludes it. | COMPLIANT |
| R6-S2 — Reject missing required API key before HTTP without disclosing credentials. | `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` passes. | COMPLIANT |
| R6-S3 — Use `None` without an auth header and ignore optional secret material. | Optional material is checked during auth validation, but no HTTP request asserts the header is absent. | PARTIAL |
| R7-S1 — Serialize canonical model/messages/images/tools/results and exclude host-only fields. | `wasm_provider_request_uses_canonical_wire_json_without_host_secrets` passes for roles, image MIME types, tools/results, token limit, and forbidden fields. | COMPLIANT |
| R7-S2 — Accept request and encoded body independently at exactly 24 MiB. | Exact request integration test and encoded-body limit unit test pass. | COMPLIANT |
| R7-S3 — Reject each 24 MiB payload at +1 before guest/HTTP as applicable. | Oversized request no-network test and encoded-body unit test pass. | COMPLIANT |
| R8-S1 — Accept a 16 MiB response with exactly 16384 events incrementally. | HTTP-byte and event-count helpers pass exact-boundary tests separately; no integration fixture combines both stream maxima. | PARTIAL |
| R8-S2 — Accept multiple decoder outputs totaling exactly 16 MiB, independent of HTTP input. | Aggregate budget helper passes exact/+1; no full-stream exact-limit integration test. | PARTIAL |
| R8-S3 — Accept exact 1 MiB SSE input event and decoded output event. | SSE input and decoded output event helper tests pass exact/+1. | COMPLIANT |
| R8-S4 — Reject stream quota +1, stop, return safe error, reject later deltas, and do not fallback. | Helpers cover quota arithmetic; aggregate integration covers error/body closure/no later delta, not every quota through full inference. | PARTIAL |
| R8-S5 — Reject decoder aggregate at exactly 16 MiB + 1 before exposing that event. | Helper exact/+1 passes; integration crosses the aggregate using repeated near-1-MiB outputs, not an exact one-byte crossing. | PARTIAL |
| R8-S6 — Reject compact SSE amplification beyond 16 MiB decoder output. | `wasm_provider_stops_after_aggregate_decoder_output_limit` feeds compact events and observes the aggregate error. | COMPLIANT |
| R8-S7 — Abort local SSE, cancel pending guest work, and reject later deltas on aggregate overflow. | Aggregate test observes no later deltas and local response-body closure; it does not separately exercise a guest call pending when output crosses the quota. | PARTIAL |
| R8-S8 — Do not fall back to another provider after aggregate overflow. | Aggregate test has one configured endpoint; it does not configure or observe an alternate provider. `PinnedModel::stream` forwards to the selected inner model, but no alternate-provider behavior is exercised end-to-end. | PARTIAL |
| R9-S1 — Assemble tool-call fragments before emitting one validated call. | `wasm_provider_assembles_tool_call_fragments_before_emitting_calls` passes. | COMPLIANT |
| R9-S2 — Preserve cumulative usage and finish only on valid finish. | Usage and normal stream tests pass. | COMPLIANT |
| R9-S3 — Accept `[DONE]` or EOF only after valid finish; complete once. | Normal stream test covers finish then `[DONE]`; valid finish followed by EOF is not directly tested. | PARTIAL |
| R9-S4 — Reject missing/unknown/duplicate finish, post-finish data, and incomplete tool fragments. | Duplicate terminator and unknown-delta tests pass; the full set of invalid finish/post-finish/incomplete-fragment cases is not covered. | PARTIAL |
| R9-S5 — Isolate decoder/tool-fragment state across interleaved streams. | `wasm_provider_keeps_tool_fragments_isolated_between_interleaved_streams` passes and asserts distinct complete calls for both streams. | COMPLIANT |
| R9-S6 — Reject invalid SSE JSON, decoded output over 1 MiB, and invalid typed deltas before exposure. | Unknown decoded fields and output-budget helper tests pass; malformed SSE and all invalid delta classes are not covered end-to-end. | PARTIAL |
| R10-S1 — Apply memory/fuel/yield/concurrency/deadline/component limits. | Resource-limit test and component size test pass; no explicit concurrent-call exclusion test. | PARTIAL |
| R10-S2 — Permit exactly 64 MiB and reject one additional 64 KiB page. | `guest_load_enforces_confirmed_memory_fuel_yield_and_call_limits` loads `memory-boundary` and rejects `memory-over-limit`. | COMPLIANT |
| R10-S3 — Accept 16 MiB component and reject 16 MiB + 1 before loading. | `component_file_size_limit_is_inclusive` passes exact and +1 fixtures. | COMPLIANT |
| R10-S4 — Distinguish guest deadline from compilation deadline and document residual CPU risk. | Source uses `spawn_blocking`; design, ADR-0021, and docs record no hard compilation CPU/time limit. | COMPLIANT |
| R10-S5 — Bound HTTP/stream duration and reject invalid timeout before request. | Total-timeout and timeout-range tests pass. | COMPLIANT |
| R10-S6 — Cover every byte quota at exact and +1, including memory, IDs, names, routes, component. | Exact/+1 tests cover descriptor, request/body, event/output/HTTP/aggregate helpers, IDs/names, route, memory page growth, and component size. | COMPLIANT |
| R10-S7 — Accept timeout 1 and 3600; reject 0 and 3601. | `wasm_provider_timeout_configuration_accepts_only_one_to_3600_seconds` passes all four values. | COMPLIANT |
| R11-S1 — Cancel HTTP/guest work locally without claiming remote cancellation. | HTTP body cancellation, non-cooperative guest decode, cancellation stream tests, and docs pass. | COMPLIANT |
| R11-S2 — Revoke generation during stream without late deltas, adoption, or fallback. | `unloading_wasm_provider_cancels_stream_and_does_not_adopt_reloaded_generation` passes. | COMPLIANT |
| R11-S3 — Sanitize transport and guest errors. | HTTP status, non-SSE, and unknown decoded delta error tests pass without exposing arbitrary response/guest content. | COMPLIANT |
| R11-S4 — Keep provider transport tests on loopback. | Inspected provider fixtures bind `127.0.0.1`; focused suite passes. | COMPLIANT |
| R12-S1 — Require explicit load for persisted provider and return actionable error without auto-load/fallback. | `persisted_external_provider_is_not_loaded_without_explicit_component` asserts the actionable flag instruction and no HTTP request. | COMPLIANT |
| R12-S2 — Preserve explicit static configuration priority. | `explicit_static_configuration_wins_over_persisted_external_provider` passes. | COMPLIANT |
| R12-S3 — Keep `auth login`, discovery, and automatic installation out of scope. | Source limits flag to chat/run/resume and contains no auto-discovery/install path; no dedicated auth-login/discovery CLI test. | PARTIAL |
| R12-S4 — Disclose guest-visible and host-withheld data in help/docs; preserve ADR history. | Docs and ADR disclose both sides; help/test disclose guest-visible categories only. Historical ADR diff check passes. | PARTIAL — CRIT-05 |
| R13-S1 — Demonstrate RED → GREEN → REFACTOR before each behavior implementation. | `apply-progress.md` records task 1.10 RED after implementation started; Slice 2 request/quota characterization lacked new RED; prior Slice 3 RED output was not persisted; current CLI first implementation preceded RED, then was removed/reapplied. `strict_tdd: true`. | FAILING — CRIT-03 |
| R13-S2 — Cover positive, exact boundary, +1, malformed, cancel/revoke, and no-fallback cases as applicable. | Many cases now pass, including new runtime characterizations; combined stream boundaries and alternate-provider no-fallback remain partial. | PARTIAL |

**Compliance summary**: 36/54 scenarios compliant; 17/54 partial; 1/54 failing. The actionable diagnostic is now compliant. The former critical runtime gaps for interleaving, memory, compact-event amplification, body closure, and later deltas now have passing evidence. No-fallback remains partial because no alternate provider is present in the aggregate test.

## Correctness (static source-to-spec evidence)

| Requirement area | Status | Evidence |
|---|---|---|
| Explicit loading/catalog lifecycle | Implemented | Feature-gated flag and command scope in `apps/huginn/src/main.rs`; provider registers through existing catalog; CLI tests cover explicit restoration and static precedence. |
| Secure component file loading | Implemented on supported macOS/Linux | `engine::load_component_bytes` walks Unix paths descriptor-relative with no-follow opens, validates regular file, and reads at most 16 MiB + 1. Runtime unit tests cover ancestor, pre-`..`, and final symlinks. Non-Unix targets fail closed. |
| Isolated WIT contract | Implemented | WIT is versioned `0.1.0`; component validation rejects imports and invalid exports/version. |
| Metadata, route, auth, canonical request | Implemented | Metadata, route, connection, wire JSON, and body-size validation implement specified constraints. |
| Host SSE and decoder validation | Implemented structurally | Incremental body stream, separated quotas, finish/tool/usage validation, per-stream decoder state, and aggregate budget are present; composite test gaps are listed above. |
| WASM resource limits and lifecycle | Implemented structurally | Guest slot, store memory/fuel/yield controls, deadlines, cancellation, and generation revocation are present; explicit concurrency test remains absent. |
| CLI trust disclosure | Partial | Help lists guest-visible data but omits endpoint/credential/capability exclusions required by R12. |
| Persisted-provider error | Implemented | Missing selected provider produces actionable component-loading diagnostic before inference; passing test asserts no request. |
| TDD evidence | Non-compliant | `apply-progress.md` records implementation-before-RED and missing RED evidence; config sets `strict_tdd: true`. |

## Coherence (design)

| Design decision | Followed? | Notes |
|---|---|---|
| Separate versioned, import-free provider WIT; do not extend tools/hooks | Yes | WIT and component validation match. |
| Reuse `ProviderAdapter`, catalog, generation, turn pinning, and revocation | Yes | Existing registration/lifecycle contracts are used; collision and revocation tests pass. |
| Keep endpoint, TLS/HTTP, redirects, and credentials host-side | Yes | Host transport and Bearer injection are used; CLI help omits part of the boundary statement. |
| Canonical requests, independent quotas, incremental SSE, per-stream decoder state | Yes structurally | Implementation matches design; composite stream evidence remains partial in the matrix. |
| Descriptor-relative, no-follow component path traversal | Yes for supported macOS/Linux | Source and runtime tests cover symlink ancestors, `..`, final symlink, regular file, and size bounds. |
| Compile validated bytes on `spawn_blocking`; do not claim compile deadline | Yes | Source, design, ADR-0021, and docs record no hard CPU/time limit. |
| Preserve static configuration priority; do not auto-load persisted component | Yes | CLI tests for precedence, explicit restore, and unavailable persisted selection pass. |

No design-level implementation mismatch was found beyond the incomplete CLI disclosure. No changes were made to `huginn-core` or `huginn-application`.

## TDD compliance audit

| Metric | Finding |
|---|---|
| TDD applicability | Required for all changed business/product behavior; documentation/ADR and test-only characterization without production behavior changes are not themselves behavior implementations. |
| RED → GREEN → REFACTOR evidence | Partial and explicitly non-compliant for the complete change; not confirmed for every behavior task. |
| Behavior-preserving refactor baseline/post-refactor | N/A for Slice 3 existing provider lifecycle (`provider.rs` was not changed); this does not waive RED-before-implementation for new behavior. |
| Persisted evidence | `apply-progress.md` records compliant current RED/GREEN results and deviations; it does not establish a clean test-first sequence for the complete change. |
| Config | `.agents/sdd/config.yaml` sets `testing.strict_tdd: true` and says this setting cannot disable required evidence. No coverage threshold is configured. |

Task 1.10 says symlink RED occurred after loader implementation started. Slice 2 marks request/quota tests as pre-existing characterization without new RED evidence. Earlier Slice 3 explicit-load RED output was not persisted. The current CLI changes were first applied before RED, then removed and reapplied after RED. These records do not satisfy the spec's mandatory ordering. Passing tests and subsequent reapplication do not erase the recorded process deviation.

## Issues found

### CRITICAL (must resolve before archive)

1. **CRIT-03 — Mandatory TDD ordering was violated or cannot be proven for all behavior changes.** `apply-progress.md` records ordering deviations in Slice 1 and Slice 2, unpersisted earlier Slice 3 RED evidence, and the initial implementation-before-RED attempt for the current CLI changes. The spec requires a focused failing test before implementing each public behavior; `.agents/sdd/config.yaml` confirms `strict_tdd: true`. Passing tests do not waive this finding.
2. **CRIT-05 — CLI help gives an incomplete pre-opt-in trust disclosure.** `target/debug/huginn --help` names conversation messages, images, tool definitions/results, and provider responses, resolving the former missing guest-data disclosure. However, the help text omits that endpoint, credentials, and host capabilities are not passed. R12 requires both CLI help and docs to state what the guest can read and what it cannot receive. The help test checks only the positive data list. Documentation contains the complete boundary but does not satisfy the separate help requirement.

### WARNING (should resolve)

1. **No-fallback evidence is partial.** The aggregate test validates error and local body closure against one configured endpoint; it does not configure an alternate provider or test the router's no-fallback outcome end-to-end. `PinnedModel::stream` forwards to its pinned inner provider, but source inspection is not the required alternate-provider behavioral test.
2. Composite scenarios remain partial: unsupported CLI-command rejection; no-network assertions for successful load and collision; actual no-auth request header absence with optional secret material; exact combined HTTP/event maxima; exact aggregate 16 MiB and +1 through the full decoder stream; individual stream-quota post-error behavior; valid finish followed by EOF; all malformed/post-finish/incomplete tool cases; guest-call concurrency exclusion; and dedicated auth-login/discovery CLI exclusion.
3. There is no deterministic quality runner or configured coverage threshold. Local commands passed, but they do not establish runner enforcement or coverage compliance.
4. `state.yaml` records `verify` as both completed and next while `current_phase` remains `apply`. The state artifact was left unchanged under the verification-only boundary.

### SUGGESTION

After critical findings are resolved, add an alternate-provider integration case for aggregate overflow and expand the CLI help assertion to cover the full host/guest data boundary.

## Verdict

**FAIL** — Focused build and tests pass, and the prior actionable diagnostic plus most former CRIT-04 scenario gaps are resolved. Mandatory TDD deviations and the incomplete CLI trust disclosure remain critical. Resolve them and rerun verification before independent `sdd-qa`; do not proceed to QA or archive now.

## Previous verification report (superseded; preserved for audit)

**Change**: `huginn-external-wasm-providers`\
**Version**: N/A (WIT contract version `0.1.0`)\
**Date**: 2026-11-30\
**Verification status**: `partial`\
**Verdict**: `FAIL`

## Executive summary

All 27 listed tasks are checked, and the focused WASM tests, runtime library unit tests, feature-enabled Huginn build, formatting, Clippy, architecture, Markdown, and diff checks passed. Static and runtime evidence exposes two direct CLI contract mismatches: the persisted-provider error is not actionable, and `--help` does not disclose the guest-visible data. Required TDD evidence and several specified boundary/stream scenarios remain unproven or untested, so this change is not ready for QA or archive.

## Completeness

| Metric | Value |
|---|---:|
| Tasks total | 27 |
| Tasks complete | 27 |
| Tasks incomplete | 0 |

All checked tasks are in `tasks.md`: Slice 1 has 12, Slice 2 has 7, and Slice 3 has 8. `state.yaml` records `current_phase: apply`, `next: verify`, and `updated: 2026-11-30`. No task was changed during this verification.

## Build, tests, and artifact checks

**Build**: PASS

```text
cargo build --locked -p huginn --features experimental-wasm
exit code: 0
Finished `dev` profile; built huginn-runtime and huginn.
```

**Focused tests**: PASS; no failed or ignored tests in the reported targets.

`just huginn-wasm-test` exited 0 and ran:

| Target | Result |
|---|---:|
| `huginn-rust-outline-component` outline integration | 6 passed |
| `huginn-runtime` `wasm_outline` | 16 passed |
| `huginn-runtime` `wasm_output_validation` | 9 passed |
| `huginn-runtime` `wasm_providers` | 31 passed |
| `huginn` `wasm_outline` | 5 passed |
| `huginn` `wasm_providers` with `experimental-wasm` | 6 passed |
| `huginn` `wasm_providers` without `experimental-wasm` | 2 passed |

The recipe also ran `just huginn-architecture`, which passed, including its negative control.

Additional real execution:

| Command | Result |
|---|---|
| `cargo test --locked -p huginn-runtime --features experimental-wasm --lib` | 95 passed; 0 failed; includes the component symlink/path tests and provider quota helper tests. |
| `cargo fmt --all -- --check` | Passed. |
| `cargo clippy --locked -p huginn-runtime -p huginn --features experimental-wasm --all-targets -- -D warnings` | Passed. |
| `pnpm exec markdownlint-cli2 "docs/huginn/authoring.md" "docs/huginn/inference-adapters.md" "docs/huginn/adr/README.md" "docs/huginn/adr/0021-external-wasm-provider-adapters.md"` | 4 files linted; 0 issues. |
| `git diff --check` | Passed. |
| `git diff --quiet -- docs/huginn/adr/0013-authorable-plugin-contract-and-loading.md docs/huginn/adr/0014-builtin-providers-and-turn-scoped-model-routing.md` | Passed; both historical ADRs are unchanged. |
| `target/debug/huginn --help` | Executed successfully; output omits the required warning that the guest can read conversation, image, tool, and provider-response content. See `CRIT-01`. |

**Coverage**: Not configured. `.agents/sdd/config.yaml` has no `coverage_threshold`.

**Runner evidence**: No `.agents/sdd/quality-runner.json` exists. This is an explicit `fallback` limitation; the commands above are real local executions, not deterministic runner enforcement.

**Not run**: Full-workspace CI and independent acceptance QA were not run. `sdd-qa` owns acceptance QA; this report is the technical conformance gate only.

## Spec compliance matrix

`COMPLIANT` means the applicable runtime test or artifact check passed. `PARTIAL` means evidence covers only part of the stated scenario. `UNTESTED` means no passing test covers the behavior. `FAILING` means observed behavior contradicts the specified outcome.

| Requirement / scenario | Evidence and result |
|---|---|
| R1-S1 — Load an explicitly selected valid component and publish static models before use. | `wasm_providers::selected_component_publishes_its_static_provider_models`; CLI restoration/inference in `apps/huginn/tests/wasm_providers.rs::explicit_component_restores_persisted_provider_for_run_and_resume`. **COMPLIANT** |
| R1-S2 — Reject duplicate provider ID without replacing the existing provider, network request, or partial publication. | `wasm_providers::provider_catalog_collision_does_not_replace_the_existing_adapter` verifies rejection and preservation of the prior adapter. It does not assert the no-network condition with a listener. **PARTIAL** |
| R1-S3 — Reject unsupported commands and a disabled feature before load/network. | `provider_component_option_is_unavailable_without_experimental_feature` covers the feature-disabled case. `main.rs` rejects unsupported commands, but no passing CLI test exercises that branch. **PARTIAL** |
| R2-S1 — Reject a symlink ancestor. | `wasm::engine::tests::component_loading_rejects_symlink_ancestor` passed in the runtime library suite; local filesystem fixture. **COMPLIANT** |
| R2-S2 — Reject a symlink final file. | `wasm::engine::tests::component_loading_rejects_symlink_final_component` passed in the runtime library suite; local filesystem fixture. **COMPLIANT** |
| R3-S1 — Reject incompatible imports, exports, or WIT version before publication/network. | `wasm_providers::loader_rejects_incompatible_worlds_and_accepts_only_provider_exports` passed for host imports, extra exports, version 2, and missing provider export. **COMPLIANT** |
| R3-S2 — Keep endpoint, API key, workspace path, and host authorization out of guest codec input. | `wasm_providers::wasm_provider_request_uses_canonical_wire_json_without_host_secrets` checks the echoed canonical request for endpoint/secret/approval fields; `wasm_provider_sends_api_key_as_bearer_auth_from_the_host` verifies host-side Bearer injection. Source calls `decode-event` with only the SSE data payload. **COMPLIANT** |
| R3-S3 — A valid component load and publication cause no HTTP request. | Source keeps transport in `WasmProviderModel::stream`; loader/catalog tests pass, but no valid-load test asserts zero requests with a listening fixture. **PARTIAL** |
| R4-S1 — Accept a descriptor of exactly 64 KiB. | `wasm_providers::metadata_accepts_inclusive_descriptor_and_catalog_limits` passed with `descriptor-exact`. **COMPLIANT** |
| R4-S2 — Accept and publish exactly 1024 models. | `wasm_providers::metadata_accepts_inclusive_descriptor_and_catalog_limits` verifies catalog model count 1024. **COMPLIANT** |
| R4-S3 — Accept a 256-byte ID and visible name without truncation. | The same metadata test verifies 256-byte provider/model IDs and display name. **COMPLIANT** |
| R4-S4 — Reject descriptor/model/ID/name limits at +1. | `wasm_providers::metadata_rejects_values_outside_the_contract` covers descriptor +1, 1025 models, 257-byte IDs, and 257-byte name. **COMPLIANT** |
| R4-S5 — Reject malformed, duplicate, control-character, unsupported, or contradictory metadata/auth. | `wasm_providers::metadata_rejects_values_outside_the_contract` plus `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` cover these cases before inference. **COMPLIANT** |
| R5-S1 — Combine a valid relative route with the configured endpoint, preserve origin, and disable redirects. | `wasm::provider::tests::relative_route_preserves_the_configured_endpoint_origin`, `wasm_providers::relative_route_grammar_is_validated_before_any_socket_is_opened`, and `wasm_provider_does_not_follow_redirects` passed. **COMPLIANT** |
| R5-S2 — Allow HTTP only for literal loopback with explicit opt-in. | `wasm_providers::endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` rejects remote HTTP and loopback without opt-in and accepts HTTPS. **COMPLIANT** |
| R5-S3 — Reject traversal, URL syntax, and routes over 512 bytes before connecting. | `wasm_providers::relative_route_grammar_is_validated_before_any_socket_is_opened` covers dot/parent/empty segments, encoded traversal, `%`, backslash, slash, scheme, authority, query, fragment, non-ASCII, and overlong route. **COMPLIANT** |
| R5-S4 — Accept exactly 512 route bytes and reject 513. | The route grammar test pins a model using `max-route` and rejects `overlong-route`; the 512-byte route does not send a request. **COMPLIANT** |
| R6-S1 — Send a required API key only as host-generated Bearer auth. | `wasm_providers::wasm_provider_sends_api_key_as_bearer_auth_from_the_host` observes `Authorization: Bearer host-secret`; request codec test confirms the secret is not in canonical guest JSON. **COMPLIANT** |
| R6-S2 — Reject missing required API key before HTTP and do not disclose credentials. | `endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket` verifies missing-key pinning fails before a socket request. No secret value is present to leak in this case. **COMPLIANT** |
| R6-S3 — Use `None` auth without a header and ignore optional secret material. | The host-side auth test checks optional secret material during pinning only; it does not send a request and assert absence of the authorization header. **PARTIAL** |
| R7-S1 — Serialize canonical model/messages/images/tools/results and exclude host-only fields. | `wasm_providers::wasm_provider_request_uses_canonical_wire_json_without_host_secrets` checks roles, PNG/JPEG/WebP data URLs, tool calls/results, available tools, token count, and forbidden host fields. **COMPLIANT** |
| R7-S2 — Accept request and encoded body independently at exactly 24 MiB. | `wasm_provider_accepts_canonical_requests_of_exactly_24_mib` verifies HTTP body size; `wasm::provider::tests::encoded_body_limit_accepts_exact_size_and_rejects_one_byte_over` verifies the encoded-body validator. **COMPLIANT** |
| R7-S3 — Reject each 24 MiB payload at +1 before guest/HTTP as applicable. | `wasm_provider_rejects_canonical_requests_over_24_mib_before_network` asserts no request; the encoded-body unit test rejects +1. **COMPLIANT** |
| R8-S1 — Accept a complete 16 MiB HTTP response with exactly 16384 data events incrementally. | The unit suite separately tests `record_http_bytes` exact size and SSE data-event exact count; no end-to-end response combines these limits or proves full-stream incremental acceptance at both maxima. **PARTIAL** |
| R8-S2 — Accept multiple decoder outputs whose aggregate is exactly 16 MiB, independent of HTTP input bytes. | `wasm::provider::tests::decoded_output_stream_limit_accepts_exact_size_and_rejects_one_byte_over` exercises the budget helper over multiple outputs. It does not exercise the full stream/decoder path or compare independent HTTP and decoder budgets. **PARTIAL** |
| R8-S3 — Accept exact 1 MiB SSE data event and exact 1 MiB decoded output event. | `wasm::provider::tests::sse_data_event_limit_accepts_exact_size_and_rejects_one_byte_over` and `decoded_output_event_limit_accepts_exact_size_and_rejects_one_byte_over` passed. **COMPLIANT** |
| R8-S4 — Reject every stream quota at +1, stop stream, return safe error, reject later deltas, and do not fallback. | Unit tests exercise helper rejection for bytes, event count, event payload, and decoded output; `Content-Length` integration rejects oversized responses before body streaming. No integration test drives each excess through the inference stream and asserts all post-error properties. **PARTIAL** |
| R8-S5 — Reject decoder aggregate at exactly 16 MiB + 1 before exposing that event’s deltas, independently of HTTP bytes. | The aggregate helper rejects +1, but there is no compact-event integration fixture that exercises the stream’s decoder counter and verifies no deltas from the crossing event. **PARTIAL** |
| R8-S6 — Reject compact SSE amplification when decoder output exceeds 16 MiB. | No passing test exercises compact HTTP events that expand past the decoder aggregate limit in a real stream. **UNTESTED — CRITICAL** |
| R8-S7 — Abort local SSE and cancel pending guest work when aggregate output exceeds the limit. | No aggregate-overflow stream test checks response-body abort, pending guest cancellation, or rejection of later deltas. **UNTESTED — CRITICAL** |
| R8-S8 — Do not fall back to another provider after aggregate-output overflow. | No aggregate-overflow inference test asserts the pinned provider remains selected and no alternate provider receives a request. **UNTESTED — CRITICAL** |
| R9-S1 — Assemble tool-call fragments before emitting one validated call. | `wasm_providers::wasm_provider_assembles_tool_call_fragments_before_emitting_calls` passes with fragmented ID/name/arguments and a valid finish. **COMPLIANT** |
| R9-S2 — Preserve cumulative usage and complete only on valid finish. | `wasm_providers::wasm_provider_preserves_cumulative_usage_deltas` and `wasm_provider_stream_returns_decoded_public_deltas_over_loopback` pass. **COMPLIANT** |
| R9-S3 — Accept `[DONE]` or EOF only after a valid finish, and complete once. | The normal stream test covers valid finish followed by `[DONE]`; there is no test for valid finish followed by EOF. **PARTIAL** |
| R9-S4 — Reject missing/unknown/duplicate finish, post-finish content/tool data, and incomplete tool fragments. | The tests reject duplicate `[DONE]` terminators and unknown decoded fields, but do not cover the specified finish-reason and incomplete/post-finish cases as a group. **PARTIAL** |
| R9-S5 — Keep interleaved decoder/tool-fragment state isolated between two streams. | No passing test interleaves two streams from one component and asserts independent tool-call state. **UNTESTED — CRITICAL** |
| R9-S6 — Reject invalid SSE JSON, decoded output over 1 MiB, or invalid typed deltas before exposure. | The suite tests unknown decoded fields and the decoded-output budget helper; it does not send malformed SSE JSON through the decoder or test all invalid typed-delta forms end-to-end. **PARTIAL** |
| R10-S1 — Apply 64 MiB memory, fuel, yield, one concurrent call, 5-second call deadline, and 16 MiB component limit. | `guest_load_enforces_confirmed_memory_fuel_yield_and_call_limits` checks constants, spinning descriptor timeout, and an 80 MiB allocation failure; component exact/+1 is separately tested. No concurrent-call exclusion test exists. **PARTIAL** |
| R10-S2 — Permit exactly 64 MiB WASM memory and reject access to the first byte beyond it. | The fixture attempts an 80 MiB allocation; no passing test exercises the exact 64 MiB boundary or the offset-64-MiB access. **UNTESTED — CRITICAL** |
| R10-S3 — Accept a 16 MiB component and reject 16 MiB + 1 before loading. | `wasm_providers::component_file_size_limit_is_inclusive` passed with exact and oversized valid fixtures; the runtime library also tests the loader limit. **COMPLIANT** |
| R10-S4 — Treat the guest-call deadline as distinct from compilation deadline and document residual CPU risk. | `compile_component` runs through `spawn_blocking`; design and ADR-0021 state compilation has no hard deadline/CPU limit and record the accepted residual risk. Markdownlint passed. **COMPLIANT** |
| R10-S5 — Bound total HTTP/stream duration by configured timeout and reject invalid timeout before provider request. | `wasm_provider_total_timeout_stops_a_slow_response_stream` and `wasm_provider_timeout_configuration_accepts_only_one_to_3600_seconds` passed. **COMPLIANT** |
| R10-S6 — Test every byte quota at exact and +1, including memory, IDs, names, routes, and component. | Exact/+1 tests cover descriptor, request/body, SSE/decoder helper budgets, HTTP helper, IDs/names, route, and component. The specified 64 MiB memory exact/+1 test is absent. **PARTIAL** |
| R10-S7 — Accept timeout values 1 and 3600; reject 0 and 3601. | `wasm_provider_timeout_configuration_accepts_only_one_to_3600_seconds` passed for all four values. **COMPLIANT** |
| R11-S1 — Cancel in-flight HTTP/guest work locally and do not claim remote cancellation. | `wasm_provider_cancellation_ends_the_stream_without_later_deltas`, `wasm::provider::tests::stream_cancellation_interrupts_a_pending_response_body`, and `wasm_provider_cancellation_interrupts_non_cooperative_guest_decode` passed; docs/ADR accurately limit the claim to local work. **COMPLIANT** |
| R11-S2 — Revoke a generation during a stream without later deltas, generation adoption, or fallback. | `wasm_providers::unloading_wasm_provider_cancels_stream_and_does_not_adopt_reloaded_generation` passed. **COMPLIANT** |
| R11-S3 — Sanitize transport and guest errors. | `wasm_provider_sanitizes_unsuccessful_http_status_errors`, non-SSE/content-type tests, and `wasm_provider_rejects_unknown_decoded_delta_fields` passed without exposing supplied response/guest text. **COMPLIANT** |
| R11-S4 — Keep provider HTTP/Bearer/SSE/cancellation fixtures on loopback only. | Inspected provider test fixtures use `TcpListener` on `127.0.0.1`; focused runtime provider suite passed. **COMPLIANT** |
| R12-S1 — Require explicit component loading for persisted provider and return an actionable “provider not loaded” error without auto-load/fallback. | `persisted_external_provider_is_not_loaded_without_explicit_component` verifies no HTTP request, but asserts the generic `No model configured` error. `Config::require_model` names `HUGINN_BASE_URL`/`HUGINN_MODEL`, not `--experimental-wasm-provider`; this contradicts the required actionable provider-not-loaded outcome. **FAILING — CRITICAL** |
| R12-S2 — Preserve explicit static configuration precedence over persisted/dynamic selection. | `explicit_static_configuration_wins_over_persisted_external_provider` passed and verifies the static model, Bearer, and endpoint were used. **COMPLIANT** |
| R12-S3 — Keep `auth login`, discovery, and automatic installation out of scope. | `main.rs` rejects provider flag commands other than chat/run/resume; source has no provider-component discovery/install path. No dedicated `auth login`/discovery CLI regression test exists. **PARTIAL** |
| R12-S4 — Disclose guest-visible data in CLI help and documentation and preserve ADR history. | Authoring/inference docs and ADR-0021 disclose guest data; ADR-0013/0014 are unchanged. Actual `target/debug/huginn --help` does not warn that the guest sees conversation/images/tools/results/provider responses. **FAILING — CRITICAL** |
| R13-S1 — Persist RED → GREEN → REFACTOR evidence for every changed behavior. | `tasks.md` records some RED/GREEN work, but also says Slice 2 request/quota tests were pre-existing characterization and Slice 3 has no independent RED log or `apply-progress.md`. `git log` places runtime implementation/tests together in `300f1f9f`; same-commit history cannot establish order. The CLI test is untracked and has no history. Full required TDD evidence cannot be confirmed. **UNTESTED — CRITICAL** |
| R13-S2 — Cover positive, exact-boundary, +1, malformed, cancel/revoke, and no-fallback cases with local fixtures as applicable. | The focused tests cover many metadata/auth/route/request limits and cancellation/revocation cases, but omit the stream-level aggregate/no-fallback cases, memory exact boundary, and interleaved-stream test listed above. **PARTIAL** |

**Compliance summary**: 31/54 scenarios compliant; 15/54 partial; 6/54 untested; 2/54 failing. The failures are not obscured by the passing checks: the error-message and CLI-help requirements are explicit spec outcomes.

## Correctness (static source-to-spec evidence)

| Requirement area | Status | Evidence |
|---|---|---|
| Explicit loading/catalog lifecycle | Implemented | `WasmProviderPlugin::load`, plugin manifest/activation, and `ProviderCatalogService` registration; source rejects duplicate provider IDs through existing catalog behavior. |
| Secure component file loading | Implemented on supported macOS/Linux | `engine::load_component_bytes` opens from root with descriptor-relative directory traversal and no-follow opens; verifies regular file and inclusive 16 MiB limit. ADR index states the MVP supports macOS and Linux. |
| Isolated WIT contract | Implemented | WIT package `huginn:external-providers@0.1.0`; compile path rejects imports and requires expected exports/version. |
| Metadata, route, auth, canonical request | Implemented | `parse_metadata`, `valid_relative_route`, `validate_connection`, `canonical_request`, and `validate_encoded_body` enforce the specified shape and quotas. |
| Host SSE and decoder validation | Implemented structurally | `SseFramer`, incremental response `bytes_stream`, per-event and aggregate output budgets, finish/tool/usage validation, and response size accounting are present. Required stream-level tests are incomplete (see matrix). |
| WASM resource limits and lifecycle | Implemented structurally | Fresh limited stores, shared single-slot semaphore, fuel/yield/memory bounds, per-call/total deadlines, cancellation select, generation revocation tests. Exact memory and concurrency test gaps remain. |
| CLI behavior | Partial / mismatch | Explicit option is feature-gated and limited in `main.rs`; static precedence passes. The persisted-provider error is generic, and the help description omits the guest-data disclosure. |
| TDD evidence | Not confirmed | `tasks.md`, missing `apply-progress.md`, working-tree state, config, and commit history do not establish all required RED-before-implementation sequences. |

## Coherence (design)

| Design decision | Followed? | Notes |
|---|---|---|
| Separate import-free, versioned provider WIT and do not extend tools/hooks | Yes | Source WIT and `compile_component` validation match. |
| Reuse `ProviderAdapter`, catalog, generation, turn pinning, and revocation | Yes | Adapter registers through existing catalog; runtime integration verifies collision and revocation behavior. |
| Keep endpoint, TLS/HTTP, redirects, and credentials host-side | Yes | Source uses host connection material and `transport_client`; Bearer and redirect tests pass. |
| Preserve canonical request, limits, incremental SSE, and per-stream decoder state | Structurally yes; test evidence partial | Source implements these decisions. Required integrated aggregate-amplification and interleaved-stream tests are absent. |
| Traverse component paths descriptor-relative and no-follow on supported platforms | Yes for current supported macOS/Linux | Source and unit tests agree; project ADR index identifies macOS/Linux as MVP targets. Non-Unix targets fail closed. |
| Compile validated bytes on `spawn_blocking`; do not claim a compile deadline | Yes | Source, design, ADR-0021, and docs record the residual CPU risk. |
| Preserve static configuration priority and avoid fallback | Yes in tested path | CLI precedence and generation-revocation integration tests pass. The missing-component diagnostic remains a separate spec mismatch. |

The implementation areas and files align with the design. No conflicting change to `huginn-core` or `huginn-application` was needed. Existing Huginn kernel/provider lifecycle contracts inspected for this review do not conflict with the selected adapter seam.

## TDD compliance audit

| Metric | Finding |
|---|---|
| TDD applicability | Required for all new/changed business or product behavior. Documentation and ADR edits are non-behavioral. |
| RED → GREEN → REFACTOR evidence | Partial; not confirmed for all behavior tasks. |
| Behavior-preserving refactor baseline/post-refactor evidence | N/A for provider lifecycle characterization in Slice 3 (`provider.rs` was not changed); other behavior changes still require RED evidence. |
| Persisted evidence before completion | No. `apply-progress.md` is absent; task notes report only partial RED evidence for selected cases. |
| History | Runtime implementation and runtime test history share commit `300f1f9f`, which cannot prove ordering. `apps/huginn/tests/wasm_providers.rs` is untracked, so it has no commit history. |

`config.yaml` sets `testing.strict_tdd: false` with a rationale that no inline `#[cfg(test)]` modules exist. This does not disable the spec/skill TDD requirement; it is also stale for this code, which has inline unit-test modules in `runtime/src/wasm/provider.rs` and `engine.rs`.

## Issues found

### CRITICAL (must resolve before archive)

1. **CRIT-01 — CLI help omits the guest-data disclosure.** Actual `target/debug/huginn --help` only says the flag loads an experimental external WASM provider. The spec requires the help text to disclose that the guest can read conversation messages, images, tools, tool results, and provider responses before opt-in. The documentation contains the disclosure, but that does not satisfy the separate CLI-help requirement.
2. **CRIT-02 — Persisted external-provider failure is not actionable.** Without the explicit component, `run` returns `No model configured. Set HUGINN_BASE_URL and HUGINN_MODEL...`; it does not explain that the persisted provider component is not loaded or tell the user to pass `--experimental-wasm-provider <path>`. The test currently asserts this generic error. The no-auto-load/no-request behavior passes, but the specified diagnostic does not.
3. **CRIT-03 — Required TDD order is unproven for all behavior changes.** The spec requires RED → GREEN → REFACTOR before implementation. Tasks explicitly note missing RED evidence for Slice 2 request/quota work and incomplete Slice 3 evidence; there is no `apply-progress.md`. Same-commit runtime history cannot prove test-before-code ordering. This finding is missing evidence, not a claim that code was definitely written first.
4. **CRIT-04 — Required runtime scenarios have no passing covering test.** No test covers interleaved streams with isolated tool-fragment state (R9-S5), exact 64 MiB guest memory plus the first out-of-range byte (R10-S2), compact-event amplification beyond the decoder aggregate (R8-S6), local stream/guest cancellation on that aggregate overflow (R8-S7), or no fallback for that overflow (R8-S8). These are explicit spec scenarios, not optional suggestions.

### WARNING (should resolve)

1. Several composite scenarios are only partially covered: unsupported CLI command rejection; no-network assertion during successful component load/collision; absence of auth headers when optional secret material exists; valid-finish EOF and invalid/post-finish finish/tool cases; stream-level combined response/event quotas and per-overflow post-error behavior; and `auth login` exclusion.
2. `testing.strict_tdd: false` and its “no inline tests” rationale conflict with the mandatory TDD contract and current inline tests. The SDD verification procedure does not treat this setting as an opt-out.
3. No deterministic quality runner or coverage threshold is configured. Local commands passed, but they do not establish deterministic runner enforcement or coverage compliance.

### SUGGESTION

None beyond closing the required scenario and evidence gaps above.

## Verdict

**FAIL** — The focused implementation builds and its executed tests pass, but two specified CLI outcomes fail, required test scenarios are unverified, and full mandatory TDD compliance cannot be confirmed. Do not proceed to archive; resolve critical findings and rerun verification before independent `sdd-qa`.
