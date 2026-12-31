# Muninn Extraction Specification (0.9.0)

## Purpose

Bring Muninn to the agent-memory 0.9.0 behavior for this domain. Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/extraction/` and the extraction
paths of `memory/short_term.py` and `memory/long_term.py`.

## Requirements

### Requirement: Extraction model fields and helpers

`ExtractedEntity` MUST carry `context`, `attributes` and `id`, and expose `normalized_name`
(lowercased and trimmed) and `full_type` (`TYPE:SUBTYPE` when a subtype exists).
`ExtractedRelation` MUST carry `source_id`, `target_id` and `derived`, and expose `as_triple`.
`ExtractionResult` MUST expose entity, relation and preference counts, `entities_by_type`, and a
case-insensitive `get_entities_of_type`.

The helpers MUST match upstream:

- `is_valid_entity_name` rejects:
  - names shorter than 2 characters after trimming;
  - names in the verbatim `ENTITY_STOPWORDS` set;
  - purely numeric names (`^[\d\s.,%-]+$`);
  - punctuation-only names (`^[\s\W]+$`).
- `normalize_relation_type` collapses whitespace and hyphen runs to `_`, collapses repeated `_`, trims
  `_` and uppercases.
- `is_type_name_mention` matches the mention, without leading articles or possessives, against the
  regular plurals of its type, its subtype, its `gliner2_label` attribute and its ontology label.

#### Scenario: Stopword and numeric names are invalid

- GIVEN the names `"it"`, `"42%"`, `"--"` and `"Acme"`
- WHEN `is_valid_entity_name` checks each one
- THEN only `"Acme"` is valid

#### Scenario: Relation types normalize

- GIVEN `"works at"` and `"Works-At"`
- WHEN `normalize_relation_type` runs
- THEN both return `"WORKS_AT"`

#### Scenario: A type noun is not an entity

- GIVEN a mention `"my tickets"` typed `OBJECT` whose `gliner2_label` is `"Ticket"`
- WHEN `is_type_name_mention` runs
- THEN it returns true, and for `"TK-2210"` it returns false

### Requirement: Ontology filtering and relation validation

`filter_invalid_entities(ontology)` MUST drop entities with invalid names or type-name mentions, then
drop relations whose source or target (lowercased, trimmed) is no longer among the kept entities.

`validate_relations(ontology, mode)` MUST:

- resolve each relation endpoint by mention id first, then by normalized name;
- compare `normalize_relation_type` on both sides against the ontology's declared patterns;
- return the result unchanged when the ontology declares no relationships or the result has none;
- in `warn` mode, keep all relations and report the violations;
- in `drop` mode, return a copy without the violations;
- in `raise` mode, fail with an error listing at most the first 10 violations.

#### Scenario: Undeclared relation pattern is dropped

- GIVEN an ontology that declares only `PERSON -[WORKS_AT]-> ORGANIZATION` and a result with
  `Ada -[LIVES_IN]-> London`
- WHEN `validate_relations(mode = drop)` runs
- THEN the relation is removed and reported as one violation

### Requirement: Merge strategies

`merge_extraction_results(results, strategy)` MUST key entities by `normalized_name::type`, with the
type compared case-sensitively and the subtype ignored. It MUST ignore stage lists that contain no
entities, return an empty result for zero inputs, and return a single input unchanged.

Entity merging per strategy:

- `union` and `confidence` keep the first-seen order and replace an entry only on strictly higher
  confidence.
- `intersection` keeps keys that occur more than once, with duplicates inside one stage counting. It
  takes the highest confidence (first wins on ties), multiplied by 1.1 and capped at 1.0.
- `cascade` takes the first non-empty list, then only new keys from later lists.
- `first_success` takes the first non-empty list.

After entity merging:

- A surviving entity without an id adopts the id of the first copy it replaced. Relation `source_id`
  and `target_id` are remapped to the survivor's id.
- Relations are deduplicated by exact `(source, relation_type, target)`, first wins.
- Preferences are deduplicated by `category::preference`, first wins.
- `source_text` is the first non-empty one.

#### Scenario: Confidence keeps the strongest copy in first-seen order

- GIVEN stage A returns `Ada/PERSON 0.6, Acme/ORGANIZATION 0.9` and stage B returns
  `ada/PERSON 0.8`
- WHEN results are merged by `confidence`
- THEN the result is `[Ada 0.8 (B's copy), Acme 0.9]`, in that order

#### Scenario: Intersection boosts agreed entities

- GIVEN two stages that both return `Ada/PERSON` at 0.8 and 0.7, and only one returns `Acme`
- WHEN results are merged by `intersection`
- THEN only Ada remains, with confidence 0.88

### Requirement: Extraction pipeline

`ExtractionPipeline` MUST default to:

- `merge_strategy = confidence`;
- `stop_on_success = false`;
- `min_entities_for_success = 1`;
- `fallback_on_error = true`;
- no ontology;
- no `min_confidence`.

It MUST run stages in order and record a `StageResult` (name, success, duration, error) for each stage.
When `stop_on_success` is set or the strategy is `first_success`, it MUST stop after a stage that yields
at least `min_entities_for_success` entities.

A failing stage MUST be recorded and excluded from the merge. If `fallback_on_error` is false, the
failure MUST be returned as the pipeline error.

With `first_success`, the result MUST be the first successful stage result that has at least one entity.

After merging:

- `min_confidence`, when set, keeps entities at or above the floor. It keeps relations at or above the
  floor whose two endpoints survive, matched by id when present and otherwise by lowercased name.
- An ontology, when set, applies `validate_relations(mode = drop)`.

`ConditionalPipeline` MUST skip a stage whose condition returns false for the text and the last
successful result.

#### Scenario: Failing stage falls back

- GIVEN a pipeline whose first stage fails and whose second returns `Ada`
- WHEN `extract_with_details` runs with default settings
- THEN the result contains Ada, the first stage is recorded as failed with its error, and the second as
  successful

#### Scenario: Fail without fallback

- GIVEN `fallback_on_error = false` and a failing first stage
- WHEN `extract` runs
- THEN it returns the stage error

### Requirement: Batch extraction

`extract_batch(texts, batch_size = 10, max_concurrency = 5, ..., on_progress, fail_fast = false)` MUST:

- process texts in slices of `batch_size`, with at most `max_concurrency` extractions in flight;
- return one `BatchItemResult` per text, ordered by index, with `success`, `error` and `result`;
- turn a failed item into an unsuccessful item, or return the error when `fail_fast` is set;
- call `on_progress(completed, total)` once per item after its slice completes.

`BatchExtractionResult` MUST expose:

- `total_items`, `successful_items`, `failed_items`;
- `success_rate`, which is 0.0 when empty;
- totals and lists of entities and relations computed over successful items only;
- `get_errors()`, which returns `(index, error)`.

#### Scenario: Progress and errors

- GIVEN three texts where the second fails
- WHEN `extract_batch(on_progress)` runs
- THEN progress is reported as `(1,3)`, `(2,3)`, `(3,3)`, `success_rate` is 2/3, and `get_errors()`
  returns `[(1, <error>)]`

### Requirement: Streaming extraction

Character chunking MUST default to 4000 characters with 200 overlap, and token chunking (`\S+` tokens)
to 1000 tokens with 50 overlap.

When sentence splitting is on, a non-final character chunk MUST end at the last `[.!?]\s+` boundary
found in its final 100 characters. Chunks MUST always make forward progress, even when the overlap is
greater than or equal to the chunk length.

`StreamingExtractor` MUST:

- extract chunks sequentially, without preferences;
- shift entity offsets by the chunk's start, counted in characters;
- record failed chunks without aborting;
- report the stats: chunks, characters, approximate tokens, successful and failed chunks, raw entity and
  relation counts, deduplicated count, duration;
- deduplicate entities by `normalized_name::type` and relations by
  `(source lowercased, relation_type, target lowercased)`, keeping the strictly highest confidence.

#### Scenario: Long text is chunked with overlap and offsets shift

- GIVEN a 9000-character text with no sentence boundaries
- WHEN it is chunked by characters with defaults
- THEN the chunks start at 0, 3800 and 7600, and an entity found at offset 10 of the second chunk is
  reported at offset 3810

### Requirement: Builder, factory, schemas and label mapping

`ExtractorBuilder` MUST provide every upstream method with its defaults:

- `with_spacy`, `with_gliner`, `with_gliner_schema`, `with_ontology`;
- `with_llm_fallback` (alias `with_llm`);
- `with_entity_types`, `with_confidence_threshold` (rejects values outside [0, 1]), `with_schema`;
- the four `merge_by_*` methods;
- `extract_relations`, `extract_preferences`.

`build()` MUST return a `NoOpExtractor` with no stages, the bare extractor with one stage, and a
pipeline with more than one.

`create_extractor(ExtractionConfig)` MUST:

- resolve the ontology from the GLiNER schema template, then the explicit ontology, then POLE+O;
- skip stages that cannot be built;
- map `fallback_on_empty` to `stop_on_success = !fallback_on_empty`;
- map `confidence_threshold` to `min_confidence`.

`ExtractionConfig` MUST deserialize missing fields to the upstream defaults (`pipeline`, `confidence`).

The eight domain schemas MUST be available through `get_schema` and `list_schemas`: poleo, podcast,
news, scientific, business, entertainment, medical and legal. An unknown name MUST be an error.

`DEFAULT_LABEL_MAPPING` MUST be the verbatim 61-entry upstream table. `map_label_to_poleo` MUST
resolve, in order:

1. the table entry for the lowercased label;
2. an uppercase POLE+O name, as that type with no subtype;
3. otherwise `("OBJECT", label uppercased)`.

`get_template` MUST return an error for an unknown name, not panic.

#### Scenario: Label mapping keeps subtypes

- GIVEN the labels `"company"`, `"Person"` and `"gadget"`
- WHEN `map_label_to_poleo` runs
- THEN they map to `(ORGANIZATION, COMPANY)`, `(PERSON, None)` and `(OBJECT, GADGET)`

### Requirement: Extractor fidelity

The LLM extractor MUST:

- build its prompt from an ontology when one is given;
- support `for_custom_types` and an `extraction_prompt` override;
- treat an empty `entity_types` list as "use the defaults".

The spaCy extractor MUST:

- return a context window (default 50 characters each side) and the attributes `spacy_label` and
  `spacy_label_description`;
- accept custom type and subtype mappings;
- skip unmapped labels when `drop_unmapped` is set;
- use a configurable default confidence.

The GLiNER2 extractor MUST call a sidecar over HTTP, send the ontology or labels with its options, and
map the returned entities and relations (with mention ids, `gliner2_label` and `gliner2_score`
attributes). It MUST be disabled unless configured.

#### Scenario: Empty entity types fall back

- GIVEN an LLM extractor and `ExtractOptions { entity_types: Some([]) }`
- WHEN it builds the prompt
- THEN the prompt lists the default POLE+O types

### Requirement: Ingest ontology enforcement and drop counters

`add_message` and `extract_entities_from_session` MUST apply `filter_invalid_entities` and then the
ontology:

- in strict validation mode, drop entities whose type and subtype the ontology does not declare;
- drop relation pattern violations.

`extraction_drops` MUST report:

- `entities` and `relations` counts;
- `relation_patterns` as `"{source label} -[{type}]-> {target label}"`, ordered by descending count.

#### Scenario: Dropped relation is counted

- GIVEN an ontology without a `LIVES_IN` pattern and a message whose extraction yields
  `Ada -[LIVES_IN]-> London`
- WHEN the message is added with extraction
- THEN no `LIVES_IN` relationship is stored, and `extraction_drops.relation_patterns` contains
  `"Person -[LIVES_IN]-> Location": 1`

### Requirement: Deferred entity embeddings

`extract_entities_from_session(generate_embeddings = false)` MUST store extracted entities without
vectors.

`generate_entity_embeddings_batch(batch_size = 128, on_progress)` MUST:

- page through the caller's entities that have no embedding, using `embed_batch` and falling back to a
  per-name `embed`;
- return `embedded`, `failed` and `remaining`;
- stop when a page makes no progress.

#### Scenario: Backfill entity vectors

- GIVEN three entities without embeddings and an embedder that fails for one name
- WHEN `generate_entity_embeddings_batch` runs
- THEN it returns `embedded = 2, failed = 1`, and the two entities have vectors
