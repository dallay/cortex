# Tasks: muninn-providers-0-9 (E4)

Each task is test first: write the named failing test, make it pass with the smallest change, refactor.
Paths are relative to `crates/muninn/` unless they start with `Cargo.toml`, `apps/`, `dev/`, `docs/` or
`.github/`. New tests go in integration targets, never in new inline `#[cfg(test)]` modules. Run
`cargo clippy -p <crate> --all-targets -- -D warnings` and the crate's tests before ticking a task; for
feature tasks, add `--features <feature>`.

Order: phase 1 (unit A) lands first. Phases 2, 3 and 4 (units B, C and D) then run in parallel; each
touches only the files listed for it in `design.md` → "Work units and file ownership". Phase 5 (unit E)
closes.

## 1. Foundation (unit A, lands first)

- [x] 1.1 Core message types. Tests `optional_message_fields_stay_off_the_wire`,
      `tool_messages_keep_their_identifiers`, `usage_defaults_to_zero`, `raw_response_is_opt_in` in
      `core/tests/llm_contracts.rs`. Add `core/src/llm.rs` (`ChatRole` with `PartialEq<&str>`,
      `ChatMessage` with `name`/`tool_call_id`, `CompletionOptions` with `max_tokens`, `stop`,
      `timeout`, `Usage`, `Completion`); re-export `ChatMessage` and `CompletionOptions` from
      `core/src/extraction.rs`; update `core/src/lib.rs` and the role assertions in
      `core/tests/extraction.rs`.
- [x] 1.2 Chat contract. Tests `complete_delegates_to_chat`, `plain_providers_are_not_structured`,
      `model_defaults_to_unknown_for_llm` in `core/tests/llm_contracts.rs`. `LlmProvider` gets `model()`,
      required `chat`, provided `complete` and `as_structured()`.
- [x] 1.3 Migrate every `LlmProvider` implementor from `complete` to `chat` (wrap the `String` in a
      `Completion`; no behavior change): `providers/src/llm.rs`, `providers/src/anthropic.rs`,
      `providers/src/ollama.rs`, the inline doubles in `providers/src/extraction.rs` (add
      `..CompletionOptions::default()`), `providers/tests/llm_extractor.rs`,
      `sdk/tests/extractor_builder.rs`. New test `extraction_runs_on_the_chat_contract` in
      `providers/tests/llm_extractor.rs`. All existing extractor tests stay green.
- [x] 1.4 Structured contract. Test `typed_structured_result` (a fake `StructuredExtractor`, target type
      `Person`) in `core/tests/llm_contracts.rs`. Add `ResponseSchema`, `StructuredRequest`,
      `StructuredOptions`, `StructuredExtractor` and `complete_structured::<T>` to `core/src/llm.rs`.
- [x] 1.5 Provider errors. Tests `provider_kinds_share_the_provider_category`,
      `retry_after_parses_numeric_seconds_only`, `structured_error_keeps_attempts_off_display`,
      `dimension_mismatch_carries_its_fields` in `core/tests/llm_contracts.rs`. Add `ProviderError`,
      `ProviderErrorKind`, `DimensionMismatch` and the variants `ProviderFailure` and
      `EmbeddingDimensionMismatch` in `core/src/error.rs`; `category()` maps them to the existing strings.
      Add the new arms in `sdk/src/error.rs` (`SdkError::Provider`, `RateLimited`) with tests in its
      existing module, and in `bridge/src/lib.rs` with a test in `bridge/tests/bridge_router.rs`.
- [x] 1.6 Usage ledger. Tests `ledger_record_adds_per_model`, `ledger_reads_openai_usage_details`,
      `ledger_snapshot_is_a_copy`, `ledger_since_reports_only_changes`, `ledger_reset_clears`,
      `ledger_is_shared_across_tasks` in `core/tests/llm_contracts.rs`. Add `core/src/usage.rs`.
- [x] 1.7 Embedder contract. Tests `default_embed_batch_is_sequential`, `embed_one_equals_embed`,
      `empty_batch_returns_empty_without_calls`, `model_defaults_to_unknown` in
      `providers/tests/embedder_contract.rs`. Add provided `model()` and `embed_one()` to `Embedder` in
      `core/src/ports.rs`. The workspace builds with no implementor changed.
- [x] 1.8 Move `Secret` to `muninn-core` (`core/src/secret.rs`); `sdk/src/secret.rs` re-exports it.
      Existing SDK redaction tests stay green.
- [x] 1.9 Tolerant parser. Tests for every parser scenario of the spec (plain, fenced with prefix, other
      fence tag, smart quotes, trailing commas, array quirk, scalar array, truncated, `NaN`) in
      `providers/tests/structured.rs`. Add `tolerant_json_parse` to `providers/src/structured.rs`.
- [x] 1.10 Schema-aligned extraction. Tests `success_on_the_first_reply`,
      `validation_failure_is_retried_with_feedback`, `invalid_json_retry_prompt_is_verbatim`,
      `exhausted_retries_record_every_attempt`, `zero_retries_call_once`,
      `provider_errors_are_not_retried`, `retry_log_carries_no_model_output` in
      `providers/tests/structured.rs`. Add the templates and `schema_aligned_extract`.
- [x] 1.11 Dimension table. Tests `dimension_table_matches_upstream` (38 entries, all positive),
      `dimension_lookup_rules`, `legacy_tables_match_upstream` in `providers/tests/defaults_factory.rs`.
      Add `providers/src/defaults.rs` (the upstream table, the lookup and the legacy OpenAI, Bedrock and
      sentence-transformers tables with their fallbacks).
- [x] 1.12 Shared HTTP mapping. Tests `openai_status_table`, `gateway_status_table`,
      `transport_failures_map_to_timeout_or_service` in `providers/tests/defaults_factory.rs`. Add
      `providers/src/provider_http.rs` (status tables, `retry_after_from_headers`, sanitized messages).
- [x] 1.13 Factory routing. Tests `factory_routes_like_upstream` (bare names, the 19 prefixes, Hugging Face
      ids, `prefer_litellm`, `instructor/`), `no_gateway_names_api_base` and
      `compiled_out_provider_names_its_feature` (one case per feature, each behind
      `#[cfg(not(feature = …))]`) in `providers/tests/defaults_factory.rs`. Add
      `providers/src/factory.rs` (`ProviderKind`, `ProviderOptions`, `Resolved`, `resolve_route`,
      `from_provider`), the feature-off arms, and stub `from_options` functions that return
      `NotSupported` in new files `litellm.rs`, `instructor.rs`, `bedrock.rs`, `vertex.rs`,
      `local_bert.rs` and `openai_legacy.rs`, declared in `providers/src/lib.rs`.
- [x] 1.14 Fix `OpenAiEmbedder`'s public builder API for units B and D: `with_batch_size`,
      `with_request_dimensions`, `with_usage`, `from_options` (setters only; B implements the behavior).
- [x] 1.15 Manifests. Workspace `Cargo.toml`: candle, `safetensors` and `tokenizers` pins move to
      `[workspace.dependencies]`; `c1-exporter/Cargo.toml` inherits them. `providers/Cargo.toml`: features
      `bedrock`, `vertex`, `local-bert` with their optional dependencies, `futures`, the
      dev-dependencies, and `[[test]]` entries with `required-features` for `bedrock`, `vertex` and
      `local_bert` (empty test files created here). Update `Cargo.lock` under the 14-day cooldown. Check:
      `cargo tree -p muninn-providers -e normal` on a default build lists no `aws-` or `google-cloud-`
      crate (test `default_build_has_no_cloud_crates` as a `dev/` script or documented command);
      `cargo check -p muninn-providers --features bedrock,vertex,local-bert`; `cargo audit`;
      `.github/scripts/check-workspace-deps.py`.
      Unit A status (partial, left open): done are the Candle pins in `[workspace.dependencies]`
      (inherited by `c1-exporter`), `local-bert` with its optional Candle dependencies, `bedrock = []`
      and `vertex = []` as placeholder features, the `tracing-subscriber` dev-dependency, the three
      `[[test]]` entries with empty files, `Cargo.lock`, `Cargo.Bazel.lock` and `MODULE.bazel.lock`,
      `cargo audit` (exit 0) and `check-workspace-deps.py`. Not done, because unit A was told to add
      no new external crate: `aws-config`, `aws-sdk-bedrockruntime`, `google-cloud-auth`,
      `aws-credential-types`; `futures` and `tempfile` wait for their first user (C and D) to avoid
      unused-dependency warnings. The default build check is the command
      `cargo tree -p muninn-providers -e normal --prefix none | grep -E
      '^(aws-(config|sdk-|smithy-|runtime|types|sigv4|credential-types)|google-cloud-)'`, which must
      print nothing; a plain `aws-` match is wrong because `aws-lc-rs` (the rustls backend of
      `reqwest`) is already in the default tree.
      Closed in unit E: unit C added `aws-config`, `aws-sdk-bedrockruntime`, `aws-smithy-types` and
      `google-cloud-auth` (optional, behind `bedrock`/`vertex`) with `futures`, and unit D added
      `tempfile`; `aws-credential-types` was not needed. On 2027-01-01 the default tree check above
      printed nothing (only `aws-lc-rs`), `cargo check`/`clippy` with the three features passed and
      `cargo audit` ran in the unit E verification.

## 2. OpenAI family (unit B, parallel)

- [x] 2.1 OpenAI chat request shapes. Tests `reasoning_prefixes_match_upstream`,
      `reasoning_model_request_shape`, `standard_model_request_shape`, `stop_timeout_and_organization_are_sent`,
      `json_object_hint_sets_response_format`, `optional_fields_are_omitted` in
      `providers/tests/openai_provider.rs`. Rewrite `providers/src/llm.rs` (`model()` as `openai/<bare>`,
      timeouts 60 s and ≥ 600 s, `return_raw`).
- [x] 2.2 OpenAI responses and errors. Tests `completion_carries_model_usage_and_finish_reason`,
      `null_content_is_empty`, `errors_map_like_the_openai_sdk` (401, 429 with and without numeric
      `Retry-After`, 400, 403, 404, 422, 500, 503, timeout, connection refused),
      `errors_never_echo_the_body`, `debug_redacts_the_key`.
- [x] 2.3 OpenAI usage. Tests `chat_records_usage_by_reported_model`, `two_chat_calls_aggregate`.
- [x] 2.4 OpenAI strict structured output. Tests `strict_mode_request_shape`,
      `strict_mode_falls_back_after_400`, `strict_mode_falls_back_on_unparseable_reply`,
      `strict_mode_falls_back_on_validation_failure`, `auth_errors_do_not_fall_back`,
      `strict_mode_records_usage`, `reasoning_structured_omits_temperature`.
- [x] 2.5 Anthropic chat. Tests `lifts_first_system_and_sends_no_sampling`,
      `tool_messages_become_user`, `default_max_tokens_is_4096`, `cache_system_marks_the_system_block`,
      `json_object_hint_is_ignored`, `completion_concatenates_text_blocks`,
      `usage_reads_cache_read_tokens`, `temperature_warning_is_logged_once`,
      `errors_map_like_the_anthropic_sdk` (403, 404, 529), `errors_never_echo_the_body`,
      `anthropic_does_not_record_usage` in `providers/tests/anthropic_provider.rs`. Rewrite
      `providers/src/anthropic.rs`.
- [x] 2.6 Anthropic structured output. Tests `structured_forces_submit_extraction`,
      `invalid_tool_input_falls_back`, `missing_tool_use_falls_back`, `validation_text_is_not_logged`.
- [x] 2.7 Gateway chat and embeddings. Tests `gateway_keeps_the_model_verbatim`,
      `gateway_always_sends_temperature`, `gateway_structured_uses_schema_aligned_extraction`,
      `gateway_errors_map_like_litellm` (500 and 403 unclassified, 503 service),
      `gateway_embeddings_batch_and_sort`, `gateway_embeddings_never_send_dimensions`,
      `gateway_embeddings_dimension_rules` in `providers/tests/gateway_provider.rs`. Fill
      `providers/src/litellm.rs`.
- [x] 2.8 Instructor. Tests `instructor_prefix_wraps_the_resolved_provider`,
      `instructor_delegates_to_native_structured`, `instructor_exposes_no_chat` in
      `providers/tests/gateway_provider.rs`. Fill `providers/src/instructor.rs`.
- [x] 2.9 OpenAI embedding provider. Tests `explicit_dimensions_are_sent`, `batches_of_100_keep_order`,
      `unknown_model_without_dimensions_fails`, `embedding_usage_is_recorded_per_batch`,
      `response_without_usage_counts_one_request`, `empty_batch_sends_nothing`,
      `wrong_length_vector_is_a_dimension_mismatch`, `embedding_errors_map_like_openai` in
      `providers/tests/openai_embeddings.rs`. Update `providers/src/embeddings.rs`.
- [x] 2.10 Keep the Ollama wrappers working over the rewritten adapters (`providers/src/ollama.rs`);
      existing Ollama tests stay green.
- [x] 2.11 Factory arms: replace the `from_options` stubs in B's files. Factory tests from 1.13 that build
      OpenAI, Anthropic, gateway and Instructor adapters now assert the concrete `model()`.
      Unit B note: the `model()` assertions live in B's targets (`factory_builds_the_openai_adapters`,
      `anthropic_does_not_record_usage`, `gateway_keeps_the_model_verbatim`,
      `instructor_exposes_no_chat`) so `defaults_factory.rs` (unit A) stays untouched.

- [x] 2.12 HTTP retries (Q-1, user decision). Tests `retries_rate_limit_then_succeeds`,
      `retry_after_header_sets_the_delay`, `retries_5xx_and_timeouts`, `auth_and_invalid_request_are_not_retried`,
      `max_retries_zero_makes_one_attempt`, `gives_up_after_max_retries_with_the_last_error` in
      `providers/tests/provider_retry.rs`. One shared retry helper in `providers/src/provider_http.rs`
      used by the OpenAI, Anthropic and gateway adapters: default `max_retries = 3`, exponential
      backoff with jitter (0.5 s base, 8 s cap, like the OpenAI SDK), retry only on rate limit,
      service (5xx) and timeout/connect errors, honor a numeric `Retry-After`. Tests use a zero-delay
      clock or tiny base delay. Closes the `__init__` rows that D-19 left partial.

## 3. Bedrock and Vertex (unit C, parallel, behind `bedrock` and `vertex`)

- [x] 3.1 Bedrock seam and chat. Tests `converse_request_shape`, `completion_model_is_the_configured_id`,
      `per_call_timeout_is_ignored`, `bedrock_does_not_record_usage` in `providers/tests/bedrock.rs`
      (runtime fake). Fill `providers/src/bedrock.rs` (`BedrockRuntime` seam, `BedrockChat`).
- [x] 3.2 Bedrock structured output. Tests `anthropic_ids_force_submit_extraction`,
      `eu_profile_uses_schema_aligned_extraction`, `invalid_tool_input_falls_back`.
- [x] 3.3 Bedrock errors. Tests `error_codes_map_like_upstream` (every code of the spec table, timeout,
      connection), `messages_carry_code_not_service_text`.
- [x] 3.4 Bedrock embeddings. Tests `titan_body_normalizes`, `cohere_body_uses_search_document`,
      `other_models_send_input_text`, `unknown_response_format_names_keys_only`,
      `batches_cap_at_25_and_keep_order`, `factory_unknown_model_fails_with_upstream_message`,
      `legacy_unknown_model_is_1024`, `wrong_length_vector_is_a_dimension_mismatch`,
      `embedding_failures_are_unclassified`.
- [x] 3.5 Bedrock SDK wire test. Test `sdk_client_round_trips_against_a_mock_endpoint` (real SDK client,
      `endpoint_url` to wiremock, static test credentials; one Converse, one InvokeModel, one
      `AccessDeniedException`). Credentials and region come only from options and the default chain;
      test `keys_are_not_options` is a compile-time property documented in the module.
- [x] 3.6 Vertex token seam and embeddings. Tests `predict_request_shape`,
      `gemini_embedding_sends_one_text_per_request`, `batch_caps_follow_the_model_table`,
      `legacy_defaults`, `legacy_dimensions_follow_output_dimensionality`,
      `legacy_rejects_non_positive_output_dimensionality`, `legacy_rejects_retired_model_at_construction`,
      `factory_defaults_to_text_embedding_004`, `factory_retired_model_fails_at_first_embed`,
      `factory_unknown_model_assumes_768` (checks the warning), `wrong_length_vector_is_a_dimension_mismatch`
      in `providers/tests/vertex.rs`. Fill `providers/src/vertex.rs`.
- [x] 3.7 Vertex chat. Tests `vertex_chat_request`, `vertex_structured_uses_schema_aligned_extraction`,
      `vertex_chat_errors_map_like_openai`.
- [x] 3.8 Vertex credentials. Tests `missing_adc_is_auth_without_paths`, `token_is_not_in_debug_or_errors`.
- [x] 3.9 Factory arms: replace the Bedrock and Vertex stubs; factory routing tests for `bedrock/` and
      `vertex_ai/` run with the features on.

## 4. Local bundles and legacy embedders (unit D, parallel)

- [x] 4.1 Bundle verification. Tests `manifest_digest_must_match_bundle_id`, `tampered_file_is_rejected`,
      `path_traversal_is_rejected`, `symbolic_links_are_rejected`, `oversized_file_is_rejected`,
      `model_id_must_match`, `pickle_weights_are_rejected`, `remote_code_config_is_rejected`,
      `non_bert_model_type_is_rejected`, `unsupported_module_is_rejected`,
      `unsupported_pooling_is_rejected`, `errors_do_not_include_file_contents` in
      `providers/tests/local_bert.rs`, using a synthetic bundle builder in the test file. Fill
      `providers/src/local_bert.rs` (verification only).
- [x] 4.2 Inference. Tests `verified_bert_bundle_embeds` (unit norm with Normalize),
      `cls_pooling_without_normalization`, `max_seq_length_truncates`, `inference_is_serialized_off_the_runtime`,
      `empty_batch_loads_nothing`.
- [x] 4.3 Dimensions, device and no download. Tests `factory_unknown_model_fails_with_upstream_message`,
      `declared_dimensions_must_equal_hidden_size`, `only_cpu_device_is_accepted`,
      `missing_bundle_does_not_download`, `legacy_default_model_and_cpu_only`,
      `legacy_unknown_model_declares_384`.
- [x] 4.4 Optional parity check. `#[ignore]` test `generic_loader_matches_minilm_candidate` comparing
      with `MiniLmEmbedder` on a configured local MiniLM bundle (needs `minilm-cpu` too).
      Unit D: compiled with `--features local-bert,minilm-cpu`; not run (no local bundles here).
- [x] 4.5 Legacy OpenAI embedder. Tests `legacy_truncates_by_characters`,
      `legacy_input_under_budget_is_unchanged`, `legacy_batch_truncates_each_input`,
      `truncation_warning_has_counts_only`, `legacy_unknown_model_falls_back_to_1536`,
      `legacy_sends_dimensions_only_when_not_1536`, `legacy_errors_are_unclassified_without_body`,
      `legacy_records_usage` in `providers/tests/openai_legacy.rs`. Fill `providers/src/openai_legacy.rs`.
- [x] 4.6 Factory arm: replace the local-bert stub; routing tests for sentence-transformers ids run with
      the feature on.

## 5. SDK, binary, docs and close (unit E)

- [x] 5.0 LLM extractor on the new contracts (Q-2, user decision). Tests
      `extractor_uses_native_structured_when_available`, `extractor_falls_back_to_json_mode`,
      `extractor_builds_a_default_provider_from_model_and_key`, `default_provider_needs_a_key_for_remote_models`
      in `providers/tests/llm_extractor.rs`. `providers/src/extraction.rs`: use
      `as_structured()`/`complete_structured` with the extraction schema when the provider offers it,
      otherwise today's JSON-mode path; build the default provider through `from_provider` from
      `model` + `api_key` like upstream `LLMEntityExtractor.__init__`. Closes the five extractor rows.
      Unit E: done, plus `structured_payload_is_validated_like_pydantic`,
      `a_custom_ontology_extracts_its_own_labels`, `the_poleo_ontology_keeps_the_default_payload`,
      `default_provider_options_cover_the_class_constructors`. `OntologyView` gained `domain_id` and
      `relation_types` for the labelled payload (D-26).
- [x] 5.1 Settings. Tests in `sdk/src/settings_tests.rs`: `cloud_embedding_fields_are_honored`,
      `embedding_provider_names_parse`, `llm_provider_names_parse`, `llm_section_is_honored`,
      `out_of_range_temperature_is_rejected`, `aws_keys_are_unknown_variables`,
      `judge_section_is_still_not_implemented`, `shorthands_are_read_from_env_and_dict`,
      `llm_key_is_redacted`. Update `sdk/src/settings.rs` and the deferred tables.
- [x] 5.2 Embedder factory. Tests `remote_providers_require_identity` (openai, bedrock, vertex_ai),
      `openai_builds_the_legacy_embedder`, `local_bundle_needs_the_feature`,
      `embedding_shorthand_uses_from_provider` in `sdk/src/embedding.rs`'s existing module or
      `sdk/tests/provider_settings.rs`. Update `sdk/src/embedding.rs`.
      Unit E: tests in `sdk/tests/provider_settings.rs`, plus feature-off tests for bedrock and vertex
      and `local_bundles_need_a_path_and_an_id`. `build_embedder` is now async and takes the ledger.
- [x] 5.3 LLM factory. Tests `llm_section_builds_the_provider`, `shorthand_without_route_is_configuration`,
      `extractor_uses_the_built_llm`, `llm_model_overrides_the_extraction_stage` in
      `sdk/tests/provider_settings.rs`. Add `sdk/src/llm.rs`; wire `sdk/src/extraction.rs`.
- [x] 5.4 Client usage. Tests `usage_after_an_openai_embedding` (Neo4j-free path or the existing live
      harness in `sdk/tests/bolt_client.rs`), `two_clients_do_not_share_counters`,
      `caller_supplied_ledger_is_shared`. Update `sdk/src/client.rs`.
      Unit E: live tests in `bolt_client.rs`, run with `MUNINN_REQUIRE_NEO4J=1` (8 passed).
- [x] 5.5 Dimension mismatch at connect. Test in the existing live harness: a connect against 8-dimension
      indexes with a 16-dimension embedder yields `EmbeddingDimensionMismatch` with expected 8, actual 16
      and the index name, still `SdkError::DimensionMismatch`. Update `neo4j/src/schema.rs`.
      Unit E: `connect_reports_the_embedding_dimension_mismatch` (live) and the updated inline schema test.
- [x] 5.6 Features: `sdk/Cargo.toml` and `apps/muninn/Cargo.toml` forward `bedrock`, `vertex`,
      `local-bert`.
- [x] 5.7 Binary flags. Tests in `apps/muninn/tests/cli.rs`: `embedding_shorthand_flag`,
      `vertex_flags_reach_the_factory`, `bedrock_flags_reach_the_factory`,
      `sentence_transformers_flags_reach_the_factory`. Update `apps/muninn/src/main.rs`.
- [x] 5.8 Top-level re-exports in `providers/src/lib.rs`.
- [x] 5.9 CI: feature test and clippy steps for `bedrock,vertex` (Linux) and `local-bert` (macOS job) in
      `dev/ci/pipeline.py` and `.github/workflows/ci.yml`; `check-repo-invariants.py` (`task-parity`,
      `ci-delegation-parity`) passes.
      Unit E: added to the existing `ci-clippy`, `ci-test-rust` and `ci-muninn-c1` steps (no new public
      task, so justfile and Makefile need no change); `check-repo-invariants.py` passes.
- [x] 5.10 Docs: new `docs/muninn/providers.md` (providers, factory strings, features, credentials, usage,
      local bundle format and how to build one, divergences D-1 to D-19, hazards); update
      `docs/muninn/sdk.md` (settings, shorthands, `usage()`), `docs/muninn/minilm-product.md` (relation to
      `local-bert`), `docs/muninn/extraction.md` (LLM from settings) and `docs/muninn/README.md` (index).
      Unit E: divergences D-1 to D-29 (D-22 to D-29 are new, see design.md). No license notice added:
      `docs/muninn/licenses/` keeps notices only for vendored or patched code and upstream references,
      and the AWS/Google crates are unmodified crates.io dependencies (stated in providers.md).
- [x] 5.11 Parity overlay: apply the row-disposition table of `design.md` to
      `docs/muninn/specs/parity-status.json`, regenerate `docs/muninn/specs/parity-matrix.csv`, run the
      parity gate and `dev/muninn/tests/test_parity_status.py`; the gate does not regress.
      Unit E: 113 rows applied (Q-1 and Q-2 rows implemented); the settings rows cite
      `settings_tests.rs`; five extraction factory reasons no longer point at E4. Gate: 17.7% -> 22.3%
      (459 of 2057); `test_parity_status.py` 45 tests OK.
- [x] 5.12 Bazel: `python3 dev/bazel/generate_build_files.py`, then `--check` and
      `python3 dev/bazel/check_inventory.py`; add reviewed exclusions for feature-gated targets only if
      `crate_universe` does not vendor their crates, and update `dev/bazel/README.md`.
      Unit E: `provider_settings` target generated and mapped in `cargo_inventory.json`;
      `MODULE.bazel.lock` refreshed with `dev/bazel/sync_lockfiles.sh --write`. No exclusion needed.
- [x] 5.13 Close: markdownlint on changed docs, `just ci-local` (or report which parts were blocked),
      verify report, QA report, archive.
      Unit E: markdownlint passed on every changed doc. `just ci-local` was not run; the focused checks
      listed in the unit E report ran instead. Verify (PASS WITH WARNINGS), QA (PASS WITH WARNINGS after the re-test) and archive done on
      2027-01-01; `just ci-local` was not run.
