# Muninn Enrichment Specification (0.9.0)

## Purpose

Bring Muninn to the agent-memory 0.9.0 behavior for this domain. Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/enrichment/` and the enrichment
paths of `memory/long_term.py`.

## Requirements

### Requirement: Enrichment result shape

`EnrichmentResult` MUST carry `metadata`, `images`, `related_entities` and `retrieved_at`, in addition to
its current fields.

`has_data` MUST be true when the status is `success` and at least one of `description`, `summary` or a
non-empty `metadata` is present.

The entity attributes MUST include `enrichment_metadata` when metadata is present. Their
`enrichment_timestamp` MUST be the result's `retrieved_at`.

Providers MUST expose `supported_entity_types`.

#### Scenario: Metadata alone counts as data

- GIVEN a successful result with only `metadata = {"pageid": 1}`
- WHEN `has_data` is evaluated
- THEN it returns true

### Requirement: Per-provider cache and composite fallback

Each provider MUST be cached separately:

- the key is `TYPE:name`, with the type uppercased and the name lowercased and trimmed;
- default capacity is 10000 and TTL is 168 hours;
- only `success` and `not_found` results are cached;
- an expired entry is removed when read.

When the cache is full, the oldest tenth MUST be evicted.

The composite provider MUST:

- try providers in order, skipping those that do not support the type;
- return the first result with data;
- stop on `rate_limited`;
- otherwise return the last result;
- return `not_found` when no provider supports the type.

#### Scenario: One provider's not_found does not hide another provider

- GIVEN provider A returns `not_found` for `"Ada"` and provider B has data for it
- WHEN `"Ada"` is enriched twice
- THEN both calls return B's data, and A's cached `not_found` never prevents B from being asked

### Requirement: Background enrichment

`BackgroundEnrichmentService` MUST hold a bounded priority queue (default 1000) served by one worker,
with higher priority first and FIFO order among equal priorities.

`enqueue` MUST return false, in this order, when:

1. the confidence is below `min_confidence` (default 0.7);
2. the type is outside a configured filter (case-insensitive);
3. the provider does not support the type;
4. the entity is already pending;
5. the queue is full.

Otherwise it MUST return true.

The worker MUST:

- enrich each task;
- retry `rate_limited` results and errors up to `max_retries` (default 3), after `retry_delay`, without
  blocking other tasks, keeping the entity pending meanwhile;
- write results that have data;
- call `on_enriched` for every final outcome;
- isolate provider and callback failures.

`stop` MUST end the worker within its timeout without draining the queue. It MUST report the abandoned
count.

The service MUST expose `queue_size`, `pending_count`, `is_running` and `is_pending`.

#### Scenario: Full queue rejects without blocking

- GIVEN a queue of size 1 that already holds one task
- WHEN another entity is enqueued
- THEN `enqueue` returns false immediately

#### Scenario: Rate limit retries without blocking the queue

- GIVEN a provider that returns `rate_limited` once for entity A, then data
- WHEN A and then B are enqueued
- THEN B is enriched while A waits for its retry, A stays pending until its retry completes, and both
  end up enriched

### Requirement: Auto-enqueue and the enrichment_data round trip

`add_entity(enrich = true)` MUST enqueue the entity, with its description as context and its confidence,
when a running background service exists. It MUST NOT enqueue on the auto-merge path.

A write MUST:

- set `enriched_description`, `enriched_at`, `enrichment_provider` and `enrichment_data`;
- coalesce `wikipedia_url`, `wikidata_id` and `image_url`;
- store in `enrichment_data` the JSON of the result's data fields, without null values.

A read MUST fold `enrichment_data` into the entity metadata under its upstream names: `description` →
`enriched_description`, `summary` → `enriched_summary`, `metadata` → `enrichment_metadata`,
`confidence` → `enrichment_confidence`, `retrieved_at` → `enriched_at`. Node properties MUST win over the
folded values, and corrupt JSON MUST be ignored.

#### Scenario: Enriched entity reads back its data

- GIVEN an entity enriched with summary `"Mathematician"` and metadata `{"lang": "en"}`
- WHEN the entity is read
- THEN its metadata contains `enriched_summary = "Mathematician"` and
  `enrichment_metadata = {"lang": "en"}`

### Requirement: Provider fidelity

Wikimedia MUST:

- fall back to a search on 404 and return the summary of the top hit, or `not_found`;
- set `summary` to the page extract;
- return the page metadata (title, pageid, lang, type, coordinates, original image);
- honor a per-call language.

Diffbot MUST:

- return images, related entities (`name`, `relation`, `diffbot_uri`), `source_url` and the
  type-specific metadata fields;
- accept a null `importance`.

A factory MUST build providers from `EnrichmentConfig`, wrapping each in the cache when caching is
enabled.

#### Scenario: Wikimedia search fallback

- GIVEN the summary endpoint returns 404 for `"Ada L"` and the search returns `"Ada Lovelace"`
- WHEN `"Ada L"` is enriched
- THEN the result is `success` with the Ada Lovelace summary and confidence 0.7
