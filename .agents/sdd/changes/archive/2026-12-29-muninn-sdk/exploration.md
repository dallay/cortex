# Exploration: Muninn Rust SDK, Bolt backend (E1)

## Question

What is the smallest public Rust surface that gives users the upstream `MemoryClient` lifecycle on top of the
existing Muninn layers? It must ship typed settings and errors that keep the ADR 0001 distinctions, and it must be
measurable in the parity matrix.

## Current state

- `muninn-application::MemoryClient` already exposes the three memory tiers (`short_term()`, `long_term()`,
  `reasoning()`), plus consolidation, spatial, buffered writes and the local operator. It is built from
  `MemoryPorts` and `MemoryOptions { multi_tenant }`.
- `apps/muninn/src/main.rs` is today the only composition root for a Bolt-backed client. It does the following:
  - parses `NAM_NEO4J__*` and `NAM_EMBEDDING__*` with clap;
  - builds the embedder (`embedder()` and `minilm_embedder()`, about 45 lines);
  - connects `Neo4jClient`;
  - applies the schema policy (`SchemaManager::setup_all` and `validate_vector_index_dimensions`);
  - wires the Neo4j stores.

  A library user would have to copy all of that.
- `muninn_core::MemoryError` has `InvalidInput`, `NotFound`, `Storage`, `Provider`, `DimensionMismatch` and
  `NotSupported`. It has no configuration, connection or not-implemented kinds. ADR 0001 asks the SDK to keep
  `NotSupportedError`, native not-implemented paths and operational failures distinct.
- `muninn_neo4j::Neo4jConfig` supports `uri`, `username`, `password`, `database` and `max_connections`. Upstream
  `Neo4jConfig` also has connection timeout, transaction retry time, connection lifetime, liveness check and
  keep-alive, which neo4rs 0.8 does not expose through our client.
- Upstream `get_stats` runs `GET_MEMORY_STATS`, which counts conversations, messages, entities, preferences,
  facts and traces. Muninn has no equivalent query; `muninn stats` prints process metrics instead.

## Upstream 0.9.0 surface relevant to E1

- `MemorySettings(BaseSettings)` is configured with `env_prefix="NAM_"`, `env_nested_delimiter="__"` and
  `extra="forbid"`.
  - Sections: `neo4j`, `embedding`, `llm`, `judge`, `schema_config`, `extraction`, `resolution`, `memory`,
    `search`, `geocoding`, `enrichment`, `nams` and `backend`.
  - `backend=None` resolves to `nams` when a NAMS API key is present, otherwise to `bolt`.
- `MemoryClient` provides `connect`, `close`, `is_connected`, `backend`, `is_nams`, `short_term`, `long_term`,
  `reasoning`, `get_stats`, the module-level `connect`, and async context manager support.
- `core/exceptions.py` defines a hierarchy rooted at `MemoryError`: `ConnectionError`, `ConfigurationError`,
  `NotConnectedError`, `SchemaError`, `EmbeddingError`, `ValidationError`, `NotFoundError`, `NotSupportedError`,
  `RateLimitError`, `AuthenticationError` and `TransportError`.
- Matrix rows E1 can address (all `no_implementado` today) are `MemoryClient.{__init__, __aenter__, __aexit__,
  connect, close, is_connected, backend, is_nams, short_term, long_term, reasoning, get_stats}`, `__init__.py:connect`,
  `MemorySettings.from_dict`, `MemorySettings.settings_customise_sources` and the `__init__` methods of
  `NotSupportedError`, `ValidationError` and `RateLimitError`.

## Approaches considered

1. **Facade crate over the application layer (chosen).** `muninn-sdk` owns the settings, errors and Bolt
   composition and hands out the application tiers. It adds no new domain logic and gives one composition path.
2. **A backend trait per subsystem now.** The plan mentions this for E12 (REST), but with a single
   implementation it is a speculative abstraction (YAGNI). A `#[non_exhaustive] Backend` enum keeps E12 additive.
3. **Expose `muninn-application` directly as the SDK.** This needs no new crate, but the composition, settings and
   error typing would stay in the binary, and the ADR distinctions would stay unexpressed.

## Risks

- Accepting upstream settings that Muninn cannot honor would silently change behavior. They must fail as
  not-implemented, naming the epic that delivers them.
- Moving the embedder factory out of the binary touches `apps/muninn` and the `minilm-cpu` feature wiring.
- A live Neo4j test is needed for `connect`, `get_stats` and `close`; Docker is available locally.
