# Design: muninn-short-term-0-9 (E2)

## Decisions

| # | Decision | Rationale | Rejected |
|---|---|---|---|
| D1 | `index` is a stored property only. The `Message` model and the wire format do not change | Upstream stores `index` but its `Message` model has no such field. Keeping the model avoids churn in about 20 struct literals and keeps the bridge wire byte-identical | Adding `Message.index: Option<i64>` (no upstream counterpart) |
| D2 | Window fix in Cypher: `ORDER BY m.timestamp DESC, m.id DESC LIMIT $limit`, then re-order `ASC` | This is upstream's query verbatim, so one query serves every caller (`get_conversation`, `get_context`, MCP, bridge) | Reversing in Rust (would need the full conversation) |
| D3 | Embedding failure: `match embedder.embed(..)` → on `Err`, `tracing::warn!` with a fixed message and drop both vector and identity | `validate_record_identity` requires both or neither. The fixed message avoids leaking content or provider text into logs. `checked_identity` stays fatal because it is configuration | Logging `e` (provider errors may echo input) |
| D4 | `AddMessagesBatchOptions` replaces positional arguments. `on_progress: Option<ProgressFn>` with `type ProgressFn = Arc<dyn Fn(usize, usize) + Send + Sync>` | Matches upstream keywords and keeps the call site readable. Four in-repo callers are updated | More positional arguments |
| D5 | Concurrency: `futures::stream::iter(..).map(prepare).buffered(n)` in windows of `4n` (upstream window), then persist each plan as it is yielded | `buffered` yields in input order, so writes stay sequential without a reorder buffer. `futures` is already a workspace dependency, so no new crate is added | `tokio::spawn` (needs `'static` clones of the service); a hand-rolled semaphore |
| D6 | Batch and session extraction reuse `IngestionExtraction::prepare` with `extraction_mode = Auto, extract_entities = true` and the batch's `extract_relations` / `generate_embeddings`, then `persist`, which now returns `ExtractionCounts` | One extraction path for single, batch and session ingest (confidence floor, validation, provenance) | A second extraction pipeline |
| D7 | New `ShortTermStore` methods have default bodies returning `NotSupported`: `session_messages_for_extraction`, `session_messages_without_embedding`, `set_message_embedding` | The same pattern as `append_message_atomic`. Existing test doubles keep compiling | Required methods (would break about 6 fakes) |
| D8 | Every session-wide query matches `c.owner_scope = $owner_scope`. `set_message_embedding` also writes `embedding_identity` and `embedding_dimensions`, so backfilled vectors are found by the identity-filtered search | Upstream's queries match only on `session_id`, which would cross owners in Muninn's namespace model | Upstream's unscoped queries |
| D9 | `UserStore` port in `muninn-core`, `Neo4jUserStore` adapter, application `UserMemory { store, multi_tenant }`. `muninn-sdk` builds it in `connect` and exposes `users()`. `MemoryPorts` does not change | Keeps the change additive. Users are not part of `MemoryClient`'s composition upstream either (`client.users`) | Adding a field to `MemoryPorts` (breaks every constructor) |
| D10 | Multi-tenant `UserMemory`: a missing `user_identifier` → `InvalidInput`; a target different from the caller → `InvalidInput`; `list_users` → `get_user(caller)` as a 0..1 list | Prevents enumeration and attribute disclosure across tenants (user decision 2026-12-30) | Upstream's global listing |
| D11 | `User.attributes` is stored as `attributes_json`, as upstream does. An upsert with `attributes = None` keeps the existing ones (`coalesce`) | Upstream's schema verbatim, so data is interchangeable | A map property (Neo4j does not support nested maps) |

## Data flow: `add_messages_batch(extract_entities = true)`

1. `ensure_conversation` (scoped).
2. For each `batch_size` chunk:
   - `embed_batch`, which is non-fatal (D3);
   - `append_messages`, a single transaction that writes timestamp and index;
   - `on_progress(done, total)`.
3. If `extract_entities` and ingestion is wired, for each window of `4n` created messages:
   - `buffered(n)` `prepare`, concurrently;
   - for each plan, in order, `persist`.

## Interfaces

```rust
// muninn-core
pub struct User { pub id: String, pub identifier: String, pub attributes: Metadata }
#[async_trait] pub trait UserStore: Send + Sync {
    async fn upsert_user(&self, identifier: &str, attributes: Option<&Metadata>) -> MemoryResult<User>;
    async fn get_user(&self, identifier: &str) -> MemoryResult<Option<User>>;
    async fn list_users(&self, limit: i64) -> MemoryResult<Vec<User>>;
}
pub struct SessionMessage { pub id: Uuid, pub content: String }
// ShortTermStore (default NotSupported)
async fn session_messages_for_extraction(&self, session_id: &str, scope: &OwnerScope, skip_existing: bool) -> MemoryResult<Vec<SessionMessage>>;
async fn session_messages_without_embedding(&self, session_id: &str, scope: &OwnerScope) -> MemoryResult<Vec<SessionMessage>>;
async fn set_message_embedding(&self, id: Uuid, scope: &OwnerScope, embedding: &[f64], identity: &EmbeddingIdentity) -> MemoryResult<bool>;
```

## Test plan

| Layer | Tests |
|---|---|
| `muninn-neo4j` unit | Query text: window ordering; `index` in both create queries with the `coalesce` fallback; owner predicates on the new queries |
| `muninn-application` unit (fakes) | Non-fatal embed (single, batch); batch options defaults; ordered writes under concurrency (latency-inverted fake extractor); session extraction stats and zero-stats without extractor; backfill count; `UserMemory` single and multi-tenant guard; aliases; `get_reflections` → `NotSupported` |
| Live Neo4j (`crates/muninn/neo4j/tests/short_term_0_9.rs`) | Window; indexes (sequential, batch, historical timestamp, pre-change conversation); caller timestamp; session extraction + `skip_existing`; backfill then search; owner isolation for extraction, backfill and users |
| SDK | `users()` round trip in `bolt_client` |
