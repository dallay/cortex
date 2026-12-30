# Proposal: Extraction, resolution and enrichment of agent-memory 0.9.0 (E3)

## Intent

Make Muninn's extraction, entity resolution and enrichment on Bolt behave like agent-memory 0.9.0
(`4ea5fb21`). This change supersedes `muninn-extraction-resolution-enrichment`, which was written against
the 0.8.0-era pin `9d45af5` and never left the proposal phase.

Muninn already has the building blocks: the LLM extractor, the spaCy sidecar, the ingestion
plan-then-persist path, the legacy duplicate loop, the Wikimedia and Diffbot adapters and a synchronous
"enrich now" path. Four things are still missing:

- **Composition:** the multi-stage pipeline, batch and streaming extraction, and the builder and factory.
- **The default Bolt resolver of 0.9.0:** `OntologyResolver`. It runs on every ingest, and Muninn has
  nothing equivalent.
- **Background enrichment:** enrichment triggered when an entity is created.
- **Fidelity:** several results and tables that claim parity but diverge.

## Scope

### In Scope

1. **Extraction model and helpers** (`extraction/base.py`).
   - `ExtractedEntity` gains `context`, `attributes` and `id`.
   - `ExtractedRelation` gains `source_id`, `target_id` and `derived`, plus `as_triple`.
   - `ExtractionResult` gains:
     - counts, `entities_by_type` and `get_entities_of_type`;
     - `filter_invalid_entities(ontology)`;
     - `validate_relations(ontology, mode = warn | drop | raise)`.
   - New helpers, copied verbatim:
     - `ENTITY_STOPWORDS` and `is_valid_entity_name`;
     - `normalize_relation_type`;
     - `is_type_name_mention`.
   - `NoOpExtractor`.
2. **Pipeline** (`extraction/pipeline.py`).
   - `MergeStrategy`: union, intersection, confidence, cascade and first-success.
   - `merge_extraction_results`, including mention-id carry-over and the relation and preference dedup
     rules.
   - `ExtractionPipeline` with the upstream defaults (confidence merge, `fallback_on_error`,
     `min_entities_for_success`, `stop_on_success`, `min_confidence`, ontology relation drop).
   - `extract_with_details` with `StageResult` and `PipelineResult`; `ConditionalPipeline`.
   - `extract_batch` returning `BatchExtractionResult`, with `batch_size`, `max_concurrency`, `fail_fast`
     and per-item progress.
3. **Streaming** (`extraction/streaming.py`).
   - Character and token chunking with sentence-aware boundaries and the upstream defaults (4000/200
     characters, 1000/50 tokens).
   - `StreamingExtractor`: offset shifting, per-chunk results, stats and cross-chunk dedup.
   - A guard against the upstream infinite loop when overlap is greater than or equal to chunk progress.
4. **Builder, factory and schemas** (`extraction/factory.py`, `domain_schemas.py`, `label_mapping.py`).
   - `ExtractorBuilder` with every upstream method and default, and `create_extractor(ExtractionConfig)`.
   - The eight domain schemas, `get_schema` and `list_schemas`.
   - The 58-entry `DEFAULT_LABEL_MAPPING` and `map_label_to_poleo`. These replace the divergent 20-entry
     table in `muninn-ontology`, which has no subtypes.
   - `label_map` layers the default mapping underneath.
   - `get_template` returns an error instead of panicking on an unknown name.
   - `ExtractionConfig` deserializes to the upstream defaults (pipeline, confidence).
5. **Extractors.**
   - LLM:
     - prompt from the ontology;
     - `for_custom_types`;
     - `extraction_prompt` override;
     - an empty `entity_types` falls back to the defaults (bug today).
   - spaCy:
     - `context` window and `attributes`;
     - custom type and subtype mappings;
     - `drop_unmapped`;
     - configurable default confidence.

     These need sidecar support.
   - **GLiNER2**: a Rust HTTP adapter plus a Python sidecar under `dev/muninn`, mirroring spaCy.
     - It is off by default.
     - CI tests the adapter against a mock server. The real model runs only opt-in, so its matrix rows
       stay `parcial` until live evidence exists.
6. **Ingest.**
   - `_apply_ontology` runs on `add_message` and `extract_entities_from_session`:
     - stopword filtering;
     - strict-mode undeclared-type drops;
     - relation pattern drops.
   - **`extraction_drops`** reports those drops: entities, relations and the patterns ordered by count.
   - `extract_entities_from_session(generate_embeddings)`.
   - `generate_entity_embeddings_batch(batch_size=128, on_progress)`, with `embed_batch` and a
     per-name fallback.
   - **Resolution on ingest is on by default**, as in 0.9.0 (`resolve_on_ingest = true` through
     `OntologyResolver`). This is a documented behavior change. The frozen 0.8.0 evidence keeps its
     explicit `resolution: none` configuration.
7. **Resolution** (`resolution/*`).
   - Fuzzy scorers in Rust (indel based):
     - `ratio`, `partial_ratio`, `token_sort_ratio`, `token_set_ratio`, `WRatio` and `QRatio`;
     - no new crate.
   - In-memory resolvers:
     - `ExactMatchResolver`, `FuzzyMatchResolver`, `SemanticMatchResolver` (embedding cache) and
       `CompositeResolver` (`resolve_batch`, `resolve_with_types`);
     - the `ResolvedEntity` and `ResolutionMatch` types.
   - `normalize_name` and its similarity primitives.
   - `OntologyResolver`:
     - scoring: exact, alias, acronym, weighted blend, prefix rule, entropy penalty and containment cap;
     - per-type thresholds from the ontology;
     - graph blocking: normalized keys, token prefix and vector;
     - user scope;
     - `resolve_episode` with the second clustering pass, `resolve_one`, `resolve` and `find_matches`.
   - Ingest writes per action:
     - `merged` adds an alias;
     - `review` creates the entity with a pending `SAME_AS`;
     - resolution metadata is stored.
   - `add_entity(resolve)` sets `canonical_name` and `confidence` from the resolver.
   - New review flows: `find_potential_duplicates`, `review_duplicate(confirm = false)` and
     `get_same_as_cluster`.
   - **Fix:** the schema adoption path writes `surface_keys` as a list instead of the `|a|b|` string,
     so exact blocking misses those nodes.
8. **Enrichment** (`enrichment/*`).
   - `EnrichmentResult` gains `metadata`, `images`, `related_entities` and `retrieved_at`.
     - `has_data` and the entity attributes include the metadata.
   - Providers expose `supported_entity_types`.
   - `CachedEnrichmentProvider` caches per provider.
     - **Fix:** the shared cache today returns provider A's `not_found` to provider B, which breaks
       fallback.
   - `CompositeEnrichmentProvider` returns `not_found` when no provider supports the type.
   - A factory builds providers from `EnrichmentConfig`.
   - `BackgroundEnrichmentService`:
     - a bounded priority queue and one worker;
     - the enqueue checks, in upstream order;
     - retries on rate limiting;
     - `on_enriched`;
     - `start`/`stop`.
   - Auto-enqueue from `add_entity(enrich)`.
   - The `enrichment_data` JSON write, and its read-back fold into entity metadata.
   - Wikimedia:
     - search fallback on 404;
     - `summary = extract`;
     - metadata;
     - per-call language.
   - Diffbot:
     - images, related entities, `source_url` and type-specific metadata;
     - a nullable `importance`.
9. **SDK.** The `extraction`, `resolution`, `enrichment` and `geocoding` settings sections are honored.
   E1 rejects them today as deferred to E3.
10. **Parity overlay and docs.**
    - Link the rows Muninn already covers.
    - Record each new row with its tests.
    - Mark the Python-only rows `no_aplica`.
    - Update `docs/muninn/extraction.md`, `docs/muninn/sdk.md` and the resolution and enrichment docs.

### Out of Scope

- **E4:** the structured-output LLM path in the LLM extractor (it needs the provider
  `StructuredExtractor` and its fallback), and the labelled extraction prompt that depends on it.
- **E9:** ontology diff, and wider ontology work outside what resolution and enrichment read.
- **E16:** differential runners against the 0.9.0 oracle. E3 keeps the frozen 0.8.0 evidence passing.
- **`no_aplica`, Python-only:**
  - `RemovedExtractorError` and the lazy-import shims;
  - `is_rapidfuzz_available` and the difflib twins (the scorers are compiled in);
  - `_payloads.py`, covered by serde.

## Approach

The work is one change, delivered as one PR at the user's request, and built in this order:

1. extraction model, helpers and schemas;
2. pipeline, batch, streaming, builder and factory;
3. extractors and the GLiNER2 sidecar;
4. scorers, then the in-memory resolvers, then `OntologyResolver` with its graph queries;
5. ingest wiring, `extraction_drops` and entity embeddings;
6. enrichment;
7. SDK, overlay and docs.

Each step follows red, green, refactor. Pure logic is tested in its crate; graph behavior is tested
against a real Neo4j.

Deliberate deviations stay documented and tested:

- the 0.85 ingest confidence floor (`docs/muninn/extraction.md`);
- fail-closed Diffbot configuration without a key (upstream warns and skips);
- background enrichment uses a FIFO tie-break and a delayed retry that keeps the task pending and
  never blocks the worker (upstream compares unordered tasks and sleeps in the worker);
- the closed `EnrichmentFailure` vocabulary instead of raw error messages.

## Affected Areas

| Area | Impact | Description |
|---|---|---|
| `crates/muninn/core/src/{extraction,resolution,enrichment,config}.rs` | Modified | Model fields, helpers, result shapes, config defaults |
| `crates/muninn/application/src/{extraction,resolution,enrichment,long_term,short_term}.rs` + new modules | Modified/New | Pipeline, streaming, builder, resolvers, background enrichment, ingest wiring |
| `crates/muninn/ontology/src/{convert,compile,builtin}.rs` | Modified | Label mapping table, `label_map`, templates, domain schemas |
| `crates/muninn/providers/src/{extraction,spacy,enrichment}.rs` + `gliner.rs` | Modified/New | Extractor and provider fidelity, GLiNER2 adapter |
| `crates/muninn/neo4j/src/{queries,schema,long_term}.rs` | Modified | Blocking queries, review flows, `enrichment_data`, `surface_keys` fix |
| `crates/muninn/sdk/src/settings.rs` | Modified | Honor the E3 settings sections |
| `dev/muninn/spacy_service.py`, new `dev/muninn/gliner_service.py` | Modified/New | Sidecar contracts |
| `docs/muninn/*`, `docs/muninn/specs/parity-*` | Modified | Docs and parity overlay |

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| Resolution on by default changes ingest results and breaks frozen evidence or existing tests | High | Frozen 0.8.0 runners pin `resolution: none` explicitly; every changed expectation is reviewed and recorded |
| Scorer drift from rapidfuzz changes merge decisions | Medium | Port indel-based scorers and pin the upstream test vectors (word order, prefix, containment) |
| One very large PR is hard to review | High | Commits per work unit in the order above; a review path in the PR body |
| GLiNER2 sidecar weight leaks into CI | Low | Off by default; CI exercises the adapter against a mock only |
| Background worker leaks tasks or stalls shutdown | Medium | Reuse the `BufferedWriter` lifecycle; bounded queue; cancellation tests |

## Rollback Plan

Revert the PR. Resolution on ingest can also be disabled by configuration
(`resolution.resolve_on_ingest = false` or strategy `none`) without a revert.

## Dependencies

- E1 (`muninn-sdk`) and E2 (`muninn-short-term-0-9`) are merged.
- None of the work waits on E4: the structured-output path is out of scope.

## Success Criteria

- [ ] Pipeline, batch, streaming and builder behaviors pass unit tests that pin the upstream semantics.
- [ ] `OntologyResolver` passes the upstream normalization and scoring vectors, plus live Neo4j tests for
      blocking, scope, `resolve_episode` and the review flows.
- [ ] Resolution runs on ingest by default; frozen 0.8.0 evidence still passes with its explicit
      configuration.
- [ ] Background enrichment enforces the queue bound, error isolation, retries and shutdown, with tests.
- [ ] The shared enrichment cache bug and the `surface_keys` bug have regression tests.
- [ ] The GLiNER2 adapter passes against a mock sidecar; the sidecar is off by default.
- [ ] Parity overlay and matrix updated; parity gate, Bazel inventory and repo invariants pass.
- [ ] Owner isolation verified for resolution blocking and the review flows.
