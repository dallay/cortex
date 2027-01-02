# Delta for muninn-sdk

Reference: agent-memory 0.9.0 (`4ea5fb21`), `config/settings.py` (`EmbeddingConfig`, `LLMConfig`,
`MemorySettings._resolve_providers`) and `__init__.py` (`MemoryClient._resolve_llm_provider`,
`_create_embedder`).

## MODIFIED Requirements

### Requirement: Environment settings

`MemorySettings::from_vars(vars)` MUST read only variables whose name starts with `NAM_`, using `__` between
section and field, case-insensitively. Names are those of the `muninn` binary: `NAM_NEO4J__URI`,
`NAM_NEO4J__USERNAME`, `NAM_NEO4J__PASSWORD`, `NAM_NEO4J__DATABASE`, `NAM_NEO4J__MAX_CONNECTION_POOL_SIZE`,
`NAM_EMBEDDING__{PROVIDER,MODEL,DIMENSIONS,API_KEY,BASE_URL,IDENTITY,BUNDLE_PATH,BUNDLE_ID,BATCH_SIZE,DEVICE,
PROJECT_ID,LOCATION,TASK_TYPE,OUTPUT_DIMENSIONALITY,AWS_REGION,AWS_PROFILE,MAX_RETRIES}`,
`NAM_LLM__{PROVIDER,MODEL,API_KEY,TEMPERATURE,MAX_TOKENS,BASE_URL,MAX_RETRIES}` (`MAX_RETRIES` from 0 to 10), the top-level shorthands `NAM_EMBEDDING`
and `NAM_LLM`, `NAM_MEMORY__MULTI_TENANT` and `NAM_BACKEND`. `from_env()` MUST behave as `from_vars` over the
process environment.

The embedding provider accepts `openai`, `hash`, `minilm`, `none`, `bedrock`, `vertex_ai` and
`sentence_transformers` (also spelled `sentence-transformers`). The LLM provider accepts `openai`,
`anthropic`, `custom` (the caller supplies the provider through the client builder) and `none`.

#### Scenario: Honored variables

- GIVEN `NAM_NEO4J__URI=bolt://db:7687`, `NAM_EMBEDDING__PROVIDER=hash` and `NAM_EMBEDDING__DIMENSIONS=8`
- WHEN the settings are read
- THEN the URI, provider and dimensions take those values and every other field keeps its default

#### Scenario: Unrelated variables are ignored

- GIVEN `OPENAI_API_KEY=x` and `NEO4J_URI=y`
- WHEN the settings are read
- THEN reading succeeds with defaults

#### Scenario: Unknown NAM variable

- GIVEN `NAM_NEO4J__URL=bolt://db:7687`
- WHEN the settings are read
- THEN it fails with `SdkError::Configuration` naming the variable

#### Scenario: Invalid value

- GIVEN `NAM_EMBEDDING__DIMENSIONS=zero` or `NAM_EMBEDDING__PROVIDER=cohere`
- WHEN the settings are read
- THEN it fails with `SdkError::Configuration` naming the variable

#### Scenario: Cloud embedding fields

- GIVEN `NAM_EMBEDDING__PROVIDER=bedrock`, `NAM_EMBEDDING__AWS_REGION=eu-west-1` and
  `NAM_EMBEDDING__AWS_PROFILE=memory`
- WHEN the settings are read
- THEN the provider, region and profile take those values

### Requirement: Not-implemented settings fail explicitly

An upstream 0.9.0 setting that Muninn does not honor yet MUST fail with `SdkError::NotImplemented { feature, epic }`.
It MUST NOT be silently ignored. This covers the sections `judge` (E6), `search` (E8), `schema_config` (E9) and
`nams` (E12), the top-level `judge` shorthand (E6), `backend=nams` (E12), the `memory` fields still deferred to
E2, the extraction sidecar model fields and the neo4j driver tuning fields (`connection_timeout`,
`max_transaction_retry_time`, `max_connection_lifetime`, `liveness_check_timeout`, `keep_alive`), both
unscheduled. The `llm` section, `extraction.llm_model`, the `embedding` and `llm` shorthands and the E4 embedding
fields are honored.

#### Scenario: Judge section

- GIVEN `NAM_JUDGE__MODEL=gpt-4o-mini`
- WHEN the settings are read
- THEN it fails with `NotImplemented` whose epic is `E6`

#### Scenario: NAMS backend

- GIVEN `NAM_BACKEND=nams`, or `NAM_NAMS__API_KEY` set while `NAM_BACKEND` is unset
- WHEN the settings are read
- THEN it fails with `NotImplemented` whose epic is `E12`

#### Scenario: LLM section is honored

- GIVEN `NAM_LLM__PROVIDER=anthropic` and `NAM_LLM__MODEL=claude-sonnet-4-20250514`
- WHEN the settings are read
- THEN reading succeeds and the LLM settings hold that provider and model

### Requirement: Secrets are redacted

The Neo4j password and the embedding and LLM API keys MUST NOT appear in `Debug` output of the settings, nor in
any `SdkError` message produced while reading the settings or building a provider.

#### Scenario: Debug output

- GIVEN a password `hunter2-secret` and an LLM key `sk-test-SECRET`
- WHEN the settings are formatted with `{:?}`
- THEN the output contains neither value

### Requirement: Typed errors

Every `muninn_core::MemoryError` MUST map to exactly one `SdkError` variant:

| `MemoryError` | `SdkError` |
|---|---|
| `InvalidInput` | `Validation` |
| `NotFound` | `NotFound` |
| `Storage` | `Storage` |
| `Provider` (unclassified) | `Embedding` |
| `ProviderFailure` of kind `rate_limit` | `RateLimited { retry_after }` |
| `ProviderFailure` of any other kind | `Provider` |
| `DimensionMismatch` and `EmbeddingDimensionMismatch` | `DimensionMismatch` |
| `NotSupported` | `NotSupported` |

`SdkError` MUST provide `is_not_supported()`, `is_not_implemented()` and `is_operational()`. The three MUST be
mutually exclusive: operational covers `Connection`, `Storage`, `Embedding`, `Provider`, `RateLimited` and
`Schema`.

#### Scenario: Not supported stays distinct

- GIVEN `MemoryError::NotSupported("x")`
- WHEN it converts to `SdkError`
- THEN `is_not_supported()` is true and the other two predicates are false

#### Scenario: Rate limit keeps its delay

- GIVEN a provider failure of kind `rate_limit` with `retry_after` 2 seconds
- WHEN it converts to `SdkError`
- THEN it is `RateLimited` with a 2-second delay and `is_operational()` is true

### Requirement: Single embedder factory

`embedding::build_embedder(&EmbeddingSettings, ledger)` MUST be the only place that turns embedding settings into
an embedder. `none` yields no embedder. `hash` yields a deterministic embedder with the configured dimensions.
`openai`, `bedrock` and `vertex_ai` require `identity` and fail with `SdkError::Configuration` without it.
`openai` builds the legacy OpenAI embedder; `bedrock` and `vertex_ai` build their legacy-path embedders and need
their cargo features. `minilm` requires `bundle_path` and `bundle_id`, plus the `minilm-cpu` feature.
`sentence_transformers` requires `bundle_path` and `bundle_id`, plus the `local-bert` feature, and takes its
identity from the bundle. An `embedding` shorthand resolves through `from_provider` with kind `embedding`. The
`muninn` binary MUST use this factory.

#### Scenario: Remote embeddings without identity

- GIVEN provider `openai`, `bedrock` or `vertex_ai` and no identity
- WHEN the embedder is built
- THEN it fails with `SdkError::Configuration` mentioning the identity

#### Scenario: Local bundle without the feature

- GIVEN provider `sentence_transformers` with a bundle path and id, in a build without `local-bert`
- WHEN the embedder is built
- THEN it fails with `SdkError::Configuration` naming the `local-bert` feature

## ADDED Requirements

### Requirement: Provider shorthand strings

`NAM_EMBEDDING` and `NAM_LLM` (and the top-level `embedding` and `llm` string keys of `from_dict`) MUST accept
upstream's `provider/model` strings and resolve them through `from_provider`, with kind `embedding` and `llm`.
A shorthand sets the provider and model; the other fields of the same section (key, base URL, identity, region,
project, bundle) still apply (documented divergence: upstream replaces the whole section). The legacy
`provider` and `model` fields keep working when no shorthand is set. A shorthand that `from_provider` rejects
MUST fail with `SdkError::Configuration` carrying the factory's message.

#### Scenario: Embedding shorthand

- GIVEN `NAM_EMBEDDING=openai/text-embedding-3-large` and `NAM_EMBEDDING__IDENTITY=openai:3-large:v1`
- WHEN the client builds its embedder
- THEN it is the OpenAI embedding provider with 3072 dimensions and that identity

#### Scenario: Shorthand without a route

- GIVEN `NAM_LLM=groq/llama-3.1-8b` and no `NAM_LLM__BASE_URL`
- WHEN the LLM is built
- THEN it fails with `SdkError::Configuration` containing `No llm adapter available for provider 'groq'.`

### Requirement: LLM settings

The `llm` section MUST hold `provider`, `model` (default `gpt-4o-mini`), `api_key` (secret), `temperature`
(0.0 to 2.0, default 0.0), `max_tokens` (at least 1, default 4096) and the Muninn `base_url`. `llm::build_llm`
MUST be the only place that turns these settings into an LLM provider: it maps provider and model to
`{provider}/{model}` unless the model already contains `/`, and resolves it through `from_provider` with the
client's usage ledger. `none`, or no `llm` configuration, yields no provider. When an LLM is built, the SDK
extractor factory MUST use it for the LLM extraction stage and the LLM fallback, and `extraction.llm_model`
overrides the model for that stage.

#### Scenario: Legacy provider and model

- GIVEN `NAM_LLM__PROVIDER=anthropic`, `NAM_LLM__MODEL=claude-sonnet-4-20250514` and a key
- WHEN the LLM is built
- THEN it is the Anthropic adapter with `model() == "anthropic/claude-sonnet-4-20250514"`

#### Scenario: Out-of-range temperature

- GIVEN `NAM_LLM__TEMPERATURE=3`
- WHEN the settings are read
- THEN it fails with `SdkError::Configuration` naming the variable

### Requirement: Client usage

`MemoryClient::usage()` MUST return the client's own usage ledger. The builder MUST create one ledger per
client, pass it to every provider it builds, and accept a caller-supplied ledger so that caller-built adapters
can share it.

#### Scenario: Usage after an OpenAI embedding

- GIVEN a client whose OpenAI embedder points at a mock reporting 7 prompt tokens for `text-embedding-3-small`
- WHEN one message is embedded
- THEN `client.usage().snapshot()` has 1 request and 7 input tokens for `text-embedding-3-small`

### Requirement: Binary embedding flags

The `muninn` binary MUST accept `--embedding <provider/model>` (env `NAM_EMBEDDING`) and the provider values
`bedrock`, `vertex-ai` and `sentence-transformers` for `--embedding-provider`, with the flags
`--embedding-aws-region`, `--embedding-aws-profile`, `--embedding-project-id`, `--embedding-location`,
`--embedding-task-type`, `--embedding-output-dimensionality`, `--embedding-batch-size`, `--embedding-device` and
`--embedding-max-retries` (0 to 10), each reading the matching `NAM_EMBEDDING__*` variable. It MUST map them onto
`EmbeddingSettings` and build through `build_embedder`. The binary MUST forward the `bedrock`, `vertex` and
`local-bert` features.

#### Scenario: Vertex flags reach the factory

- GIVEN `--embedding-provider vertex-ai --embedding-project-id p --embedding-identity vertex:005:v1` in a
  build without `vertex`
- WHEN the binary builds its embedder
- THEN it fails naming the `vertex` feature, which shows the flags reached the SDK factory
