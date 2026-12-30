# Exploration: muninn-short-term-0-9 (E2)

## Question

What must change so that Muninn's short-term memory, on the Bolt backend, behaves like
agent-memory 0.9.0 (`4ea5fb21`)? The 0.9.0 changelog lists these short-term deltas: `Message.index`,
caller `timestamp` in `add_message`, `search_messages` and `get_context` scoped to `session_id`,
`get_conversation(limit=N)` returning the newest N in chronological order, `max_concurrency` for
batch and session extraction, keeping messages when embedding fails, `extraction_drops`, and
`users.py`.

## Current state (Muninn `main` at `22d1f52a`)

| 0.9.0 delta | Muninn today | Evidence |
|---|---|---|
| `get_conversation(limit=N)` returns the newest N, oldest first | **Wrong**: returns the oldest N | `crates/muninn/neo4j/src/queries/short_term.rs` `GET_CONVERSATION_MESSAGES` orders `ASC` then `LIMIT` |
| `Message.index` (append position from 0, independent of timestamps) | Missing from the model and both create queries | `muninn-core` `model::Message`; `CREATE_MESSAGE`, `CREATE_MESSAGES_BATCH` |
| `add_message(timestamp=…)` keeps a historical time | Missing: `MessageRecord.timestamp` is always `None` for single messages, and `CREATE_MESSAGE` ignores it. The batch path already accepts `NewMessage.timestamp` | `application/src/short_term.rs` `add_message` |
| `search_messages` respects `session_id` | **Already done**: session-scoped ANN and exact queries exist | `SEARCH_SESSION_MESSAGES_BY_EMBEDDING`, `*_IN_SESSION*` |
| `get_context` restricts message search to the session | **Already done** (it passes `session_id`), but its "Recent Conversation" block inherits the oldest-N bug | `get_context_scoped` |
| Embedding failure keeps the message (no vector) and extraction continues | **Wrong**: `embed(...)?` / `embed_batch(...)?` abort the write | `add_message`, `append_batches` |
| `add_messages_batch(extract_entities, extract_relations, on_progress, max_concurrency)` | Missing: the batch path never extracts | `add_messages_batch(session, messages, batch_size, generate_embeddings, user)` |
| `extract_entities_from_session(batch_size, skip_existing, extract_relations, generate_embeddings, on_progress, user_identifier, max_concurrency)` | Missing | no symbol |
| `generate_embeddings_batch(session_id, batch_size, on_progress)` | Missing | no symbol |
| `extraction_drops` (counts of entities and relations the ontology rejected) | Missing. Muninn's extraction does not enforce the ontology yet, so there is nothing to count | no ontology filtering in `application/src/extraction.rs` |
| `UserMemory.upsert_user / get_user / list_users` and `User` model | Missing. `(:User)-[:HAS_CONVERSATION]->` is already written and `User.identifier` has a unique constraint | `LINK_USER_TO_CONVERSATION`; `schema.rs` `user_identifier` |
| `add` / `search` aliases, `get_reflections` (NotSupported on Bolt), `migrate_message_links` | Missing | no symbols |

## Parity matrix

- `memory/short_term.py`: 27 rows, 22 `no_implementado` and 5 `parcial`. `memory/users.py`: 5 rows, all `no_implementado`.
  Their model rows (`Message`, `Conversation`, `SessionInfo`, `User`, …) are also `no_implementado`.
- Many rows are `no_implementado` only because the overlay never recorded them. Muninn already implements
  `create_conversation`, `delete_message`, `clear_session`, `list_conversations`, `list_sessions`,
  `get_observations`, `get_conversation_summary`, `bulk_add_messages` and `get_context`, with tests.
  E2 can link these to existing tests at no code cost.

## Approaches

1. **Full E2 in one change (recommended).** Fix `get_conversation`, add `index` and `timestamp`, make
   embedding failure non-fatal, add batch and session extraction with bounded concurrency and ordered
   writes, `generate_embeddings_batch`, `UserMemory`, the thin aliases, and `get_reflections` as
   `NotSupported`. Record all short-term and users rows.
   - Pros: closes the short-term surface.
   - Cons: a medium-large change touching core, application, neo4j, bridge and SDK.
2. **Correctness slice only** (`get_conversation`, `index`, `timestamp`, embedding failure), with
   extraction and users later.
   - Pros: small and low-risk.
   - Cons: leaves `max_concurrency` and users, which the plan places in E2.

## Recommendation and open decisions

Approach 1, with three scope cuts:

- **`extraction_drops` → E3.** It counts what *ontology enforcement* drops, and ontology-driven labels
  and enforcement are E3 scope. Exposing it now would always return zero and claim a parity Muninn
  does not have. The row becomes `no_implementado` with an E3 reason, or `parcial` if the counter is
  wired with no producer.
- **`extract_entities_from_session(generate_embeddings=False)` and `generate_entity_embeddings_batch`
  → E3.** The changelog ties these to deferred *entity* embeddings, and E3 lists them. E2 adds
  `generate_embeddings` only for *message* vectors.
- **`migrate_message_links`** repairs chains written before sequential links existed. Muninn always
  wrote links, so a pre-link migration has no data to migrate. Record it as `no_aplica`, or implement
  it if the overlay's evidence requires the API.

## Risks

- **Behavior change:** `get_conversation(limit)` callers (MCP `memory_get_conversation`, the bridge,
  `get_context`) will see the newest N instead of the oldest N. This matches 0.9.0 and NAMS. The frozen
  0.8.0 evidence (GM-01) may pin the old order, so check the `ci-muninn-evidence` fixtures.
- **Existing data:** messages created before E2 have no `index`. Upstream falls back to
  `coalesce(last.index + 1, COUNT {...})` for the next append; reads must accept a missing index
  (`Option<i64>`).
- **Concurrency:** extraction runs in parallel but writes stay sequential in conversation order.
  Resolution must see entities in the same order as a sequential ingest. This needs a deterministic
  test.
- **Silent failure:** a non-fatal embedding failure must be observable (a warning or log, as upstream
  does), never silent, and must not leak content.
- **Adversarial scope:** `UserMemory.list_users` is global upstream. In Muninn a multi-tenant
  deployment must not let one owner enumerate others; decide the scoping in the spec.

## Ready for proposal

Yes, once the scope cuts above are confirmed.
