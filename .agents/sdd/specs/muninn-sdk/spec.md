# Muninn SDK Specification

## Purpose

`muninn-sdk` is the public Rust entry point to Muninn memory. It turns typed settings into a connected client on
the Bolt backend, and it reports failures with error kinds that keep the ADR 0001 distinctions.

## Requirements

### Requirement: Settings defaults

`MemorySettings::default()` MUST use:

- backend `bolt`;
- Neo4j `bolt://localhost:7687`, user `neo4j`, empty password, no database override, pool size 16;
- embedding provider `openai`, model `text-embedding-3-small`, 1536 dimensions, base URL
  `https://api.openai.com/v1`;
- `multi_tenant = false`.

#### Scenario: Default settings

- GIVEN no configuration
- WHEN `MemorySettings::default()` is built
- THEN every field has the value listed above

### Requirement: Environment settings

`MemorySettings::from_vars(vars)` MUST read only variables whose name starts with `NAM_`, using `__` between
section and field, case-insensitively. Names are those of the `muninn` binary: `NAM_NEO4J__URI`,
`NAM_NEO4J__USERNAME`, `NAM_NEO4J__PASSWORD`, `NAM_NEO4J__DATABASE`, `NAM_NEO4J__MAX_CONNECTION_POOL_SIZE`,
`NAM_EMBEDDING__{PROVIDER,MODEL,DIMENSIONS,API_KEY,BASE_URL,IDENTITY,BUNDLE_PATH,BUNDLE_ID}`,
`NAM_MEMORY__MULTI_TENANT` and `NAM_BACKEND`. `from_env()` MUST behave as `from_vars` over the process environment.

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

### Requirement: Not-implemented settings fail explicitly

An upstream 0.9.0 setting that Muninn does not honor yet MUST fail with `SdkError::NotImplemented { feature, epic }`.
It MUST NOT be silently ignored. This covers the sections `extraction` and `resolution` (E3), `llm` (E4), `judge` (E6),
`search` (E8), `schema_config` (E9), `geocoding` and `enrichment` (E3), and `nams` (E12). It also covers
`backend=nams` (E12) and the neo4j driver tuning fields (`connection_timeout`, `max_transaction_retry_time`,
`max_connection_lifetime`, `liveness_check_timeout`, `keep_alive`).

#### Scenario: Extraction section

- GIVEN `NAM_EXTRACTION__EXTRACTOR_TYPE=llm`
- WHEN the settings are read
- THEN it fails with `NotImplemented` whose epic is `E3`

#### Scenario: NAMS backend

- GIVEN `NAM_BACKEND=nams`, or `NAM_NAMS__API_KEY` set while `NAM_BACKEND` is unset
- WHEN the settings are read
- THEN it fails with `NotImplemented` whose epic is `E12`

### Requirement: Settings from a dictionary

`MemorySettings::from_dict(value)` MUST accept a JSON object with section objects, such as
`{"neo4j": {"uri": "..."}}`. It MUST apply the same honored, not-implemented and unknown-key rules as the
environment reader.

#### Scenario: Nested dictionary

- GIVEN `{"neo4j": {"password": "s"}, "memory": {"multi_tenant": true}}`
- WHEN `from_dict` runs
- THEN the password and multi-tenancy are set and the rest keep their defaults

#### Scenario: Unknown top-level key

- GIVEN `{"schema": {}}`
- WHEN `from_dict` runs
- THEN it fails with `SdkError::Configuration` naming `schema`

### Requirement: Secrets are redacted

The Neo4j password and the embedding API key MUST NOT appear in `Debug` output of the settings, nor in any
`SdkError` message produced while reading the settings.

#### Scenario: Debug output

- GIVEN a password `hunter2-secret`
- WHEN the settings are formatted with `{:?}`
- THEN the output does not contain `hunter2-secret`

### Requirement: Typed errors

Every `muninn_core::MemoryError` MUST map to exactly one `SdkError` variant:

| `MemoryError` | `SdkError` |
|---|---|
| `InvalidInput` | `Validation` |
| `NotFound` | `NotFound` |
| `Storage` | `Storage` |
| `Provider` | `Embedding` |
| `DimensionMismatch` | `DimensionMismatch` |
| `NotSupported` | `NotSupported` |

`SdkError` MUST provide `is_not_supported()`, `is_not_implemented()` and `is_operational()`. The three MUST be
mutually exclusive: operational covers `Connection`, `Storage`, `Embedding`, `RateLimited` and `Schema`.

#### Scenario: Not supported stays distinct

- GIVEN `MemoryError::NotSupported("x")`
- WHEN it converts to `SdkError`
- THEN `is_not_supported()` is true and the other two predicates are false

### Requirement: Client lifecycle on Bolt

`MemoryClient::connect(settings)` MUST connect to Neo4j, apply the schema policy and return a client:

- `backend()` returns `Backend::Bolt` and `is_nams()` returns false;
- `is_connected()` returns true;
- `short_term()`, `long_term()` and `reasoning()` return the application tiers wired to Neo4j stores.

The default schema policy (`SetupAll`) creates the schema and then validates the vector index dimensions.
`ValidateOnly` only validates. A failed connection MUST be `SdkError::Connection`, and a failed schema step MUST be
`SdkError::Schema` or `SdkError::DimensionMismatch`. `close(self)` MUST consume the client.

#### Scenario: Round trip

- GIVEN a fresh Neo4j 5.26 and settings with the hash embedder
- WHEN the client connects, adds a message through `short_term()` and reads the conversation back
- THEN the message is returned, `get_stats()` counts 1 conversation and 1 message, and `close()` succeeds

#### Scenario: Unreachable database

- GIVEN a URI with no listening server
- WHEN `connect` runs
- THEN it fails with `SdkError::Connection`

#### Scenario: Embedder dimensions differ from the stored indexes

- GIVEN a database whose vector indexes were created with 8 dimensions
- WHEN a client connects with a 16-dimension embedder
- THEN it fails with `SdkError::DimensionMismatch`, not an operational kind, and the message names the index

### Requirement: Memory statistics

`get_stats()` MUST return the counts of `Conversation`, `Message`, `Entity`, `Preference`, `Fact` and
`ReasoningTrace` nodes, matching upstream `GET_MEMORY_STATS`. An empty database MUST return all zeros.

#### Scenario: Empty database

- GIVEN a fresh database after schema setup
- WHEN `get_stats()` runs
- THEN all six counts are zero

### Requirement: Single embedder factory

`embedding::build_embedder(&EmbeddingSettings)` MUST be the only place that turns embedding settings into an
embedder. `none` yields no embedder. `hash` yields a deterministic embedder with the configured dimensions.
`openai` requires `identity` and fails with `SdkError::Configuration` without it. `minilm` requires `bundle_path`
and `bundle_id`, plus the `minilm-cpu` feature. The `muninn` binary MUST use this factory.

#### Scenario: Remote embeddings without identity

- GIVEN provider `openai` and no identity
- WHEN the embedder is built
- THEN it fails with `SdkError::Configuration` mentioning the identity
