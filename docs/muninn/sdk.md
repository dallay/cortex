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
| `NAM_EMBEDDING__PROVIDER` | `openai`, `hash`, `minilm` or `none` | `openai` |
| `NAM_EMBEDDING__MODEL` | `embedding.model` | `text-embedding-3-small` |
| `NAM_EMBEDDING__DIMENSIONS` | `embedding.dimensions` | `1536` |
| `NAM_EMBEDDING__API_KEY` | `embedding.api_key` (secret) | none |
| `NAM_EMBEDDING__BASE_URL` | `embedding.base_url` | `https://api.openai.com/v1` |
| `NAM_EMBEDDING__IDENTITY` | immutable model identity, required for `openai` | none |
| `NAM_EMBEDDING__BUNDLE_PATH`, `NAM_EMBEDDING__BUNDLE_ID` | local MiniLM bundle (`minilm-cpu` feature) | none |
| `NAM_MEMORY__MULTI_TENANT` | require `user_identifier` on writes | `false` |

No upstream setting is silently ignored:

- **Unknown keys** fail with `SdkError::Configuration`, like upstream `extra="forbid"`.
- **Upstream settings Muninn does not honor yet** fail with `SdkError::NotImplemented`, which names the epic that
  will add them:

  | Settings | Epic |
  |---|---|
  | `extraction`, `resolution`, `enrichment`, `geocoding` | E3 |
  | `llm` and the `embedding`/`llm` provider shorthands | E4 |
  | `judge` | E6 |
  | `search` | E8 |
  | `schema_config` | E9 |
  | `nams` and `NAM_BACKEND=nams` | E12 |
  | remaining `memory.*` fields | E2 |
  | remaining `embedding.*` fields | E4 |
  | Neo4j driver timeouts and keep-alive | unscheduled |

- **Secrets** (`password`, `api_key`) print as `Secret(***)`. Error messages name the variable but never its value.
- **No `.env` file is read**; only the process environment.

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
unless `MUNINN_REQUIRE_NEO4J=1` is set.
