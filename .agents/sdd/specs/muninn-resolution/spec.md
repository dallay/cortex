# Muninn Entity Resolution Specification (0.9.0)

## Purpose

Bring Muninn to the agent-memory 0.9.0 behavior for this domain. Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/resolution/` and the resolution
paths of `memory/long_term.py` and `memory/short_term.py`.

## Requirements

### Requirement: Fuzzy scorers

Muninn MUST provide these indel-based scorers, each returning a score in [0, 1]:

- `ratio`
- `partial_ratio`
- `token_sort_ratio`
- `token_set_ratio`
- `WRatio`
- `QRatio`

They MUST be compiled in, with no optional dependency.

#### Scenario: Word order and containment

- GIVEN `"Lovelace Ada"` and `"Ada Lovelace"`
- WHEN `token_sort_ratio` scores them
- THEN the score is 1.0, and `"northwind"` versus `"northwind logistics"` scores at least 0.85 under
  `WRatio`

### Requirement: In-memory resolvers

`ExactMatchResolver`, `FuzzyMatchResolver`, `SemanticMatchResolver` and `CompositeResolver` MUST resolve
a name against a list of existing names and return a `ResolvedEntity`. A `ResolvedEntity` has
`original_name`, `canonical_name`, `entity_type`, `confidence`, `merged_from` and `match_type`.

Each resolver MUST behave as follows:

- **Exact.** Compares names normalized by whitespace collapsing and lowercasing, unless case sensitive.
  The first match wins. No match returns `match_type = "none"`.
- **Fuzzy.**
  - Defaults to threshold 0.85 with `token_sort_ratio`; an unknown scorer name falls back to
    `token_sort_ratio`.
  - Picks the best candidate at or above the threshold, by strict improvement.
  - No match still returns `match_type = "fuzzy"` with confidence 1.0.
- **Semantic.**
  - Embeds through a cache keyed by the normalized text.
  - Scores by cosine similarity clamped to [0, 1], defaulting to threshold 0.8.
- **Composite.**
  - Filters candidates by type when `type_strict` is set and a type map is given.
  - Then tries exact, fuzzy and semantic in order, returning the first result whose canonical name
    differs from the input.
  - An identical-string match falls through to `"none"`, as upstream does.
  - `resolve_batch` and `resolve_with_types` resolve each item against the canonicals already seen for
    that type.

Every resolver MUST provide `find_matches`, which returns the candidates at or above its threshold,
sorted by score.

#### Scenario: Composite stops at the first stage that changes the name

- GIVEN existing names `["Ada Lovelace"]` and an embedder
- WHEN `CompositeResolver` resolves `"ada lovelace"`
- THEN the exact stage returns canonical `"Ada Lovelace"` with `match_type = "exact"` and `merged_from`
  containing the input

### Requirement: Name normalization

`normalize_name(name, type)` MUST:

1. apply NFC and case folding;
2. replace every character other than alphanumerics, spaces and `&` with a space;
3. drop leading articles while more than one token remains;
4. for organization types, drop trailing legal suffixes;
5. for person types, drop leading honorifics and trailing generational suffixes;
6. fall back to the collapsed folded text when the key would be empty.

It MUST report `is_acronym`, the character entropy and the initials.

#### Scenario: Legal suffixes and articles are removed

- GIVEN `"The Acme Corp."` typed `ORGANIZATION`
- WHEN it is normalized
- THEN the key is `"acme"`

### Requirement: Ontology resolver scoring

`OntologyResolver` MUST score a mention against a candidate in this order:

1. Equal normalized keys score 1.0, `exact`.
2. A shared unambiguous alias group scores 1.0, `alias`, when the alias gazetteer is enabled.
3. For organization types, an acronym expansion in either direction scores 0.97, `acronym`.
4. Otherwise, a weighted blend applies:
   - weights: fuzzy 0.45, embedding 0.40, context 0.15;
   - the weights are renormalized over the components that are available.
5. A strict token-prefix relation replaces the blend with 0.92 (context ≥ 0.60) or 0.88, `prefix`.
6. When neither rule fired:
   - a low-entropy pair (minimum entropy < 2.5) loses 0.25, floored at 0;
   - with no embedding and no context, contiguous token containment caps the score at the review
     threshold.

The resulting score MUST map to an action using thresholds, which the ontology can override per type:

- at or above auto-merge → `merged`;
- at or above review → `review`;
- otherwise → `created`.

The first-seen candidate MUST win ties.

#### Scenario: Acronym merges an organization

- GIVEN an existing organization `"International Business Machines"` and a mention `"IBM"` typed
  `ORGANIZATION`
- WHEN the mention is scored
- THEN the score is 0.97 with `match_type = "acronym"`, and the action is `merged` under default
  thresholds

### Requirement: Ontology resolver blocking and episodes

`OntologyResolver` MUST draw candidates from the graph:

- an exact bucket on the mention's normalized keys;
- only when the best exact score is below 1.0, a token-prefix bucket (discarded when it has more than
  60 rows) and a vector bucket (when embedding blocking is on and a vector exists).

All of these MUST stay within the caller's owner scope and, with user scope, within the user's
conversations.

`resolve_episode` MUST:

- embed the mention names once;
- resolve each mention against the graph;
- run a second pass that clusters `created` mentions against earlier same-type mentions of the episode.

It MUST also provide `resolve_one`, `resolve` and `find_matches`.

#### Scenario: Two new mentions in one episode cluster

- GIVEN an empty graph and an episode with `"Northwind Logistics"` and `"Northwind"` typed
  `ORGANIZATION`
- WHEN `resolve_episode` runs
- THEN the first mention is `created` and the second is `merged` or `review` against it, without a
  matched entity id

#### Scenario: Another owner's entity is never a candidate

- GIVEN owner A has `"Acme"` and owner B adds a message mentioning `"Acme"`
- WHEN owner B's episode resolves
- THEN no candidate from owner A is considered and B's mention is `created`

### Requirement: Resolution on ingest

Message ingest MUST run `resolve_episode` by default (`resolve_on_ingest = true`) and write each action:

- **`merged`** links the mention to the matched or in-episode anchor entity. When the surface form
  differs from the canonical name, it adds that form as an alias.
- **`review`** creates the entity with a pending `SAME_AS` to the candidate.
- **`created`** creates the entity.

The entity metadata MUST store the resolution action, the score (rounded to 4 places) and the match type.
A resolver failure MUST fall back to storing the mentions unresolved.

Configuring `resolve_on_ingest = false`, or strategy `none`, MUST restore the previous behavior.

#### Scenario: Alias added on merge

- GIVEN an existing person `"Ada Lovelace"`
- WHEN a message mentioning `"Lady Ada Lovelace"` is ingested and resolution merges it
- THEN no new entity is created and `"Lady Ada Lovelace"` is added to the existing entity's aliases

### Requirement: Duplicate review flows

`add_entity(resolve = true)` MUST set `canonical_name` and `confidence` from the resolver result.

The review flows MUST behave as follows:

- `find_potential_duplicates(limit)` lists pending `SAME_AS` pairs.
- `review_duplicate(source, target, confirm = false)` marks the pair `rejected` without merging.
- `get_same_as_cluster(entity)` returns the entities connected to it by non-rejected `SAME_AS`.
- The entity graph has no owner, so in `multi_tenant` mode these flows and
  `generate_entity_embeddings_batch` MUST be refused before any query; single-tenant clients keep the
  global upstream behavior.

#### Scenario: Multi-tenant clients cannot reach another owner's pairs

- GIVEN a `multi_tenant` client
- WHEN it calls `find_potential_duplicates`, `review_duplicate` or `get_same_as_cluster`
- THEN the call fails with an invalid-input error and no store query runs

#### Scenario: Rejecting a duplicate keeps both entities

- GIVEN a pending `SAME_AS` between two entities
- WHEN `review_duplicate(confirm = false)` runs
- THEN both entities remain, the relationship status is `rejected`, and the pair is no longer listed by
  `find_potential_duplicates`

### Requirement: Surface keys format

Every writer MUST store `surface_keys` as the `|key|key|` string, including the schema adoption path,
so that exact blocking finds adopted entities.

#### Scenario: Adopted entity is found by exact blocking

- GIVEN an entity adopted through the schema path
- WHEN a mention with the same normalized key is resolved
- THEN the entity is an exact-bucket candidate
