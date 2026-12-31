# Acceptance QA Report: muninn-extraction-0-9

## Identity

- Change: `muninn-extraction-0-9` (E3 of the Muninn ↔ agent-memory 0.9.0 parity plan: extraction, resolution,
  enrichment)
- Mode: openspec
- QA phase: `sdd-qa`
- Date: 2026-12-31
- Target revision: `feat/muninn-parity-e3-extraction` at `5905419a` (detached checkout, no repository changes)

## Sources of Truth

- Proposal: `proposal.md`
- Specifications: `specs/muninn-extraction/spec.md`, `specs/muninn-resolution/spec.md`,
  `specs/muninn-enrichment/spec.md`
- Design: `design.md` (D1–D13)
- Operator contract: `docs/muninn/sdk.md`, `docs/muninn/extraction.md`, `docs/muninn/entity-resolution.md`,
  `docs/muninn/enrichment.md`
- QA does not repeat the crate tests; it drives the public SDK and application APIs as an external program would.

## Target and Environment

- Target: `muninn-sdk` and `muninn-application` at `5905419a`, used by `sdk-consumer-e3`, an external crate in
  `/private/tmp/claude-501/s/229447157771/scratchpad/e3-qa/consumer/`.
  - It depends on `muninn-sdk`, `muninn-application`, `muninn-core`, `muninn-neo4j` (graph inspection only) and
    `muninn-providers` by path, and has its own `[workspace]`.
  - It is configured through `NAM_*` variables (or `MemorySettings::from_dict` / `from_vars`), and `QA_SCENARIO`
    selects the scenario. `run.sh` wraps every run in `env -i`, so no stray `NAM_*` variable leaks in.
- Environment: macOS, Docker.
  - The consumer was built `--offline` with a copy of the repository `Cargo.lock`, so no new crate versions were
    resolved.
  - Neo4j was a disposable `neo4j:5.26-community@sha256:414adfe4…` container (the CI service image) on a random
    loopback port, with a random 32-hex password kept in a mode-600 file, stopped (`--rm`) after the run and the
    password file deleted.
  - A fake GLiNER2 sidecar (`gliner_stub.py`, Python `http.server` on `127.0.0.1:18766`, run with `python3 -I`)
    returned canned entities with character offsets, 500 for texts containing `FAIL`/`GLINERDOWN`, and logged each
    request line and `Authorization` header.
  - Fake LLM, extractor, embedder and enrichment providers were in-process Rust types; nothing left the machine.
- Credentials: only the throwaway Neo4j password plus synthetic `SYNTH-…` secrets. Every output file was grepped:
  no Neo4j password (no 32-hex string in any output; settings Debug shows `password: Secret(***)`), and no
  synthetic secret value except the non-secret `language` field echoed in settings Debug.
- Evidence: raw outputs in `/private/tmp/claude-501/s/229447157771/scratchpad/e3-qa/out/`.

## Capability Inventory

| Capability | Availability | Selected? | Rationale / rejection reason |
|---|---|---|---|
| External consumer program (library API) | available | selected | The SDK's user is a Rust program |
| Live Neo4j 5.26 (Docker) | available | selected | Resolution blocking, review flows, ingest writes, backfill and enrichment writes need a real graph |
| Fake GLiNER2 HTTP sidecar on loopback | available | selected | Exercises the real HTTP adapter, pipeline merges and credential rejection without a model |
| In-process fake LLM / extractor / embedder / enrichment provider | available | selected | Deterministic stage outputs, failures and delays; no network |
| Output inspection for secret leakage | available | selected | Settings and adapter errors must not echo secrets |
| GLiNER2 sidecar unit tests (`dev/muninn/tests/test_gliner_service.py`) | available | selected | Optional sidecar check |
| Real GLiNER2 model, Wikimedia, Diffbot | unavailable | rejected | No reviewed model checkpoint; live providers need network/credentials |
| Log capture | unavailable | rejected | No `tracing` subscriber in the consumer |

## Scenario Matrix

| ID | Capability | Acceptance scenario | Result | Evidence or reason |
|---|---|---|---|---|
| QA-1a | consumer + Neo4j | Default settings (`from_env`, no resolution vars): `Ada Lovelace` then `Dr. Ada Lovelace` resolve to one node with an alias and resolution metadata | PASS | `./run.sh s1 QA_LABEL=default` → `M2_MENTIONS [… "Ada Lovelace"]` (same id as M1); `ENTITY_COUNT 1`; `ADA_ALIASES ["Dr. Ada Lovelace"] RESOLUTION_META Some({"action":"created","match_type":null,"score":0.0})` |
| QA-1b | consumer + Neo4j | `NAM_RESOLUTION__STRATEGY=none` keeps one node per surface form | PASS | `ENTITY_COUNT 2`; M2 mentions `Dr. Ada Lovelace` (new id); no aliases, no resolution metadata |
| QA-1c | consumer + Neo4j | `from_dict({"resolution":{"strategy":"none"}})` behaves the same | PASS | `[dict-none] ENTITY_COUNT 2` |
| QA-1d | consumer + Neo4j | `NAM_RESOLUTION__RESOLVE_ON_INGEST=false` stores mentions unresolved | PASS | `[no-ingest] ENTITY_COUNT 2` |
| QA-2 | consumer + Neo4j | Review band: `Northwind Logistics` then `Northwind` → pending `SAME_AS`; list, cluster, reject without merge | PASS | `SAME_AS [{src:"Northwind", dst:"Northwind Logistics", status:"pending", conf:0.88, match:"prefix"}]`; `NW_RESOLUTION {"action":"review","match_type":"prefix","score":0.88}`; `POTENTIAL_DUPLICATES [("Northwind","Northwind Logistics",0.88,Some("prefix"))]`; `CLUSTER_BEFORE ["Northwind","Northwind Logistics"]`; `REVIEW_REJECT Ok(true)`; `SAME_AS_AFTER … status:"rejected"`; `BOTH_EXIST nw=true nl=true`; `POTENTIAL_AFTER 0`; `CLUSTER_AFTER ["Northwind"]`; `MERGED_INTO []` |
| QA-3 | consumer + Neo4j, `NAM_MEMORY__MULTI_TENANT=true` | Owner B never resolves onto a candidate visible only through owner A | PASS (see F-1, F-2) | Control: A's `Dr. Grace Hopper` merges onto A's `Grace Hopper` (same id). B's `Dr. Grace Hopper` → new id `fd3f…`; B's exact `Grace Hopper` → B's own node (alias), not A's; `SAME_AS []` across owners. Baseline `strategy=none` run differs (B2 lands on A's `Grace Hopper` node), so the resolver does apply the owner namespace |
| QA-4a | consumer + GLiNER stub + fake LLM | `ExtractorBuilder` pipeline merge strategies | PASS | union/confidence → `Ada 0.95 llm, London 0.90 gliner2, Babbage 0.80 llm`; intersection → `Ada 1.000` (boosted, only agreed entity); cascade → `Ada 0.700 gliner2, London, Babbage` (first stage wins, new ones appended); first_success → only `gliner2` stage run |
| QA-4b | same | Failing stage falls back; without fallback the error returns | PASS | `FALLBACK stages=[("gliner2",false,"provider error: GLiNER2 extraction service failed"),("llm",true,None)] final=[Ada, Babbage]`; `NO_FALLBACK Some("provider error: GLiNER2 extraction service failed")` (no URL in error) |
| QA-4c | consumer + fake LLM | `extract_batch`: progress, order with concurrency, errors, slices, `fail_fast` | PASS | three texts, item 0 slow, item 1 fails: `progress=[(1,3),(2,3),(3,3)]`, `order=[0,1,2]`, `success=[true,false,true]`, `rate=0.6667`, `errors=[(1,"…")]`; `batch_size=2`: `progress (1,5)…(5,5)`, `order=[0..4]`; `BATCH_FAIL_FAST Some(…)` |
| QA-4d | consumer | Streaming: 9000-char multibyte text (12495 bytes), no sentence boundaries | PASS | `chunks=[(0,0,4000),(1,3800,7800),(2,7600,9000)]`; entities at char offsets `10..22`, `3810..3822` (chunks 0 and 1), `8000..8012`, each `surface_matches=true` against the document's characters; dedup → 1 entity, `stats {chunks:3, ok:3, raw:4, dedup:1, chars:9000}`, progress `(1,3)…(3,3)`; overlap 150 ≥ chunk 100 terminates (`8901` chunks, no hang) |
| QA-5 | consumer + Neo4j + injected extractor | Ontology enforcement on ingest: undeclared relation and stopword | PASS | `DROPS_AFTER entities=0 relations=2 patterns=[("Person -[TELEPORTED_INTO]-> Location", 2)]`; mentions only `Ada Lovelace`, `London` (stopword `the` filtered); `RELATIONS []`. `entities=0` is expected: the SDK enforces in permissive mode |
| QA-6 | consumer + Neo4j | `generate_entity_embeddings_batch` with the settings hash embedder, then an embedder failing one name | PASS | `HASH_BACKFILL {embedded:3, failed:0, remaining:0} progress=[(1,3),(2,3),(3,3)]`, all `dims 8`; `FLAKY_BACKFILL {embedded:2, failed:1, remaining:1}`, `Failing Person dims Null` |
| QA-7 | consumer + Neo4j + `enrichment_provider` override | Background enrichment: `add_entity` → data readable; unsupported type skipped; `close` stops the worker | PASS | `SERVICE present=true running=Some(true)`; metadata `enriched_summary="Mathematician"`, `enrichment_metadata={"lang":"en"}`, `enrichment_provider="qa-fake"`, `enrichment_confidence=0.9`, `wikipedia_url`, `enriched_at`; `enrichment_data` JSON without nulls; `ORG_ENRICHED false`; `PROVIDER_CALLS 1`; after `close` `PROVIDER_STRONG_COUNT_AFTER_CLOSE 1`. Without `NAM_ENRICHMENT__ENABLED` the override still starts the service, as documented |
| QA-8 | consumer (settings) | Negative settings never print secret values | PASS | review > auto (either var order, dict, process env) → `configuration: resolution.review_threshold must be <= resolution.auto_merge_threshold`; `AUTO_MERGE_THRESHOLD=1.5` → `must be a number between 0 and 1`; `NAM_RESOLUTION__BOGUS_KEY` → `unknown setting NAM_RESOLUTION__BOGUS_KEY` (value not echoed); bad strategy value → `has an unsupported value`; `fuzzy` → `not_implemented`; diffbot without key → `validation: enrichment.diffbot_api_key is required…`; Wikimedia bad language → `configuration: … wikimedia enrichment language is invalid`; credentialed GLiNER endpoint → `configuration: GLiNER2 extraction invalid configuration`; settings Debug shows `Secret(***)` and `gliner_endpoint: Some("***")`. Grep of all output: no `SYNTH-NEO4J-PW`, `SYNTH-DIFFBOT-KEY`, `SYNTH-GEO-KEY`, `SYNTH-EMB-KEY`, `SYNTH-GLINER-PW`, `SYNTH-UNKNOWN-VAL`, `SYNTH-STRATEGY`, `SYNTH-DICT-VAL` |
| QA-9a | consumer + GLiNER stub + Neo4j | GLiNER2 adapter: builder extraction and settings-wired ingest | PASS | `BUILDER_GLINER_RESULT ["Ada Lovelace:PERSON:0.700:gliner2","London:LOCATION:0.900:gliner2"]`; with `NAM_EXTRACTION__GLINER_ENDPOINT` the client wires the extractor and ingest mentions `London` only (Ada's 0.70 is under the documented 0.85 ingest floor, D7) |
| QA-9b | same | Credential-bearing URL rejected without disclosure, no request sent | PASS | `CRED_BUILDER_ERR` and `CRED_CONNECT_ERR` = `configuration error: GLiNER2 extraction invalid configuration`; stub log shows exactly 2 requests (the two valid calls), `auth=None` |
| QA-9c | sidecar | `dev/muninn/tests/test_gliner_service.py` | PASS | `python3 -m unittest …` → `Ran 5 tests … OK` |

## Untested Scope

- `extract_entities_from_session(generate_embeddings = false)` from the SDK; covered by the live crate scenario
  `session_extraction_resolves_and_defers_vectors`.
- Background queue capacity, priority and rate-limit retry through the SDK (crate tests only).
- `confirm = true` review, `ConditionalPipeline`, token chunking, `NAM_RESOLUTION__SCOPE=user`, strict-mode entity
  drops (the SDK wires permissive mode only).
- Live Wikimedia/Diffbot providers and a real GLiNER2 model (no network or reviewed checkpoint; matrix rows stay
  `parcial` per the proposal).
- Warning text in logs (no `tracing` subscriber).

## Findings

| ID | Severity | Scenario / location | Evidence | Status |
|---|---|---|---|---|
| F-1 | P2 | QA-3; `LongTermMemory::find_potential_duplicates`, `get_same_as_cluster` (`crates/muninn/application/src/long_term.rs`) | The resolution spec says `find_potential_duplicates(limit)` lists pending pairs "within the owner scope" and `get_same_as_cluster` stays "within scope". The API takes no owner, and in multi-tenant mode a call without identity returns owner A's pair: `MT_POTENTIAL_DUPLICATES_NO_IDENTITY Ok([("Northwind","Northwind Logistics")])`. `docs/muninn/entity-resolution.md` says instead that these methods "are not scoped by owner". The spec, docs and code disagree. Either scope the methods by owner or amend the spec. `generate_entity_embeddings_batch` ("the caller's entities") is unscoped in the same way, but it discloses nothing | Fixed after QA (`e740284f`) |
| F-2 | P3 | QA-3; ingest `created` write | When owner B mentions a name that exists exactly in owner A's namespace (`Northwind Logistics`), the resolver reports `created` and ignores A's candidate. The write still lands on A's global node: one node id is mentioned by both owners' messages. The `strategy=none` baseline does the same, so this is the existing global `:Entity` model and not a regression. Still, docs "**created**: a new node" and the spec scenario "B's mention is `created`" read as a new node. Clarify the docs and the spec | Documented after QA |
| F-3 | P3 | QA-4b/4c; pipeline `StageResult.error`, batch `get_errors()` / `fail_fast` | An LLM provider's error text passes through verbatim: the synthetic `SYNTH-LLM-SECRET` in the fake provider's message shows up in stage, batch and fail-fast errors. The GLiNER2 adapter redacts its errors. The pass-through comes from the existing LLM extractor's wrapping, which a unit test asserts. E3's new pipeline and batch results now expose that text to callers. Consider whether provider error text belongs in these results | Fixed after QA (`352d7ba9`) |

## Verdict

`PASS WITH WARNINGS`

### Rationale

All 17 acceptance checks pass with observable output, covering the nine requested scenarios. Resolution on ingest
is on by default and can be switched off by environment variable or settings dict. The review band and the reject
flow work, and the resolver applies the owner namespace. The pipeline merges, batch, streaming offsets on multibyte
text, ontology drops, entity-vector backfill, background enrichment and the GLiNER2 adapter all work. Settings
errors never disclose secrets. There is no CRITICAL or P0/P1 defect. F-1 is a spec/doc/code inconsistency on owner
scope for the review flows and needs a decision. F-2 and F-3 are clarity and hygiene items.

## Limitations and Handoff

- QA did not modify product or test code and did not commit. The sidecar test run created ignored `__pycache__`
  directories, which were removed.
- A Bolt connect to a refused port took about 50 s to fail, because of the existing driver retries. This is not
  E3-specific: the settings checks that run before connecting failed immediately.
- No parity claim is made beyond the rows linked to tests in the overlay.

## Addendum: findings resolved after QA (2026-12-31)

QA ran at `5905419a`. The verdict above stands for that commit. The findings were then resolved, each with a test:

- **F-1 (P2), fixed.** `find_potential_duplicates`, `review_duplicate`, `get_same_as_cluster` and
  `generate_entity_embeddings_batch` act on the owner-less entity graph. A `multi_tenant` client now refuses them with
  an invalid-input error before any query; single-tenant clients keep upstream's global behavior. The resolution spec
  and `docs/muninn/entity-resolution.md` say so. Test: `multi_tenant_refuses_the_global_entity_review_flows` (failed
  before the fix).
- **F-2 (P3), documented.** `docs/muninn/entity-resolution.md` now states that isolation covers resolution decisions,
  not node identity: a `created` mention with exactly the name and type of another owner's entity lands on that node,
  as it did before E3.
- **F-3 (P3), fixed.** Pipeline stage results, batch item errors and streaming chunk results, and their warning logs,
  now carry `MemoryError::category()` (for example `provider error`), never the provider's message. The tests'
  synthetic `SYNTH-SECRET` provider messages no longer appear in results; the parity overlay marks the four affected
  rows `parcial`.

Two more fixes landed after QA, from technical verification: windowed session extraction now resolves message by
message (`827b1afd`), and the binary refuses single-strategy resolvers (`3a145578`). Both have regression tests.
