# Rust SDK (`muninn-sdk`)

`muninn-sdk` (`crates/muninn/sdk`) is the public Rust entry point to Muninn memory. It provides:

- typed settings equivalent to upstream `MemorySettings` where Muninn can honor them;
- a typed error that keeps the [ADR 0001](adr/0001-neo4j-parity-boundary.md) distinctions;
- a `MemoryClient` that connects to Neo4j over Bolt and hands out the memory tiers.

The crate is not published (`publish = false`). Only the Bolt backend exists; the hosted NAMS backend arrives in E12.

## Quick start

```rust
use muninn_sdk::model::MessageRole;
use muninn_sdk::settings::MemorySettings;
use muninn_sdk::{AddMessageOptions, MemoryClient};

async fn run() -> muninn_sdk::SdkResult<()> {
    let client = MemoryClient::connect(MemorySettings::from_env()?).await?;
    client
        .short_term()
        .add_message("session-1", MessageRole::User, "Hello", AddMessageOptions::default())
        .await?;
    println!("{:?}", client.get_stats().await?);
    client.close().await
}
```

`MemoryClient::builder(settings)` lets you inject an embedder (`.embedder(...)`) and choose the schema policy:

- `SetupAll` (the default) creates the missing constraints and indexes, then checks the vector dimensions;
- `ValidateOnly` only runs the dimension check.

`close(self)` consumes the client, so using a client after closing it does not compile. That is why the SDK has no
runtime equivalent of upstream `NotConnectedError`.

## Client surface

| Upstream | SDK |
|---|---|
| `MemoryClient(settings)` + `connect()` / module `connect()` | `MemoryClient::connect(settings)` or `MemoryClient::builder(settings).connect()` |
| `close()` | `close(self)` |
| `backend`, `is_nams`, `is_connected` | `backend()` returns `Backend::Bolt`; `is_nams()` returns `false`; `is_connected()` |
| `short_term`, `long_term`, `reasoning` | same names; they return the application tiers |
| `get_stats()` | `get_stats()` returns `MemoryStats` (counts of conversations, messages, entities, preferences, facts, traces) |
| async context manager | not applicable; see `close(self)` above |
| `users` | `users()` returns `UserMemory` (`upsert_user`, `get_user`, `list_users`) |

`memory()` exposes the full application client for capabilities the facade does not surface yet, such as
consolidation, spatial retrieval and buffered writes.

### Short-term memory (0.9.0)

- `get_conversation(limit = N)` returns the newest N messages, oldest first. `get_context` uses the same window.
- Each stored message carries an append `index` from 0, independent of timestamps. The `Message` value does not expose
  it, as upstream does not.
- `AddMessageOptions.timestamp` keeps a historical time for an imported message.
- If *message* embedding fails, `add_message`, `add_messages_batch` and `bulk_add_messages` store the messages
  without a vector and log a warning that carries neither the content nor the provider error.
  `generate_embeddings_batch` embeds them later. Entity extraction is different: with extraction enabled, a failure
  to extract or to embed an entity name still aborts a single `add_message` before anything is written.
- `add_messages_batch(session, messages, AddMessagesBatchOptions)` can extract entities after storing them
  (`extract_entities`, off by default). `max_concurrency` runs that many extractions at once, and the results are
  still written in message order.
- `extract_entities_from_session` extracts entities from a session loaded without extraction. With `skip_existing`
  (the default), messages that already mention an entity are skipped.
- `add` and `search` are aliases of `add_message` and `search_messages`. `get_reflections` returns `NotSupported` on
  Bolt.

Session-wide operations (`extract_entities_from_session`, `generate_embeddings_batch`) only read and write messages in
the caller's owner namespace. Upstream matches the session alone.

### Users

`users()` manages `:User` records. As upstream, `upsert_user` replaces the attributes only when they are non-empty:
`None` or an empty map keeps the stored attributes. With `multi_tenant`, every call needs a `user_identifier`, and a caller only
reaches its own user: `list_users` returns at most that user, and `get_user` or `upsert_user` for another identifier
is a validation error. Upstream lists every user; Muninn diverges on purpose so that one tenant cannot enumerate the
others. Without `multi_tenant`, the behavior matches upstream.

## Settings

The environment reader uses upstream names: the prefix `NAM_` and the delimiter `__` between section and field.
Matching is case-insensitive, and variables without the prefix are ignored. `MemorySettings::from_dict` accepts the
same keys as a JSON object of sections.

| Variable | Field | Default |
|---|---|---|
| `NAM_BACKEND` | `backend` | `bolt` |
| `NAM_NEO4J__URI` | `neo4j.uri` | `bolt://localhost:7687` |
| `NAM_NEO4J__USERNAME` | `neo4j.username` | `neo4j` |
| `NAM_NEO4J__PASSWORD` | `neo4j.password` (secret) | empty |
| `NAM_NEO4J__DATABASE` | `neo4j.database` | server default |
| `NAM_NEO4J__MAX_CONNECTION_POOL_SIZE` | `neo4j.max_connection_pool_size` | `16` |
| `NAM_EMBEDDING__PROVIDER` | `openai`, `bedrock`, `vertex_ai`, `sentence_transformers`, `hash`, `minilm` or `none` | `openai` |
| `NAM_EMBEDDING__MODEL` | `embedding.model` | `text-embedding-3-small` |
| `NAM_EMBEDDING__DIMENSIONS` | `embedding.dimensions` | `1536` |
| `NAM_EMBEDDING__API_KEY` | `embedding.api_key` (secret) | none |
| `NAM_EMBEDDING__BASE_URL` | `embedding.base_url` | `https://api.openai.com/v1` |
| `NAM_EMBEDDING__IDENTITY` | immutable model identity, required for `openai`, `bedrock` and `vertex_ai` | none |
| `NAM_EMBEDDING__BUNDLE_PATH`, `NAM_EMBEDDING__BUNDLE_ID` | local bundle (`minilm`, `sentence_transformers`) | none |
| `NAM_EMBEDDING__BATCH_SIZE`, `NAM_EMBEDDING__MAX_RETRIES` | texts per request; HTTP retries (OpenAI) | adapter default |
| `NAM_EMBEDDING__AWS_REGION`, `NAM_EMBEDDING__AWS_PROFILE` | Bedrock region and profile | AWS chain |
| `NAM_EMBEDDING__PROJECT_ID`, `NAM_EMBEDDING__LOCATION` | Vertex AI project (required) and location | none, `us-central1` |
| `NAM_EMBEDDING__TASK_TYPE`, `NAM_EMBEDDING__OUTPUT_DIMENSIONALITY` | Vertex AI task and truncation | `RETRIEVAL_DOCUMENT`, `768` |
| `NAM_EMBEDDING__DEVICE` | sentence-transformers device; only `cpu` | `cpu` |
| `NAM_EMBEDDING` | `provider/model` shorthand, resolved by `from_provider` | none |
| `NAM_LLM__PROVIDER` | `openai`, `anthropic`, `custom` or `none` | `openai` |
| `NAM_LLM__MODEL` | `llm.model` | `gpt-4o-mini` |
| `NAM_LLM__API_KEY` | `llm.api_key` (secret) | none |
| `NAM_LLM__BASE_URL` | Muninn: OpenAI-compatible gateway (LiteLLM proxy, Rook, Ollama) | none |
| `NAM_LLM__MAX_RETRIES` | Muninn: HTTP retries | `3` |
| `NAM_LLM__TEMPERATURE`, `NAM_LLM__MAX_TOKENS` | validated, not forwarded (as upstream) | `0`, `4096` |
| `NAM_LLM` | `provider/model` shorthand | none |
| `NAM_MEMORY__MULTI_TENANT` | require `user_identifier` on writes | `false` |

### Extraction

The `extraction` section holds the upstream `ExtractionConfig` fields in `extraction.config`. List fields take a JSON
array (`NAM_EXTRACTION__ENTITY_TYPES='["PERSON","OBJECT"]'`), as in pydantic-settings.

| Variable | Field | Default |
|---|---|---|
| `NAM_EXTRACTION__EXTRACTOR_TYPE` | `llm`, `gliner`, `spacy`, `pipeline` or `none` | `pipeline` |
| `NAM_EXTRACTION__ENABLE_SPACY`, `__ENABLE_GLINER`, `__ENABLE_LLM_FALLBACK` | pipeline stages | `true` |
| `NAM_EXTRACTION__MERGE_STRATEGY` | `union`, `intersection`, `confidence` or `cascade` | `confidence` |
| `NAM_EXTRACTION__FALLBACK_ON_EMPTY` | keep running stages after one finds entities | `true` |
| `NAM_EXTRACTION__SPACY_CONFIDENCE` | constant spaCy confidence | `0.85` |
| `NAM_EXTRACTION__GLINER_THRESHOLD` | GLiNER2 entity threshold | `0.5` |
| `NAM_EXTRACTION__GLINER_RELATION_THRESHOLD` | GLiNER2 relation floor | none |
| `NAM_EXTRACTION__GLINER_SCHEMA` | built-in domain template for every stage | none |
| `NAM_EXTRACTION__GLINER_MAX_WORDS`, `__GLINER_CHUNK_OVERLAP` | GLiNER2 windowing | `384`, `64` |
| `NAM_EXTRACTION__GLINER_EXTRACT_ATTRIBUTES` | GLiNER2 attribute pass | `false` |
| `NAM_EXTRACTION__ENTITY_TYPES` | types to extract | POLE+O |
| `NAM_EXTRACTION__EXTRACT_RELATIONS`, `__EXTRACT_PREFERENCES` | what to extract | `true` |
| `NAM_EXTRACTION__CONFIDENCE_THRESHOLD` | floor of the pipeline's merged result | `0.5` |
| `NAM_EXTRACTION__SPACY_ENDPOINT` | Muninn: spaCy sidecar `POST /extract` URL | none |
| `NAM_EXTRACTION__SPACY_TIMEOUT_SECS` | Muninn: spaCy request deadline | `10` |
| `NAM_EXTRACTION__GLINER_ENDPOINT` | Muninn: GLiNER2 sidecar base URL | none |
| `NAM_EXTRACTION__GLINER_TIMEOUT_SECS` | Muninn: GLiNER2 request deadline | `60` |

spaCy and GLiNER2 run in loopback sidecars (see [extraction](extraction.md)), so a stage without an endpoint is not
built: both are off by default. The model fields (`spacy_model`, `gliner_model`, `gliner_device`, `gliner_quantize`,
`gliner_compile`, `gliner_overlap_policy`) belong to the sidecar process and fail as not implemented.
`NAM_EXTRACTION__LLM_MODEL` replaces the model of the settings-built LLM for the extraction stage. Debug output hides
the endpoints, which can carry credentials.

`MemoryClient::connect` wires an extractor from these settings when a spaCy or GLiNER2 stage is enabled and has an
endpoint, or when the LLM fallback is enabled and an LLM is configured (the `llm` section, or a provider passed with
`MemoryClientBuilder::llm`). Default settings keep the previous no-extraction behavior. An `llm` extractor type
without an LLM fails with a configuration error. Pass an extractor explicitly with `MemoryClientBuilder::extractor`,
for example one built with `ExtractorBuilder` and an LLM provider:

```rust,ignore
use muninn_sdk::extraction::ExtractorBuilder;

let extractor = ExtractorBuilder::new()
    .with_spacy("http://127.0.0.1:8765/extract")
    .with_gliner_schema("poleo", "http://127.0.0.1:8766", 0.5, None)
    .with_llm_fallback(llm_provider)
    .merge_by_confidence()
    .build()?;
let client = MemoryClient::builder(settings)
    .extractor(extractor.into_arc())
    .connect()
    .await?;
```

`ExtractorBuilder` follows upstream: no stage builds the no-op extractor, one stage is returned bare without a
confidence floor, and several build an `ExtractionPipeline`. `create_extractor(&settings.extraction, llm, ontology)`
follows upstream's factory, including `resolve_ontology` (GLiNER2 schema template, then the explicit ontology, then
POLE+O).

### Enrichment and geocoding

The `enrichment` and `geocoding` sections read every upstream `EnrichmentConfig` and `GeocodingConfig` field, with
upstream defaults and bounds. Both features are off by default. The upstream fields sit in `enrichment.config` and
`geocoding.config`. The API keys sit in `Secret` fields instead: `enrichment.diffbot_api_key` and `geocoding.api_key`.
`core_config()` merges them back into one config for the factories.

| Variable | Default |
|---|---|
| `NAM_ENRICHMENT__ENABLED` | `false` |
| `NAM_ENRICHMENT__PROVIDERS` (JSON list of `wikimedia`, `diffbot`, `none`) | `["wikimedia"]` |
| `NAM_ENRICHMENT__DIFFBOT_API_KEY` (secret) | none |
| `NAM_ENRICHMENT__WIKIMEDIA_RATE_LIMIT`, `__DIFFBOT_RATE_LIMIT` (seconds between requests, `> 0`) | `0.5`, `0.2` |
| `NAM_ENRICHMENT__CACHE_RESULTS`, `__CACHE_TTL_HOURS` (`>= 1`) | `true`, `168` |
| `NAM_ENRICHMENT__BACKGROUND_ENABLED` | `true` |
| `NAM_ENRICHMENT__QUEUE_MAX_SIZE` (`>= 1`), `__MAX_RETRIES` (`>= 0`), `__RETRY_DELAY_SECONDS` (`>= 1`) | `1000`, `3`, `60` |
| `NAM_ENRICHMENT__ENTITY_TYPES` (JSON list; `[]` means every type) | `PERSON`, `ORGANIZATION`, `LOCATION`, `EVENT` |
| `NAM_ENRICHMENT__MIN_CONFIDENCE` | `0.7` |
| `NAM_ENRICHMENT__LANGUAGE`, `__USER_AGENT` | `en`, `neo4j-agent-memory/1.0` |
| `NAM_GEOCODING__ENABLED` | `false` |
| `NAM_GEOCODING__PROVIDER` (`nominatim` or `google`) | `nominatim` |
| `NAM_GEOCODING__API_KEY` (secret) | none |
| `NAM_GEOCODING__CACHE_RESULTS`, `__RATE_LIMIT_PER_SECOND` (`> 0`), `__USER_AGENT` | `true`, `1.0`, `neo4j-agent-memory` |

`MemoryClient::connect` builds the configured objects before it opens a connection. A disabled section builds nothing
and is not validated, as upstream.

- **Enrichment.** `connect` builds the provider with `enrichment_adapters` and `create_enrichment_provider`: one
  adapter is cached when `cache_results` is on, and several form a composite in priority order. With
  `background_enabled`, `connect` starts a `BackgroundEnrichmentService` and attaches it, so
  `long_term().add_entity` with `enrich = true` (the default) queues the stored entity.
  `MemoryClient::background_enrichment()` exposes the service. `close` stops it without draining the queue: the
  current task may finish within 30 s, then the worker is aborted. The log records only how many entities were left
  pending. Call `close`: a dropped client leaves the worker running. With `background_enabled = false` no service
  starts and nothing is enriched, as upstream (there is no synchronous path).
- **Deviation.** Selecting `diffbot` without a key fails with `SdkError::Validation`, where upstream skips the
  provider with a warning. An invalid `language` fails with `SdkError::Configuration`.
- **Geocoding.** `nominatim` wires a `GeocodingService` that writes through the Neo4j store, reachable as
  `long_term().geocode_entity(id)`. `add_entity` does not geocode automatically. `google` is validated (it needs
  `api_key`), then fails with `NotImplemented` (unscheduled).
- **Tests.** `MemoryClientBuilder::enrichment_provider` injects a provider in place of the settings-built one, like
  upstream's `enrichment_provider=` override. It starts the service whenever `background_enabled` is on.

### Resolution

The `resolution` section reads every upstream `ResolutionConfig` field into `resolution.config` (a
`muninn_core::config::ResolutionConfig`), with upstream defaults and bounds. Resolution is on by default, as upstream:
`connect` wires the ontology-aware `OntologyResolver` over the graph (`Neo4jResolutionCandidates`), with the client's
embedder when there is one. Message ingest resolves each message's mentions, and `add_entity` takes its canonical name
from the resolver.

| Variable | Default |
|---|---|
| `NAM_RESOLUTION__STRATEGY` (`composite` or `none`) | `composite` |
| `NAM_RESOLUTION__RESOLVE_ON_INGEST` | `true` |
| `NAM_RESOLUTION__AUTO_MERGE_THRESHOLD`, `__REVIEW_THRESHOLD` (`0`–`1`, review `<=` auto-merge) | `0.90`, `0.85` |
| `NAM_RESOLUTION__CANDIDATE_LIMIT` (`>= 1`) | `12` |
| `NAM_RESOLUTION__USE_ALIAS_GAZETTEER`, `__USE_EMBEDDING_BLOCKING` | `true`, `true` |
| `NAM_RESOLUTION__CONTEXT_WINDOW_CHARS` (`>= 0`) | `90` |
| `NAM_RESOLUTION__SCOPE` (`global` or `user`) | `global` |
| `NAM_RESOLUTION__EXACT_THRESHOLD`, `__FUZZY_THRESHOLD`, `__SEMANTIC_THRESHOLD` (`0`–`1`) | `1.0`, `0.85`, `0.8` |
| `NAM_RESOLUTION__FUZZY_SCORER` | `token_sort_ratio` |

- **`strategy = none`** wires no resolver: one node per surface form. `resolve_on_ingest = false` keeps the resolver for
  `add_entity` and stores message mentions unresolved, as upstream.
- **Not implemented.** The single-strategy resolvers (`exact`, `fuzzy`, `semantic`) fail with `NotImplemented`
  (unscheduled), both when read and at `connect`: Muninn wires only the composite ontology resolver.
- **Kept without effect.** As on upstream's Bolt backend, `exact_threshold`, `fuzzy_threshold`, `semantic_threshold`
  and `fuzzy_scorer` are read and validated but do not change the composite resolver's scoring.
- **Ontology.** As upstream, one session ontology feeds the resolver's alias gazetteer and per-type thresholds and is
  enforced on ingest in permissive mode (relations it does not permit are dropped). Until `schema_config` lands (E9),
  it is the `extraction.gliner_schema` template, else POLE+O.
- **Validation.** A review band above the auto-merge line fails with `SdkError::Configuration`, after every field is
  read, so variable order does not matter.
- **Tests.** `MemoryClientBuilder::resolver` injects a resolver (upstream `resolver=`), and `without_resolver` disables
  resolution whatever the settings say.

No upstream setting is silently ignored:

- **Unknown keys** fail with `SdkError::Configuration`, like upstream `extra="forbid"`.
- **Upstream settings Muninn does not honor yet** fail with `SdkError::NotImplemented`, which names the epic that
  will add them:

  | Settings | Epic |
  |---|---|
  | `llm` and the `embedding`/`llm` provider shorthands | E4 |
  | `judge` | E6 |
  | `search` | E8 |
  | `schema_config` | E9 |
  | `nams` and `NAM_BACKEND=nams` | E12 |
  | remaining `memory.*` fields | E2 |
  | remaining `embedding.*` fields, `extraction.llm_model` | E4 |
  | Neo4j driver timeouts and keep-alive, sidecar model fields of `extraction`, `resolution.strategy` `exact`/`fuzzy`/`semantic` | unscheduled |

- **Secrets** (`password`, `api_key`) print as `Secret(***)`. Error messages name the variable but never its value.
- **No `.env` file is read**; only the process environment.

## Providers

`MemoryClient::connect` builds the embedder from the `embedding` section and the LLM from the `llm` section, through
the `muninn-providers` factory (see [providers](providers.md)). With a `NAM_EMBEDDING` or `NAM_LLM` shorthand the
factory resolves the `provider/model` string. The other fields of the section still apply. An unknown provider
without a base URL fails with the factory's message.

- `openai` builds upstream's legacy OpenAI embedder (32,000-character truncation, batches of 100).
- `bedrock` and `vertex_ai` need their cargo feature (`bedrock`, `vertex`) and an identity. Credentials come from
  the AWS default chain and from Google Application Default Credentials. `vertex_ai` applies upstream's defaults:
  `gemini-embedding-001` with 768 output dimensions, and a retired model is rejected.
- `sentence_transformers` needs the `local-bert` feature and a verified local bundle. Its identity comes from the
  bundle.

A provider that is not compiled in fails with a configuration error that names its feature.

Every client owns a `UsageLedger` (`client.usage()`): `snapshot()`, `since(before)` and `reset()` count requests and
tokens for each model. Two clients never share counters unless the caller passes the same ledger with
`MemoryClientBuilder::usage`. `MemoryClientBuilder::llm` supplies an LLM that wins over the settings.

## Errors

`SdkError` is non-exhaustive. Its predicates are mutually exclusive:

| Predicate | Variants | Meaning |
|---|---|---|
| `is_not_supported()` | `NotSupported { operation }` | The operation exists upstream but this backend does not offer it |
| `is_not_implemented()` | `NotImplemented { feature, epic }` | Muninn has not built it yet; `epic` says where it is planned |
| `is_operational()` | `Connection`, `Schema`, `Storage`, `Embedding`, `RateLimited` | It should have worked; the environment failed |
| none of the three | `Configuration`, `Validation`, `NotFound`, `DimensionMismatch` | The caller's input or setup is wrong |

`From<muninn_core::MemoryError>` maps every core error to one variant.

## Testing

```bash
cargo test -p muninn-sdk
```

The unit tests and doctests need nothing external. `tests/bolt_client.rs` starts a disposable `neo4j:5.26-community`
container through the shared fixture of `muninn-neo4j`. It skips when no Linux-capable Docker daemon is available,
unless `MUNINN_REQUIRE_NEO4J=1` is set. `tests/background_enrichment.rs` uses the same fixture (or
`MUNINN_ENRICHMENT_0_9_URI`, shared with the `muninn-neo4j` enrichment round trip) with a fake provider.
`tests/resolution.rs` shares that fixture: names carry a fresh UUID, so it needs no empty database.
