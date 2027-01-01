# Design: muninn-extraction-0-9 (E3)

## Decisions

| # | Decision | Rationale | Rejected |
|---|---|---|---|
| D1 | `muninn_core::ontology::OntologyView` port, implemented by `OntologyDocument` in `muninn-ontology` | `muninn-ontology` depends on `muninn-neo4j`, which depends on `muninn-application`, so the application cannot depend on the ontology crate. A read-only port keeps dependencies pointing inward | Moving the ontology model into core (large churn); duplicating ontology data |
| D2 | Pure extraction logic (merge, pipeline, batch, streaming) lives in `muninn-application`; text rules (stopwords, `normalize_relation_type`, `is_valid_entity_name`, `is_type_name_mention`) and the model live in `muninn-core` | Merge and streaming orchestrate the `EntityExtractor` port. The rules are domain invariants the persistence adapter may also need | Everything in providers |
| D3 | `ExtractorBuilder` and `create_extractor(ExtractionConfig)` live in `muninn-sdk` | They construct concrete providers (spaCy, GLiNER2, LLM), so they belong to the composition root that already depends on providers and application | Application (cannot see providers); providers (cannot see the pipeline) |
| D4 | Fuzzy scorers are a pure module in `muninn-application` (`fuzzy.rs`), indel-based like the existing `ratio`; no new crate | Upstream uses rapidfuzz; the workspace has none, and the scorers are small and testable against pinned vectors | Adding a fuzzy crate (supply-chain review, cooldown) |
| D5 | `OntologyResolver` is split into pure scoring (`normalize_name`, `score`, bands, the clustering pass) and a `ResolutionCandidates` port for blocking, implemented in `muninn-neo4j` | Scoring is tested deterministically; graph blocking is tested live; the port keeps Cypher out of the application | One monolith calling Neo4j from the application |
| D6 | Resolution on ingest is on by default. The frozen 0.8.0 evidence runners pin `resolution: none` | User decision 2026-12-30 to match 0.9.0. The evidence stays reproducible | Opt-in only |
| D7 | The 0.85 ingest floor stays. The pipeline's own `min_confidence` follows upstream | Documented deliberate choice (`docs/muninn/extraction.md`). The pipeline is usable standalone with upstream semantics | Dropping the floor (changes stored graphs) |
| D8 | Background enrichment reuses the `BufferedWriter` lifecycle (stopped flag, spawned task, `watch` done signal) with a `Mutex<BinaryHeap<(priority, Reverse(seq))>>` plus a `Notify` | A bounded heap gives priority with FIFO ties and a non-blocking capacity check. A retry is a delayed re-insert that bypasses capacity and keeps the id pending | Upstream's blocking sleep in the worker (stalls every task) and its unordered tie comparison (latent `TypeError`) |
| D9 | The enrichment cache moves into a `CachedEnrichmentProvider` decorator, one per provider | Fixes the shared-cache fallback bug structurally, as upstream does | Adding the provider name to a shared cache key |
| D10 | The GLiNER2 adapter is an HTTP client in `muninn-providers` (`gliner.rs`). The sidecar is `dev/muninn/gliner_service.py`, which compiles and caches the schema per ontology `content_key` and exposes `/extract`, `/extract_batch` and `/health` | Same shape as spaCy. GLiNER2's joint schema compilation needs the live engine, so it cannot run in Rust | An ONNX port (no upstream model export) |
| D11 | The label-mapping table in `muninn-ontology` is replaced by the verbatim upstream table, and `get_template` returns `Result` | Removes a parity claim that is false today, and a panic on untrusted input | Keeping the 20-entry table |
| D12 | New store methods have default bodies that return `NotSupported` | The same pattern as E2. Existing test doubles keep compiling | Required trait methods |
| D13 | New tests go in separate test targets, not inline `#[cfg(test)]` modules, and the Bazel inventory is regenerated | Repository CodeRabbit rule, and the E2 lesson | Inline test modules |

## Work units

Built in this order, as one branch and one PR:

1. **Core** (done first, shared): `OntologyView` (D1).
2. **Extraction**:
   - core model fields and text rules;
   - application `pipeline.rs` and `streaming.rs`;
   - ontology label mapping, templates and domain schemas;
   - `ExtractionConfig` serde defaults.
3. **Resolution, pure**:
   - application `fuzzy.rs`, `resolvers.rs` (Exact, Fuzzy, Semantic, Composite) and
     `ontology_resolver.rs` (normalize, score, bands, cluster pass);
   - the `ResolutionCandidates` port.
4. **Enrichment**:
   - core result fields;
   - application `enrichment.rs` with the cache decorator and composite, plus `background.rs`;
   - providers: Wikimedia and Diffbot fidelity;
   - neo4j: `enrichment_data` write and read fold;
   - `AddEntityOptions.enrich`.
5. **Extractors and SDK**:
   - providers: LLM and spaCy fidelity, the GLiNER2 adapter and sidecar;
   - SDK: builder, factory and settings sections.
6. **Resolution, graph and ingest**:
   - neo4j blocking queries and the `ResolutionCandidates` adapter;
   - review flows;
   - the `surface_keys` fix;
   - ingest wiring for resolution, ontology enforcement, `extraction_drops` and entity embeddings.
7. Parity overlay, docs, verify and QA.

Units 2, 3 and 4 touch disjoint files and run in parallel. Units 5 and 6 depend on them.

## Interfaces

```rust
// muninn-core::ontology (D1)
pub trait OntologyView: Send + Sync {
    fn label_for(&self, pole_type: &str, subtype: Option<&str>) -> Option<String>;
    fn entity_types(&self) -> Vec<OntologyEntityType>;
    fn patterns(&self) -> Vec<(String, String, String)>;
}

// muninn-application::pipeline
pub enum MergeStrategy { Union, Intersection, Confidence, Cascade, FirstSuccess }
pub struct ExtractionPipeline { /* stages, settings */ }
impl ExtractionPipeline {
    pub async fn extract_with_details(&self, text: &str, options: &ExtractOptions) -> MemoryResult<PipelineResult>;
    pub async fn extract_batch(&self, texts: &[String], options: BatchOptions) -> MemoryResult<BatchExtractionResult>;
}
impl EntityExtractor for ExtractionPipeline { /* extract = details.result */ }

// muninn-application::ontology_resolver (D5)
#[async_trait] pub trait ResolutionCandidates: Send + Sync {
    async fn exact(&self, keys: &[String], entity_type: &str, limit: i64, scope: &CandidateScope) -> MemoryResult<Vec<Candidate>>;
    async fn token_prefix(&self, head: Option<&str>, tail: Option<&str>, entity_type: &str, scope: &CandidateScope) -> MemoryResult<Vec<Candidate>>;
    async fn vector(&self, embedding: &[f64], entity_type: &str, limit: i64, scope: &CandidateScope) -> MemoryResult<Vec<Candidate>>;
}
```
