# Design: muninn-providers-0-9 (E4)

Inputs: `proposal.md` (approved scope and user decisions), `exploration.md` (upstream catalog, cited as §),
and the delta specs under `specs/`. Paths are relative to the repository root unless they start with
`core/`, `providers/` or `sdk/`, which are relative to `crates/muninn/`.

## Decisions

| # | Decision | Rationale | Rejected |
|---|---|---|---|
| AD1 | Contracts, provider errors and the usage ledger live in `muninn-core`, in a new `llm` module (`core/src/llm.rs`) and `core/src/usage.rs`; `extraction.rs` re-exports `ChatMessage`, `CompletionOptions` and `LlmProvider` | Ports belong to the core; the SDK, the application and the providers all see them. No new core dependency: `serde_json` and `async-trait` are already there | A new crate (one more Bazel package for a few types); putting contracts in `muninn-providers` (the application could not name them) |
| AD2 | `LlmProvider::chat` is the new required method (upstream `complete`, returning `Completion`); `complete -> String` becomes a provided method over it | The proposal keeps `complete -> String` for extraction. Rust cannot overload the name, so the new method takes a new name and the old one keeps its signature. Every current caller (`LlmEntityExtractor`, the SDK) keeps calling `complete` unchanged | Renaming `complete` (breaks callers); two mutually defaulted methods (an implementor that overrides neither recurses forever) |
| AD3 | `StructuredExtractor` is a separate object-safe core trait over `serde_json::Value`, plus a generic `complete_structured::<T: DeserializeOwned>` helper; `LlmProvider::as_structured()` is a provided capability query (default none) | Upstream keeps the protocols apart (Instructor is structured-only). Generic methods are not object-safe; a validator closure keeps the retry loop inside the adapter while the caller's type stays generic. No `schemars` or `jsonschema` | A `schemars` dependency (the proposal excludes it); a blanket impl (prevents native overrides) |
| AD4 | Typed provider errors are a new `ProviderError { kind, message, attempts, validation_errors }` carried by a new `MemoryError::ProviderFailure(Box<ProviderError>)`; the dimension error is a new `MemoryError::EmbeddingDimensionMismatch(Box<DimensionMismatch>)` | Thirty call sites and pattern matches use `Provider(String)` and `DimensionMismatch(String)`; new variants keep them compiling. `category()` maps the new variants to the existing strings. `Box` keeps `MemoryError` small | Changing `Provider(String)` to a struct (30 edits, `message.contains` matches break) |
| AD5 | Adapters, schema-aligned extraction (`structured.rs`), the dimension table (`defaults.rs`), shared HTTP error mapping (`provider_http.rs`) and the factory (`factory.rs`) live in `muninn-providers` | Proposal approach. They use `reqwest` and the cloud SDKs, which the core must not see | Structured extraction in the core (the core would own prompts) |
| AD6 | One Rust type per upstream adapter pair, with a construction policy for the two upstream paths: `DimensionPolicy::{Strict, Fallback(n)}` and, for Vertex, `RetiredPolicy::{RejectAtConstruction, FailAtFirstEmbed}` | Upstream's new adapters wrap the legacy classes; their observable differences are only the dimension and retired-model rules. One type avoids duplicated request code | Two types per provider |
| AD7 | Bedrock uses `aws-config` and `aws-sdk-bedrockruntime`, optional, behind `bedrock` | User decision: official SDK crates, opt-in. SigV4, the default credential chain and retries come from the SDK | Hand-written SigV4 |
| AD8 | Vertex uses `google-cloud-auth` for ADC, optional, behind `vertex`; requests go through the existing `reqwest` client | See "Google auth crate" below | `gcp_auth`; the generated `google-cloud-aiplatform-v1` client (large, not needed for two REST calls) |
| AD9 | Generic local BERT bundles live in `providers/src/local_bert.rs` behind a new `local-bert` feature, using `candle-transformers::models::bert::BertModel`, `tokenizers` and `safetensors`. The pinned MiniLM path (`minilm.rs`, `muninn-c1-exporter`, `minilm-cpu`) is untouched | The C1 encoder is hard-wired to MiniLM shapes and to the C1 acceptance gate; generalizing it would put the gate at risk. The candle pins move to `[workspace.dependencies]` so both crates inherit one version | Generalizing `muninn-c1-exporter`; a second copy of the candle pins (the `sha2` duplicate lesson) |
| AD10 | The usage ledger is an `Arc<UsageLedger>` created by the SDK builder per client and passed to the factory in `ProviderOptions.usage`; OpenAI adapters take it with `with_usage` | User decision: per client. Explicit dependency instead of a global | A process-wide static |
| AD11 | Tests go in new integration targets, never new inline `#[cfg(test)]` modules; feature-gated targets use `[[test]] required-features` | Repository rule and the E3 lesson. Existing inline modules stay where they are | Inline modules |
| AD12 | Adapters never put provider bodies, keys or model output in `Display`, logs or `Debug`; structured attempts and validation messages live on the error value only | Security first (CLAUDE.md) and the proposal's security risk. Upstream uses `str(exc)` with bodies: documented divergence D-14 | Matching upstream messages |
| AD13 | Muninn keeps its vector-length check in every embedder | Data integrity is a baseline; a wrong-length vector would corrupt an index. Documented divergence D-4 | Upstream's unchecked contract |

## Google auth crate

Both candidates were read with `cargo info` on 2027-01-01. The workspace builds with Rust 1.100
(`rust-toolchain.toml`); the declared `rust-version = "1.81"` is not enforced by the resolver
(`resolver = "2"`), so the toolchain is the real bound.

| | `google-cloud-auth` 1.20.0 | `gcp_auth` 0.13.1 |
|---|---|---|
| Publisher | Google (`googleapis/google-cloud-rust`) | Community (`djc/gcp_auth`) |
| License | Apache-2.0 | MIT |
| `rust-version` | 1.93 (≤ 1.100) | 1.85 |
| HTTP stack | `reqwest` 0.13 (the workspace version), `rustls` 0.23, `aws-lc-rs` (already in `Cargo.lock`) | `hyper` 1 + `hyper-rustls` 0.27 + `hyper-util` (a second client stack) |
| New transitive crates | `google-cloud-gax`, `jiff`, `time`, `hmac` 0.13, `sha2` 0.11, `base16ct` | `hyper-rustls`, `http-body-util`, `jiff` |
| ADC sources | key file, gcloud user, metadata server, external accounts, impersonation | key file, gcloud user, metadata server |
| Release cadence | 1.x, frequent | 0.x, occasional |

**Choice: `google-cloud-auth`**, with `default-features = false` and `features =
["default-rustls-provider"]` (drops the ID-token backend and `jsonwebtoken`). It is the official crate the
user chose, it reuses the workspace `reqwest` 0.13, and it covers every ADC source. Costs, accepted because
they exist only with `vertex` on: `google-cloud-gax` and a second `sha2` (0.11, transitive only; the
workspace-deps rule concerns member manifests). The 14-day Cargo cooldown picks the newest version older
than two weeks; `cargo audit` runs on `Cargo.lock`, which records optional dependencies.

Bedrock: `aws-config` (default features: `rt-tokio`, `default-https-client`, `credentials-process`, `sso`)
and `aws-sdk-bedrockruntime` (default features), both `rust-version` 1.94.1 (≤ 1.100). The client is built
with `BehaviorVersion::latest()`, the configured region and profile, and a `TimeoutConfig` read timeout of
60 seconds.

## Contract migration

Core (`core/src/llm.rs`):

```rust
pub enum ChatRole { System, User, Assistant, Tool }            // serde lowercase
pub struct ChatMessage { pub role: ChatRole, pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub tool_call_id: Option<String> }
#[derive(Default)] pub struct CompletionOptions { pub temperature: f64, pub json_object: bool,
    pub max_tokens: Option<u32>, pub stop: Vec<String>, pub timeout: Option<Duration> }
pub struct Usage { pub prompt_tokens: u64, pub completion_tokens: u64, pub total_tokens: u64,
    pub cached_tokens: u64, pub cost_usd: Option<f64> }
pub struct Completion { pub content: String, pub model: String, pub usage: Option<Usage>,
    pub finish_reason: Option<String>, pub raw: Option<serde_json::Value> }

#[async_trait] pub trait LlmProvider: Send + Sync {
    fn model(&self) -> &str { "unknown" }
    async fn chat(&self, messages: &[ChatMessage], options: &CompletionOptions) -> MemoryResult<Completion>;
    async fn complete(&self, messages: &[ChatMessage], options: &CompletionOptions) -> MemoryResult<String> {
        Ok(self.chat(messages, options).await?.content)
    }
    fn as_structured(&self) -> Option<&dyn StructuredExtractor> { None }
}
```

`ChatRole` implements `PartialEq<&str>`, so assertions such as `message.role == "system"` keep working.
No code builds `ChatMessage` with a struct literal today, so the new fields break nothing.

Implementors that move from `complete` to `chat` (all in unit A, mechanically: wrap the `String` in a
`Completion`):

| Implementor | File | Later owner |
|---|---|---|
| `OpenAiChat` | `providers/src/llm.rs` | B rewrites |
| `AnthropicChat` | `providers/src/anthropic.rs` | B rewrites |
| `OllamaChat` | `providers/src/ollama.rs` | B |
| `Canned`, `Failing` (inline doubles) | `providers/src/extraction.rs` | A only |
| `Canned` | `providers/tests/llm_extractor.rs` | A only |
| `Canned` | `sdk/tests/extractor_builder.rs` | A only |

`CompletionOptions { temperature, json_object: true }` in `providers/src/extraction.rs` gains
`..CompletionOptions::default()`. Callers of `complete` do not change: `LlmEntityExtractor::extract` and
the SDK extractor stages. Enrichment has no LLM dependency today, so it is unaffected.

`Embedder` (`core/src/ports.rs`) gains two provided methods, `model()` and `embed_one()`, so its
thirty-odd implementors (most are test doubles in `neo4j`, `bridge`, `application` and `apps/muninn`)
compile unchanged.

Exhaustive matches on `MemoryError` that gain arms in unit A: `sdk/src/error.rs` (`From<MemoryError>`)
and `bridge/src/lib.rs` (`ProviderFailure` → 502 for `service`/`timeout`, 429 for `rate_limit`, 500
otherwise; `EmbeddingDimensionMismatch` → 409, like `DimensionMismatch`). The bridge keeps answering with
`err.to_string()`, which is safe because `Display` carries no body (AD12).

## Structured extraction in Rust

```rust
pub struct ResponseSchema { pub name: String, pub schema: serde_json::Value }
pub type Validator<'a> = &'a (dyn Fn(&serde_json::Value) -> Result<(), String> + Send + Sync);
pub struct StructuredRequest<'a> { pub schema: &'a ResponseSchema, pub validate: Validator<'a>,
    pub temperature: f64, pub max_retries: u32, pub timeout: Option<Duration> }
#[async_trait] pub trait StructuredExtractor: Send + Sync {
    async fn complete_structured_value(&self, messages: &[ChatMessage], request: &StructuredRequest<'_>)
        -> MemoryResult<serde_json::Value>;
}
pub async fn complete_structured<T: DeserializeOwned>(x: &dyn StructuredExtractor, messages: &[ChatMessage],
    schema: &ResponseSchema, options: StructuredOptions) -> MemoryResult<T>;
```

The helper builds `validate` as `serde_json::from_value::<T>(value.clone())`, mapping the serde message
into the `Err(String)`, then deserializes the accepted value once more. `ResponseSchema.name` stands in
for pydantic's `Model.__name__` in prompts, tool descriptions and the OpenAI `json_schema.name`.

`providers/src/structured.rs` holds `SYSTEM_TEMPLATE`, the two retry templates, `tolerant_json_parse`
(hand-written scanner: no `regex` crate; the fence, brace-span, smart-quote and trailing-comma rules are
byte-level and follow §6 exactly, including the non-string-aware comma rule) and
`schema_aligned_extract(provider: &dyn LlmProvider, …)`. Serde reports one issue without a JSON path, so
the validation retry prompt has one line `- $: <message>` (D-3). Pretty-printing uses
`serde_json::to_string_pretty` (indent 2, like `json.dumps(indent=2)`; key order follows the caller's
`Value`).

## Usage ledger

`core/src/usage.rs`: `UsageLedger { totals: Mutex<BTreeMap<String, UsageTotals>> }` with `record`,
`record_response(model, Option<&ReportedUsage>)`, `snapshot() -> UsageSnapshot`, `since(&UsageSnapshot)`
and `reset()`. `ReportedUsage` mirrors OpenAI's usage JSON with every field optional. The lock is a
`std::sync::Mutex` held only for a map update (no `await` inside); a poisoned lock recovers the inner map,
as a lost counter update must not fail a provider call.

Threading: `MemoryClientBuilder` creates `Arc<UsageLedger>` (or takes one from `.usage(ledger)`) →
`build_embedder(settings, &ledger)` and `build_llm(settings, &ledger)` → `ProviderOptions { usage:
Some(ledger), .. }` → `from_provider` → `OpenAiChat::with_usage`, `OpenAiEmbedder::with_usage`. The
legacy OpenAI embedder wraps `OpenAiEmbedder`, so it records through it. `MemoryClient::usage()` returns
`&Arc<UsageLedger>`. Record key: `response.model`, else the configured bare model.

## Errors

```rust
#[non_exhaustive] pub enum ProviderErrorKind { Auth, RateLimit { retry_after: Option<Duration> }, Timeout,
    InvalidRequest, Service, StructuredExtraction }
pub struct ProviderError { kind, message: String, attempts: Vec<String>, validation_errors: Vec<String> }
pub struct DimensionMismatch { pub expected: usize, pub actual: usize, pub index_name: String }
```

`Display` of `ProviderError` is `"{kind}: {message}"`; `message` is built by the adapter from the provider
name, the HTTP status or AWS error code and a fixed phrase. Unclassified failures (upstream "re-raised
unchanged") use the existing `MemoryError::Provider(String)` with the same sanitized message.
`provider_http.rs` holds `retry_after_from_headers` (numeric seconds via `f64` parse and
`Duration::try_from_secs_f64`; anything else is `None`) and the status tables below. `reqwest::Error`
maps by `is_timeout()` → timeout, `is_connect()` or `is_request()` → service; a body that does not parse
is unclassified.

| Status / failure | OpenAI, Anthropic, Vertex chat | Gateway (LiteLLM) | Bedrock (code) |
|---|---|---|---|
| 401 | auth | auth | `UnrecognizedClientException`, `InvalidSignatureException`, `AccessDeniedException` → auth |
| 429 | rate limit + `retry_after` | rate limit + `retry_after` | `ThrottlingException`, `TooManyRequestsException` → rate limit, no delay |
| timeout | timeout | timeout | read/connect timeout → timeout |
| 400 | invalid request | invalid request | `ValidationException` → invalid request |
| connection failure | service | service | dispatch failure → service |
| 503 | service | service | `ServiceUnavailableException`, `InternalServerException`, `ModelTimeoutException` → service |
| other ≥ 500 | service | unclassified | other codes → unclassified |
| other 4xx (403, 404, 409, 422) | invalid request | unclassified | — |

Embedding adapters: OpenAI provider path uses the OpenAI column; the legacy OpenAI embedder, Bedrock,
Vertex and local bundles return unclassified errors (upstream `EmbeddingError`), except Vertex token
failures (auth) and dimension mismatches.

The connect-time index check in `neo4j/src/schema.rs` builds `EmbeddingDimensionMismatch` with the expected
and actual dimensions and the index name (unit E). Its existing callers match on the category, so the SDK
still returns `SdkError::DimensionMismatch`.

## Adapters

- **OpenAI** (`llm.rs`, `embeddings.rs`): `reqwest` with a client per adapter; the reasoning-model client
  uses `max(timeout, 600 s)`. `return_raw` keeps the response `Value`. Strict structured output as in the
  spec; the strict schema is a clone with top-level `additionalProperties: false` when `type == "object"`.
  `OpenAiEmbedder` keeps `new(base_url, api_key, model, dimensions)` and `with_identity`, and gains
  `with_batch_size`, `with_request_dimensions`, `with_usage` and a `from_options` constructor for the
  factory. The batch size changes from 2,048 to upstream's 100.
- **Anthropic** (`anthropic.rs`): keeps `new`/`with_base_url`, gains `ProviderOptions` fields
  `cache_system` and `default_max_tokens`; `static TEMPERATURE_WARNED: AtomicBool` gives the process-wide
  warn-once. The current request sends `temperature` and `response_format`, and the error includes the
  response body; all three go.
- **Gateway** (`litellm.rs`): `GatewayChat` and `GatewayEmbedder` over the same request code as OpenAI
  with the gateway error column; model verbatim.
- **Instructor** (`instructor.rs`): `InstructorProvider { inner: Arc<dyn LlmProvider> }`, implements only
  `StructuredExtractor`, delegating to `inner.as_structured()`; an inner without one uses
  schema-aligned extraction.
- **Bedrock** (`bedrock.rs`, `#[cfg(feature = "bedrock")]`): a crate-private seam `trait BedrockRuntime
  { async fn converse(&self, ConverseCall) -> Result<ConverseReply, BedrockCallError>; async fn
  invoke_model(&self, InvokeCall) -> Result<Vec<u8>, BedrockCallError> }` with one SDK implementation.
  `BedrockCallError::{Timeout, Connect, Service { code, status }, Other}` is built from
  `SdkError` (`TimeoutError` or `DispatchFailure::is_timeout` → Timeout, other dispatch failures →
  Connect, `ServiceError` → `ProvideErrorMetadata::code()`). JSON schema `Value` → SDK `Document` for
  `inputSchema`. Chunk concurrency uses `futures::future::try_join_all` (workspace `futures`).
- **Vertex** (`vertex.rs`, `#[cfg(feature = "vertex")]`): a crate-private seam `trait AccessTokenSource {
  async fn bearer(&self) -> MemoryResult<Secret> }` with an ADC implementation over
  `google_cloud_auth::credentials::Builder` (scope `https://www.googleapis.com/auth/cloud-platform`).
  Embeddings: `POST {endpoint}/v1/projects/{p}/locations/{l}/publishers/google/models/{m}:predict` with
  `instances: [{content, task_type}]` and `parameters.outputDimensionality`; the host is
  `{l}-aiplatform.googleapis.com` (`aiplatform.googleapis.com` for `global`). Chat: the OpenAI adapter with
  base `{endpoint}/v1/projects/{p}/locations/{l}/endpoints/openapi`, model `google/<m>` and the bearer
  token as key per request. The endpoint is overridable (trusted configuration) for tests.
- **Local BERT** (`local_bert.rs`, `#[cfg(feature = "local-bert")]`): verify the manifest digest against
  `bundle_id`, open each listed file under the canonical root with `symlink_metadata` checks, read it with a
  size cap while hashing, then build `Tokenizer::from_bytes`, `BertModel::load` over
  `VarBuilder::from_buffered_safetensors` and the pooling and normalization settings from the verified
  bytes only (no re-open, no TOCTOU window). Inference mirrors `MiniLmEmbedder`: one `Semaphore(1)` permit
  acquired before `spawn_blocking`, chunks of 32, finite-value and length checks. Identity key
  `st-bundle:{bundle_id}:{pooling}:{normalize}`.
- **Legacy OpenAI** (`openai_legacy.rs`): `LegacyOpenAiEmbedder { inner: OpenAiEmbedder }` adds
  character truncation with the warning, the 1,536 fallback, `dimensions` only when ≠ 1536 and error
  rewrapping. It depends only on `OpenAiEmbedder`'s public API, fixed in unit A.

## Factory

```rust
pub enum ProviderKind { Llm, Embedding }
#[derive(Default)] pub struct ProviderOptions { pub api_key: Option<Secret>, pub api_base: Option<String>,
    pub organization: Option<String>, pub timeout: Option<Duration>, pub return_raw: bool,
    pub cache_system: bool, pub default_max_tokens: Option<u32>, pub dimensions: Option<usize>,
    pub batch_size: Option<usize>, pub aws_region: Option<String>, pub aws_profile: Option<String>,
    pub project_id: Option<String>, pub location: Option<String>, pub task_type: Option<String>,
    pub bundle_path: Option<PathBuf>, pub bundle_id: Option<String>, pub device: Option<String>,
    pub usage: Option<Arc<UsageLedger>> }
pub enum Resolved { Llm(Arc<dyn LlmProvider>), Structured(Arc<dyn StructuredExtractor>), Embedding(Arc<dyn Embedder>) }
pub fn resolve_route(model: &str, kind: ProviderKind, prefer_litellm: bool) -> Route;   // pure
pub async fn from_provider(model: &str, kind: ProviderKind, prefer_litellm: bool, options: ProviderOptions)
    -> MemoryResult<Resolved>;
```

`resolve_route` implements §8 steps 1-4 plus the `instructor/` prefix and is tested without I/O.
`from_provider` is `async` because the AWS config loader is. Each adapter module exposes
`pub(crate) fn from_options(model, &ProviderOptions) -> MemoryResult<…>` (Bedrock: `async`). Unit A
writes `factory.rs` calling these functions, the `#[cfg(not(feature = …))]` arms that return the
feature-named error, and stub bodies in each adapter module that return `NotSupported`; units B, C and D
replace only the stubs in files they own. The `Secret` type moves from `muninn-sdk` to `muninn-core` so
the factory options can carry keys without a new dependency; the SDK re-exports it.

## SDK and binary

- `sdk/src/settings.rs`: `EmbeddingSettings` gains `batch_size`, `device`, `project_id`, `location`,
  `task_type`, `output_dimensionality`, `aws_region`, `aws_profile` and `shorthand`; `EmbeddingProvider`
  gains `Bedrock`, `VertexAi`, `SentenceTransformers`. New `LlmSettings` (`provider`, `model`, `api_key`,
  `temperature`, `max_tokens`, `base_url`, `shorthand`). The `llm` section, `extraction.llm_model` and the
  E4 embedding fields leave `DEFERRED_SECTIONS`, `DEFERRED_FIELDS` and `DEFERRED_TOP_LEVEL`; `aws_access_key_id`
  and `aws_secret_access_key` are rejected as unknown. Secrets use `Secret`.
- `sdk/src/embedding.rs`: `build_embedder(settings, &ledger)` gains the three providers and the shorthand.
- `sdk/src/llm.rs` (new): `build_llm(settings, &ledger)`.
- `sdk/src/client.rs`: ledger creation, `.usage(ledger)`, `.llm(provider)`, `usage()`; the extractor
  factory (`sdk/src/extraction.rs`) receives the built LLM.
- `sdk/src/error.rs`: `SdkError::Provider(String)` (operational) and the new `From` arms.
- Features: `muninn-sdk` and `apps/muninn` forward `bedrock`, `vertex` and `local-bert`.
- `apps/muninn/src/main.rs`: the flags of the spec. The binary has no LLM consumer (its extraction is the
  spaCy sidecar), so it gets no LLM flags.

## Testing strategy

- HTTP adapters: `wiremock` 0.6, already a dev-dependency of `muninn-providers` and `muninn-sdk`. Request
  shapes with `body_partial_json` and custom matchers for absent fields; errors from `ResponseTemplate`
  statuses and headers. Bodies in error tests contain a `sk-test-SECRET` sentinel that must never appear
  in `Display`, `Debug` or captured logs.
- Logs: a `tracing` test subscriber writing to a buffer (dev-dependency `tracing-subscriber` 0.3, the
  version `muninn-observability` and `apps/muninn` already use) checks warn-once, the truncation warning and that no log contains the sentinel.
- Bedrock: fakes of the `BedrockRuntime` seam for request shape, batching, concurrency and error mapping.
  One wire test builds the real SDK client against a wiremock endpoint (`endpoint_url`) with static test
  credentials (`aws_credential_types::Credentials::new("test-access-key", "test-secret-key", …)`,
  dev-dependency) to prove the SDK conversion of one Converse call, one InvokeModel call and one
  `x-amzn-ErrorType: AccessDeniedException` reply. The strings do not match AWS key patterns, so gitleaks
  stays quiet.
- Vertex: a fake `AccessTokenSource` and a wiremock endpoint. The ADC implementation is covered by one
  test that points `GOOGLE_APPLICATION_CREDENTIALS` at a missing file in a child process environment and
  expects `auth` without the path.
- Local BERT: the test builds a tiny synthetic bundle in a temporary directory (random-free deterministic
  weights written with `candle_core::safetensors::save`, hidden size 8, one layer, a WordPiece
  `tokenizer.json` built in the test) and its manifest. An `#[ignore]` test compares the generic loader with
  `MiniLmEmbedder` on a real local MiniLM bundle when one is configured.
- Real cloud calls are not part of CI.
- CI runs `muninn-providers` without `--all-features` today. Unit E adds one step to `dev/ci/pipeline.py`
  (reached by `just` and `make`) and to `.github/workflows/ci.yml`: `cargo test --locked -p
  muninn-providers --features bedrock,vertex` on Linux and `--features local-bert` on the macOS job that
  already runs `minilm-cpu`, each with the matching clippy run.

## Cargo, Bazel and inventory

- `Cargo.toml` (workspace): move `candle-core`, `candle-nn`, `candle-transformers` (`=0.11.0`,
  `default-features = false`), `safetensors` (`=0.8.0`) and `tokenizers` (`=0.22.2`, `onig`) into
  `[workspace.dependencies]`; `crates/muninn/c1-exporter/Cargo.toml` inherits them with `workspace =
  true` (no version change).
- `providers/Cargo.toml`: features `bedrock = ["dep:aws-config", "dep:aws-sdk-bedrockruntime"]`,
  `vertex = ["dep:google-cloud-auth"]`, `local-bert = ["dep:candle-core", "dep:candle-nn",
  "dep:candle-transformers", "dep:safetensors", "dep:tokenizers"]`; `futures.workspace = true`;
  dev-dependencies `tracing-subscriber` (0.3, as in `muninn-observability`), `tempfile` (workspace) and
  `aws-credential-types`. `[[test]]`
  entries with `required-features` for `bedrock`, `vertex` and `local_bert`.
- `Cargo.lock` gains the optional trees; `cargo audit` covers them.
- Bazel: `python3 dev/bazel/generate_build_files.py` regenerates `BUILD.bazel` files and
  `dev/bazel/cargo_inventory.json` for every new test target. If `crate_universe` does not vendor the
  optional cloud and candle crates (as with `export_minilm_c1`), the three feature-gated targets get
  reviewed exclusions in `generate_build_files.py` and `dev/bazel/README.md`, with the same reason.
  `python3 dev/bazel/check_inventory.py` must pass.
- `docs/muninn/licenses/`: check whether shipping the feature-gated crates needs notices (AWS SDK and
  `google-cloud-auth` are Apache-2.0).

## Work units and file ownership

A lands first, as one commit series; B, C and D then run in parallel on disjoint files; E closes.

| Unit | Owns (creates or edits) |
|---|---|
| **A — foundation** | `core/src/llm.rs`, `core/src/usage.rs`, `core/src/error.rs`, `core/src/ports.rs` (`Embedder` provided methods), `core/src/extraction.rs` (re-exports, moved types), `core/src/lib.rs`, core `Secret`; `core/tests/llm_contracts.rs`, `core/tests/extraction.rs` (role assertions); `providers/src/lib.rs`, `providers/src/structured.rs`, `providers/src/defaults.rs`, `providers/src/provider_http.rs`, `providers/src/factory.rs`, stub files `litellm.rs`, `instructor.rs`, `bedrock.rs`, `vertex.rs`, `local_bert.rs`, `openai_legacy.rs`; mechanical `chat` migration in `llm.rs`, `anthropic.rs`, `ollama.rs`, `extraction.rs`; `providers/Cargo.toml`, workspace `Cargo.toml`, `c1-exporter/Cargo.toml`, `Cargo.lock`; `providers/tests/{structured,defaults_factory,embedder_contract,llm_extractor}.rs` and empty `bedrock.rs`, `vertex.rs`, `local_bert.rs` test files (declared as `[[test]]` targets); `sdk/tests/extractor_builder.rs` (double), `sdk/src/error.rs`, `sdk/src/secret.rs` (re-export), `bridge/src/lib.rs` |
| **B — OpenAI family** | `providers/src/{llm,anthropic,litellm,instructor,embeddings,ollama}.rs`; `providers/tests/{openai_provider,anthropic_provider,gateway_provider,openai_embeddings}.rs` |
| **C — cloud** | `providers/src/{bedrock,vertex}.rs`; `providers/tests/{bedrock,vertex}.rs` |
| **D — local and legacy** | `providers/src/{local_bert,openai_legacy}.rs`; `providers/tests/{local_bert,openai_legacy}.rs` |
| **E — wiring and close** | `sdk/src/{settings,settings_tests,embedding,llm,client,extraction,lib}.rs`, `sdk/Cargo.toml`, `sdk/tests/provider_settings.rs`; `apps/muninn/src/main.rs`, `apps/muninn/Cargo.toml`, `apps/muninn/tests/cli.rs`; `neo4j/src/schema.rs`; top-level re-exports in `providers/src/lib.rs`; `docs/muninn/*`; `docs/muninn/specs/parity-status.json` and the regenerated matrix; `dev/ci/pipeline.py`, `.github/workflows/ci.yml`; Bazel files and inventory |

D's legacy embedder wraps B's `OpenAiEmbedder` through the public API that A fixes (`new`,
`with_identity`, `with_batch_size`, `with_request_dimensions`, `with_usage`), so D can start against A's
version while B rewrites the internals. The only shared edit after A is the top-level re-exports in
`providers/src/lib.rs`, which E does.

## Row disposition

113 rows: the 109 rows whose `source_ref` is under `llm/`, `embeddings/` or
`extraction/llm_extractor.py`, plus the four `config/settings.py` provider types. `…` stands for
`src/neo4j_agent_memory`; test paths are relative to `crates/muninn/` and become
`cargo:crates/muninn/<path>::<test>` in the overlay. The column "Reason" is the overlay `reason` for
non-implemented rows (see Divergences and Open questions).

Totals: **85 implementado, 25 parcial, 3 no_aplica, 0 left open.** The five LLM-extractor rows that stay
`parcial` are unchanged by E4 and wait on Q-2. Rows that already have test ids (the LLM-extractor rows) keep them and add
the one listed here.

| Row | Planned status | Test | Reason |
|---|---|---|---|
| `api:…/embeddings/base.py:BaseEmbedder.dimensions` | implementado | `providers/tests/embedder_contract.rs::default_embed_batch_is_sequential` |  |
| `api:…/embeddings/base.py:BaseEmbedder.embed` | implementado | `providers/tests/embedder_contract.rs::default_embed_batch_is_sequential` |  |
| `api:…/embeddings/base.py:BaseEmbedder.embed_batch` | implementado | `providers/tests/embedder_contract.rs::default_embed_batch_is_sequential` |  |
| `api:…/embeddings/base.py:Embedder.dimensions` | implementado | `providers/tests/embedder_contract.rs::embed_one_equals_embed` |  |
| `api:…/embeddings/base.py:Embedder.embed` | implementado | `providers/tests/embedder_contract.rs::embed_one_equals_embed` |  |
| `api:…/embeddings/base.py:Embedder.embed_batch` | implementado | `providers/tests/embedder_contract.rs::empty_batch_returns_empty_without_calls` |  |
| `api:…/embeddings/base.py:adapt_to_embedding_provider` | no_aplica | — | one `Embedder` trait serves both protocols |
| `api:…/embeddings/base.py:adapt_to_legacy_embedder` | no_aplica | — | one `Embedder` trait serves both protocols |
| `api:…/embeddings/bedrock.py:BedrockEmbedder.__init__` | parcial | `providers/tests/bedrock.rs::legacy_unknown_model_is_1024` | no explicit keys (D-5) |
| `api:…/embeddings/bedrock.py:BedrockEmbedder.dimensions` | implementado | `providers/tests/bedrock.rs::legacy_unknown_model_is_1024` |  |
| `api:…/embeddings/bedrock.py:BedrockEmbedder.embed` | implementado | `providers/tests/bedrock.rs::titan_body_normalizes` |  |
| `api:…/embeddings/bedrock.py:BedrockEmbedder.embed_batch` | implementado | `providers/tests/bedrock.rs::batches_cap_at_25_and_keep_order` |  |
| `api:…/embeddings/openai.py:OpenAIEmbedder.__init__` | implementado | `providers/tests/openai_legacy.rs::legacy_unknown_model_falls_back_to_1536` |  |
| `api:…/embeddings/openai.py:OpenAIEmbedder.dimensions` | implementado | `providers/tests/openai_legacy.rs::legacy_unknown_model_falls_back_to_1536` |  |
| `api:…/embeddings/openai.py:OpenAIEmbedder.embed` | parcial | `providers/tests/openai_legacy.rs::legacy_truncates_by_characters` | char budget only (D-9) |
| `api:…/embeddings/openai.py:OpenAIEmbedder.embed_batch` | parcial | `providers/tests/openai_legacy.rs::legacy_batch_truncates_each_input` | char budget only (D-9) |
| `api:…/embeddings/sentence_transformers.py:SentenceTransformerEmbedder.__init__` | parcial | `providers/tests/local_bert.rs::legacy_default_model_and_cpu_only` | local bundle, CPU (D-10) |
| `api:…/embeddings/sentence_transformers.py:SentenceTransformerEmbedder.dimensions` | implementado | `providers/tests/local_bert.rs::legacy_unknown_model_declares_384` |  |
| `api:…/embeddings/sentence_transformers.py:SentenceTransformerEmbedder.embed` | implementado | `providers/tests/local_bert.rs::verified_bert_bundle_embeds` |  |
| `api:…/embeddings/sentence_transformers.py:SentenceTransformerEmbedder.embed_batch` | implementado | `providers/tests/local_bert.rs::inference_is_serialized_off_the_runtime` |  |
| `api:…/embeddings/sentence_transformers.py:preload` | no_aplica | — | Windows import workaround |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.__init__` | parcial | `providers/tests/vertex.rs::legacy_rejects_retired_model_at_construction` | ADC only, explicit project (D-6) |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.dimensions` | implementado | `providers/tests/vertex.rs::legacy_dimensions_follow_output_dimensionality` |  |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.embed` | implementado | `providers/tests/vertex.rs::predict_request_shape` |  |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.embed_batch` | implementado | `providers/tests/vertex.rs::gemini_embedding_sends_one_text_per_request` |  |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.model` | implementado | `providers/tests/vertex.rs::legacy_defaults` |  |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.output_dimensionality` | implementado | `providers/tests/vertex.rs::legacy_rejects_non_positive_output_dimensionality` |  |
| `api:…/embeddings/vertex_ai.py:VertexAIEmbedder.task_type` | implementado | `providers/tests/vertex.rs::legacy_defaults` |  |
| `api:…/extraction/llm_extractor.py:LLMEntityExtractor.__init__` | parcial | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` | unchanged; default provider from model/api_key waits on Q-2 |
| `api:…/extraction/llm_extractor.py:LLMEntityExtractor.extract` | parcial | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` | unchanged; provider-native structured path waits on Q-2 |
| `api:…/extraction/llm_extractor.py:LLMEntityExtractor.for_custom_types` | parcial | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` | unchanged; waits on Q-2 |
| `api:…/extraction/llm_extractor.py:LLMEntityExtractor.for_poleo` | parcial | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` | unchanged; waits on Q-2 |
| `api:…/extraction/llm_extractor.py:LLMEntityExtractor.name` | implementado | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` |  |
| `api:…/llm/adapters/anthropic.py:AnthropicProvider.__init__` | parcial | `providers/tests/anthropic_provider.rs::cache_system_marks_the_system_block` | no SDK retries (Q-1) |
| `api:…/llm/adapters/anthropic.py:AnthropicProvider.complete` | implementado | `providers/tests/anthropic_provider.rs::lifts_first_system_and_sends_no_sampling` |  |
| `api:…/llm/adapters/anthropic.py:AnthropicProvider.complete_structured` | implementado | `providers/tests/anthropic_provider.rs::structured_forces_submit_extraction` |  |
| `api:…/llm/adapters/bedrock.py:BedrockEmbeddingProvider.__init__` | parcial | `providers/tests/bedrock.rs::factory_unknown_model_fails_with_upstream_message` | no explicit keys (D-5) |
| `api:…/llm/adapters/bedrock.py:BedrockEmbeddingProvider.embed` | implementado | `providers/tests/bedrock.rs::batches_cap_at_25_and_keep_order` |  |
| `api:…/llm/adapters/bedrock.py:BedrockEmbeddingProvider.embed_one` | implementado | `providers/tests/bedrock.rs::titan_body_normalizes` |  |
| `api:…/llm/adapters/bedrock.py:BedrockProvider.__init__` | parcial | `providers/tests/bedrock.rs::converse_request_shape` | no explicit keys (D-5) |
| `api:…/llm/adapters/bedrock.py:BedrockProvider.complete` | implementado | `providers/tests/bedrock.rs::converse_request_shape` |  |
| `api:…/llm/adapters/bedrock.py:BedrockProvider.complete_structured` | implementado | `providers/tests/bedrock.rs::eu_profile_uses_schema_aligned_extraction` |  |
| `api:…/llm/adapters/instructor.py:InstructorProvider.__init__` | parcial | `providers/tests/gateway_provider.rs::instructor_prefix_wraps_the_resolved_provider` | Python packaging checks n/a |
| `api:…/llm/adapters/instructor.py:InstructorProvider.complete_structured` | parcial | `providers/tests/gateway_provider.rs::instructor_delegates_to_native_structured` | errors are translated (D-8) |
| `api:…/llm/adapters/litellm.py:LiteLLMEmbeddingProvider.__init__` | parcial | `providers/tests/gateway_provider.rs::gateway_embeddings_never_send_dimensions` | api_base required (D-7) |
| `api:…/llm/adapters/litellm.py:LiteLLMEmbeddingProvider.embed` | implementado | `providers/tests/gateway_provider.rs::gateway_embeddings_batch_and_sort` |  |
| `api:…/llm/adapters/litellm.py:LiteLLMEmbeddingProvider.embed_one` | implementado | `providers/tests/gateway_provider.rs::gateway_embeddings_batch_and_sort` |  |
| `api:…/llm/adapters/litellm.py:LiteLLMProvider.__init__` | parcial | `providers/tests/gateway_provider.rs::gateway_keeps_the_model_verbatim` | api_base required, no kwargs passthrough (D-7) |
| `api:…/llm/adapters/litellm.py:LiteLLMProvider.complete` | implementado | `providers/tests/gateway_provider.rs::gateway_always_sends_temperature` |  |
| `api:…/llm/adapters/litellm.py:LiteLLMProvider.complete_structured` | implementado | `providers/tests/gateway_provider.rs::gateway_structured_uses_schema_aligned_extraction` |  |
| `api:…/llm/adapters/openai.py:OpenAIEmbeddingProvider.__init__` | parcial | `providers/tests/openai_embeddings.rs::explicit_dimensions_are_sent` | no SDK retries (Q-1) |
| `api:…/llm/adapters/openai.py:OpenAIEmbeddingProvider.embed` | implementado | `providers/tests/openai_embeddings.rs::batches_of_100_keep_order` |  |
| `api:…/llm/adapters/openai.py:OpenAIEmbeddingProvider.embed_one` | implementado | `providers/tests/openai_embeddings.rs::explicit_dimensions_are_sent` |  |
| `api:…/llm/adapters/openai.py:OpenAIProvider.__init__` | parcial | `providers/tests/openai_provider.rs::reasoning_model_request_shape` | no SDK retries (Q-1) |
| `api:…/llm/adapters/openai.py:OpenAIProvider.complete` | implementado | `providers/tests/openai_provider.rs::standard_model_request_shape` |  |
| `api:…/llm/adapters/openai.py:OpenAIProvider.complete_structured` | implementado | `providers/tests/openai_provider.rs::strict_mode_falls_back_after_400` |  |
| `api:…/llm/adapters/openai.py:is_reasoning_model` | implementado | `providers/tests/openai_provider.rs::reasoning_prefixes_match_upstream` |  |
| `api:…/llm/adapters/sentence_transformers.py:SentenceTransformersProvider.__init__` | parcial | `providers/tests/local_bert.rs::factory_unknown_model_fails_with_upstream_message` | local bundle, CPU (D-10) |
| `api:…/llm/adapters/sentence_transformers.py:SentenceTransformersProvider.embed` | implementado | `providers/tests/local_bert.rs::verified_bert_bundle_embeds` |  |
| `api:…/llm/adapters/sentence_transformers.py:SentenceTransformersProvider.embed_one` | implementado | `providers/tests/local_bert.rs::cls_pooling_without_normalization` |  |
| `api:…/llm/adapters/vertex_ai.py:VertexAIEmbeddingProvider.__init__` | parcial | `providers/tests/vertex.rs::factory_unknown_model_assumes_768` | ADC only, explicit project (D-6) |
| `api:…/llm/adapters/vertex_ai.py:VertexAIEmbeddingProvider.embed` | implementado | `providers/tests/vertex.rs::factory_retired_model_fails_at_first_embed` |  |
| `api:…/llm/adapters/vertex_ai.py:VertexAIEmbeddingProvider.embed_one` | implementado | `providers/tests/vertex.rs::predict_request_shape` |  |
| `api:…/llm/defaults.py:lookup_embedding_dimensions` | implementado | `providers/tests/defaults_factory.rs::dimension_lookup_rules` |  |
| `api:…/llm/errors.py:EmbeddingDimensionMismatchError.__init__` | implementado | `core/tests/llm_contracts.rs::dimension_mismatch_carries_its_fields` |  |
| `api:…/llm/errors.py:ProviderRateLimitError.__init__` | implementado | `core/tests/llm_contracts.rs::retry_after_parses_numeric_seconds_only` |  |
| `api:…/llm/errors.py:StructuredExtractionError.__init__` | implementado | `core/tests/llm_contracts.rs::structured_error_keeps_attempts_off_display` |  |
| `api:…/llm/factory.py:from_provider` | parcial | `providers/tests/defaults_factory.rs::factory_routes_like_upstream` | gateway needs api_base; typed options (D-7) |
| `api:…/llm/protocol.py:EmbeddingProvider.embed` | implementado | `providers/tests/embedder_contract.rs::empty_batch_returns_empty_without_calls` |  |
| `api:…/llm/protocol.py:EmbeddingProvider.embed_one` | implementado | `providers/tests/embedder_contract.rs::embed_one_equals_embed` |  |
| `api:…/llm/protocol.py:LLMProvider.complete` | implementado | `core/tests/llm_contracts.rs::complete_delegates_to_chat` |  |
| `api:…/llm/protocol.py:StructuredExtractor.complete_structured` | implementado | `core/tests/llm_contracts.rs::typed_structured_result` |  |
| `api:…/llm/structured.py:schema_aligned_extract` | implementado | `providers/tests/structured.rs::validation_failure_is_retried_with_feedback` |  |
| `api:…/llm/usage.py:record` | implementado | `core/tests/llm_contracts.rs::ledger_record_adds_per_model` |  |
| `api:…/llm/usage.py:record_response` | implementado | `core/tests/llm_contracts.rs::ledger_reads_openai_usage_details` |  |
| `api:…/llm/usage.py:reset` | implementado | `core/tests/llm_contracts.rs::ledger_reset_clears` |  |
| `api:…/llm/usage.py:since` | implementado | `core/tests/llm_contracts.rs::ledger_since_reports_only_changes` |  |
| `api:…/llm/usage.py:snapshot` | implementado | `core/tests/llm_contracts.rs::ledger_snapshot_is_a_copy` |  |
| `type:…/embeddings/base.py:BaseEmbedder` | implementado | `providers/tests/embedder_contract.rs::default_embed_batch_is_sequential` |  |
| `type:…/embeddings/base.py:Embedder` | implementado | `providers/tests/embedder_contract.rs::embed_one_equals_embed` |  |
| `type:…/embeddings/bedrock.py:BedrockEmbedder` | implementado | `providers/tests/bedrock.rs::cohere_body_uses_search_document` |  |
| `type:…/embeddings/openai.py:OpenAIEmbedder` | implementado | `providers/tests/openai_legacy.rs::legacy_sends_dimensions_only_when_not_1536` |  |
| `type:…/embeddings/sentence_transformers.py:SentenceTransformerEmbedder` | parcial | `providers/tests/local_bert.rs::verified_bert_bundle_embeds` | no hub download (D-10) |
| `type:…/embeddings/vertex_ai.py:VertexAIEmbedder` | implementado | `providers/tests/vertex.rs::batch_caps_follow_the_model_table` |  |
| `type:…/extraction/llm_extractor.py:LLMEntityExtractor` | parcial | `providers/tests/llm_extractor.rs::extraction_runs_on_the_chat_contract` | unchanged; structured path waits on Q-2 |
| `type:…/llm/adapters/anthropic.py:AnthropicProvider` | implementado | `providers/tests/anthropic_provider.rs::temperature_warning_is_logged_once` |  |
| `type:…/llm/adapters/bedrock.py:BedrockEmbeddingProvider` | implementado | `providers/tests/bedrock.rs::factory_unknown_model_fails_with_upstream_message` |  |
| `type:…/llm/adapters/bedrock.py:BedrockProvider` | implementado | `providers/tests/bedrock.rs::error_codes_map_like_upstream` |  |
| `type:…/llm/adapters/instructor.py:InstructorProvider` | implementado | `providers/tests/gateway_provider.rs::instructor_prefix_wraps_the_resolved_provider` |  |
| `type:…/llm/adapters/litellm.py:LiteLLMEmbeddingProvider` | implementado | `providers/tests/gateway_provider.rs::gateway_embeddings_never_send_dimensions` |  |
| `type:…/llm/adapters/litellm.py:LiteLLMProvider` | implementado | `providers/tests/gateway_provider.rs::gateway_errors_map_like_litellm` |  |
| `type:…/llm/adapters/openai.py:OpenAIEmbeddingProvider` | implementado | `providers/tests/openai_embeddings.rs::unknown_model_without_dimensions_fails` |  |
| `type:…/llm/adapters/openai.py:OpenAIProvider` | implementado | `providers/tests/openai_provider.rs::errors_map_like_the_openai_sdk` |  |
| `type:…/llm/adapters/sentence_transformers.py:SentenceTransformersProvider` | parcial | `providers/tests/local_bert.rs::missing_bundle_does_not_download` | no hub download (D-10) |
| `type:…/llm/adapters/vertex_ai.py:VertexAIEmbeddingProvider` | implementado | `providers/tests/vertex.rs::factory_defaults_to_text_embedding_004` |  |
| `type:…/llm/errors.py:EmbeddingDimensionMismatchError` | implementado | `core/tests/llm_contracts.rs::dimension_mismatch_carries_its_fields` |  |
| `type:…/llm/errors.py:ProviderAuthError` | implementado | `core/tests/llm_contracts.rs::provider_kinds_share_the_provider_category` |  |
| `type:…/llm/errors.py:ProviderError` | implementado | `core/tests/llm_contracts.rs::provider_kinds_share_the_provider_category` |  |
| `type:…/llm/errors.py:ProviderInvalidRequestError` | implementado | `core/tests/llm_contracts.rs::provider_kinds_share_the_provider_category` |  |
| `type:…/llm/errors.py:ProviderRateLimitError` | implementado | `core/tests/llm_contracts.rs::retry_after_parses_numeric_seconds_only` |  |
| `type:…/llm/errors.py:ProviderServiceError` | implementado | `core/tests/llm_contracts.rs::provider_kinds_share_the_provider_category` |  |
| `type:…/llm/errors.py:ProviderTimeoutError` | implementado | `core/tests/llm_contracts.rs::provider_kinds_share_the_provider_category` |  |
| `type:…/llm/errors.py:StructuredExtractionError` | implementado | `core/tests/llm_contracts.rs::structured_error_keeps_attempts_off_display` |  |
| `type:…/llm/protocol.py:EmbeddingProvider` | implementado | `providers/tests/embedder_contract.rs::model_defaults_to_unknown` |  |
| `type:…/llm/protocol.py:LLMProvider` | implementado | `core/tests/llm_contracts.rs::plain_providers_are_not_structured` |  |
| `type:…/llm/protocol.py:StructuredExtractor` | implementado | `core/tests/llm_contracts.rs::typed_structured_result` |  |
| `type:…/llm/types.py:ChatMessage` | implementado | `core/tests/llm_contracts.rs::optional_message_fields_stay_off_the_wire` |  |
| `type:…/llm/types.py:Completion` | implementado | `core/tests/llm_contracts.rs::raw_response_is_opt_in` |  |
| `type:…/llm/types.py:Usage` | implementado | `core/tests/llm_contracts.rs::usage_defaults_to_zero` |  |
| `type:…/config/settings.py:EmbeddingConfig` | parcial | `sdk/tests/provider_settings.rs::cloud_embedding_fields_are_honored` | device cpu only (D-10) |
| `type:…/config/settings.py:EmbeddingProvider` | implementado | `sdk/tests/provider_settings.rs::embedding_provider_names_parse` |  |
| `type:…/config/settings.py:LLMConfig` | implementado | `sdk/tests/provider_settings.rs::llm_section_builds_the_provider` |  |
| `type:…/config/settings.py:LLMProvider` | implementado | `sdk/tests/provider_settings.rs::llm_provider_names_parse` |  |

## Divergences from upstream

Documented in `docs/muninn/providers.md` and in the overlay reasons.

- **D-1** Usage ledger per `MemoryClient`, not process-wide (user decision).
- **D-2** The tolerant parser rejects `NaN`, `Infinity` and `-Infinity` (serde_json).
- **D-3** Validation retry prompts list one serde issue with path `$`; pydantic lists every issue with its
  location.
- **D-4** Every embedder checks vector length against its declared dimensions (upstream does not), so the
  Bedrock and Vertex declared-versus-actual hazards surface as dimension-mismatch errors.
- **D-5** Bedrock takes no access keys; credentials come only from the AWS default chain. Retries follow
  the Rust SDK's default policy, not botocore's counts.
- **D-6** Vertex takes no credentials object and requires an explicit project id.
- **D-7** No LiteLLM library: the gateway route needs an explicit `api_base`; extra `**kwargs` are not
  forwarded; the factory's options are a typed struct (no unknown-kwarg `TypeError`, no invalid `kind`).
- **D-8** `instructor/` delegates to the wrapped provider's native structured path, with translated
  errors; upstream's Instructor library retries on its own and does not translate errors.
- **D-9** Legacy OpenAI truncation uses only the 32,000-character budget; there is no tokenizer.
- **D-10** Sentence-transformers models load only from verified local BERT bundles, on CPU; no hub
  download, no `device` auto-detection, no non-BERT architectures (`all-mpnet-base-v2`,
  `all-distilroberta-v1`, `nomic-embed-text`, `bge-m3` are in the table but cannot load).
- **D-11** Vertex chat goes through Vertex's OpenAI-compatible endpoint, not LiteLLM.
- **D-12** A `NAM_EMBEDDING`/`NAM_LLM` shorthand keeps the other fields of its section.
- **D-13** No adapter reads `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `OPENAI_BASE_URL`; keys come from
  settings or options. AWS and Google SDK chains keep their own environment variables.
- **D-14** Error messages carry the status or code, never the provider body (upstream uses `str(exc)`).
- **D-15** No DEBUG log of validation text on the Anthropic and Bedrock tool fallbacks.
- **D-16** The Muninn `json_object` hint is ignored by Anthropic (today's adapter sends an invalid
  `response_format`).
- **D-17** A compiled-out provider names its cargo feature instead of a `pip install` extra.
- **D-18** The legacy OpenAI embedder keeps Muninn's configurable base URL (Rook, Ollama).
- **D-19** (superseded by Q-1) The OpenAI, Anthropic and gateway adapters retry like the upstream SDKs (task 2.12).
- **D-20** `usage.since()` saturates at 0; upstream can return negative deltas after `reset()`.
- **D-21** The schema in the schema-aligned system prompt is serialized with sorted keys (serde_json default), not the caller's key order.
- **D-22** (unit E) The settings-built `llm` provider gets model, key, base URL and retries; `temperature` and
  `max_tokens` are validated but not forwarded, as upstream.
- **D-23** (unit E) `extraction.llm_model` overrides only the settings-built LLM; `MemoryClientBuilder::llm` wins.
  Without an `llm` section it builds a default OpenAI provider only when an LLM stage is enabled.
- **D-24** (unit E) The embedding shorthand forwards `dimensions` and `base_url` only when they differ from the
  OpenAI defaults, so the model's table decides.
- **D-25** (unit E) `sentence_transformers` from settings takes its identity from the bundle and rejects
  `NAM_EMBEDDING__IDENTITY`.
- **D-26** (unit E) The labelled extraction prompt renders the ontology at construction; the per-call
  `extract_relations` flag changes only the relation note.
- **D-27** (unit E) An `instructor/` model in the `llm` settings is a configuration error (the extraction stage
  needs a chat provider).
- **D-28** (unit E) The connect-time index check returns `EmbeddingDimensionMismatch` (index, expected, actual)
  without the former repair guidance.
- **D-29** (unit B, documented in E) The retrying adapters do not retry 408 and 409, which the SDKs retry.

Upstream hazards kept on purpose (§24): the retired default Vertex model on the factory path, the stale
Vertex table entries, declared-versus-actual dimensions (now caught by D-4), the uneven 403 mapping,
`anthropic.`/`us.anthropic.`-only Bedrock tool detection, Bedrock ignoring the per-call timeout and
reporting the configured model, strict-mode fallback on any 4xx, and the trailing-comma rule inside strings.

## Open questions

- **Q-1 HTTP retries** (resolved below: the adapters retry, D-19 is superseded). Upstream's OpenAI and Anthropic SDKs retry connection errors, 408, 409, 429 and
  5xx three times with backoff (`max_retries`), and LiteLLM forwards `num_retries`. The proposal does not
  list retries. This design does not add them (D-19), so the three `__init__` rows stay `parcial`. Adding a
  bounded retry with backoff that honors `Retry-After` would be a small task in unit B.
- **Q-2 LLM extractor.** The overlay defers the extractor's provider-native structured path and its
  default-provider construction to E4, but the proposal says "the extraction and enrichment paths use the
  new contracts unchanged". This design keeps the extractor's behavior (five rows stay `parcial`) and only
  wires an SDK-built LLM into the existing extractor stage. Deciding the structured path needs an owner.
- **Q-3 Settings scope.** The proposal names `NAM_LLM` and `NAM_EMBEDDING`; the code marks the whole `llm`
  section, `extraction.llm_model` and eight embedding fields as E4. This design honors all of them,
  because Bedrock and Vertex cannot be configured without region, profile, project and location.

## Resolved questions (2027-01-01)

- **Q-1 retries:** yes, like the SDKs (user). Task 2.12; the three `__init__` rows move to `implementado`.
- **Q-2 LLM extractor:** include in E4 (user). Task 5.0; the five extractor rows move to `implementado`.
- **Q-3 settings breadth:** honor every E4-marked setting (orchestrator), as this design already does.
