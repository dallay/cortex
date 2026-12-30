# Apply Progress: muninn-short-term-0-9 (E2)

Implementation commit: `0afaf191` (code, tests, Bazel). Docs, overlay and SDD artifacts follow in a separate commit.

## Evidence by task

| Task | RED evidence | GREEN evidence |
|---|---|---|
| 1.1 Window | The live test `short_term_0_9_window_index_and_timestamp` was written first. A mutation restoring the old `ORDER BY … ASC LIMIT` query makes it fail (`assertion left == right`) | Live test passes with `MUNINN_REQUIRE_NEO4J=1`; query unit test `conversation_window_keeps_the_newest_messages_oldest_first` |
| 1.2 Index and timestamp | The live test did not compile (`AddMessageOptions` had no `timestamp`; batch took positional arguments) | Live test passes: sequential + batch indexes 0..4, historical timestamp gets index 2, pre-change conversation continues at 2; `message_creates_write_an_append_index` |
| 1.3 Session queries | Written alongside the store methods (no separate RED run) | `session_maintenance_queries_stay_in_the_owner_namespace`; live owner-isolation assertions for extraction and backfill |
| 1.4 Users store | Written alongside the application tests (no separate RED run) | Live upsert/get/list in `short_term_0_9_extraction_backfill_isolation_and_users`; SDK `bolt_client` users round trip |
| 2.2 Non-fatal embedding | Mutation making the failure fatal again fails `embedder_outage_keeps_single_message_without_vector` and `embedder_outage_keeps_batch_in_order_and_reports_progress` | Both pass; bridge `message_embedding_failure_keeps_the_message_and_its_extraction` |
| 2.3 Ordered concurrent extraction | Mutation persisting in completion order (`buffer_unordered`) fails the live test with `left: [Person3, Person2, Person1, Person0]` | Live test passes; `max_in_flight > 1` proves overlap |
| 2.4–2.7 | Written test-first per spec scenario in `short_term_flows.rs` and `users.rs`, without a recorded RED run | 16/16 `short_term_flows`, 3/3 `users` unit tests |
| 3.2 Bridge timestamp | `add_message_keeps_a_caller_timestamp_and_rejects_invalid_ones` failed, because the fake overwrote the timestamp | Passes after the fake keeps caller timestamps |

## Deviations

- **D1 confirmed in code:** `index` is stored only. The `Message` model and the wire format are unchanged.
- **Changed test:** the bridge test `extraction_embedding_failure_precedes_conversations_nodes_edges_and_vectors`
  pinned the pre-0.9.0 rule that a *message* embedding failure aborts the write. It now fails on the entity-name
  embedding, which keeps the "extraction inference precedes writes" invariant. A new test covers the 0.9.0 rule
  for message embeddings.
- **SDK tiers:** the tier methods return `MemoryError`, not `SdkError`. This is unchanged from E1; callers convert
  with `SdkError::from`.
