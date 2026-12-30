# Tasks: muninn-short-term-0-9 (E2)

## Phase 1: Storage (muninn-neo4j)

- [x] 1.1 RED/GREEN: `GET_CONVERSATION_MESSAGES` newest-N window (query test + live test).
- [x] 1.2 RED/GREEN: `index` in `CREATE_MESSAGE` / `CREATE_MESSAGES_BATCH`; caller `$timestamp` in `CREATE_MESSAGE` (query tests + live tests incl. pre-change conversation).
- [x] 1.3 Session queries and store methods: `session_messages_for_extraction`, `session_messages_without_embedding`, `set_message_embedding`, owner-scoped.
- [x] 1.4 `UserStore` port + `Neo4jUserStore` (upsert/get/list).

## Phase 2: Application (muninn-application)

- [x] 2.1 `AddMessageOptions.timestamp` threaded to `MessageRecord`.
- [x] 2.2 Non-fatal message embedding in single and batch paths (warning without content).
- [x] 2.3 `AddMessagesBatchOptions`, progress callback, batch extraction with `buffered` concurrency and ordered persist; update callers.
- [x] 2.4 `extract_entities_from_session` with `SessionExtractionStats`; `persist` returns counts.
- [x] 2.5 `generate_embeddings_batch`.
- [x] 2.6 `UserMemory` with the multi-tenant guard.
- [x] 2.7 `add` / `search` aliases, `get_reflections` → `NotSupported`.

## Phase 3: Surfaces

- [x] 3.1 `muninn-sdk`: `users()`, re-exports, docs (`docs/muninn/sdk.md`).
- [x] 3.2 Bridge `add_message` accepts `timestamp`.
- [x] 3.3 Bazel regeneration if dependencies change.

## Phase 4: Evidence

- [x] 4.1 Live tests `short_term_0_9.rs` (window, index, timestamp, extraction, backfill, isolation, users).
- [x] 4.2 Overlay rows (new, fixed, existing, deferred E3, no_aplica) + regenerated matrix + README figures.
- [x] 4.3 Full Muninn tests, clippy, parity gate, evidence gate, invariants.
