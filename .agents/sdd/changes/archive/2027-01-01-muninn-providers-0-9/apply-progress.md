# Apply progress and TDD evidence: muninn-providers-0-9

Verify finding P2-1 noted that the feature commits hold tests and code together and that no per-task RED
evidence was persisted. This file records the evidence that exists and the accepted deviation.

## Accepted deviation

Units A to E ran as delegated implementation units. Each unit wrote every test before its code and
reported the RED run (the failure message and why it was the expected one) to the orchestrator, but the
RED output was not persisted per task, and each unit committed tests and code together per task group.
The orchestrator accepts this for E4: every spec scenario has a passing behavior test (verify: 101 of 102
compliant, one partial), and no evidence shows a test written after its code. From E5 on, units persist
per-task RED/GREEN evidence in this file.

## RED evidence reported by the units

- **Unit A** (foundation): every test target failed first on missing API; 1.2 and 1.4 were written
  together because `as_structured()` needs the `StructuredExtractor` trait, both seen failing first.
- **Unit B** (OpenAI family): every new target failed first on the missing API, the `NotSupported` stubs
  or the missing retry loop; the 2.2/2.3 tests and parts of 2.5/2.7 passed on their first run because the
  2.1, 2.5 and 2.7 implementations already covered them.
- **Unit C** (Bedrock, Vertex): the feature-gated targets failed first on the empty stubs.
- **Unit D** (local bundles, legacy embedder): every test was red before its code, except the 4.3 and 4.6
  tests, which passed when written because `from_options` and `legacy` landed with the 4.1 loader.
- **Unit E** (wiring): the extractor (5.0), settings and factory tests failed first on the missing
  structured path, settings keys and builders.

## RED evidence persisted for the review fixes (orchestrator, 2027-01-01)

| Finding | Test | RED output |
|---|---|---|
| QA F-1 | `providers/tests/llm_extractor.rs::a_reply_of_the_wrong_shape_is_not_echoed_in_the_error` | `provider error: LLM response did not match extraction shape: invalid type: string "private-user-data", expected a sequence at line 1 column 32` |
| QA F-4 | `providers/tests/defaults_factory.rs::no_gateway_names_api_base`, `compiled_out_provider_names_its_feature` | `FAILED. 9 passed; 2 failed` (no `NAM_LLM__BASE_URL`, no SDK or binary feature named) |
| Verify P3-3 | `providers/tests/vertex.rs::vertex_chat_honors_max_retries` | `max_retries Some(0)`: 4 requests received, 1 expected |
| Verify S-1 | `sdk/src/settings_tests.rs::out_of_range_temperature_is_rejected` (`NAM_LLM__MAX_RETRIES=11`) | the value was accepted (`unwrap_err` on `Ok`) |
| Verify S-1 | `apps/muninn/tests/cli.rs::embedding_max_retries_is_capped` | `--embedding-max-retries 11` was accepted |
| Verify S-2 | `providers/tests/anthropic_provider.rs::redirects_are_not_followed_so_the_key_stays_put` | the 307 was followed: `unwrap_err` on a successful reply from the other origin |

Each went GREEN with the fix in the commit named in the verify and QA addenda.
