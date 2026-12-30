# Muninn Short-Term Memory Specification (0.9.0 deltas)

## Purpose

Bring Muninn short-term memory on Bolt to the agent-memory 0.9.0 behavior (`4ea5fb21`). Every new
session-wide operation stays inside the caller's owner namespace.

## Requirements

### Requirement: Newest-N conversation window

`get_conversation(session_id, conversation_id, user_identifier, limit)` MUST return the newest
`limit` messages of the conversation, ordered oldest first by `timestamp`, then `id`. Without a limit
the default window (1000) applies the same way.

#### Scenario: Window over a long conversation

- GIVEN a conversation with messages m0..m4 appended in order
- WHEN `get_conversation(limit = 2)` is called
- THEN it returns `[m3, m4]` in that order

#### Scenario: Recent context uses the newest messages

- GIVEN a conversation with messages m0..m4
- WHEN `get_context(query, session_id, max_messages = 2)` is built
- THEN its "Recent Conversation" block lists m3 then m4

### Requirement: Append index

Every stored `Message` node MUST carry `index`: its append position in the conversation, from 0,
independent of timestamps.

- For a conversation whose tail has no `index` (written before this change), the next index MUST be
  the count of the conversation's messages.
- A batch MUST assign consecutive indexes in input order.
- The `Message` model and the wire format do not expose `index`, as upstream does not.

#### Scenario: Index in append order

- GIVEN an empty conversation
- WHEN three messages are added one by one, then a batch of two
- THEN their stored indexes are 0, 1, 2, 3, 4

#### Scenario: Index after a historical timestamp

- GIVEN a conversation with two messages
- WHEN a message is added with a timestamp earlier than both
- THEN its index is 2

#### Scenario: Index continues a pre-change conversation

- GIVEN a conversation whose two messages have no `index` property
- WHEN a message is added
- THEN its index is 2

### Requirement: Caller timestamp

`AddMessageOptions.timestamp` MUST, when set, be stored as the message timestamp. When unset, the
existing rule applies: the current time, or one microsecond after the tail if the tail is not earlier.

#### Scenario: Historical timestamp is preserved

- GIVEN a timestamp of 2020-01-01T00:00:00Z
- WHEN `add_message` is called with it
- THEN the returned and stored message has that timestamp

### Requirement: Non-fatal message embedding

When the embedder fails while embedding message content, `add_message`, `add_messages_batch` and
`bulk_add_messages` MUST:

- store the affected messages without a vector or embedding identity;
- continue with extraction;
- emit a warning that carries neither message content nor provider error text.

An embedding identity failure, a configuration error, remains fatal. Entity-name embedding during
extraction MAY still fail after the message is stored.

#### Scenario: Single message survives an embedder outage

- GIVEN an embedder whose `embed` fails
- WHEN `add_message` is called
- THEN it returns the message with `embedding = None` and the store holds it

#### Scenario: Batch survives an embedder outage

- GIVEN an embedder whose `embed_batch` fails
- WHEN `add_messages_batch` stores two messages
- THEN both are stored without vectors and returned in input order

### Requirement: Batch extraction with bounded concurrency

`add_messages_batch` MUST accept `AddMessagesBatchOptions`, with these fields and defaults:

- `batch_size` = 100;
- `generate_embeddings` = true;
- `extract_entities` = false;
- `extract_relations` = true;
- `on_progress`, called after each stored batch with `(completed, total)`;
- `user_identifier`;
- `max_concurrency` = 1.

When `extract_entities` is true and ingestion extraction is configured, it MUST extract after storing
all messages:

- extraction runs on up to `max(1, max_concurrency)` messages at once;
- each message's extraction results are written sequentially in input order.

#### Scenario: Concurrent extraction keeps write order

- GIVEN an extractor whose latency decreases with message position
- WHEN four messages are batch-added with `extract_entities = true, max_concurrency = 4`
- THEN extraction calls overlap and the entity writes happen in message order 0, 1, 2, 3

#### Scenario: Extraction is off by default

- GIVEN a configured extractor
- WHEN `add_messages_batch` is called with default options
- THEN the extractor is not called

### Requirement: Session extraction

`extract_entities_from_session(session_id, ExtractSessionOptions)` MUST extract entities from the
session's messages in the caller's owner namespace, in `index` then `timestamp` order.

- Options and defaults: `batch_size` = 50, `skip_existing` = true (skip messages that already mention
  an entity), `extract_relations` = true, `on_progress`, `user_identifier`, `max_concurrency` = 1.
- It MUST return `SessionExtractionStats`: `messages_processed`, `entities_extracted`,
  `entities_created`, `entities_merged` and `relations_extracted`.
- Without a configured extractor it MUST return zero stats.

#### Scenario: Extract a session loaded without extraction

- GIVEN two messages added with extraction skipped, one naming an entity
- WHEN `extract_entities_from_session` runs
- THEN `messages_processed = 2`, the entity is linked to its message and a second run with
  `skip_existing` processes only the message with no mention

#### Scenario: Another owner's session is invisible

- GIVEN owner A's session `s` with messages
- WHEN owner B calls `extract_entities_from_session("s")`
- THEN `messages_processed = 0` and A's messages are untouched

### Requirement: Message embedding backfill

`generate_embeddings_batch(session_id, batch_size, on_progress, user_identifier)` MUST embed the
session's messages without a vector in the caller's owner namespace. It writes each vector with its
embedding identity, and returns how many messages it embedded. Without an embedder it MUST return 0.

#### Scenario: Backfill after a deferred load

- GIVEN two messages stored with `generate_embeddings = false`
- WHEN `generate_embeddings_batch` runs
- THEN it returns 2 and both messages become searchable by `search_messages`

#### Scenario: Backfill does not cross owners

- GIVEN owner A's unembedded messages in session `s`
- WHEN owner B runs `generate_embeddings_batch("s")`
- THEN it returns 0 and A's messages stay unembedded

### Requirement: User memory

`UserMemory` MUST provide:

- `upsert_user(identifier, attributes)`: idempotent; it creates the user, or replaces its attributes
  when they are non-empty (as upstream, `None` or an empty map keeps the stored attributes);
- `get_user(identifier)`;
- `list_users(limit, user_identifier)`: newest first.

`User` has `id`, `identifier` and `attributes`.

- In single-tenant mode, `list_users` lists every user. A `user_identifier` argument is ignored for
  listing, and allowed but not required for get and upsert.
- In multi-tenant mode, every call MUST receive a `user_identifier`, and MUST be rejected with a
  validation error when it is missing or names a different identifier than the target. `list_users`
  returns at most the caller's own user.
- Identifiers MUST be non-blank.

#### Scenario: Upsert is idempotent

- WHEN `upsert_user("alice", {"plan": "pro"})` runs twice
- THEN one `User` exists with that identifier, the same `id` and the attributes

#### Scenario: Multi-tenant enumeration is refused

- GIVEN multi-tenant mode with users alice and bob
- WHEN `list_users(user_identifier = "alice")` is called
- THEN only alice is returned
- AND `get_user("bob", user_identifier = "alice")` fails with a validation error
- AND `list_users` without `user_identifier` fails with a validation error

### Requirement: Thin short-term surface

- `add(content, AddOptions)` MUST delegate to `add_message` with session `"default"` and role `user`
  unless given.
- `search(query, options)` MUST delegate to `search_messages`.
- `get_reflections(session_id)` MUST fail with `NotSupported`, naming the operation.

#### Scenario: Reflections are not supported on Bolt

- WHEN `get_reflections("s")` is called
- THEN it fails with `MemoryError::NotSupported`
