# Acceptance QA Report: muninn-providers-0-9

## Identity

- Change: `muninn-providers-0-9` (E4, LLM and embedding providers of agent-memory 0.9.0)
- Mode: openspec
- QA phase: sdd-qa (acceptance; runs alongside sdd-verify, which owns technical conformance)
- Date: 2027-01-01
- Branch / commit: `feat/muninn-parity-e4-providers` at `2633d64a`

## Sources of Truth

- Proposal: `.agents/sdd/changes/muninn-providers-0-9/proposal.md`
- Specifications: `specs/muninn-llm-providers/spec.md`, `specs/muninn-embedding-providers/spec.md`,
  `specs/muninn-cloud-providers/spec.md`, `specs/muninn-sdk/spec.md`
- Design: `.agents/sdd/changes/muninn-providers-0-9/design.md`; decisions Q-1, Q-2 and Q-3 in `state.yaml`
- Tasks: `.agents/sdd/changes/muninn-providers-0-9/tasks.md`
- Operator docs: `docs/muninn/providers.md`, `docs/muninn/sdk.md`
- Technical verification: `verify-report.md` was not present when this QA ran (sdd-verify was running in
  parallel). This report does not depend on it.

## Target and Environment

- Target: the public Rust API of `muninn-providers`, `muninn-core` and `muninn-sdk`, and the `muninn`
  binary, used the way an external user or operator would use them.
- Harness: a separate Cargo workspace outside the repo, at
  `/private/tmp/claude-501/s/229447157771/scratchpad/e4-qa/`. It has two packages that depend on the
  workspace crates by path:
  - `qa-full`: `muninn-providers` and `muninn-sdk` with `bedrock`, `vertex` and `local-bert`;
  - `qa-default`: default features, to check compiled-out providers.

  The harness uses a copy of the repo `Cargo.lock` and the repo `[patch.crates-io]`. Its resolved versions
  are identical to the repo lock (checked with a script), it built `--offline`, and it downloaded no crate.
- Binary: `apps/muninn`, built with default features by
  `cargo build --offline --locked --manifest-path apps/muninn/Cargo.toml --target-dir <scratch>/target-bin`.
- Mock services: `wiremock` 0.6.5 (already in the lockfile) stood in for OpenAI `/chat/completions` and
  `/embeddings`, Anthropic `/v1/messages`, an OpenAI-compatible gateway (the LiteLLM route), the Vertex
  `:predict` and OpenAI-compatible chat endpoints, and the Bedrock runtime (Converse and InvokeModel). The
  Bedrock tests go through the real AWS SDK client in two ways: `endpoint_url` on
  `SdkBedrockRuntime::from_client`, and the factory or settings path with `AWS_ENDPOINT_URL_BEDROCK_RUNTIME`.
- Persistence: a throwaway `neo4j:5.26-community` container (`qa-e4-neo4j`, image already local, `--rm`)
  served only S22. It was stopped and removed; `docker ps -a` shows nothing left.
- Toolchain: `rust-toolchain.toml` channel 1.100, macOS (darwin).
- Credentials and permissions: synthetic values only. The API key was `SYNTH-SECRET-KEY-123`. The AWS
  environment was `AWS_ACCESS_KEY_ID=SYNTH-AKID-000` and `AWS_SECRET_ACCESS_KEY=SYNTH-SECRET-KEY-123`, with
  IMDS disabled and the shared config files pointed at missing paths. The Vertex token was
  `SYNTH-VERTEX-TOKEN-456`, from a test `AccessTokenSource`. `GOOGLE_APPLICATION_CREDENTIALS` pointed at a
  missing file. No real cloud service was called.
- Logging: every run used `RUST_LOG=trace`. The captured stdout and stderr files are in `<scratch>/logs/`.
- Repo writes: only this file. `git status` was clean before this report was written.

## Capability Inventory

| Capability | Availability | Selected? | Rationale / rejection reason |
|---|---|---|---|
| API or client requests against local mock HTTP servers | available | selected | Shows each adapter's request shape, retries, errors and responses without cloud access. |
| Public Rust API driven from an external crate | available | selected | The SDK and providers are libraries; an external path-dependency crate is the user's view. |
| CLI runs of the `muninn` binary | available | selected | Flags, help text and failures are what an operator sees. |
| Data and persistence (throwaway Neo4j) | available | selected (S22 only) | `client.usage()` exists only on a connected `MemoryClient`. |
| Log and secret scanning (grep of trace output) | available | selected | Covers the "no key, body or model output in errors or logs" requirement. |
| Filesystem adversarial checks (tampered, symlinked and traversal bundles) | available | selected | Local BERT bundle integrity rules. |
| Network-isolation probe (a proxy trap on `HTTP(S)_PROXY` and `ALL_PROXY`) | available | selected | Evidence that local-bert loads make no network connection. |
| Real AWS, Vertex, OpenAI or Anthropic endpoints | unavailable | rejected | Forbidden by the task, and no real credentials; mocks and SDK endpoint overrides replace them. |
| Browser, Playwright, accessibility, responsive, locale | not applicable | rejected | No web UI is in scope. |
| Bazel build or CI gates | available | rejected | Technical verification (sdd-verify) owns them. |

Runner or FSM execution: not used (`fallback` mode). Scenarios ran as `cargo test` targets that print
`QA-EVIDENCE [id] PASS|FAIL :: detail` lines. This is not deterministic runner enforcement.

## Scenario Matrix

Check totals: 203 checks in 30 scenarios. 202 checks pass and 1 fails. Every check's evidence line is in
`<scratch>/logs/*.log`, and the qa-default output was captured inline during the session.

| ID | Capability | Acceptance scenario | Result | Evidence or reason |
|---|---|---|---|---|
| S01 | API | `from_provider` LLM routing: a bare name, `openai/`, `anthropic/`, `bedrock/`, `vertex_ai/` (with and without a project), `litellm/` and `groq/` with and without `api_base`, `prefer_litellm`, `instructor/` | PASS | Bare → `openai/gpt-4o-mini`. Bedrock and Vertex build. Without a base: `No llm adapter available for provider 'litellm'.` and `'groq'`, naming `api_base` and without `pip install`. `instructor/` → `Structured`. 12/12 checks. |
| S02 | API | `from_provider` embedding routing: bare OpenAI names, bare and Hugging Face ids → sentence-transformers, Bedrock and Vertex dimensions, unknown models | PASS | `text-embedding-3-large` → 3072. `all-MiniLM-L6-v2`, `BAAI/bge-small-en-v1.5` and `vendor-x/...` route to `sentence-transformers`. Bedrock Titan v2 → 1024. An unknown Bedrock or OpenAI model gives upstream's dimension message. `vertex_ai/acme-embed` → 768 with one warning. |
| S03 | API | OpenAI reasoning vs standard request shape | PASS | `gpt-5-mini`, `max_tokens=260`: body keys `[max_completion_tokens, messages, model]`, `max_completion_tokens=8452`, timeout 600 s. `gpt-4o-mini`: `temperature=0.0`, `max_tokens=260`, `stop`, `response_format=json_object`, timeout 60 s. The message has no null fields. `Debug` is redacted. |
| S04 | API | OpenAI strict structured output, fallback after a 400, no fallback on a 401 | PASS | First request: `json_schema`, `strict=true`, `additionalProperties=false`, a typed `Person` result, and the ledger records 1 request. On a 400: 2 requests, and the second starts with `You are a structured data extraction system.` and the schema. On a 401: 1 request, kind `auth`. |
| S05 | API | The usage ledger per client: aggregation, isolation, `since`, `reset`, Anthropic not recording | PASS | Ledger A `{gpt-5-mini: requests 2, input 10, cached 4, output 6, reasoning 2}`. Ledger B `{}`. `since(now)` is `{}`. `since(before)` is the delta. Anthropic leaves the ledger empty. |
| S06 | API | Anthropic: first system message lifted, no temperature, forced `submit_extraction` tool, fallback without `tool_use` | PASS | `system="a"`, messages `[user hi, user b, user r]`, `max_tokens=64`, `stop_sequences=["END"]`. No `temperature`, `top_p`, `top_k` or `response_format`. Exactly one warning, `temperature=0.7 ignored`, for two 0.7 calls. The tool call sends `max_tokens=4096` and `tool_choice`, and the result comes in 1 request. Without `tool_use`: 2 requests, and the second is schema-aligned. |
| S07 | API | Retries (Q-1): a 429 then a 200, `Retry-After` honored, a 401 not retried, `max_retries=0`, a `Retry-After` over 60 s, Anthropic 529, gateway 503 | PASS | A 429 with `Retry-After: 2` then a 200: 2 requests in 2.003 s. A 401: 1 request. `max_retries=0` on a 500: 1 request. The default on a 503: 4 requests. `Retry-After: 120` is ignored (470 ms). `2.5` → `retry_after=2.5s`. An HTTP-date → unset. Anthropic 529 and gateway 503 each retry once and succeed. |
| S08 | API + logs | Typed error kinds per adapter, with no key, body marker, prompt or model output in `Display` or `Debug` | PASS | 21 status checks (400, 401, 403, 404, 422, 500 and 503 for OpenAI, Anthropic and the gateway) match the spec tables, including gateway 403, 404, 422 and 500 as unclassified. Messages name only the status, e.g. `invalid_request: openai returned HTTP 400`. Timeout → `timeout` (302 ms). Connection → `service`. Exhausted structured output → `structured_extraction` with 3 attempts and without `private-user-data`. |
| S09 | API | `instructor/` delegates to OpenAI strict mode; the gateway always sends temperature | PASS | The instructor request has `response_format.type=json_schema`. The gateway with `openai/gpt-5-mini` sends `temperature` and `max_tokens`, no `max_completion_tokens`, and a null content becomes `""`. |
| S10 | API | OpenAI embedding provider: explicit dimensions sent, batches of 100 with order kept, an empty batch, a dimension mismatch, errors | PASS | `dimensions=256` is sent and the ledger has 1 request and 7 tokens. 250 texts → requests of `[100,100,50]`, in order even though the mock replies in reverse. `[]` makes 0 requests. A 5-length vector → `embedding dimension mismatch`. A 400 body is not echoed. |
| S11 | API | Legacy OpenAI embedder: 32,000-character truncation, `dimensions` not sent at 1536, fallbacks, wrapped errors | PASS | A 40,000-character input → 32,000 sent. A 31,999-character input is unchanged. No `dimensions` field. An unknown model → 1536. 3-large → 3072. The error reads `failed to generate embedding: service`. |
| S12 | API | Dimension table lookups (exact, bare suffix, nested, unknown) | PASS | 1536, 384, 384, 3072, None, None (gemini-embedding-001, kept hazard), 1024. |
| S13 | API | Vertex through a mock with an injected token source: the predict request, gemini one-per-request, retired models on both paths, a dimension mismatch, token and ADC failures, chat through the OpenAI-compatible endpoint, structured output | PASS | Path `/v1/projects/p/locations/europe-west4/publishers/google/models/text-embedding-005:predict`, bearer token, `task_type=RETRIEVAL_DOCUMENT`, `outputDimensionality=768`. gemini makes 3 requests for 3 texts. A retired model is rejected at construction on the legacy path and at the first embed on the factory path (0 requests). A missing ADC → `auth: ... could not load Google Application Default Credentials`, with no path. Chat path `.../endpoints/openapi/chat/completions`, `model=google/gemini-2.5-flash`. |
| S14 | API (real AWS SDK → mock) | Bedrock Converse shape, SigV4, completion model, tool and EU schema-aligned structured output, error table, Titan and Cohere bodies, batch cap and order, unknown format, dimension mismatch, legacy 1024 | PASS | `system=[{a},{b}]`, roles `[user,user]`, `maxTokens=4096`, `stopSequences=["END"]`. `Authorization: AWS4-HMAC-SHA256 Credential=SYNTH-AKID-000/...`, and the secret is not on the wire. `Completion.model=anthropic.claude-3-haiku`, usage 10/4/14/0. AccessDenied → auth, Validation → invalid_request, ExpiredToken and ResourceNotFound → unclassified, each naming the code and HTTP status without body text. Titan `{"inputText","normalize":true}`, Cohere `{"texts","input_type":"search_document"}`. 30 texts → 30 requests, in order. |
| S15 | API (factory + AWS chain) | `from_provider("bedrock/...")` with `aws_region` embeds through the SDK default chain | PASS | 1 request, a 1024-length vector. The SigV4 scope contains `/eu-west-1/`, so `aws_region` won over `AWS_REGION=us-east-1`. |
| S16 | API + filesystem + network probe | Local BERT bundles: load and embed (mean+Normalize, CLS without Normalize), tampering, traversal, symlinks, non-BERT, `auto_map`, pickle, bundle id, model id, dimension and device checks, factory messages, missing bundle, no network | PASS | 2×8 vectors with L2 norm 1.0. Identity `st-bundle:<id>:mean:true`. CLS norm is 2.55. Tampered weights and tokenizer are rejected, the message names the file, and the sentinel content is not echoed. `../secret`, `1_Pooling/../../secret` and an absolute path → `invalid path`. A symlink → `not a regular file`. mpnet, `auto_map` and `pytorch_model.bin` are rejected. A missing bundle names the model and the path and says `Muninn never downloads models`. The proxy trap saw 0 connections. 24/24 checks. |
| S20 | API (SDK settings) | `NAM_EMBEDDING` and `NAM_LLM` shorthands, legacy provider and model, rejections, cloud fields, Bedrock through settings to the mock, missing identity, Vertex settings, a retired model | PASS | The shorthand gives 3072 dimensions, identity `openai:3-large:v1`, and the ledger records 1 request and 7 tokens. `NAM_LLM=groq/...` → `No llm adapter available for provider 'groq'.` The legacy pair → `anthropic/claude-sonnet-4-20250514`. `TEMPERATURE=3`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` (value not echoed), `PROVIDER=cohere`, `DIMENSIONS=zero` and `MAX_TOKENS=0` are each rejected, naming the variable. Bedrock through settings embeds 1024 dimensions. A retired Vertex model is rejected at settings read. Settings `Debug` is redacted. |
| S21 | API (extractor, Q-2) | `LlmEntityExtractor` uses native structured output, JSON mode for a plain provider, and JSON mode after a structured failure; `from_model` | PASS | OpenAI provider: 1 request with `json_schema`, `strict=true`, schema `ExtractionPayload`. A plain provider gets `json_object=true`. When structured output fails, the request sequence is `[json_schema, none, none, none, json_object]` and extraction succeeds. `from_model(None)` → `openai/gpt-4o-mini`. Without a key it fails, naming `api_key`. |
| S21b | API + logs | The extractor's JSON-mode error must not carry raw model output | FAIL | Reply `{"entities":"private-user-data"}` → `Display` = `provider error: LLM response did not match extraction shape: invalid type: string "private-user-data", expected a sequence at line 1 column 31`. See F-1. |
| S22 | API + persistence (Neo4j container) | Two `MemoryClient`s in one process; `client.usage()` after an OpenAI embedding | PASS | Client A, after `add_message` with an OpenAI embedder pointed at the mock: `{text-embedding-3-small: requests 1, input 7}`. Client B: `{}`. `since(now)` is empty. |
| S30 | API (default build) | Compiled-out providers name their cargo feature (factory, SDK settings, shorthands) | PASS | The factory names `bedrock`, `vertex` or `local-bert` for 6 model ids, without `pip install`. SDK: `` Vertex AI embeddings require building with the `vertex` feature ``, and the same for Bedrock and `local-bert`. Both shorthands name `bedrock`. 11/11 checks. |
| S31 | CLI | `muninn --help` shows the new embedding flags and provider values | PASS | Exit 0. `--embedding`, `--embedding-aws-region`, `--embedding-aws-profile`, `--embedding-project-id`, `--embedding-location`, `--embedding-task-type`, `--embedding-output-dimensionality`, `--embedding-batch-size`, `--embedding-device` and `--embedding-max-retries`, each with its `NAM_EMBEDDING__*` env. Provider values `bedrock`, `vertex-ai` and `sentence-transformers` show their feature. |
| S32 | CLI | Invalid combinations fail with a clear message before Neo4j is contacted | PASS | `--embedding-provider vertex-ai --embedding-project-id p --embedding-identity vertex:005:v1` → exit 1, `` Vertex AI embeddings require building with the `vertex` feature ``, as in the spec scenario. OpenAI without an identity, Vertex without a project, Bedrock and sentence-transformers on a default build, and `--embedding groq/foo` without a base all exit 1 with a configuration error. `--embedding-output-dimensionality 0` → clap exit 2. A valid `hash` embedder reaches the Neo4j connection step. The key and password do not appear in the output. |
| S33 | Logs | Trace-log sweep of every run for the synthetic key, the Vertex token, the Neo4j password, prompts and body markers | PASS (see F-2) | 0 occurrences of `SYNTH-SECRET-KEY-123`, `SYNTH-VERTEX-TOKEN-456`, `qa-e4-password-1`, `PROMPT-MARKER-*` and `private-user-data` in Muninn output. `BODY-MARKER-XYZ` appears 4 times, only in the AWS SDK's own TRACE lines (`aws_smithy_runtime::client::orchestrator`). |
| S34 | Dependency tree | A default build has no cloud SDK; local-bert pulls no hub client | PASS (see F-3) | The default `cargo tree -p muninn-providers -e normal` has no `aws-sdk-*`, `aws-config`, `aws-smithy-*` or `google-cloud-*`. The full build has 0 `hf-hub` and `ureq`. |

## Untested Scope

- Scope: calls to real AWS Bedrock, Google Vertex AI, OpenAI and Anthropic, including the real ADC token
  exchange, real SigV4 acceptance, and the real Vertex and Bedrock response formats beyond the documented
  shapes. Reason: forbidden by the task; no credentials. Re-run prerequisite: sandbox cloud accounts and
  an opt-in live test run.
- Scope: Bedrock throttling retries (the AWS SDK standard retry policy with backoff) and the timeout →
  `timeout` mapping through the SDK. Reason: not run, to keep the run bounded. Re-run prerequisite: a
  mock that returns `ThrottlingException` several times, plus a delayed-response mock.
- Scope: the `muninn` binary built with `bedrock,vertex,local-bert` (the features are compiled in and the
  flags succeed end to end). Reason: only the default binary was built. The same SDK factory is covered by
  S15, S16 and S20. Re-run prerequisite: `cargo build -p muninn --features bedrock,vertex,local-bert` and a
  Neo4j instance.
- Scope: Vertex through the SDK settings path with a real token. Reason: that path always uses
  `AdcTokenSource`, and there is no public hook to inject a token there. Only construction and the ADC
  failure were exercised; the mocked request shape was covered through the providers API (S13).
  Re-run prerequisite: a fake ADC file (a service account JSON with a local token URI) or real credentials.
- Scope: LLM usage recorded through `MemoryClient` extraction (`NAM_LLM` plus an LLM extraction stage).
  Reason: S22 covered the client ledger through embeddings. LLM recording was covered at the adapter
  level (S04, S05). Re-run prerequisite: Neo4j plus an `llm` extractor configured against the mock.

## Findings

| ID | Severity | Scenario / location | Evidence | Status |
|---|---|---|---|---|
| F-1 | P2 | S21b. `crates/muninn/providers/src/extraction.rs:1043` (`"LLM response did not match extraction shape: {err}"`) in the JSON-mode path of `LlmEntityExtractor::extract`, the fallback that Q-2 extended | The serde error is interpolated into the message, so model output reaches `Display`: `provider error: LLM response did not match extraction shape: invalid type: string "private-user-data", expected a sequence at line 1 column 31`. The requirement "Errors and logs never carry secrets, bodies or model output" (muninn-llm-providers) says no error message may contain raw model output. Model output can echo user text, and callers and the ingest pipeline surface extraction errors. The code predates E4 (`31b36abb`), but E4 establishes the requirement and Q-2 reworked this path. `complete_structured` in core already strips the serde message for the same reason. | open |
| F-2 | P3 | S33. Third-party logging (`aws_smithy_runtime::client::orchestrator`, TRACE) | With `RUST_LOG=trace`, the AWS SDK logs the Bedrock service error value, including the provider `message` (`BODY-MARKER-XYZ detail`) and the access key id in the resolved identity. The secret key is logged as `** redacted **`. Muninn's own lines are clean, and the binary defaults to `info`. Operator note: do not ship TRACE logs for `aws_*` targets. A doc mention in `providers.md` (Credentials) would help. | open (informational) |
| F-3 | P3 | S34. Spec scenario "Default build has no cloud crates" (muninn-cloud-providers) | The scenario asks for no `aws-` crate in `cargo tree -p muninn-providers -e normal`, but the default tree contains `aws-lc-rs` and `aws-lc-sys`, the rustls crypto provider that `reqwest` pulls in. No AWS SDK crate is present, so the intent holds, but the literal check fails. Suggest narrowing the wording to `aws-sdk-`, `aws-config`, `aws-smithy-` and `google-cloud-`. | open (spec wording) |
| F-4 | P3 | S30, S32. Remedy text in `factory::no_adapter`, surfaced by the SDK and the binary | Through the SDK or the binary, the remedy reads `` enable the `bedrock` cargo feature of muninn-providers `` and `set api_base to an OpenAI-compatible gateway`. An SDK or binary operator controls the `muninn-sdk` or `muninn` features and `NAM_EMBEDDING__BASE_URL` / `--embedding-base-url`, not `api_base`. The settings-level messages (`` Bedrock embeddings require building with the `bedrock` feature ``) are clear. UX polish only. | open |

Observation, not a finding: `vertex_ai/text-embedding-005` on the factory path logs `dimensions ... not in
defaults table; assuming 768.`, because upstream's table is stale. This is the documented "stale Vertex
table entries" hazard.

## Verdict

`PASS WITH WARNINGS` after the re-test below (original run: `FAIL`, F-1).

### Rationale

202 of 203 acceptance checks passed with observed evidence across every E4 capability:

- routing;
- the OpenAI, Anthropic, gateway, Instructor, Bedrock (through the real AWS SDK), Vertex and local-BERT
  adapters;
- retries as decided in Q-1;
- typed errors;
- the per-client ledger, including two live `MemoryClient`s on Neo4j;
- SDK settings and the binary flags;
- the Q-2 extractor behavior.

One acceptance scenario failed (F-1, P2): a raw model reply reaches an error message, which an explicit
security requirement of this change forbids. This is an observed behavior failure, so the verdict is
`FAIL` and not `PASS WITH WARNINGS`. The fix is local: drop the serde detail from the message, as
`complete_structured` already does. After it, only S21b needs re-running. F-2, F-3 and F-4 are P3 and do
not block on their own.

## Limitations and Handoff

- QA does not fix code. No product, test, spec or harness file in the repo was changed; only this report
  was written.
- Product acceptance is not claimed for live cloud behavior. Everything cloud-facing ran against local
  mocks through the public API, the real AWS SDK client and an injected Vertex token source.
- Runner or FSM enforcement was not used (`fallback` mode). The evidence is the `QA-EVIDENCE` lines printed
  by `cargo test` targets in the scratch workspace, plus CLI transcripts.
- The scratch harness and logs are in `/private/tmp/claude-501/s/229447157771/scratchpad/e4-qa/`
  (`qa-full/tests/*.rs`, `qa-default/tests/compiled_out.rs`, `logs/*.log`). The scratchpad is temporary.
- Follow-up for implementation:
  1. F-1: remove the interpolated serde error from the JSON-mode extraction error in
     `crates/muninn/providers/src/extraction.rs:1043`. Add a regression test in which a reply such as
     `{"entities":"private-user-data"}` must not appear in `Display`. Then re-run QA scenario S21b.
  2. F-3: narrow the spec scenario wording, or record the `aws-lc-rs` exception.
  3. F-4 (optional): make the factory remedy surface-neutral, or map it in the SDK and binary to
     `NAM_EMBEDDING__BASE_URL` / `--embedding-base-url` and the `muninn-sdk` / `muninn` features.
  4. F-2 (optional): add an operator note that AWS SDK TRACE logs carry service error messages.
- Next phase: fix F-1 in sdd-apply, then re-run sdd-qa (S21b) before sdd-archive.

## Re-test Addendum (2027-01-01, after fixes)

The orchestrator fixed the findings in `c2562cf3` (F-1, F-4) and `f9c604a3` (F-2, F-3), and the verify
follow-ups in `08922288`, `1a355738` and `782008e2`. The unchanged scratch harness then ran again at
`70f703e5` against the current code, with the original environment: synthetic AWS keys
(`SYNTH-AKID-000`), a non-existent `GOOGLE_APPLICATION_CREDENTIALS`, and a throwaway
`neo4j:5.26-community` container on `127.0.0.1:17687` that was removed afterwards.

| Target | Result |
|---|---|
| `qa-full` (all test files, `--no-fail-fast`) | every target passed; S21b `json-mode-error-no-model-output` PASS (`display=provider error: LLM response did not match extraction shape`) |
| `qa-full/tests/client_usage.rs` (S22, live Neo4j) | 1 passed: client A sees its usage, client B is empty |
| `qa-default/tests/compiled_out.rs` | 1 passed |

| Finding | Status after re-test |
|---|---|
| F-1 (P2) | Fixed; S21b passes, regression test `a_reply_of_the_wrong_shape_is_not_echoed_in_the_error` |
| F-2 (P3) | Documented in `docs/muninn/providers.md` (Credentials): AWS SDK `TRACE` logs and how to filter them |
| F-3 (P3) | Spec scenario narrowed to the AWS SDK crates; `aws-lc-rs` is the `reqwest` TLS backend |
| F-4 (P3) | Fixed; the hint names the `muninn-sdk` and binary features and the base URL settings |

Two first re-runs failed only because the harness environment was incomplete (no AWS keys for S20, no
Neo4j for S22); with the original environment both passed. The CLI transcripts were not re-captured; the
binary's flag behavior is covered by `apps/muninn/tests/cli.rs` (8 passed). Untested scope is unchanged:
live cloud services, a binary built with the cloud features, and Vertex via settings with a real token.
Verdict after the re-test: `PASS WITH WARNINGS`.
