# Design: Muninn Rust SDK with a Bolt backend (E1)

## Crate layout

```text
crates/muninn/sdk/
├── Cargo.toml          # muninn-sdk, publish = false; feature minilm-cpu -> muninn-providers/minilm-cpu
├── src/
│   ├── lib.rs          # crate docs + quick-start doctest, re-exports
│   ├── error.rs        # SdkError, SdkResult, From<MemoryError>
│   ├── secret.rs       # Secret: redacting Debug, explicit expose()
│   ├── settings.rs     # MemorySettings and sections; from_vars/from_env/from_dict
│   ├── embedding.rs    # build_embedder (moved from apps/muninn)
│   └── client.rs       # Backend, SchemaPolicy, MemoryClientBuilder, MemoryClient
└── tests/
    └── bolt_client.rs  # live Neo4j; reuses crates/muninn/neo4j/tests/common/fixture.rs via #[path]
```

Dependencies: `muninn-core`, `muninn-application`, `muninn-neo4j`, `muninn-providers`, `serde_json`, `thiserror`
and `tokio`, all inherited with `workspace = true` where the workspace declares them. No new third-party crate is
added.

## Dependency direction

`muninn-sdk` is a composition root next to `apps/muninn`. It depends on application, core and adapters; nothing
inward depends on it. `apps/muninn` depends on `muninn-sdk` only for `build_embedder`.

## Settings

The settings are plain structs with public fields and `Default`, so callers can build them directly. The readers
use one key classifier:

```text
classify(section, field) -> Honored(setter) | NotImplemented{feature, epic} | Unknown
```

- `from_vars(iter<(String,String)>)` keeps keys that start with `NAM_` (case-insensitively), splits the rest on the
  first `__` into section and field, lowercases both and applies the classifier. A top-level key has no `__`;
  `NAM_BACKEND` is the only honored one.
- `from_dict(&serde_json::Value)` walks the objects and feeds the same classifier with stringified scalar values,
  so both readers share the parse and validation rules.
- Errors carry the variable name, or the dotted path for dicts, and never the value. That is how secrets stay out
  of messages.
- Backend resolution follows upstream: an explicit `backend` wins, otherwise a NAMS API key selects NAMS. Both
  NAMS outcomes are `NotImplemented { epic: "E12" }`.
- Not-implemented sections map to their epic in one static table, so later epics turn an entry into `Honored`.

`Secret` wraps a `String`. Its `Debug` prints `Secret(***)`, and it exposes the value only through `expose()`.

## Errors

`SdkError` is a `thiserror` enum marked `#[non_exhaustive]`. `RateLimited { retry_after: Option<Duration> }`
exists for parity with upstream `RateLimitError`; no Bolt path produces it yet. `Connection` comes only from the
connect step: the SDK maps `MemoryError::Storage` from `Neo4jClient::connect` to `Connection`, keeping the cause
text. Schema steps map `Storage` to `Schema` and keep `DimensionMismatch`.

## Client

```rust
pub struct MemoryClient {
    memory: muninn_application::MemoryClient,
    graph: muninn_neo4j::Neo4jClient,
    backend: Backend,
}
```

- `builder(settings)` returns `MemoryClientBuilder { settings, embedder: Option<Arc<dyn Embedder>>, schema:
  SchemaPolicy }`.
- `connect()` builds the embedder (unless one was injected), connects, applies the schema policy with the
  embedder's dimensions, or with `settings.embedding.dimensions` when there is no embedder, then wires the stores
  as `apps/muninn` does for `bridge`.
- `memory()` exposes the full `muninn_application::MemoryClient`, so features not yet surfaced by the facade
  (consolidation, spatial and others) stay reachable without duplicating API.
- `close(self)`: neo4rs closes its pool on drop. `close` is async so that later backends (E12 REST) can flush
  without an API break.
- `is_connected()` is true for any live value. Rust ownership makes use-after-close a compile error, which is
  why upstream `NotConnectedError` has no runtime equivalent here.

## Stats

`muninn_core::model::MemoryStats { conversations, messages, entities, preferences, facts, traces: i64 }`
(`serde::Serialize`). `muninn_neo4j::stats::memory_stats(&Neo4jClient)` runs the upstream counting query
read-only.

## Parity overlay

| Row | Status | Test |
|---|---|---|
| `MemoryClient.__init__`, `.connect`, `__init__.py:connect` | implementado | `bolt_client.rs::client_round_trip_over_bolt` |
| `.close`, `.is_connected`, `.backend`, `.is_nams` | implementado | same live test, plus `client.rs` unit test for backend |
| `.short_term`, `.long_term`, `.reasoning` | implementado | live round trip (short-term write/read, long-term and reasoning reads) |
| `.get_stats` | implementado | `bolt_client.rs::client_round_trip_over_bolt` (zero counts on the fresh database, then 1 conversation and 1 message) |
| `.__aenter__`, `.__aexit__` | no_aplica | Rust has no async context manager; scope is ownership (`connect` … `close(self)`) |
| `MemorySettings.from_dict` | implementado | `settings.rs` unit tests |
| `MemorySettings.settings_customise_sources` | parcial | `NAM_` env source only; no `.env` file source (reason recorded) |
| `NotSupportedError.__init__`, `ValidationError.__init__`, `RateLimitError.__init__` | parcial | `error.rs` unit tests; upstream structured fields (`backend`/`method`/`workaround`, `details`, custom message) are not mirrored |

## Testing strategy

- Unit tests in each module for settings classes, redaction, error mapping and predicates, embedder factory
  errors, and the backend accessor.
- Live test `tests/bolt_client.rs`: it starts the fixture, connects through the SDK with the hash embedder, checks
  zero stats, round-trips a message, checks stats again and closes. One container covers the lifecycle. A second test checks that an unreachable URI gives
  `Connection`; that test needs no Docker.
- The binary's existing tests guard the embedder move.

## Open questions

- None blocking. `.env` file loading is deferred: it needs a parser dependency and is not required for parity of
  behavior. It is recorded as `parcial`.
