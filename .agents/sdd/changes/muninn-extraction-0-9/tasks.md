# Tasks: muninn-extraction-0-9 (E3)

## 1. Core port

- [x] 1.1 `OntologyView` port in `muninn-core`, implemented by `OntologyDocument`, with a test target.

## 2. Extraction

- [x] 2.1 `ExtractedEntity` gains `context`, `attributes`, `id`, `normalized_name` and `full_type`.
      `ExtractedRelation` gains `source_id`, `target_id`, `derived` and `as_triple`.
      `ExtractionResult` gains counts, `entities_by_type` and `get_entities_of_type`.
- [x] 2.2 Text rules: `ENTITY_STOPWORDS`, `is_valid_entity_name`, `normalize_relation_type`,
      `is_type_name_mention`.
- [x] 2.3 `filter_invalid_entities` and `validate_relations(warn | drop | raise)` over `OntologyView`.
- [x] 2.4 `NoOpExtractor`, `MergeStrategy` (with first-success) and `merge_extraction_results`.
- [x] 2.5 `ExtractionPipeline` (`extract_with_details`, `StageResult`, `PipelineResult`) and
      `ConditionalPipeline`.
- [x] 2.6 `extract_batch` and `BatchExtractionResult`.
- [x] 2.7 Streaming: chunkers, `StreamingExtractor`, stats and dedup.
- [x] 2.8 Ontology:
      - the verbatim `DEFAULT_LABEL_MAPPING` and `map_label_to_poleo`;
      - `label_map` layering;
      - `get_template` returns `Result`;
      - domain schemas, `get_schema` and `list_schemas`.
- [x] 2.9 `ExtractionConfig` serde defaults (`pipeline`, `confidence`).

## 3. Resolution, pure

- [x] 3.1 Scorers: `ratio`, `partial_ratio`, `token_sort_ratio`, `token_set_ratio`, `WRatio`, `QRatio`.
- [x] 3.2 `ResolvedEntity`, `ResolutionMatch`, and the Exact, Fuzzy, Semantic and Composite resolvers.
- [x] 3.3 `normalize_name` and the similarity primitives.
- [x] 3.4 `OntologyResolver`:
      - scoring, bands and the clustering pass;
      - `resolve_episode`, `resolve_one`, `resolve` and `find_matches` over the `ResolutionCandidates`
        port.

## 4. Enrichment

- [x] 4.1 `EnrichmentResult` gains `metadata`, `images`, `related_entities` and `retrieved_at`;
      `has_data` and the attributes use them; providers expose `supported_entity_types`.
- [x] 4.2 `CachedEnrichmentProvider` (per provider) and `CompositeEnrichmentProvider` (`not_found`
      when no provider supports the type), plus a factory from config. Regression test for the shared
      cache bug.
- [x] 4.3 `BackgroundEnrichmentService`:
      - queue, enqueue checks, retries and callback;
      - `start`/`stop` and the status accessors.
- [x] 4.4 Wikimedia: search fallback, summary, metadata, per-call language.
      Diffbot: images, related entities, `source_url`, metadata, nullable `importance`.
- [x] 4.5 `enrichment_data` write and read fold; `AddEntityOptions.enrich` auto-enqueue.

## 5. Extractors and SDK

- [x] 5.1 LLM extractor:
      - ontology prompt;
      - `for_custom_types`;
      - `extraction_prompt`;
      - an empty `entity_types` falls back to the defaults.
- [x] 5.2 spaCy extractor: context, attributes, mappings, `drop_unmapped`, default confidence. Sidecar
      support.
- [x] 5.3 GLiNER2 HTTP adapter (mock-tested) and `dev/muninn/gliner_service.py`, off by default.
- [x] 5.4 SDK `ExtractorBuilder` and `create_extractor`. The `extraction`, `resolution`, `enrichment`
      and `geocoding` settings are honored.

## 6. Resolution, graph and ingest

- [x] 6.1 Neo4j `ResolutionCandidates` adapter (exact, prefix, vector; owner and user scope), with live
      tests.
- [x] 6.2 Review flows: `find_potential_duplicates`, `review_duplicate(confirm = false)`,
      `get_same_as_cluster`; `add_entity(resolve)` sets canonical name and confidence.
- [x] 6.3 `surface_keys` string fix on the schema adoption path, with a regression test.
- [x] 6.4 Ingest:
      - `resolve_episode` on by default, writing each action;
      - ontology enforcement and `extraction_drops`;
      - frozen evidence pins `resolution: none`.
- [x] 6.5 `extract_entities_from_session(generate_embeddings)` and `generate_entity_embeddings_batch`.

## 7. Close

- [x] 7.1 Parity overlay and matrix regenerated; `no_aplica` rows justified.
- [x] 7.2 Docs: extraction, resolution, enrichment, SDK.
- [ ] 7.3 Bazel inventory and lockfiles; parity gate; repo invariants.
- [ ] 7.4 Verify report, QA report, archive.
