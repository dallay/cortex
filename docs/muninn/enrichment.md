# Opt-in enrichment and geocoding

Muninn can enrich an entity from Wikimedia or Diffbot and geocode a `LOCATION`.
Both features are **disabled by default**, like the pinned reference: without
explicit configuration no provider is reachable and every existing call,
payload, stored property, counter and vector is unchanged. Nothing here runs
automatically unless an embedder attaches a running background service: see
[Background enrichment](#background-enrichment). The SDK does when
`enrichment` settings enable it; the `muninn` binary does not.

```text
POST /enrich_entity  {"entity_id": "..."}
POST /geocode_entity {"entity_id": "..."}
```

Both controls require a `MemoryClient` built with `with_enrichment(...)` or
`with_geocoding(...)` **and** a property writer. Without the service the bridge
answers `501` with `not supported: enrichment is not configured` (or
`geocoding is not configured`); with a service but no writer it answers `501`
with the port's `not supported:` message. Both mutate nothing.

`Neo4jLongTermStore` implements the writer: successful enrichment stores the
documented properties on the entity node and successful geocoding stores
`(:Entity).location` as a point. Coordinate writes additionally require the
`entity_location_idx` point index and fail closed when it is absent. See
[Properties that may be written](#properties-that-may-be-written) and
[Persistence](#persistence-and-the-point-index-prerequisite).

## Configuration

Authority: agent-memory `9d45af5529ecb5f2fe352013468a11087f3163d4`,
`config/settings.py:613–726`, `enrichment/*.py`, `services/geocoder.py`. The
E3 parity work follows agent-memory 0.9.0 `enrichment/{background,factory,wikimedia,diffbot}.py`
and `memory/long_term.py::_enrichment_metadata`.

| Setting                           | Default                                 | Note                                              |
|-----------------------------------|-----------------------------------------|---------------------------------------------------|
| `enabled`                         | `false`                                 | Nothing is called while false                     |
| `providers`                       | `["wikimedia"]`                         | Priority order; `"none"` selects nothing          |
| `diffbot_api_key`                 | absent                                  | Required only when Diffbot is selected            |
| `wikimedia_rate_limit`            | `0.5`                                   | **Seconds between requests**, not requests/second |
| `diffbot_rate_limit`              | `0.2`                                   | Same unit quirk as above                          |
| `cache_results`                   | `true`                                  | Successful and absent answers only                |
| `cache_ttl_hours`                 | `168`                                   | Minimum `1`                                       |
| `background_enabled`              | `true`                                  | SDK starts the background worker; binary ignores  |
| `queue_max_size`                  | `1000`                                  | Minimum `1`; background queue bound               |
| `max_retries`                     | `3`                                     | Non-negative; background retries                  |
| `retry_delay_seconds`             | `60.0`                                  | Minimum `1`; background retry delay               |
| `entity_types`                    | `PERSON, ORGANIZATION, LOCATION, EVENT` | Empty means every type                            |
| `min_confidence`                  | `0.7`                                   | Within `[0,1]`                                    |
| `language`                        | `en`                                    | Also picks the Wikipedia subdomain                |
| `user_agent`                      | `neo4j-agent-memory/1.0`                | Required by the providers' terms                  |
| `geocoding.enabled`               | `false`                                 | `LOCATION` entities only                          |
| `geocoding.provider`              | `nominatim`                             | `google` requires `api_key`                       |
| `geocoding.cache_results`         | `true`                                  | Caches found answers only                         |
| `geocoding.rate_limit_per_second` | `1.0`                                   | Applied as seconds between requests               |
| `geocoding.user_agent`            | `neo4j-agent-memory`                    | Required by the Nominatim ToS                     |

Unknown fields and unknown provider names are rejected, never ignored.
`validate()` runs before any provider call, cache insert or property write:

```text
invalid input: enrichment.wikimedia_rate_limit must be greater than 0
invalid input: enrichment.diffbot_rate_limit must be greater than 0
invalid input: enrichment.cache_ttl_hours must be at least 1
invalid input: enrichment.queue_max_size must be at least 1
invalid input: enrichment.max_retries must not be negative
invalid input: enrichment.retry_delay_seconds must be at least 1
invalid input: enrichment.min_confidence must be between 0 and 1
invalid input: enrichment.user_agent must not be blank
invalid input: enrichment.diffbot_api_key is required when the diffbot provider is selected
invalid input: enrichment.providers must not be empty when enrichment is enabled
invalid input: enrichment requires at least one configured provider adapter
invalid input: geocoding.rate_limit_per_second must be greater than 0
invalid input: geocoding.user_agent must not be blank
invalid input: geocoding.api_key is required when the google provider is selected
```

A rejected configuration leaves no entity, property, cache entry or counter
change. `BackgroundEnrichmentConfig::from_enrichment` maps `queue_max_size`,
`max_retries`, `retry_delay_seconds`, `min_confidence` and `entity_types` (an
empty list means every type) onto the background service. `ApiKey`'s `Debug` renders `Some(<redacted>)`, so a configuration dump
never prints a credential.

## Adapters and failure handling

| Adapter               | Endpoint                                                                         | Answer                                                                                                          |
|-----------------------|----------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------|
| `WikimediaEnrichment` | `GET /page/summary/{title}`; on `404`, `GET /w/api.php?action=query&list=search` | description, summary (the `extract`), `wikipedia_url` (also `source_url`), `wikidata_id`, `image_url`, metadata |
| `DiffbotEnrichment`   | `GET /dql?type=query&token=…&query=…&size=1`                                     | description (or summary), summary, `diffbot_uri`, `images`, `related_entities`, `source_url`, metadata          |
| `NominatimGeocoder`   | `GET /search?q=…&format=json&limit=1&addressdetails=1`                           | coordinates, display name, place type, importance                                                               |

Wikimedia metadata is the page's `title`, `pageid`, `lang`, `type`,
`coordinates` and `originalimage`, kept as `null` when the page omits them. A
`404` summary falls back to the search API with the name (plus `context` when
given) and returns the summary of the top hit; no hit is `not_found`. The base
URL is a template, by default `https://{lang}.wikipedia.org/api/rest_v1`: a
per-call language selects the wiki, an empty one selects the configured
default, and an invalid code is answered with `failure: response` before any
request. A base without `{lang}` always serves its configured language.

Diffbot fills `images` from `image` and `images` (the first becomes
`image_url`), collects `related_entities` (`name`, `relation`, `diffbot_uri`)
from eight relation fields, takes `source_url` from `origin` or `homepageUri`,
and derives confidence from `importance`, where a missing, null or zero value
counts as `0`. Its metadata holds `types`, `importance`, `nbIncomingEdges` and
the `PERSON`, `ORGANIZATION` or `LOCATION` fields of the entity type. Diffbot
without an API key still fails closed: `validate()`, `DiffbotEnrichment::new`
and `enrichment_adapters` refuse it, where upstream warns and skips the
provider. A configuration that cannot do what it says is rejected.

Every adapter enforces the configured spacing between requests (concurrent
callers are serialized), sends its declared `User-Agent`, follows at most three
redirects, and caps the response body at 1 MiB. Names are percent-encoded into a
single path segment. Requests never go to a non-http(s) endpoint carrying
credentials, and no test performs a live Wikipedia, Diffbot or Nominatim call:
wiremock replays recorded payloads.

Failures are in-band and non-fatal, with a closed vocabulary rather than raw
error text, so a message can never carry a URL, key or payload:

| `failure`          | `status`       | Meaning                                           |
|--------------------|----------------|---------------------------------------------------|
| `timeout`          | `error`        | The request exceeded the configured timeout       |
| `transport`        | `error`        | No response (connection, TLS, redirect cap)       |
| `service`          | `error`        | Non-success status other than 401/403/429         |
| `credential`       | `error`        | `401`/`403`: the provider rejected the credential |
| `response`         | `error`        | Malformed, oversized or out-of-range payload      |
| `rate_limited`     | `rate_limited` | `429`; the provider stops the chain               |
| `unsupported_type` | `skipped`      | No configured provider serves this entity type    |

Absence is not a failure: a disambiguation page, a Wikimedia search without
hits and an empty Diffbot result set produce `status: "not_found"` with
`failure: null`. A `skipped` status with a
null failure means the caller's own filters (disabled, `min_confidence`,
`entity_types`) excluded the entity. A failing provider falls through to the
next configured one; `rate_limited` stops the chain, as upstream's composite
provider does. `failure` replaces upstream's free-text `error_message`
deliberately.

## Cache and idempotency

Each provider owns its cache: with `cache_results` on, every selected adapter
is wrapped in its own `CachedEnrichmentProvider`, so one provider's
`not_found` can never answer for another provider in the chain (the former
shared `EnrichmentCache` allowed exactly that and is removed).

- Key: `TYPE:name`, upper-cased type and trimmed lower-cased name.
- Stored: `success` and `not_found` answers only, as the whole result.
- TTL: `cache_ttl_hours`; an expired entry is removed when read.
- Capacity: 10 000 entries. When full, the oldest tenth by insertion is
  evicted, and always at least one entry, so a capacity below ten keeps its
  bound (upstream evicts `size // 10`, which is zero there).

The fallback policy lives in one function shared by
`CompositeEnrichmentProvider` and `EnrichmentService`: providers are tried in
configuration order, those that do not support the type are skipped, the first
answer with data wins, a rate limit stops the chain, and otherwise the last
answer is returned. `create_enrichment_provider(config, adapters)` builds the
same chain for callers that need a plain `EnrichmentProvider`, such as the
background service: `None` when disabled, when `none` is selected or when no
selected adapter is supplied, one cached adapter alone, or a composite of
several. `muninn_providers::enrichment::enrichment_adapters` builds the
adapters in configuration order.

A warm hit performs **no** provider call and returns the original result,
including its `retrieved_at`, so repeating an enrichment writes the same
property values and the same `enriched_at`, and never adds an edge. Provider
failures are not cached, so a transient timeout is retried on the next call.

## Properties that may be written

Only the upstream `to_entity_attributes` surface plus the `enrichment_data`
blob, persisted on the `(:Entity)` node by `Neo4jLongTermStore`'s
`EntityEnrichmentStore` implementation. An answer is written only when it has
data: `has_data` is a success with a description, a summary or non-empty
metadata.

| Attribute              | Node property          | Write rule                                                                                                               |
|------------------------|------------------------|--------------------------------------------------------------------------------------------------------------------------|
| `enriched_description` | `enriched_description` | Replaced on every success                                                                                                |
| `enriched_summary`     | `enriched_summary`     | Replaced on every success                                                                                                |
| `enrichment_provider`  | `enrichment_provider`  | Replaced on every success                                                                                                |
| `enrichment_timestamp` | `enriched_at`          | Replaced; the result's `retrieved_at`, written with `datetime($enriched_at)`, so a cached replay stores the same instant |
| `enrichment_data`      | `enrichment_data`      | Replaced; JSON of the answer's data fields (see below)                                                                   |
| `wikipedia_url`        | `wikipedia_url`        | `coalesce`, keeps a stored value when the new answer has none                                                            |
| `wikidata_id`          | `wikidata_id`          | `coalesce`                                                                                                               |
| `diffbot_uri`          | `diffbot_uri`          | `coalesce`                                                                                                               |
| `image_url`            | `image_url`            | `coalesce`                                                                                                               |

`diffbot_uri` and `image_url` appear only when a provider returned them.
`enriched_summary` and `diffbot_uri` are kept as node properties deliberately,
although upstream's 0.9.0 write does not set them. The attribute view also
carries `enrichment_metadata` (the provider metadata, when non-empty); it is
not a node property and is persisted only inside `enrichment_data`.

`enrichment_data` holds `description`, `summary`, `wikipedia_url`,
`wikidata_id`, `diffbot_uri`, `image_url` and `source_url` when present, plus
`confidence`, `retrieved_at` (ISO 8601) and `metadata`. `images` and
`related_entities` stay on the in-memory result and are not persisted.

The write is one `MATCH … SET … RETURN` statement on entity identity, using the
existing `id` parameter and `point({latitude, longitude})` conventions. No
ontology label, relationship, embedding, alias, counter, credential or raw
payload is written, and provider-private reasoning is never captured.

Entity reads fold enrichment back into `Entity.metadata`, as upstream's
`_enrichment_metadata`: first the `enrichment_data` keys (renamed
`description`→`enriched_description`, `summary`→`enriched_summary`,
`metadata`→`enrichment_metadata`, `confidence`→`enrichment_confidence`,
`retrieved_at`→`enriched_at`; null values and corrupt JSON ignored), then the
node properties `enriched_description`, `enriched_summary`, `wikipedia_url`,
`wikidata_id`, `image_url` and `enrichment_provider`, which win, and
`enriched_at` as ISO 8601. An entity that was never enriched gains nothing.

Coordinates are written to `(:Entity).location` with
`point({latitude: $latitude, longitude: $longitude})`, the same expression the
entity upsert already uses for `LOCATION`. A later `add_entity` upsert keeps a
stored point: the existing `ON MATCH` clause only replaces `location` when a new
coordinate is supplied.

## Background enrichment

`muninn_application::background::BackgroundEnrichmentService` reproduces
upstream's asynchronous queue over an `EntityEnrichmentStore` and one
`EnrichmentProvider` (typically from `create_enrichment_provider`), with
`BackgroundEnrichmentConfig` defaults equal to upstream's (queue 1000, 3
retries, 60 s delay, `min_confidence` 0.7, every type).

- **One worker, priority queue.** `start` spawns a single worker; calling it
  again while running does nothing. Higher `priority` runs first; equal
  priorities run in insertion order (upstream compares the tasks on a tie).
- **Non-blocking enqueue.** `enqueue` returns `false` without waiting when the
  confidence is below `min_confidence`, the type is filtered out or unsupported
  by the provider, the entity is already pending, or the queue is full.
- **Outcome handling.** An answer with data is written through the store. A
  rate limit, a failed write or a panicking provider is retried; a retry is a
  delayed re-insert scheduled outside the worker, so it never blocks other
  tasks, and the entity stays pending until its final outcome (upstream
  sleeps inside the worker and drops the pending id). After `max_retries` the
  last result is final. The optional `on_enriched` callback receives every
  final outcome, including `not_found` and exhausted retries; a panicking
  callback is caught and logged.
- **Stop without draining.** `stop(timeout)` lets the current task finish
  within the timeout, then aborts the worker and any in-flight provider call,
  and returns the number of entities left pending.
- **Language.** The worker passes an empty language, which selects the
  provider's configured default (upstream `language=None`).

`LongTermMemory::with_background_enrichment(service)` attaches a service.
`AddEntityOptions.enrich` defaults to `true`, as upstream's `enrich=True`, but
`add_entity` enqueues only when a service is attached **and** running, after
the entity write and any `SAME_AS` link, carrying the entity's confidence and
its description as context. The auto-merge path, which returns an existing
entity, never enqueues.

The SDK's `MemoryClient::connect` builds, attaches and starts the service when
`enrichment.enabled` and `background_enabled` are on, and `close` stops it (see
[SDK settings](sdk.md#enrichment-and-geocoding)). The `muninn` binary still
never starts one.

## Persistence and the point-index prerequisite

- **Enrichment properties need no extra schema.** The writer only sets node
  properties that already exist on the reference's entity shape.
- **Coordinates need `entity_location_idx`.** Before writing, the adapter reads
  the live catalog (`SHOW INDEXES … WHERE name = 'entity_location_idx'`) and
  requires `POINT` on `(:Entity {location})` in state `ONLINE`. It never
  creates, repairs or drops schema. When the index is absent or unusable the
  write fails closed with:

  ```text
  storage error: entity location coordinates require the entity_location_idx point index
  on (:Entity {location}); run schema setup; no schema was changed
  ```

  `SchemaManager::setup_all` is the product schema path that creates the index (for example `just`-style setup or the app's schema step); the enrichment and
  geocoding services never do. The bridge maps this to HTTP `500`, while a
  missing **writer** configuration stays HTTP `501`.
- **Rejections change nothing.** A refused write leaves every property, the node
  count and the index inventory untouched.

## Explicit limitations

The `EntityEnrichmentStore` port keeps default implementations that return
`not supported: entity enrichment properties` and
`not supported: entity location coordinates`, so a client configured without a
writer still refuses loudly (`501`) instead of silently discarding data.

- **Background service only in the SDK.** `MemoryClient::connect` in the SDK
  starts the worker when enrichment and `background_enabled` are on, and
  `close` stops it. The `muninn` binary (bridge and MCP) reads no
  `background_enabled` and starts no worker.
- **`images` and `related_entities` are not persisted.** Diffbot reports them
  on the result, but `enrichment_data` and the node properties omit them.
- **Deliberate deviations from upstream.** The closed `EnrichmentFailure`
  vocabulary instead of free-text `error_message`; `enriched_at` is the
  result's `retrieved_at`, not the write time; the extra `enriched_summary` and
  `diffbot_uri` node properties; the worker's empty language meaning the
  provider default; Diffbot without a key fails closed instead of being
  skipped; non-blocking retries and FIFO ties in the background queue.
- **No Google geocoder adapter.** Its configuration is validated (an API key is
  required), but only Nominatim is implemented.
- **GM-11 schema work is not absorbed here.** No migration, index or Cypher
  change belongs to this unit.

## Shipped-binary registration (U6a)

The `muninn` binary builds both stages from the same conventions as the other
providers. Disabled by default: with no flag the binary behaves exactly as
before and contacts nothing.

| Flag                                | Environment                            | Default              | Meaning                                   |
|-------------------------------------|----------------------------------------|----------------------|-------------------------------------------|
| `--enrichment-enabled`              | `NAM_ENRICHMENT__ENABLED`              | `false`              | Opt in to enrichment                      |
| `--enrichment-providers`            | `NAM_ENRICHMENT__PROVIDERS`            | `wikimedia`          | Comma-separated priority order            |
| `--enrichment-wikimedia-base-url`   | `NAM_ENRICHMENT__WIKIMEDIA_BASE_URL`   | pinned upstream root | REST root override                        |
| `--enrichment-diffbot-base-url`     | `NAM_ENRICHMENT__DIFFBOT_BASE_URL`     | pinned upstream root | REST root override                        |
| `--enrichment-diffbot-api-key`      | `NAM_ENRICHMENT__DIFFBOT_API_KEY`      | none                 | Required only for `diffbot`; never logged |
| `--enrichment-timeout-secs`         | `NAM_ENRICHMENT__TIMEOUT_SECS`         | `10`                 | Per-request deadline; zero rejected       |
| `--geocoding-enabled`               | `NAM_GEOCODING__ENABLED`               | `false`              | Opt in to geocoding                       |
| `--geocoding-provider`              | `NAM_GEOCODING__PROVIDER`              | `nominatim`          | `google` validates but is not implemented |
| `--geocoding-base-url`              | `NAM_GEOCODING__BASE_URL`              | pinned upstream root | Search root override                      |
| `--geocoding-api-key`               | `NAM_GEOCODING__API_KEY`               | none                 | Never logged                              |
| `--geocoding-rate-limit-per-second` | `NAM_GEOCODING__RATE_LIMIT_PER_SECOND` | upstream default     | Config value is authoritative             |
| `--geocoding-timeout-secs`          | `NAM_GEOCODING__TIMEOUT_SECS`          | `10`                 | Per-request deadline; zero rejected       |

An invalid or credential-bearing endpoint fails fast at startup with a redacted
message (exit 1) before Neo4j is contacted. An unreachable endpoint surfaces at
request time as an explicit provider error, never as a silent empty enrichment.
The persistence writer is the Neo4j store itself, so enriched properties and the
location point land on the entity node as documented above. `get_context` is
documented separately in `context.md`.

## Boundaries and evidence

Enrichment adds no field to any existing response: `add_entity` keeps its exact
payload and, without an attached running background service, does not call a
provider even when enrichment is configured. Entity reads expose enrichment
only through the folded `Entity.metadata` keys above.
Entity resolution, `owner_scope` isolation and every other memory tier are
unchanged.

Regression tests: `crates/muninn/core/src/enrichment.rs`,
`crates/muninn/providers/src/enrichment.rs` (wiremock, recorded payloads),
`crates/muninn/providers/tests/enrichment_fidelity.rs` (Wikimedia search
fallback, metadata and per-call language; Diffbot images, relations, source
and type metadata; adapter factory),
`crates/muninn/application/src/enrichment.rs`,
`crates/muninn/application/tests/enrichment_cache.rs` (per-provider cache,
eviction bound, composite policy, `create_enrichment_provider`),
`crates/muninn/application/tests/background_enrichment.rs` (queue order,
filters, retries, panics, stop),
the `add_entity_queues_background_enrichment_only_when_asked_and_running` unit
test in `crates/muninn/application/src/long_term.rs`,
`crates/muninn/bridge/tests/enrichment.rs`,
`crates/muninn/neo4j/tests/enrichment_fold.rs` (read fold, no database) and the
query-shape tests in `crates/muninn/neo4j/src/queries/long_term.rs`.

`crates/muninn/neo4j/tests/enrichment_round_trip.rs` is a live round trip:
`add_entity(enrich = true)` queues the entity, the worker writes
`enrichment_data`, and the read folds it back. It uses
`MUNINN_ENRICHMENT_0_9_URI` (or `MUNINN_FIXTURE_URI` with
`MUNINN_FIXTURE_DISPOSABLE=1`) or starts a container;
`MUNINN_REQUIRE_NEO4J=1` turns a missing fixture into a failure.

The live graph target is `crates/muninn/neo4j/tests/entity_enrichment.rs`. It is **ignored** unless a caller provides a NEW authenticated empty synthetic
database and sets `MUNINN_ENRICHMENT_FRESH_SYNTHETIC=1`,
`MUNINN_FIXTURE_URI` and `MUNINN_FIXTURE_PASSWORD`; the caller owns teardown. It
asserts the persisted documented properties, the `location` point, warm-cache
idempotency, that a failed provider writes nothing, the pre-schema fail-closed
error, and that no write adds or removes an index.

That target was executed once against a disposable fixture: the locally
validated `neo4j:5.26-community@sha256:414adfe41c6f…` image, a fresh container
with `tmpfs` storage, a runtime-generated throwaway credential and no reuse —
the lifecycle documented in `dev/muninn/README.md`. Result: `1 passed`. The
container and the temporary credential were removed afterwards. A single
observed run is not milestone acceptance and is not a substitute for the
parent's fixture plan.

Raw commands, streams, exits and hashes belong under
`.agents/rpi/plan/tasks/muninn-h4-extraction-connected-memory/evidence/u4b-enrichment-writer/`
(the earlier port-only state is retained under `.../u4-enrichment/`).

NOT_RUN and not claimed in this worktree: live provider calls, the live Neo4j
target (ignored until a fixture is provided), Silver/Gold/GM acceptance, and
milestone acceptance.
