# Entity resolution

Muninn resolves entity names in two places:

- **On message ingest**, the ontology resolver (`OntologyResolver`) resolves
  the mentions extracted from each message against the graph. It ports
  agent-memory 0.9.0 `resolution/ontology.py`. It is on by default.
- **In `add_entity`**, two independent steps can run. With a resolver attached,
  `resolve` stores the resolver's canonical name and confidence. A per-call
  deduplication policy decides whether the new name merges into an existing
  entity, is flagged for review, or stays distinct. The second step is the
  opt-in S5 policy described under "Single-entity deduplication".

Code: `crates/muninn/application/src/ontology_resolver.rs` (normalization,
scoring, bands and clustering), `crates/muninn/neo4j/src/resolution.rs`
(graph blocking), and `crates/muninn/application/src/extraction.rs` (ingest
writes). Unit tests are in `crates/muninn/application/tests/ontology_resolver.rs`.
The live graph scenarios run in order inside
`crates/muninn/neo4j/tests/resolution_graph.rs::resolution_on_the_graph`.

## Turning resolution on and off

`ResolutionConfig::default()` uses strategy `composite` with
`resolve_on_ingest = true`, as upstream does. The `muninn` binary
(`apps/muninn/src/main.rs`, `ResolutionArgs`) exposes two switches:

- `--resolution-strategy` / `NAM_RESOLUTION__STRATEGY`: `composite`
  (default, the ontology resolver) or `none`. With `none`, no resolver is
  built at all. `exact`, `fuzzy` and `semantic` are refused at startup, as in
  the SDK, because only the ontology resolver is wired
  (`single_resolver_strategies_are_rejected_not_run_as_composite`).
- `--resolution-resolve-on-ingest` / `NAM_RESOLUTION__RESOLVE_ON_INGEST`
  (default `true`). With `false`, ingest stops resolving, but `add_entity`
  keeps its resolver.

Without resolution, every surface form gets its own node, which was the 0.8.0
behavior. The binary builds its resolver with the POLE+O ontology, like the
SDK and upstream's client, so the alias gazetteer and per-type thresholds apply.
An embedder, when configured, is shared with the resolver.

The frozen 0.8.0 evidence launchers pin `NAM_RESOLUTION__STRATEGY=none`, so
their captures stay reproducible: `dev/muninn/product_chain_fixture.py`,
`dev/muninn/bronze_container.py`, `dev/muninn/gm08_peer.py` and
`dev/muninn/gm01_runner.py`.

## The ontology resolver

There are five stages: normalize, block, score, band and cluster. Blocking goes
through the `ResolutionCandidates` port, so no Cypher reaches the application
layer.

**Normalize.** `normalize_name` applies NFC and case-folding, and removes
punctuation. It then strips leading determiners, plus titles and generational
suffixes for people or legal suffixes for organizations. The result keeps
tokens, head and tail tokens, initials, an acronym flag and the name's
entropy. Case-folding uses lowercasing plus a table of full folds, which
approximates Python `str.casefold`.

**Block.** Every bucket is restricted to one type and skips entities merged
away (`merged_into`):

- **exact**: one query per type per episode over the normalized and raw
  surface keys, and over the alias-gazetteer keys when an ontology declares
  aliases. The limit is `candidate_limit` × mentions, capped at 200.
- **prefix**: the head or tail token matches the start or end of the stored
  `name_key`. The adapter fetches up to 61 rows, and a bucket larger than 60
  is discarded.
- **vector**: the entity vector index, when the mention has an embedding and
  `use_embedding_blocking` is on.

The prefix and vector buckets are queried only when the exact bucket gave no
score of 1.0.

**Score.** Deterministic rules come first: an exact normalized match or a
declared alias scores 1.0, and an organization acronym 0.97. Otherwise the
score is a blend of fuzzy (0.45), embedding (0.40) and context (0.15)
similarity, renormalized over the parts that are available. A whole-token
prefix match replaces the blend with 0.92 when corroborated, or 0.88 bare,
which lands in the review band. Low-entropy names are penalized.

**Band.** With the default thresholds:

- `merged` at a score of 0.90 or more (`auto_merge_threshold`);
- `review` from 0.85 (`review_threshold`) up to the merge line;
- `created` below 0.85.

An ontology can override both thresholds per type.

**Cluster (pass 2).** `resolve_episode` resolves one message's mentions
together. Mentions that matched nothing stored are clustered among
themselves. The mention seen first becomes the anchor, so "Acme" and
"Acme Corp" in a new message produce one node and not two.

`resolve_one`, `resolve` (in memory when given existing names, otherwise
against the graph) and `find_matches` complete the upstream surface.

## Owner and user scope

`:Entity` nodes are global. Blocking keeps the caller's owner namespace through
the mention path
`(:Conversation {owner_scope})-[:HAS_MESSAGE]->(:Message)-[:MENTIONS]->(:Entity)`,
the same edge the upstream `_FOR_USER` queries follow:

- An owned namespace sees only entities its own conversations mention. With
  `scope = "user"`, it also needs the caller's `user_identifier`.
- The unowned namespace with no user sees every entity that no other owner
  has mentioned, including entities written directly through `add_entity`.

Under the default `scope = "global"`, the resolver clears the user, but the
owner namespace still applies. Another owner's entity is never a candidate.
The vector index applies its own limit before the namespace filter, so a small
namespace can see fewer vector candidates. Upstream makes the same trade-off.
Tests: `user_scope_passes_the_user_to_every_bucket`,
`another_owners_entity_is_never_a_candidate`, and the live
`blocking_stays_in_the_owner_namespace` scenario.

Isolation covers resolution decisions, not node identity. Entities are written
with a `MERGE` on name and type, so when owner B's mention resolves to
`created` but has exactly the name and type of an entity owner A already
mentions, the write lands on that existing node and B's mention links to it.
Turning resolution off behaves the same; this predates E3.

## Writes on ingest

Each resolved mention leads to one write:

- **merged**: no new node. The message gets a `MENTIONS` link to the matched
  entity. The surface form is appended as an alias when it differs from the
  canonical name.
- **review**: a new node, plus a `pending` `SAME_AS` edge to the matched
  entity, carrying the score as confidence. The match type is the resolver's,
  or `hybrid` when it reported none.
- **created**: a new node.

A `merged` or `review` result that points at a mention of the same message
uses the node written for that earlier mention. Each node stores
`metadata.resolution` (`action`, `score` rounded to four decimals,
`match_type`) and up to 300 characters of the mention's context. Later
resolutions compare against that context.

Resolution improves storage but never blocks it. If the resolver fails, or
returns the wrong number of results, every mention of the message is stored
unresolved, without resolution metadata. The warning log leaves out the error,
which could contain entity names (`resolver_failure_stores_mentions_unresolved`).

## Reviewing duplicates

These `LongTermMemory` methods (upstream `memory/long_term.py`) act on the `SAME_AS` edges that review and deduplication write:

- `find_potential_duplicates(limit)`: `pending` pairs, highest confidence first.
  Each pair lists the flagged entity, then its match.
- `review_duplicate(source, target, confirm)`: `confirm = true` merges the
  source into the target and confirms the link. It returns `false` when either
  entity is missing. `confirm = false` marks the link `rejected`, keeps both
  entities and always returns `true`.
- `get_same_as_cluster(id)`: the entity, then every entity up to three
  `SAME_AS` hops away, nearest first. Unlike upstream, the walk skips
  `rejected` links.

The entity graph has no owner, so these flows (and
`generate_entity_embeddings_batch`) would reach every tenant's entities. A
`multi_tenant` client refuses them with an invalid-input error before any query
(`multi_tenant_refuses_the_global_entity_review_flows`); single-tenant clients
keep upstream's global behavior. Live scenario:
`review_flows_settle_pending_pairs`.

## Ontology enforcement and `extraction_drops`

`MemoryClient::with_ingest_ontology` applies upstream `_apply_ontology` before
storage. Relations the ontology does not permit are dropped. In strict
validation mode, entities whose type it does not declare are dropped too.
`ShortTermMemory::extraction_drops()` reports the entity and relation counts.
It also lists each `Source -[TYPE]-> Target` pattern with its count, most
frequent first (`ontology_enforcement_counts_drops`).

## `surface_keys` format

Every writer stores `surface_keys` as a `|key|key|` string: the name,
canonical name and aliases, lowercased, with any `|` folded to a space. Exact
blocking matches `CONTAINS '|key|'`.

The schema adoption path used to write a list there, so exact blocking missed
adopted nodes. It now writes the string (`adopted_entities_are_exact_candidates`).
Adoption only fills keys that are missing (`coalesce`), and no migration runs.
A node adopted before the fix therefore keeps its list value until a later
entity write recomputes its keys.

## Single-entity deduplication (`add_entity`)

`add_entity` returns `(Entity, DeduplicationResult)` in Rust. The
deduplication policy runs only when the caller passes a `ResolutionConfig`
(`AddEntityOptions.resolution`). Over HTTP, explicit `resolve: true` or
`deduplicate: true` passes one; both default to false (including null), and
either switch requests the same decision.

Separately, `AddEntityOptions.resolve` defaults to `true`. With a resolver
attached, it resolves the name against the existing names of its type and
stores the resolver's canonical name and confidence
(`add_entity_resolve_sets_canonical_name_and_confidence`). The HTTP bridge
passes the request's `resolve` flag, which defaults to false, so a bridge
`add_entity` takes this step only when it asks for it
(`add_entity_without_resolve_skips_the_attached_resolver`).

### Request and response

```json
{"name":"Jane Mary","entity_type":"PERSON","deduplicate":true}
```

The HTTP response retains every existing entity field at the top level and adds
`deduplication`, containing `is_duplicate`, `action`, `matched_entity_id`,
`matched_entity_name`, `similarity_score`, and `match_type`. Actions are `none`,
`flagged`, and `merged`; unmatched fields are null and the unmatched score is 0.
This additive projection is the deliberate S5 compatibility decision, **not**
upstream tuple-serialization parity. No bridge operation was added.

Optional `resolution` is an object overriding policy defaults. Unknown fields
and malformed types are rejected. `generate_embedding` defaults to true; false
suppresses the embedding call without disabling textual resolution. Malformed
boolean controls return HTTP 400 before dependencies. Configuration is validated
before embedding, candidate lookup, or writes, including an explicitly supplied
configuration when resolution is disabled.

### Defaults and source conflict

The pinned deployment measured by GM-04 runs without the optional rapidfuzz
extra, so the reference's ImportError path disables fuzzy scoring entirely;
the frozen GM-04 fixture therefore declares `use_fuzzy_matching: false` for
both engines (the product honors it, the reference reaches the same state
through its missing dependency). The authority for the algorithm itself is
agent-memory `9d45af5529ecb5f2fe352013468a11087f3163d4`:
`src/neo4j_agent_memory/config/settings.py:423–510` and
`memory/long_term.py:33–107,725–896,1692–1811`.

- Auto-merge: **0.90**, review/flag: **0.85**, candidate limit: **12**.
- Exact: 1.0, fuzzy: 0.85, semantic: 0.8.
- Same-type matching and embedding blocking are enabled by default.
- The fuzzy scorer is fixed to `token_sort_ratio`; normalized indel similarity
  is computed without a new dependency.

**Documented deviation from upstream documentation:** its published
0.95/0.9/10 defaults are stale relative to its pinned executable configuration.
Muninn follows the code values above, not those documentation values. This is
not a tolerance adjustment. Thresholds must be finite and within [0,1], review
must not exceed auto-merge, and the candidate limit must be at least one.
The ordering error follows the upstream configuration text:
`resolution.review_threshold must be <= resolution.auto_merge_threshold (got X > Y)`.

### Decisions and graph effects

Candidate generation is a `LongTermStore` port. Legacy adapters return
`not supported: entity resolution candidates`, never an inferred distinct result.
The Neo4j adapter fetches bounded textual and vector buckets, excludes merged
nodes, applies the optional type restriction, deduplicates candidate UUIDs, and
returns at most `candidate_limit` candidates. Exact surfaces rank first; vector
scores rank the remainder. Textual blocking compares name, canonical name and
aliases, and shares whole tokens. Vector-index and provider failures propagate;
resolution does not use the legacy search helper that suppresses index errors.
ANN filtering can return fewer candidates; this does not establish recall.

Exact surfaces score 1.0. Other candidates use token-sort similarity when it
clears the fuzzy threshold, averaged with qualifying embedding evidence when
both are available; otherwise qualifying embedding evidence supplies the score.
The best candidate determines the inclusive bands:

- **Merged, score >= 0.90:** return the matched entity, append the incoming
  surface as an alias, and backfill an absent/wrong-width embedding. No temporary
  incoming node or SAME_AS edge is created. Re-adding the stored name itself
  follows the original upsert so supplied descriptions still apply.
- **Flagged, 0.85 <= score < 0.90:** create/upsert exactly one incoming node and
  link it to the untouched candidate with one SAME_AS edge, status `pending`.
  No manual merge, property copying, edge rewiring or candidate deletion occurs.
  Repeating identical input keeps the incoming UUID and the existing edge.
- **Distinct, score < 0.85 or no candidate:** original entity upsert, no edge.

These graph writes reuse entity upsert/lookup and `link_same_as`, including its
existing `UPDATE_SAME_AS_STATUS` behavior. Upstream `long_term.py:754–780` returns
early for a differently named merged surface; `:803–896` upserts the incoming
node before adding a pending edge. Manual `merge_entities` remains separate.
Multiple writes are not a new transaction; concurrent candidate deletion or
provider/storage failures can leave earlier successful writes persisted.

Without an embedder, textual candidates still resolve, following the reference
resolver's explicit no-vector behavior (`resolution/ontology.py:599–606,985–989,1071–1072`).
This is not an always-distinct fallback. This single-name policy is separate
from the ontology resolver above: it uses neither the alias gazetteer,
type-specific normalization, prefix and context rules, nor episode clustering.

## Preserved boundaries and evidence

Preference/fact duplicate folding remains at **0.95**, unchanged. Entities remain
global; preferences retain their existing scope; conversations retain Muninn's
`owner_scope`. Resolution blocking reads the owner namespace through mention
paths, as described above. It adds no authorization rule.
No model is installed. The existing Embedder port supplies vectors, including
verified-bundle MiniLM when configured by the product. Test-only scores/vectors
do not establish C1, MiniLM numerical acceptance, semantic quality, Silver38,
Gold, GM acceptance or milestone acceptance.

HTTP regression tests in `bridge/tests/bridge_router.rs` cover exact band
boundaries, rejection before mutation, same-type matching, candidate budgets,
repeat stability, explicit unsupported adapters and no-resolution preservation.
The ignored `neo4j/tests/entity_resolution.rs` target checks the deduplication
policy's graph effects only when explicitly configured against a **new
authenticated empty synthetic** fixture. Its caller owns teardown. An ignored
count means NOT_RUN.

`neo4j/tests/resolution_graph.rs` is not ignored. It uses
`MUNINN_RESOLUTION_0_9_URI`, or `MUNINN_FIXTURE_URI` with
`MUNINN_FIXTURE_DISPOSABLE=1`. Without either, it starts a Docker container.
It skips with a message when neither a fixture nor Docker is available, unless
`MUNINN_REQUIRE_NEO4J=1` is set. A skip is NOT_RUN.

Raw commands, streams, exits and hashes for U1 belong under
`.agents/rpi/plan/tasks/muninn-h4-extraction-connected-memory/evidence/u1-resolution/`.
The parent owns review, further live verification and human acceptance.
