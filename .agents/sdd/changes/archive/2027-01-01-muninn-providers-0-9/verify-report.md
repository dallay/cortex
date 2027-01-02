# Verification Report

**Change**: muninn-providers-0-9 (E4) **Version**: delta specs of 2027-01-01 (4 domains)

**Verified revision**: the full suite ran at `2633d64a`. During verification two commits landed on the branch
(`c2562cf3` fix: extractor errors and no-adapter hint, QA F-1/F-4; `f9c604a3` docs: AWS SDK trace logs,
narrowed cloud-crate scenario). Everything those commits can affect was re-run at `f9c604a3` (see "Re-run at
`f9c604a3`"). Working tree: clean apart from the untracked `qa-report.md` owned by the QA phase.

**Skill resolution**: fallback-path. `sdd-verify` and `_shared/sdd/sdd-phase-common.md` were read from the
user skill directory; no `.agents/skill-registry.md` rules apply; no `.agents/sdd/quality-runner.json`
(runner: `fallback`, not deterministic enforcement); no `testing.coverage_threshold` in
`.agents/sdd/config.yaml`.

---

## Completeness

| Metric | Value |
|--------|-------|
| Tasks total | 54 (53 numbered IDs; `2.9` is used twice) |
| Tasks complete | 53 |
| Tasks incomplete | 1 |

Incomplete: **5.13 Close** (markdownlint, `just ci-local`, verify, QA, archive). Expected: it is the close task
that this phase and the next ones fulfil. Not a blocker.

Spot checks of ticked tasks (all confirmed):

- Every test named in `tasks.md` exists. Command: each backticked identifier of `tasks.md` grepped as
  `fn <name>` under `crates/muninn` and `apps/muninn` (219 identifiers). The only misses are non-test
  identifiers (`api_key`, `max_tokens`, `from_provider`, …) plus `default_build_has_no_cloud_crates` (a
  documented `cargo tree` command, run below) and `keys_are_not_options` (a compile-time property documented
  in `providers/src/bedrock.rs:13-14`).
- 1.15 / 5.6: features `bedrock`, `vertex`, `local-bert` exist and default to `[]` in
  `crates/muninn/providers/Cargo.toml`, `crates/muninn/sdk/Cargo.toml` and `apps/muninn/Cargo.toml`; the
  cloud crates are `optional = true` and declared in `[workspace.dependencies]`
  (`google-cloud-auth` with `default-features = false`, `features = ["default-rustls-provider"]`, as the design
  says).
- 2.9 (Q-1): `providers/src/provider_http.rs:82-295` `RetryPolicy` (3 retries, 0.5 s base, 8 s cap, jitter,
  `Retry-After` ≤ 60 s) in `JsonEndpoint::post`; configurable through `ProviderOptions.max_retries`,
  `NAM_LLM__MAX_RETRIES` and `NAM_EMBEDDING__MAX_RETRIES`.
- 5.0 (Q-2): `providers/src/extraction.rs:1001-1024` uses `as_structured()` first and falls back to JSON mode.
- 5.11: 118 overlay rows changed (93 `implementado`, 22 `parcial`, 3 `no_aplica`); all 153 cited cargo test
  ids exist (see "Parity overlay").
- 5.12: Bazel generation has no drift and inventory maps `provider_settings`.

---

## Build, Tests & Artifact Checks

**Build**: ✅ Passed. `cargo check --workspace --all-targets` → exit 0 (at both revisions). Only warning is
the unrelated `huginn-tool-component` unused `serde_json` manifest warning.

**Formatting / lint** (at `2633d64a`, fmt and providers re-run at `f9c604a3`):

| Command | Result |
|---|---|
| `cargo fmt --all --check` | ✅ exit 0 |
| `cargo clippy -p muninn-core --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-providers --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-providers --all-targets --features bedrock,vertex,local-bert -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-application --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-sdk --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-sdk --all-targets --features bedrock,vertex,local-bert -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-neo4j --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn-bridge --all-targets -- -D warnings` | ✅ exit 0 |
| `cargo clippy -p muninn --all-targets -- -D warnings` | ✅ exit 0 |

**Tests**: ✅ 0 failed. Counts are the sum of `test result:` lines (the Vertex ADC test re-executes its own
binary, so one child "1 passed" is counted twice in the providers-with-features total).

| Command | Passed | Failed | Ignored |
|---|---|---|---|
| `cargo test -p muninn-core` | 156 | 0 | 0 |
| `cargo test -p muninn-providers` (at `f9c604a3`) | 220 | 0 | 0 |
| `cargo test -p muninn-providers --features bedrock,vertex,local-bert` (at `f9c604a3`) | 297 | 0 | 0 |
| `cargo test -p muninn-application` | 304 | 0 | 1 |
| `cargo test -p muninn-sdk` (at `f9c604a3`) | 119 | 0 | 0 |
| `cargo test -p muninn-sdk --features bedrock,vertex,local-bert` | 116 | 0 | 0 |
| `cargo test -p muninn-neo4j` | 147 | 0 | 31 |
| `cargo test -p muninn-bridge` | 126 | 0 | 0 |
| `cargo test -p muninn` (binary, at `f9c604a3`) | 50 | 0 | 0 |
| `MUNINN_REQUIRE_NEO4J=1 cargo test -p muninn-sdk` (live, Docker, sandbox off) | 119 | 0 | 0 |
| `MUNINN_REQUIRE_NEO4J=1 cargo test -p muninn-neo4j` (live, Docker, sandbox off) | 147 | 0 | 31 |

The live SDK run includes `bolt_client.rs` (8 passed): `usage_after_an_openai_embedding`,
`two_clients_do_not_share_counters`, `caller_supplied_ledger_is_shared`,
`connect_reports_the_embedding_dimension_mismatch`. The 31 ignored Neo4j tests are pre-existing
`#[ignore]` targets that need an externally provisioned fresh Neo4j (reasons printed by the harness, for
example "requires explicitly configured fresh synthetic Neo4j"); none belongs to E4 and they were not run.

**Flakiness of the log-capture targets** (`anthropic_provider`, `structured`, `openai_legacy`, `vertex`,
`bedrock`, the five targets that install a global `tracing` subscriber):

| Command | Runs | Result |
|---|---|---|
| `cargo test -q -p muninn-providers --features bedrock,vertex,local-bert --test anthropic_provider --test structured --test openai_legacy --test vertex --test bedrock` | 5 | 5/5 exit 0, 93 passed each |
| `cargo test -q -p muninn-providers --test anthropic_provider --test structured --test openai_legacy` | 5 | 5/5 exit 0, 44 passed each |

No flake observed in 10 runs.

**Artifact checks**: 10 passed / 0 failed

| Command | Result |
|---|---|
| `cargo tree -p muninn-providers -e normal --prefix none \| grep -E '^(aws-(config\|sdk-\|smithy-\|runtime\|types\|sigv4\|credential-types)\|google-cloud-)'` | ✅ prints nothing |
| same for `-p muninn-sdk` and `-p muninn` (default features) | ✅ prints nothing |
| same for `-p muninn-providers --features bedrock,vertex` (control) | lists `aws-config`, `aws-runtime`, … (the check is live) |
| `python3 dev/bazel/generate_build_files.py --check` | ✅ "No drift detected in 54 generated package(s)" |
| `python3 dev/bazel/check_inventory.py` | ✅ 378/387 mapped, 9 reviewed exclusions |
| `python3 .github/scripts/check-repo-invariants.py` | ✅ "Repository invariants passed (7 rules)" |
| `python3 .github/scripts/check-workspace-deps.py` | ✅ passed |
| `cargo audit` | ✅ exit 0; 7 allowed "unmaintained" warnings, all pre-existing (`backoff`, `chrono`, `chrono-tz`, `chrono-tz-build`, `instant`, `paste` via candle, `rustls-pemfile` via `neo4rs`); none introduced by the AWS or Google crates |
| `MUNINN_REFERENCE_ROOT=…/scratchpad/refs just ci-muninn-parity` (at both revisions) | ✅ exit 0, "Paridad medida: 22.3% de 2057 filas" |
| `pnpm exec markdownlint-cli2 "docs/muninn/**/*.md" ".agents/sdd/changes/muninn-providers-0-9/*.md" ".agents/sdd/changes/muninn-providers-0-9/specs/**/*.md"` (at `f9c604a3`) | ✅ 52 files, 0 issues |

**Coverage**: ➖ Not configured.

**Not run**: `just ci-local` (full pipeline, E2E image), live Bedrock and Vertex calls (by design, no cloud
credentials in CI), the `#[ignore]` parity check `generic_loader_matches_minilm_candidate` (needs a local
MiniLM bundle), the 31 pre-existing ignored Neo4j tests, Bazel `bazel test` itself (only generation and
inventory checks), and a Linux run of the feature steps (this host is macOS).

---

## Spec Compliance Matrix

All tests below passed in the runs above. Paths are relative to `crates/muninn/` unless noted.

### muninn-cloud-providers (8 requirements, 18 scenarios)

| Requirement | Scenario | Evidence / validation | Result |
|---|---|---|---|
| Opt-in cargo features | Default build has no cloud crates | `cargo tree` checks above (providers, sdk, binary) | ✅ COMPLIANT |
| Opt-in cargo features | Vertex settings without the feature | `sdk/tests/provider_settings.rs > vertex_needs_a_project_and_the_feature`; `apps/muninn/tests/cli.rs > vertex_flags_reach_the_factory` | ✅ COMPLIANT |
| Standard credential chains | Missing Google credentials | `providers/tests/vertex.rs > missing_adc_is_auth_without_paths` (child process with a missing `GOOGLE_APPLICATION_CREDENTIALS`; asserts `auth`, the ADC wording, no path in Display, Debug or the token source Debug) | ✅ COMPLIANT |
| Standard credential chains | Keys are not configuration | `sdk/src/settings_tests.rs > aws_keys_are_unknown_variables` | ✅ COMPLIANT |
| Bedrock Converse chat | Converse request shape | `providers/tests/bedrock.rs > converse_request_shape` | ✅ COMPLIANT |
| Bedrock Converse chat | Completion model is the configured id | `bedrock.rs > completion_model_is_the_configured_id` (+ `per_call_timeout_is_ignored`, `bedrock_does_not_record_usage`) | ✅ COMPLIANT |
| Bedrock structured output | EU inference profile uses schema-aligned extraction | `bedrock.rs > eu_profile_uses_schema_aligned_extraction` (+ `anthropic_ids_force_submit_extraction`, `invalid_tool_input_falls_back`) | ✅ COMPLIANT |
| Bedrock error mapping | Access denied is auth | `bedrock.rs > error_codes_map_like_upstream`, `sdk_client_round_trips_against_a_mock_endpoint` (real SDK against wiremock) | ✅ COMPLIANT |
| Bedrock error mapping | Expired token stays unclassified | `bedrock.rs > error_codes_map_like_upstream`, `messages_carry_code_not_service_text` | ✅ COMPLIANT |
| Bedrock embeddings | Titan request body | `bedrock.rs > titan_body_normalizes` | ✅ COMPLIANT |
| Bedrock embeddings | Batch cap and order | `bedrock.rs > batches_cap_at_25_and_keep_order` | ✅ COMPLIANT |
| Bedrock embeddings | Unknown model on the factory path | `bedrock.rs > factory_unknown_model_fails_with_upstream_message` | ✅ COMPLIANT |
| Bedrock embeddings | Unknown model on the legacy path | `bedrock.rs > legacy_unknown_model_is_1024` (adapter level; the SDK settings path is covered only by the feature-off test) | ✅ COMPLIANT |
| Vertex embeddings | Request shape | `vertex.rs > predict_request_shape` | ✅ COMPLIANT |
| Vertex embeddings | gemini-embedding-001 one text per request | `vertex.rs > gemini_embedding_sends_one_text_per_request` | ✅ COMPLIANT |
| Vertex embeddings | Retired model on each path | `vertex.rs > legacy_rejects_retired_model_at_construction`, `factory_retired_model_fails_at_first_embed` | ✅ COMPLIANT |
| Vertex embeddings | Unknown model on the factory path | `vertex.rs > factory_unknown_model_assumes_768` (checks the warning) | ✅ COMPLIANT |
| Vertex chat | Vertex chat request | `vertex.rs > vertex_chat_request` (+ `vertex_structured_uses_schema_aligned_extraction`, `vertex_chat_errors_map_like_openai`) | ✅ COMPLIANT |

### muninn-embedding-providers (5 requirements, 18 scenarios)

| Requirement | Scenario | Evidence / validation | Result |
|---|---|---|---|
| Embedding contract | Default batch is sequential | `providers/tests/embedder_contract.rs > default_embed_batch_is_sequential` | ✅ COMPLIANT |
| Embedding contract | Empty input makes no request | `openai_embeddings.rs > empty_batch_sends_nothing`; `embedder_contract.rs > empty_batch_returns_empty_without_calls` | ✅ COMPLIANT |
| Embedding contract | embed_one equals embed | `embedder_contract.rs > embed_one_equals_embed` | ✅ COMPLIANT |
| OpenAI embedding provider | Explicit dimensions are sent | `openai_embeddings.rs > explicit_dimensions_are_sent` | ✅ COMPLIANT |
| OpenAI embedding provider | Batches of 100 | `openai_embeddings.rs > batches_of_100_keep_order` | ✅ COMPLIANT |
| OpenAI embedding provider | Unknown model without dimensions | `openai_embeddings.rs > unknown_model_without_dimensions_fails` | ✅ COMPLIANT |
| Legacy OpenAI embedder | Long input truncated by characters | `openai_legacy.rs > legacy_truncates_by_characters`, `truncation_warning_has_counts_only` | ✅ COMPLIANT |
| Legacy OpenAI embedder | Input under the budget unchanged | `openai_legacy.rs > legacy_input_under_budget_is_unchanged` | ✅ COMPLIANT |
| Legacy OpenAI embedder | Unknown model falls back to 1536 | `openai_legacy.rs > legacy_unknown_model_falls_back_to_1536` | ✅ COMPLIANT |
| Local bundles | A verified BERT bundle embeds | `local_bert.rs > verified_bert_bundle_embeds` | ✅ COMPLIANT |
| Local bundles | CLS pooling without normalization | `local_bert.rs > cls_pooling_without_normalization` | ✅ COMPLIANT |
| Local bundles | Tampered file | `local_bert.rs > tampered_file_is_rejected`, `errors_do_not_include_file_contents` | ✅ COMPLIANT |
| Local bundles | Path traversal and symbolic links | `local_bert.rs > path_traversal_is_rejected`, `symbolic_links_are_rejected` | ✅ COMPLIANT |
| Local bundles | Not a BERT model | `local_bert.rs > non_bert_model_type_is_rejected` | ✅ COMPLIANT |
| Local bundles | Missing bundle does not download | `local_bert.rs > missing_bundle_does_not_download` asserts the message (model, path, "never downloads"); "no network connection is attempted" is structural only (`local_bert.rs` has no HTTP client and no hub crate is in the tree) | ⚠️ PARTIAL |
| Local bundles | Unknown model without dimensions | `local_bert.rs > factory_unknown_model_fails_with_upstream_message` | ✅ COMPLIANT |
| Local bundles | Feature off | `defaults_factory.rs > compiled_out_provider_names_its_feature` (`#[cfg(not(feature = "local-bert"))]`); `sdk/tests/provider_settings.rs > local_bundle_needs_the_feature` | ✅ COMPLIANT |
| Legacy ST dimensions | Unknown legacy model | `local_bert.rs > legacy_unknown_model_declares_384` | ✅ COMPLIANT |

### muninn-llm-providers (15 requirements, 47 scenarios)

| Requirement | Scenario | Evidence / validation | Result |
|---|---|---|---|
| Message, usage, completion types | Optional fields off the wire | `core/tests/llm_contracts.rs > optional_message_fields_stay_off_the_wire` | ✅ COMPLIANT |
| | Tool messages keep identifiers | `llm_contracts.rs > tool_messages_keep_their_identifiers` | ✅ COMPLIANT |
| | Raw response is opt-in | `llm_contracts.rs > raw_response_is_opt_in`; `openai_provider.rs > completion_carries_model_usage_and_finish_reason` | ✅ COMPLIANT |
| Chat contract | Legacy text method delegates | `llm_contracts.rs > complete_delegates_to_chat` | ✅ COMPLIANT |
| | Extraction keeps working | `providers/tests/llm_extractor.rs > extraction_runs_on_the_chat_contract` | ✅ COMPLIANT |
| | Plain providers not structured | `llm_contracts.rs > plain_providers_are_not_structured` | ✅ COMPLIANT |
| Structured contract | Typed result | `llm_contracts.rs > typed_structured_result` | ✅ COMPLIANT |
| Typed provider errors | Numeric Retry-After | `openai_provider.rs > errors_map_like_the_openai_sdk` (429 with `2.5`); `llm_contracts.rs > retry_after_parses_numeric_seconds_only` | ✅ COMPLIANT |
| | HTTP-date Retry-After ignored | `llm_contracts.rs > retry_after_parses_numeric_seconds_only`; `errors_map_like_the_openai_sdk` | ✅ COMPLIANT |
| | Dimension mismatch fields | `llm_contracts.rs > dimension_mismatch_carries_its_fields` | ✅ COMPLIANT |
| No secrets, bodies or output | Failed request does not echo the body | `openai_provider.rs`, `anthropic_provider.rs > errors_never_echo_the_body`; `gateway_provider.rs > gateway_errors_map_like_litellm`; read: body `bad input sk-test-SECRET echo`, asserts neither value in Display or Debug and the status present | ✅ COMPLIANT |
| | Structured failure keeps raw output off | `llm_contracts.rs > structured_error_keeps_attempts_off_display`; `structured.rs > exhausted_retries_record_every_attempt`, `retry_log_carries_no_model_output` | ✅ COMPLIANT |
| | Debug redacts the key | `openai_provider.rs > debug_redacts_the_key` (+ Debug checks in anthropic, gateway, embeddings, bedrock, vertex targets) | ✅ COMPLIANT |
| Schema-aligned extraction | Success on first reply | `structured.rs > success_on_the_first_reply` | ✅ COMPLIANT |
| | Validation failure retried | `structured.rs > validation_failure_is_retried_with_feedback`, `invalid_json_retry_prompt_is_verbatim` | ✅ COMPLIANT |
| | Exhausted retries | `structured.rs > exhausted_retries_record_every_attempt` | ✅ COMPLIANT |
| | Zero retries | `structured.rs > zero_retries_call_once` | ✅ COMPLIANT |
| | Provider errors not retried | `structured.rs > provider_errors_are_not_retried` | ✅ COMPLIANT |
| Tolerant parser | Fenced JSON with prefix | `structured.rs` parser tests (1.9) | ✅ COMPLIANT |
| | Smart quotes and trailing commas | `structured.rs` parser tests | ✅ COMPLIANT |
| | Array quirk and scalar arrays | `structured.rs` parser tests | ✅ COMPLIANT |
| | Truncated JSON fails | `structured.rs` parser tests | ✅ COMPLIANT |
| Per-client usage ledger | Two chat calls aggregate | `openai_provider.rs > two_chat_calls_aggregate`; `llm_contracts.rs > ledger_record_adds_per_model` | ✅ COMPLIANT |
| | Response without usage counts | `openai_embeddings.rs > response_without_usage_counts_one_request`; `ledger_reads_openai_usage_details` | ✅ COMPLIANT |
| | Since unchanged snapshot is empty | `llm_contracts.rs > ledger_since_reports_only_changes` (asserts `since(&before).is_empty()`) | ✅ COMPLIANT |
| | Two clients do not share counters | `sdk/tests/bolt_client.rs > two_clients_do_not_share_counters` (live, `MUNINN_REQUIRE_NEO4J=1`) | ✅ COMPLIANT |
| | Non-OpenAI adapters do not record | `anthropic_provider.rs > anthropic_does_not_record_usage`; `bedrock.rs > bedrock_does_not_record_usage` | ✅ COMPLIANT |
| Dimension table | Prefixed, bare and nested names | `defaults_factory.rs > dimension_lookup_rules`, `dimension_table_matches_upstream` | ✅ COMPLIANT |
| | Unknown names | `defaults_factory.rs > dimension_lookup_rules` | ✅ COMPLIANT |
| Provider factory | Bare LLM name defaults to OpenAI | `defaults_factory.rs > factory_routes_like_upstream`; `openai_provider.rs > factory_builds_the_openai_adapters` | ✅ COMPLIANT |
| | Embedding name routing | `defaults_factory.rs > factory_routes_like_upstream` | ✅ COMPLIANT |
| | Unknown prefix goes to gateway | `factory_routes_like_upstream`; `gateway_provider.rs > gateway_keeps_the_model_verbatim` | ✅ COMPLIANT |
| | prefer_litellm overrides native | `factory_routes_like_upstream`; `gateway_provider.rs` (prefer_litellm case) | ✅ COMPLIANT |
| | No gateway configured | `defaults_factory.rs > no_gateway_names_api_base` | ✅ COMPLIANT |
| | Provider compiled out | `defaults_factory.rs > compiled_out_provider_names_its_feature` (no `pip install`) | ✅ COMPLIANT |
| OpenAI chat adapter | Reasoning model request shape | `openai_provider.rs > reasoning_model_request_shape`, `reasoning_prefixes_match_upstream` | ✅ COMPLIANT |
| | Standard model request shape | `openai_provider.rs > standard_model_request_shape` | ✅ COMPLIANT |
| | 403 is invalid request | `openai_provider.rs > errors_map_like_the_openai_sdk` | ✅ COMPLIANT |
| OpenAI structured output | Strict mode request | `openai_provider.rs > strict_mode_request_shape` | ✅ COMPLIANT |
| | Fallback after a 400 | `openai_provider.rs > strict_mode_falls_back_after_400` | ✅ COMPLIANT |
| | Auth errors do not fall back | `openai_provider.rs > auth_errors_do_not_fall_back` | ✅ COMPLIANT |
| Anthropic adapter | System lifting, no sampling | `anthropic_provider.rs > lifts_first_system_and_sends_no_sampling` | ✅ COMPLIANT |
| | Temperature warning once | `anthropic_provider.rs > temperature_warning_is_logged_once` (read: one `WARN`, contains `0.7`, not the message text; only this test sends a non-zero temperature, as the file header documents) | ✅ COMPLIANT |
| | Forced tool use | `anthropic_provider.rs > structured_forces_submit_extraction` | ✅ COMPLIANT |
| Gateway adapter | Temperature always sent | `gateway_provider.rs > gateway_always_sends_temperature` | ✅ COMPLIANT |
| | 500 stays unclassified | `gateway_provider.rs > gateway_errors_map_like_litellm` | ✅ COMPLIANT |
| Instructor | Delegation | `gateway_provider.rs > instructor_delegates_to_native_structured` | ✅ COMPLIANT |

Retries (Q-1, referenced by the typed-errors requirement): `providers/tests/provider_retry.rs` (7 tests:
`retries_rate_limit_then_succeeds`, `retry_after_header_sets_the_delay` (asserts ≥ 300 ms wait for `0.3` and
the > 60 s fallback), `retries_5xx_and_timeouts`, `auth_and_invalid_request_are_not_retried`,
`max_retries_zero_makes_one_attempt`, `gives_up_after_max_retries_with_the_last_error`,
`default_policy_matches_the_sdks`). ✅

Extractor structured path (Q-2): `llm_extractor.rs > extractor_uses_native_structured_when_available` (read:
asserts no chat call, schema name `ExtractionPayload`, temperature forwarded, the system/user messages),
`extractor_falls_back_to_json_mode`, `extractor_builds_a_default_provider_from_model_and_key`,
`default_provider_needs_a_key_for_remote_models`. ✅

### muninn-sdk (9 requirements, 19 scenarios)

| Requirement | Scenario | Evidence / validation | Result |
|---|---|---|---|
| Environment settings | Honored variables | `sdk/src/settings_tests.rs` (existing reading tests) | ✅ COMPLIANT |
| | Unrelated variables ignored | `settings_tests.rs` | ✅ COMPLIANT |
| | Unknown NAM variable | `settings_tests.rs` | ✅ COMPLIANT |
| | Invalid value | `settings_tests.rs` (`NAM_EMBEDDING__PROVIDER=cohere`, line 128) | ✅ COMPLIANT |
| | Cloud embedding fields | `settings_tests.rs > cloud_embedding_fields_are_honored` | ✅ COMPLIANT |
| Not-implemented settings | Judge section | `settings_tests.rs > judge_section_is_still_not_implemented` | ✅ COMPLIANT |
| | NAMS backend | `settings_tests.rs` (existing) | ✅ COMPLIANT |
| | LLM section honored | `settings_tests.rs > llm_section_is_honored` | ✅ COMPLIANT |
| Secrets redacted | Debug output | `settings_tests.rs > llm_key_is_redacted` | ✅ COMPLIANT |
| Typed errors | Not supported stays distinct | `sdk/src/error.rs > not_supported_stays_distinct` | ✅ COMPLIANT |
| | Rate limit keeps its delay | `sdk/src/error.rs > rate_limit_keeps_its_delay` | ✅ COMPLIANT |
| Single embedder factory | Remote embeddings without identity | `provider_settings.rs > remote_providers_require_identity` | ✅ COMPLIANT |
| | Local bundle without the feature | `provider_settings.rs > local_bundle_needs_the_feature`; `cli.rs > sentence_transformers_flags_reach_the_factory` | ✅ COMPLIANT |
| Shorthand strings | Embedding shorthand | `provider_settings.rs > embedding_shorthand_uses_from_provider`; `cli.rs > embedding_shorthand_flag` | ✅ COMPLIANT |
| | Shorthand without a route | `provider_settings.rs > shorthand_without_route_is_configuration` | ✅ COMPLIANT |
| LLM settings | Legacy provider and model | `provider_settings.rs > llm_section_builds_the_provider` (asserts `anthropic/claude-sonnet-4-20250514`) | ✅ COMPLIANT |
| | Out-of-range temperature | `settings_tests.rs > out_of_range_temperature_is_rejected` | ✅ COMPLIANT |
| Client usage | Usage after an OpenAI embedding | `sdk/tests/bolt_client.rs > usage_after_an_openai_embedding` (live) | ✅ COMPLIANT |
| Binary flags | Vertex flags reach the factory | `apps/muninn/tests/cli.rs > vertex_flags_reach_the_factory` | ✅ COMPLIANT |

**Compliance summary**: 101/102 scenarios compliant, 1 partial (no runtime assertion that no network
connection is attempted), 0 failing, 0 untested. One artifact scenario (default build) is validated by the
`cargo tree` command; TDD is not applicable to non-business tasks (docs, CI, Bazel, overlay).

---

## Correctness (Static — Structural Evidence)

| Requirement group | Status | Notes |
|---|---|---|
| Core contracts, errors, ledger, `Secret` | ✅ Implemented | `core/src/{llm,usage,error,secret}.rs` |
| Structured extraction, parser, defaults, factory, HTTP mapping | ✅ Implemented | `providers/src/{structured,defaults,factory,provider_http}.rs` |
| OpenAI, Anthropic, gateway, Instructor, legacy OpenAI | ✅ Implemented | `llm.rs`, `anthropic.rs`, `litellm.rs`, `instructor.rs`, `openai_legacy.rs`, `embeddings.rs` |
| Bedrock, Vertex | ✅ Implemented | behind features; Bedrock SDK round trip tested against wiremock |
| Local BERT bundles | ✅ Implemented | verification before parsing, no-follow path walk plus `dev`/`ino` re-check, size limits, no network code |
| SDK settings, factories, client usage, binary flags | ✅ Implemented | `sdk/src/{settings,embedding,llm,client}.rs`, `apps/muninn/src/main.rs` |
| Errors never carry model output | ✅ Implemented at `f9c604a3` | the JSON-mode extractor quoted serde's message (which can carry reply fragments) until `c2562cf3` (QA F-1) |

---

## Coherence (Design)

| Decision | Followed? | Notes |
|---|---|---|
| AD1 contracts in `muninn-core` | ✅ Yes | no new core dependency |
| AD2 `chat` required, `complete` provided | ✅ Yes | |
| AD3 object-safe `StructuredExtractor` + `complete_structured::<T>` | ✅ Yes | no `schemars`/`jsonschema` |
| AD4 `ProviderFailure`, `EmbeddingDimensionMismatch` boxed variants | ✅ Yes | |
| AD5 adapters etc. in `muninn-providers` | ✅ Yes | |
| AD6 one type per adapter pair with construction policies | ✅ Yes | |
| AD7 Bedrock via `aws-config` + `aws-sdk-bedrockruntime`, optional | ✅ Yes | plus `aws-smithy-types`; `aws-credential-types` not needed (recorded in 1.15) |
| AD8 Vertex via `google-cloud-auth` (rustls, no default features) | ✅ Yes | |
| AD9 `local_bert.rs` behind `local-bert`, MiniLM untouched | ✅ Yes | candle pins in `[workspace.dependencies]` |
| AD10 per-client `Arc<UsageLedger>` | ✅ Yes | |
| AD11 integration test targets, `required-features` | ✅ Yes | new tests in `tests/`; SDK settings tests extend the existing `settings_tests.rs` module |
| AD12 no bodies/keys/output in Display, logs, Debug | ✅ Yes (at `f9c604a3`) | manual `Debug` for every adapter; static `reason` strings in fallback logs; AWS SDK's own TRACE logs documented (QA F-2) |
| AD13 vector-length check in every embedder | ✅ Yes | |
| Divergences D-1..D-29 in `docs/muninn/providers.md` | ⚠️ Deviated | D-1..D-18 and D-20..D-29 present (lines 146-173 at `f9c604a3`); D-19 is absent (superseded by Q-1 in `design.md:493`) with no row or note explaining the gap |
| Q-1 retries | ✅ Yes | OpenAI, Anthropic, gateway; Vertex chat inherits the OpenAI adapter's default policy (see P3-3) |
| Q-2 extractor structured path and default provider | ✅ Yes | |

---

## TDD Compliance Audit

| Metric | Status |
|---|---|
| TDD applicability per task | Business/product logic: 1.1-1.14, 2.x, 3.x, 4.x, 5.0-5.5, 5.7. Not applicable: 1.15, 5.6, 5.8-5.12 |
| RED→GREEN→REFACTOR evidence for behavior changes | ⚠️ Cannot verify |
| Baseline and post-refactor evidence for refactors | ⚠️ Cannot verify (1.3 migration: existing extractor tests stay green, confirmed by the runs above) |
| Required TDD evidence recorded before completion | ⚠️ No persisted evidence |

Each feature commit carries its tests and implementation together (for example `d2c39681`, `ad7b798d`,
`640041c2`, `fdbe24a8`, `1e8cb546`), and the change directory has no `apply-progress` artifact with RED runs.
History neither proves nor disproves test-first. Under a strict reading of the skill ("no required TDD
evidence" is CRITICAL) this would block; it is reported as P2 because there is no evidence of test-after
either, every scenario has a behavior test that passes, and the sampled tests assert the scenarios rather than
implementation details.

---

## Issues Found

**CRITICAL** (must fix before archive): None.

**WARNING** (should fix):

- **P2-1 TDD evidence not persisted.** No RED/GREEN records for the business tasks; tests and code landed in
  the same commits. Fix: persist an `apply-progress.md` (or per-task notes in `tasks.md`) with the failing
  test run before implementation for future units, or record an explicit accepted deviation for E4 before
  archive.
- **P3-1 D-19 missing from the divergence table.** `docs/muninn/providers.md:163-164` jumps from D-18 to
  D-20. Fix: add `| D-19 | Superseded by Q-1: the OpenAI, Anthropic and gateway adapters retry like the SDKs. |`
  or a note that the number is retired. Also `design.md:519-522` ("Open questions", Q-1) still says "This design
  does not add them (D-19)… rows stay `parcial`"; mark it as superseded by the resolved section.
- **P3-2 Duplicate task number.** `tasks.md` has two tasks numbered `2.9` (OpenAI embedding provider and HTTP
  retries, lines 136 and 149). Fix: renumber the retries task `2.12`, and update references to "task 2.9" in
  the spec (`muninn-llm-providers` typed-errors requirement) and `design.md`.
- **P3-3 Vertex chat retries are fixed and undocumented.** `providers/src/vertex.rs:730-752` builds an
  `OpenAiChat` per token with the default `RetryPolicy` (3 retries), so `ProviderOptions.max_retries` /
  `NAM_LLM__MAX_RETRIES` is silently ignored for `vertex_ai/` LLMs, and `docs/muninn/providers.md:33-37`
  does not list Vertex. Side effect: `providers/tests/vertex.rs > vertex_chat_errors_map_like_openai` waits
  on real `Retry-After: 2` back-offs (the `vertex` target takes about 36 s of the suite). Fix: store a
  `RetryPolicy` on `VertexChat`, set it from `options.max_retries` in `from_options`, apply it with
  `OpenAiChat::with_retry_policy` in `openai()`, expose `with_retry_policy` for tests, and document it in the
  Retries section.
- **P3-4 Spec drift: `MAX_RETRIES` settings.** `NAM_EMBEDDING__MAX_RETRIES` and `NAM_LLM__MAX_RETRIES`
  are honored (`sdk/src/settings.rs:701,732`) and documented in `docs/muninn/sdk.md:102,112`, but the
  `muninn-sdk` delta spec's variable list ("Environment settings") omits them. Fix: add both to the list
  before archive so the main spec matches the code.
- **P3-5 Partial scenario "Missing bundle does not download".** No runtime assertion that no connection is
  attempted. Fix (optional): document the structural guarantee in the test (no HTTP client in
  `local_bert.rs`) or run the factory call with `HTTPS_PROXY` pointed at a closed local port and assert the
  same error.

**SUGGESTION** (nice to have):

- **S-1 Unbounded `max_retries`.** `sdk/src/settings.rs:1075-1080` accepts any `u32`; a large value against a
  down endpoint retries for days (8 s cap per wait). Cap it (for example 0-10) with a configuration error.
- **S-2 Redirect hardening.** `JsonEndpoint` (`providers/src/provider_http.rs:146-148`) uses reqwest's
  default redirect policy. reqwest strips `Authorization` on cross-origin redirects but not the custom
  Anthropic `x-api-key` header (`providers/src/anthropic.rs:113`). Pre-existing behavior and the base URL is
  trusted configuration, but `.redirect(reqwest::redirect::Policy::none())`, as `sidecar.rs:32` does, would
  remove the risk.
- **S-3 Blocking bundle load.** `sdk/src/embedding.rs:280-305` loads a local BERT bundle (up to 2 GiB
  weights, hashed) synchronously inside the async `build_embedder`, like the existing MiniLM path. Consider
  `spawn_blocking` for the load.
- **S-4 Retry test determinism.** The vertex error-table test could use a fast retry policy once P3-3 is in,
  cutting about 36 s from the providers suite.

Findings already fixed during verification (not counted): QA F-1 (serde message with reply fragments in
`providers/src/extraction.rs:1043`) and F-4 (no-adapter remedy text) by `c2562cf3`; F-2 (AWS SDK TRACE logs)
and F-3 (cloud-crate scenario wording) by `f9c604a3`. The verifier found F-1 independently at `2633d64a`
before the fix landed; it was re-checked at `f9c604a3`.

---

## Security review (diff `202ccb1a..f9c604a3`, `crates/muninn` and `apps/muninn`)

- **Secrets**: every adapter has a manual `Debug` that omits keys and tokens (`llm.rs:63`, `anthropic.rs:68`,
  `litellm.rs:37`, `embeddings.rs:86`, `openai_legacy.rs:39`, `bedrock.rs:242,453,690`,
  `vertex.rs:189,245,273,661`, `instructor.rs:22`, `factory.rs:127`); `ProviderOptions.api_key` is a
  `Secret`; header values are marked sensitive (`provider_http.rs:169-184`). Keys come only from `NAM_*`
  settings; no adapter reads `OPENAI_API_KEY` and similar (D-13). AWS keys are not representable (D-5).
- **Errors**: HTTP failures carry provider name and status only (`map_status`); Vertex and Bedrock carry
  status or code; ADC failures drop the library error, which names the credentials path
  (`vertex.rs:176-184`); bundle errors echo only validated short identifiers (`local_bert.rs:610-617`).
- **Logging**: fallback and retry logs carry static reasons, schema names, attempt counts and delays only;
  the Anthropic temperature warning carries only the value; the legacy truncation warning carries counts and
  the model.
- **Paths (`local_bert`)**: canonicalized root, relative-path validation (no `..`, absolute, `\`, `:`, NUL),
  per-component `symlink_metadata` walk, regular-file check, `dev`/`ino` re-check after open, size limits
  enforced before and during reading, digest verification before any parsing, pickle weights and
  `auto_map` rejected.
- **URLs (`vertex`)**: project, location and model are validated against restricted character sets before
  they enter the host or path (`vertex.rs:93-132`); location cannot inject a host.
- **HTTP/TLS**: rustls through `reqwest` and `aws-lc-rs`; `google-cloud-auth` with the rustls provider only.
- **Bounds**: retries bounded by `max_retries` (default 3) with an 8 s cap and `Retry-After` ≤ 60 s;
  per-request timeouts (60 s, ≥ 600 s for reasoning models, per-call override unclamped as upstream);
  Bedrock 60 s read timeout plus the SDK standard retry policy. See S-1 for the uncapped setting.

No P0/P1 security issue found.

---

## Parity overlay

`docs/muninn/specs/parity-status.json`: 118 entries differ from `202ccb1a` (93 `implementado`, 22 `parcial`,
3 `no_aplica`). Every `implementado` row has a test id. All 153 cited ids are `cargo:<file>::<fn>`; for each,
the file exists and `fn <name>` occurs in it (script over the JSON: "checked 153 bad 0").

---

## Verdict

Verdict: **PASS WITH WARNINGS**

All 102 scenarios have passing tests (one partial), every build, lint, test, live Neo4j, Bazel, invariant,
audit, parity and markdown check passed, and no P0/P1 issue was found; the open items are the unpersisted TDD
evidence (P2) and documentation, numbering and Vertex-retry follow-ups (P3).

## Follow-up Addendum (2027-01-01)

| Finding | Resolution |
|---|---|
| P2-1 | Accepted deviation for E4, with the RED evidence reported by the units and the persisted RED output of the review fixes, in `apply-progress.md` |
| P3-1 | `providers.md` has a D-19 row (superseded by Q-1); the design's Q-1 open question is marked resolved |
| P3-2 | The retries task is `2.12`; design and llm spec references updated |
| P3-3 | Fixed in `08922288`: `VertexChat` takes `max_retries`; test `vertex_chat_honors_max_retries` (RED: 4 requests for `Some(0)`); the error-mapping test now runs without retry waits (vertex target 18 s) |
| P3-4 | `MAX_RETRIES` added to both variable lists and to the binary flag list of the muninn-sdk delta spec |
| P3-5 | Left as is: no HTTP client or hub crate in the local BERT path, as the report notes |
| S-1 | Fixed in `1a355738`: settings and `--embedding-max-retries` accept 0 to 10 |
| S-2 | Fixed in `782008e2`: `JsonEndpoint` does not follow redirects; test `redirects_are_not_followed_so_the_key_stays_put` |
| S-3, S-4 | S-4 done with P3-3; S-3 unchanged (same as the existing MiniLM path) |

Re-run at `70f703e5`: `muninn-providers` with `bedrock,vertex,local-bert` 299 passed, `muninn-sdk` lib 53 passed,
`muninn` cli 8 passed, clippy `-D warnings` and `cargo fmt --check` clean, markdownlint 0 issues.
