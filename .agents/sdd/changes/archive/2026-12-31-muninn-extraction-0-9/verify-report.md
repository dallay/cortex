# Verification Report: muninn-extraction-0-9 (E3)

**Verdict: PASS WITH WARNINGS**: all 30 spec scenarios are backed by passing tests, the three warnings the
verification raised were fixed with regression tests, and every task except the archive step (7.4) is complete.

## Checks executed

| Check | Result |
|---|---|
| `MUNINN_REQUIRE_NEO4J=1 cargo test` on the 11 Muninn crates (before the three fixes below) | 1379 passed, 0 failed, 32 ignored |
| After the fixes: live `resolution_graph`, `short_term_0_9`, `extraction_mentions`; `muninn-application`, `muninn-bridge`, `muninn` | pass |
| `cargo clippy` on the same crates (`--all-targets -D warnings`) | clean |
| `cargo fmt --all --check` | clean |
| `dev/bazel/sync_lockfiles.sh --write` (no drift after the repin commit), `generate_build_files.py --check` | clean; no drift in 54 packages |
| `check_inventory.py` | 365/371 mapped (run with no agent worktree present) |
| `MUNINN_REFERENCE_ROOT=… just ci-muninn-parity` (pinned checkouts) | exit 0; 17.9% of 2057 rows |
| `check-repo-invariants.py`, `check-workspace-deps.py` | pass |
| `actionlint .github/workflows/ci.yml` | clean |
| `python3 -m unittest` gliner/spacy sidecars and `test_parity_status.py` | OK |
| markdownlint on the touched docs and the change artifacts | 0 issues |

Not run: `bazel test` targets and `just ci-local`. Under Bazel the live targets skip anyway (no Docker in the sandbox);
live evidence comes from cargo with `MUNINN_REQUIRE_NEO4J=1`.

## Spec compliance

Paths are relative to `crates/muninn/` unless a path says otherwise. **(live)** means a Neo4j fixture test: it returns early without Docker or a `MUNINN_*_URI`, and it fails only when `MUNINN_REQUIRE_NEO4J=1` is set. `resolution_graph.rs` runs its scenarios as sequential helpers inside one `#[tokio::test] resolution_on_the_graph` (line 323; URI variable `MUNINN_RESOLUTION_0_9_URI`).

### muninn-extraction

| Requirement | Scenario | Test(s) | Result |
|---|---|---|---|
| Extraction model fields and helpers | Stopword and numeric names are invalid | `core/tests/extraction_rules.rs::stopword_numeric_and_punctuation_names_are_invalid` (28); also `name_validity_follows_upstream_rules` (37), `stopwords_are_the_verbatim_upstream_set` (66) | ✅ |
| Extraction model fields and helpers | Relation types normalize | `extraction_rules.rs::relation_types_normalize_to_upper_snake` (85) | ✅ |
| Extraction model fields and helpers | A type noun is not an entity | `extraction_rules.rs::the_extractor_label_counts_as_a_type_name` (121): "my tickets" OBJECT + gliner2_label "Ticket" is true, "TK-2210" is false; also `the_subtype_name_is_a_type_name`, `a_named_instance_is_kept`, `plurals_of_y_words_and_the_pole_type` | ✅ |
| Extraction model fields and helpers | (requirement: fields, normalized_name, full_type, counts, by-type) | `extraction_rules.rs::entity_helpers_normalize_and_join_types` (146), `entity_and_relation_defaults_match_upstream` (155), `results_count_and_type_grouping` (207) | ✅ |
| Ontology filtering and relation validation | Undeclared relation pattern is dropped | `ontology/tests/relation_validation.rs::undeclared_relation_pattern_is_dropped` (172); warn/raise/≤10/id-first/passthrough at 94–303; filter at `filter_drops_type_name_mentions_and_their_relations` (348) and `extraction_rules.rs::filter_invalid_entities_drops_noise_and_dangling_relations` (236) | ✅ |
| Merge strategies | Confidence keeps the strongest copy in first-seen order | `application/tests/pipeline.rs::confidence_keeps_the_strongest_copy_in_first_seen_order` (198): names `["ada","Acme"]` (B's copy), 0.8 / 0.9 | ✅ |
| Merge strategies | Intersection boosts agreed entities | `pipeline.rs::intersection_boosts_agreed_entities` (223): only Ada, 0.88; cap/in-stage duplicates at 235; cascade, first_success, id remap and dedup at 247–312 | ✅ |
| Extraction pipeline | Failing stage falls back | `pipeline.rs::failing_stage_falls_back` (481): Ada in result, stage 0 failed with error text, stage 1 succeeded | ✅ |
| Extraction pipeline | Fail without fallback | `pipeline.rs::fail_without_fallback_returns_the_stage_error` (502) | ✅ |
| Extraction pipeline | (requirement: defaults, stop_on_success, first_success, min_confidence/ontology, ConditionalPipeline) | `pipeline.rs` 411, 458, 527, 565, 600, 648 | ✅ |
| Batch extraction | Progress and errors | `pipeline.rs::batch_progress_and_errors` (724): progress `[(1,3),(2,3),(3,3)]`, rate 2/3, `get_errors()==[(1,…)]`; bounded concurrency (795), fail_fast (812) | ✅ |
| Streaming extraction | Long text is chunked with overlap and offsets shift | `application/tests/streaming.rs::long_text_is_chunked_with_overlap` (77): starts 0/3800/7600; `offsets_shift_by_the_chunk_start` (347): offsets 10/3810/7610, no preferences requested; forward progress (164), stats and failed chunks (393) | ✅ |
| Builder, factory, schemas and label mapping | Label mapping keeps subtypes | `ontology/tests/label_mapping.rs::label_mapping_keeps_subtypes` (18); verbatim 61-entry table (28), unknown template is an error (110), eight schemas (121); builder and factory in `sdk/tests/extractor_builder.rs` (73–475, including `fallback_on_empty`→`stop_on_success` at 357) | ✅ |
| Extractor fidelity | Empty entity types fall back | `providers/tests/llm_extractor.rs::an_empty_entity_type_list_falls_back_to_the_configured_types` (85): the prompt lists the 5 POLE+O types; `empty_explicit_types_fall_back_like_upstream` (271). spaCy: `spacy_fidelity.rs`; GLiNER2: `gliner.rs`, `dev/muninn/tests/test_gliner_service.py` | ✅ |
| Ingest ontology enforcement and drop counters | Dropped relation is counted | `neo4j/tests/resolution_graph.rs::ontology_enforcement_counts_drops` (918) **(live)**: no `LIVES_IN` stored, `relation_patterns == [("Person -[LIVES_IN]-> Location",1)]`, strict-mode entity drop counted | ✅ |
| Ingest ontology enforcement and drop counters | (requirement: the same enforcement on `extract_entities_from_session`) | The code is shared (`IngestionExtraction::prepare` is called by `extract_in_order`, `application/src/extraction.rs:692-697`), but no test drives an ontology drop through the session path | ⚠️ the session path is untested |
| Deferred entity embeddings | Backfill entity vectors | `resolution_graph.rs::backfill_entity_vectors` (352) **(live)**: `(embedded, failed, remaining) == (2,1,1)`, vectors on exactly the two names, idempotent rerun; `generate_embeddings=false` in `session_extraction_resolves_and_defers_vectors` (776) **(live)** | ✅ |

### muninn-resolution

| Requirement | Scenario | Test(s) | Result |
|---|---|---|---|
| Fuzzy scorers | Word order and containment | `application/tests/fuzzy.rs::word_order_and_containment_spec_scenario` (310); rapidfuzz vectors (277), unit interval (316), scorer names (333) | ✅ |
| In-memory resolvers | Composite stops at the first stage that changes the name | `application/tests/resolvers.rs::composite_stops_at_the_first_stage_that_changes_the_name` (329): canonical "Ada Lovelace", `exact`, `merged_from==["ada lovelace"]`, embedder not called; identical string → none (351), type_strict (412), batch/with_types (494, 520) | ✅ |
| Name normalization | Legal suffixes and articles are removed | `application/tests/ontology_resolver.rs::normalize_keys_match_upstream_vectors` (363), case "The Acme Corp." → "acme"; acronym/entropy/initials 402–437 | ✅ |
| Ontology resolver scoring | Acronym merges an organization | `ontology_resolver.rs::acronym_merges_an_organization` (607): 0.97, `acronym`, `Merged` | ✅ |
| Ontology resolver scoring | (requirement: "the first-seen candidate MUST win ties") | No test sets up two candidates with equal scores | ⚠️ tie-break untested |
| Ontology resolver blocking and episodes | Two new mentions in one episode cluster | `ontology_resolver.rs::two_new_mentions_in_one_episode_cluster` (1174): Created, then Merged or Review, `matched_entity_id == None` | ✅ |
| Ontology resolver blocking and episodes | Another owner's entity is never a candidate | Unit: `ontology_resolver.rs::another_owners_entity_is_never_a_candidate` (1030). Graph: `resolution_graph.rs::blocking_stays_in_the_owner_namespace` (393) **(live)**: tenant B gets an empty exact bucket, and the user scope, prefix and vector buckets are scoped too; ingest under tenant-b creates its own node (`ingest_writes_each_resolution_action`, 579) | ✅ |
| Resolution on ingest | Alias added on merge | `resolution_graph.rs::ingest_writes_each_resolution_action` (579) **(live)**: no new node, alias on the existing entity. The test uses "Dr. Ada Lovelace", not "Lady …" ("lady" is not in `PERSON_TITLES`, `application/src/ontology_resolver.rs:56`). Review/created/in-episode anchor, resolver failure (891), off/none (849); SDK default on: `sdk/tests/resolution.rs::default_settings_resolve_name_variants_and_none_keeps_them_apart` (166) **(live)** | ✅ (surface form differs from the spec) |
| Resolution on ingest | (requirement: score rounded to 4 places) | `round4` exists (`application/src/extraction.rs:114`), but the tests only assert `score >= 0.85` | ⚠️ rounding untested |
| Duplicate review flows | Multi-tenant clients cannot reach another owner's pairs | `application/src/long_term.rs::multi_tenant_refuses_the_global_entity_review_flows` | ✅ |
| Duplicate review flows | Rejecting a duplicate keeps both entities | `resolution_graph.rs::review_flows_settle_pending_pairs` (678) **(live)**: status `rejected`, both entities exist, pair no longer listed, cluster shrinks; `add_entity(resolve)` at 988 **(live)** | ✅ |
| Surface keys format | Adopted entity is found by exact blocking | `resolution_graph.rs::adopted_entities_are_exact_candidates` (538) **(live)**: `surface_keys` is the `\|key\|` string, exact bucket finds it | ✅ |

### muninn-enrichment

| Requirement | Scenario | Test(s) | Result |
|---|---|---|---|
| Enrichment result shape | Metadata alone counts as data | `core/tests/enrichment_result.rs::has_data_needs_a_success_with_description_summary_or_metadata` (13); attributes/retrieved_at (48); `supported_entity_types` in `providers/tests/enrichment_fidelity.rs` (246) | ✅ |
| Per-provider cache and composite fallback | One provider's not_found does not hide another provider | `application/tests/enrichment_cache.rs::one_providers_not_found_does_not_hide_another_provider` (147): both calls return diffbot data, each provider called once; TTL, eviction and composite at 185–337 | ✅ |
| Background enrichment | Full queue rejects without blocking | `application/tests/background_enrichment.rs::a_full_queue_rejects_immediately` (255): 100 ms timeout, returns false | ✅ |
| Background enrichment | Rate limit retries without blocking the queue | `background_enrichment.rs::a_rate_limit_retries_later_without_blocking_other_tasks` (332): B finishes first, A stays pending and can't be enqueued twice, both written; enqueue order (219), priority/FIFO (275), panic isolation (398), stop (435) | ✅ |
| Auto-enqueue and the enrichment_data round trip | Enriched entity reads back its data | `neo4j/tests/enrichment_round_trip.rs::enriched_entities_read_back_their_enrichment_data` (77) **(live)**: `enriched_summary`, `enrichment_metadata`, null-free blob, no enqueue on auto-merge; fold rules in `neo4j/tests/enrichment_fold.rs` (21, 56, 98); SDK auto-start in `sdk/tests/background_enrichment.rs` (93, 145) **(live)** | ✅ |
| Provider fidelity | Wikimedia search fallback | `providers/tests/enrichment_fidelity.rs::wikimedia_falls_back_to_search_on_404` (101): success, confidence 0.7, Ada Lovelace summary; Diffbot null `importance` (273), factory (419) | ✅ |

## Design

- D1 ✅ `OntologyView` in `core/src/ontology.rs:23`, implemented by `OntologyDocument` in `ontology/src/models.rs:405`.
- D2 ✅ `application/src/{pipeline,streaming}.rs`; the text rules and `filter_invalid_entities` are in `core/src/extraction.rs`.
- D3 ✅ `ExtractorBuilder` and `create_extractor` are in `sdk/src/extraction.rs`.
- D4 ✅ `application/src/fuzzy.rs`, with no new crate.
- D5 ✅ `ResolutionCandidates` port in `application/src/ontology_resolver.rs`; adapter `neo4j/src/resolution.rs:91`.
- D6 ✅ `resolve_on_ingest: true` by default (`core/src/config.rs:1011`); the evidence/TCK runners pin `resolution={'strategy':'none'}` (`dev/muninn/tck_fixture.py:31`, `gm05_reference_capture.py:52`, `gm08_peer.py:216`, `gm_h4_peer.py:395`).
- D7 ✅ The 0.85 floor holds at ingest (`application/src/extraction.rs` `prepare` and `to_atomic_batch`); the pipeline keeps upstream `min_confidence`.
- D8 ✅ `BinaryHeap<Queued{seq: Reverse<u64>}>` + `Notify` (`application/src/background.rs:18-29,131,158`).
- D9 ✅ `CachedEnrichmentProvider` (`application/src/enrichment.rs:50`), one per provider in the factory and `EnrichmentService`.
- D10 ✅ `providers/src/gliner.rs` and `dev/muninn/gliner_service.py` (`/extract`, `/extract_batch`, `/health`; bounded per-schema `OrderedDict` cache).
- D11 ✅ `get_template` returns `MemoryResult` (`ontology/src/builtin.rs:329`); verbatim table tested.
- D12 ✅ Default bodies return `MemoryError::NotSupported` (`core/src/ports.rs:462,474,495,909`).
- D13 ✅ No `#[cfg(test)]` was added in the diff. The new tests are separate targets, except a 3-line change to the existing `application/src/local_operator_tests.rs`. The Bazel inventory is 7.3, which is still open.

## Tasks

All items are ticked except 7.3 (Bazel inventory/lockfiles/parity gate/invariants) and 7.4 (verify/QA/archive), as expected. Note: `tasks.md` has an uncommitted modification in the working tree.

## Findings

### Fixed during verification

- **Window resolution order** (was WARNING). `extract_in_order` resolved a whole concurrent window before writing any
  message, so a surface variant in a later message never saw the entity an earlier one created. Extraction stays
  concurrent; resolution and storage now run in message order, as upstream does (`827b1afd`). Regression:
  `resolution_graph.rs::concurrent_session_extraction_resolves_in_message_order` (live) failed with `(2, 0)` before the
  fix. It also checks the stored score has at most four decimals.
- **Binary single-strategy resolvers** (was WARNING). `--resolution-strategy exact|fuzzy|semantic` ran the ontology
  resolver under another name. The binary now refuses them like the SDK (`3a145578`); test
  `single_resolver_strategies_are_rejected_not_run_as_composite`.
- **Enrichment docs** (was WARNING). `docs/muninn/enrichment.md` said nothing starts the background worker; it now
  says the SDK does and the binary does not.
- **Bridge `resolve` flag** (found by the overlay pass). The bridge left `AddEntityOptions.resolve` at `true`, so with
  a resolver attached every `add_entity` rewrote the canonical name. Fixed (`aca1ffc8`); test
  `add_entity_without_resolve_skips_the_attached_resolver` failed before the fix.

### Warnings

- No test sets up an equal-score tie for the "first-seen candidate wins" clause, and no test drives an ontology drop
  through `extract_entities_from_session` (the code path is shared with `add_message`, which is tested).
- Several units wrote implementation and tests together; recorded RED runs exist for the shared-cache regression, the
  pipeline/streaming/label-mapping/config tests, the `surface_keys` fix and the four fixes above.
- Entity review flows and the entity embedding backfill act on the owner-less entity graph. QA (F-1) showed a
  `multi_tenant` client could list another owner's pending pairs; they are now refused in `multi_tenant` mode
  (`multi_tenant_refuses_the_global_entity_review_flows`, failed before the fix) and stay global for single-tenant
  clients, as upstream. Candidate blocking for resolution is owner-scoped.
- The opt-in GM-H4 harness still declares `gm06-no-fuzzy-fallback`, which E3 made stale; recorded in
  `docs/muninn/h4-measurement.md` as a follow-up for the next re-run.

### Accepted no-op settings

- `exact_threshold`, `fuzzy_threshold`, `semantic_threshold` and `fuzzy_scorer` are read and validated but have no
  effect, as on upstream's Bolt composite path (`docs/muninn/sdk.md`).
