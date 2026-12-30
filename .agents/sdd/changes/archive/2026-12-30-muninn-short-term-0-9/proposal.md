# Proposal: Short-term memory deltas of agent-memory 0.9.0 (E2)

## Intent

Make Muninn's short-term memory on Bolt behave like agent-memory 0.9.0 (`4ea5fb21`). This change fixes
two wrong behaviors, adds the APIs 0.9.0 introduced and records in the parity overlay the short-term
and user rows Muninn already covers.

The two behavior fixes:

- `get_conversation(limit=N)` returns the oldest N messages. Recent context, MCP
  `memory_get_conversation` and `get_context` therefore show the start of a conversation instead of its
  end.
- A failed message embedding aborts the write, so the message is lost. 0.9.0 keeps it without a vector.

## Scope

### In Scope

1. **Newest-N conversation window.**
   - `get_conversation(limit=N)` returns the newest N messages, oldest first, as in 0.9.0 and NAMS.
   - `get_context` "Recent Conversation" inherits the fix.
2. **`Message.index`.**
   - The message's append position in its conversation, from 0. It is independent of timestamps.
   - Both create queries write it. A conversation written before E2 continues from
     `coalesce(last.index + 1, count of messages)`.
   - Reads accept a missing index (`Option<i64>`).
3. **Caller timestamp.**
   - `AddMessageOptions.timestamp` keeps a historical message time in `add_message`, as the batch path
     already does.
   - Without it, the existing monotonic rule stays: never sort before the tail.
4. **Non-fatal message embedding.**
   - `add_message`, `add_messages_batch` and `bulk_add_messages` store messages without a vector when
     the embedder fails, and extraction continues.
   - The failure is logged at warning level without message content. Entity-name embedding may still
     fail after storage, as upstream does.
5. **Batch extraction with bounded concurrency.** `add_messages_batch` gains:
   - `extract_entities` (off by default), `extract_relations`, an `on_progress` callback and
     `max_concurrency` (default 1);
   - extraction runs on up to `max_concurrency` messages at once, while writes stay sequential in
     conversation order, so resolution sees entities in the order a sequential ingest would.
6. **`extract_entities_from_session`.**
   - Parameters: `batch_size`, `skip_existing`, `extract_relations`, `on_progress`, `user_identifier`
     and `max_concurrency`.
   - Returns the upstream counts dict as a typed struct.
7. **`generate_embeddings_batch(session_id, batch_size, on_progress)`.** Backfills vectors for the
   session's messages that have none, and returns how many it embedded.
8. **`UserMemory`**: `upsert_user`, `get_user` and `list_users`, plus the `User` model with `attributes`.
   It is exposed as `MemoryClient::users()` in `muninn-sdk`.
   - In single-tenant mode, `list_users` lists every user (newest first, bounded `limit`), as upstream
     does.
   - In multi-tenant mode, every call requires a `user_identifier` and only sees that user. A call
     without one is rejected as a validation error, and `get_user` or `upsert_user` for a different
     identifier is rejected. This is a deliberate, documented divergence that prevents cross-tenant
     enumeration.
9. **Thin surface.**
   - `add` and `search` aliases of `add_message` and `search_messages`.
   - `get_reflections` returns `NotSupported` on Bolt (NAMS-only upstream).
10. **Parity overlay.**
    - Link the short-term rows Muninn already implements to their existing tests: `create_conversation`,
      `delete_message`, `clear_session`, `list_conversations`, `list_sessions`, `get_observations`,
      `get_conversation_summary`, `bulk_add_messages`, `get_context`, `search_messages`, and the
      `Message`, `Conversation` and `SessionInfo` models.
    - Record each new or fixed row with the tests from this change.
    - Record the deferred rows with their epic.
11. **Surfaces.**
    - The bridge's `get_conversation`, `add_message` and `add_messages_batch` take `timestamp`,
      `max_concurrency` and `extract_entities`. Wire output includes `index`.
    - The MCP conversation tool inherits the window fix.
    - `docs/muninn/sdk.md` documents users and the new options.

### Out of Scope

- **E3:**
  - `extraction_drops`: it counts what ontology enforcement drops, and Muninn does not enforce the
    ontology yet;
  - deferred *entity* embeddings: `extract_entities_from_session(generate_embeddings=False)` and
    `long_term.generate_entity_embeddings_batch`.
- **`migrate_message_links`**: recorded as `no_aplica`. Muninn has always written `NEXT_MESSAGE` and
  `FIRST_MESSAGE` links, so there is no pre-link data to migrate.
- **E12:** NAMS behavior and `get_reflections` content.
- **Ordering:** no change to message ordering beyond the window. Tied-timestamp handling stays as it is.

## Approach

- **TDD, layer by layer.** Write queries and their unit tests in `muninn-neo4j`, then the application
  service against fake stores in `muninn-application`, then live Neo4j tests through the shared Docker
  fixture.
- **Concurrent extraction.** Run extraction with `futures::stream::iter(..).buffered(max_concurrency)`,
  which yields results in input order. Persist each result sequentially as it arrives. This keeps write
  order without a reorder buffer and needs no new dependency, since `futures` is already a workspace
  dependency.
- **Users.** Add a `UserStore` port in `muninn-core`. The `Neo4jUserStore` adapter ports upstream
  `_UPSERT_USER`, `_GET_USER` and `_LIST_USERS`. The application `UserMemory` applies the multi-tenant
  guard.

## Affected Areas

| Area | Change |
|---|---|
| `crates/muninn/core` | `Message.index`, `User`, `UserStore` port, extraction and backfill result types |
| `crates/muninn/neo4j` | `GET_CONVERSATION_MESSAGES`, `CREATE_MESSAGE(S_BATCH)` (index, timestamp), message backfill queries, user queries |
| `crates/muninn/application` | `add_message`, `append_batches`, `extract_entities_from_session`, `generate_embeddings_batch`, `UserMemory`, aliases |
| `crates/muninn/sdk` | `users()` accessor, re-exports, docs |
| `crates/muninn/bridge`, `crates/muninn/mcp` | New arguments and the `index` field; the window fix |
| `docs/muninn/` | `sdk.md`, README parity figures, overlay and matrix |

## Risks

| Risk | Mitigation |
|---|---|
| Callers relied on the oldest-N window | It matches 0.9.0 and NAMS. Check the frozen 0.8.0 evidence (GM-01) and TCK expectations, and record any divergence in the overlay instead of editing the evidence |
| Missing `index` on existing data | The field is optional on read, and the coalesce rule applies on append. A live test covers it with a pre-E2 message |
| Concurrent extraction changes resolution results | A deterministic test with a slow fake extractor checks write order with `max_concurrency > 1` |
| A swallowed embedding error hides outages | Log at warning level and return messages with `embedding: None`. A test asserts that the message persists and that the log carries no content |
| Cross-tenant user enumeration | The multi-tenant guard on `UserMemory`, with adversarial tests for another tenant's identifier and for a missing identifier |

## Rollback Plan

The change is additive except for the window fix and non-fatal embeddings. Reverting the merge restores
the previous behavior. Stored `index` properties are harmless to older code, which ignores them.

## Success Criteria

- [ ] `get_conversation(limit=N)` returns the newest N in chronological order (unit and live tests).
- [ ] Each new message has `index` = append position, including after a caller-supplied older
      timestamp and on a conversation written before E2.
- [ ] A failing embedder no longer loses messages in the single, batch and bulk paths.
- [ ] Batch and session extraction with `max_concurrency = 4` persist in conversation order.
- [ ] `UserMemory` works in single-tenant mode and rejects cross-tenant access in multi-tenant mode.
- [ ] All Muninn tests and clippy pass, and `ci-muninn-parity` does not regress. Measured parity rises
      by the rows recorded.
