# Opt-in message extraction

Muninn can run a local spaCy `en_core_web_sm-3.8.0` stage through an HTTP
`EntityExtractor` adapter. Extraction is opt-in: configuring the adapter alone
never changes existing message ingestion. This is H4 U2 implementation evidence,
not Silver38, Gold, GM, global parity or milestone acceptance.

## Offline setup and lifecycle

**The cached model wheel does not establish an installed spaCy runtime.**
A compatible Python interpreter, pip/venv, spaCy `>=3.8.0,<3.9.0` and all of its
platform-compatible transitive dependencies are prerequisites. Obtain reviewed
runtime wheels separately, outside this task, and place the complete wheelhouse
at `/tmp/muninn-spacy-wheelhouse`. Missing prerequisites must stop setup; never
fall back to PyPI, `spacy download`, another model or an empty extraction result.
The commands below are operator instructions, **NOT_RUN** in U2.

From the repository root, use an isolated runtime outside the worktree:

```sh
python3 -m venv /tmp/muninn-spacy-runtime
/tmp/muninn-spacy-runtime/bin/python -m pip install --no-index \
  --find-links /tmp/muninn-spacy-wheelhouse 'spacy>=3.8.0,<3.9.0'
/tmp/muninn-spacy-runtime/bin/python -m pip install --no-index --no-deps \
  dev/muninn/.cache/model-evidence/en_core_web_sm-3.8.0-py3-none-any.whl
/tmp/muninn-spacy-runtime/bin/python -m pip check
MODEL_ROOT=$(/tmp/muninn-spacy-runtime/bin/python -B -c \
  'import sysconfig; print(sysconfig.get_path("purelib"))')
PYTHONDONTWRITEBYTECODE=1 /tmp/muninn-spacy-runtime/bin/python -B \
  dev/muninn/spacy_service.py \
  --model "$MODEL_ROOT/en_core_web_sm/en_core_web_sm-3.8.0" --port 8765
```

The exact installation input is the already-cached wheel above. The installed
model directory is `en_core_web_sm/en_core_web_sm-3.8.0` under that isolated
interpreter's `purelib`; it is not the `.whl` file itself. Do not install into or
import the pinned reference tree. U2 neither installs dependencies nor executes
the model. Its runtime availability and model accuracy remain **NOT_RUN**.

The stdlib server loads that trusted local model once at startup and binds only
`127.0.0.1:8765`. It runs in the foreground; Ctrl-C stops it. The operator owns
its isolated runtime and process lifecycle. It needs no graph credentials and
must not be exposed as a public service. The service has no authentication model;
this does not add authentication or authorization to Muninn.

## Rust configuration

The shipped `muninn` binary registers the adapter from explicit configuration. It
follows the existing `NAM_` flag/environment convention and stays **disabled by
default**; with no extraction configuration the binary behaves exactly as before
and contacts no endpoint:

```sh
NAM_EXTRACTION__PROVIDER=spacy \
NAM_EXTRACTION__ENDPOINT=http://127.0.0.1:8765/extract \
NAM_EXTRACTION__TIMEOUT_SECS=10 \
  muninn --neo4j-uri bolt://localhost:7687 --neo4j-password <secret> \
  --embedding-provider hash --embedding-dimensions 8 bridge
```

The example selects the deterministic test embedder so it runs without provider
credentials; the extraction wiring is independent of the embedding provider.

- `--extraction-provider` / `NAM_EXTRACTION__PROVIDER` (default `none`): `none`
  builds no extractor at all; `spacy` builds the HTTP adapter.
- `--extraction-endpoint` / `NAM_EXTRACTION__ENDPOINT` (unset): trusted local
  `POST /extract` endpoint, required when the provider is `spacy`.
- `--extraction-timeout-secs` / `NAM_EXTRACTION__TIMEOUT_SECS` (default `10`):
  per-request deadline; zero is rejected.

Startup validation runs before the Neo4j connection and before any listening
socket. A missing endpoint fails with `spaCy extraction requires
--extraction-endpoint naming the trusted local sidecar`. An unparsable or
credential-bearing endpoint, a non-`http(s)` scheme or a zero timeout fails with
`spaCy extraction configuration rejected: use an http(s) endpoint without
credentials and a nonzero timeout`, followed by the adapter's redacted cause (`spaCy extraction invalid endpoint` or `spaCy extraction invalid configuration`).
Neither message repeats the configured value, the URL or its credentials, and
the process exits with status `1`. A syntactically valid but unreachable endpoint
is not probed at startup: the request that opts into `auto` fails with HTTP 500
`provider error: spaCy extraction transport failed` and writes nothing. The
binary never reports extraction success from an empty provider answer.

When a stage is configured the binary logs `entity extraction stage is
configured` (no endpoint, no payload) and passes it to the client exactly as the
library snippet below does. Extraction stays inert until a request opts in.

Library composition roots, including embedding/integration tests that do not use
the binary, register the same adapter explicitly; no model-download hook is
added:

```rust,ignore
use std::{sync::Arc, time::Duration};
use muninn_providers::SpacyEntityExtractor;

let stage = SpacyEntityExtractor::new(
    "http://127.0.0.1:8765/extract",
    Duration::from_secs(10),
)?;
let memory = MemoryClient::new(ports, &options).with_extractor(Arc::new(stage));
```

Use `MemoryClient::short_term().add_message` or HTTP `POST /add_message` with
explicit extraction controls. The direct legacy `ShortTermMemory::new`
constructor has no long-term port; extraction-enabled calls on that object fail
with `not supported: message extraction wiring`. Unconfigured calls still work.

## spaCy options (0.9.0)

`SpacyEntityExtractor::with_options` takes `SpacyOptions`, the upstream
`SpacyEntityExtractor` arguments the sidecar applies:

- `context_window` (default `Some(50)`): characters of context each side of an
  entity, as upstream `_get_context`. It also asks for the `spacy_label` and
  `spacy_label_description` attributes. Upstream stores the raw label in both
  (it does not call `spacy.explain`), and so does the sidecar.
- `type_mapping` / `subtype_mapping` (default the pinned tables): replace the
  spaCy label tables. Type mapping values must be POLE+O types; each table holds
  at most 256 entries of 1 to 64 characters.
- `drop_unmapped` (default `false`): skip a label `type_mapping` does not name
  instead of typing it `OBJECT`. The SDK factory sets it when an ontology with
  subtypes remaps spaCy's labels.
- `default_confidence` (default `0.85`): the constant confidence. Muninn's 0.85
  floor still applies, so a lower value yields no entities.

The options travel as optional request fields (`context_window`,
`type_mapping`, `subtype_mapping`, `drop_unmapped`, `default_confidence`). A
request without them behaves exactly as before, and `SpacyEntityExtractor::new`
still sends only `text` and `entity_types`. The adapter rejects a reply whose
context is not the exact window around the span, or whose details were not
requested.

## GLiNER2 sidecar (off by default)

GLiNER2's joint schema compilation needs the live model, so Muninn runs the
pinned reference `GLiNER2Extractor` in `dev/muninn/gliner_service.py` and talks
to it with `muninn_providers::Gliner2EntityExtractor`. Nothing builds the
adapter unless a GLiNER2 endpoint is configured.

Run the sidecar from an isolated runtime with agent-memory 0.9.0 and `gliner2`
installed, against a GLiNER2.5 checkpoint you downloaded and reviewed ahead of
time. It never downloads: keep `HF_HUB_OFFLINE=1` set.

```sh
HF_HUB_OFFLINE=1 /path/to/runtime/bin/python dev/muninn/gliner_service.py \
  --model /models/gliner2.5-base-v1 --port 8766
```

It binds only `127.0.0.1`, has no authentication, bounds request bodies (1 MiB,
4 MiB and 64 texts for a batch), runs one inference at a time and does not log
requests. Endpoints:

- `POST /extract`: `{text, entity_types, extract_relations, schema}`, returning
  an `ExtractionResult`;
- `POST /extract_batch`: `{texts, ...}`, returning `{"results": [...]}`;
- `GET /health`: `{status, model, gliner2_version}`.

`schema` holds `ontology` (an `OntologyDocument`) or `entity_labels`, plus
`threshold`, `relation_threshold`, `max_words`, `chunk_overlap`,
`context_window` and `extract_attributes`. The sidecar caches one compiled
extractor per distinct schema.

`Gliner2Options` defaults match upstream: POLE+O, threshold `0.5`, no relation
floor, `max_words` 384, `chunk_overlap` 64 (it must stay below `max_words`),
a 50-character context window, no attribute pass, relations on, and 8 texts per
batch request (at most 64). The endpoint is the sidecar's base URL; the routes
are appended to its path. The adapter has the spaCy adapter's HTTP hardening (no
redirects, no URL credentials, capped responses, errors without URLs, bodies or
text). It checks every returned entity (POLE+O type, confidence, offsets,
`extractor: "gliner2"`, the exact context window) and every relation endpoint
id, and drops preferences. Model, device, quantization and compilation are
chosen when starting the sidecar.

## SDK composition

`muninn_sdk::extraction::ExtractorBuilder` and `create_extractor` compose the
spaCy, GLiNER2 and LLM stages as upstream's `extraction/factory.py` does. The
`extraction` settings section configures them, with `spacy_endpoint`,
`gliner_endpoint` and their timeouts as Muninn additions; see
[the SDK settings](sdk.md#extraction). These settings are separate from the
binary's `NAM_EXTRACTION__PROVIDER`/`__ENDPOINT` flags above.

The LLM stage gets its provider from the `llm` settings section (or from
`MemoryClientBuilder::llm`), and `NAM_EXTRACTION__LLM_MODEL` overrides its model.
The extractor asks for native structured output when the provider offers it
(OpenAI strict `json_schema`, an Anthropic forced tool) and falls back to JSON
mode otherwise. A custom ontology switches to the labelled payload. See
[providers](providers.md#structured-output).

## Ingestion controls

```json
{"session_id":"synthetic","role":"user","content":"Alice in Paris",
 "extraction_mode":"auto","extract_entities":true,"extract_relations":false,
 "generate_embedding":false,"user_identifier":"owner"}
```

- `auto`: run the configured stage when `extract_entities` is true. Supplying
  `auto` defaults that switch to true; false disables it. Without a configured
  extractor, auto produces no entity links, like the pinned implementation.
- `skip`: never run extraction or create MENTIONS edges, even with references.
- `explicit`: never run extraction; link only `explicit_mentions`. The
  `extract_entities` switch has no effect in this mode.
- No mode and no `extract_entities` override: preserve today's no-extraction
  behavior, even with a configured adapter. `extract_entities:true` alone opts
  into auto. Supplying references alone does not opt into explicit linking.
- `extract_relations` defaults to true and is forwarded to the extraction port;
  false suppresses relationship persistence. The selected spaCy stage returns no
  relations or preferences. This is not an LLM fallback pipeline or ABOUT work.
- `generate_embedding` defaults to true. False disables both message and typed
  entity embedding calls. Entity resolution otherwise uses the existing U1 policy.

Null mode/entity switches behave as absent. Boolean switches reject non-boolean
values. Invalid mode strings return HTTP 400 with
`'extraction_mode' must be auto, skip or explicit`. Other malformed controls are
rejected before dependencies. The reused reference parser retains its existing
`'touched_entities' must be an array` diagnostic for a non-array reference list;
its behavior was not changed to rename that legacy diagnostic.

The application preserves `owner_scope` exactly. Explicit entity references are
not an authorization mechanism: entities remain global under the existing model.
No new permission rule or cross-owner conversation traversal is introduced.

## Explicit identity and ambiguity

```json
{"session_id":"synthetic","role":"tool","content":"Approved entity results",
 "extraction_mode":"explicit","explicit_mentions":[
   {"id":"00000000-0000-0000-0000-000000000001"},
   {"name":"Alice","type":"PERSON"},
   {"name":"Existing alias"}
 ]}
```

The existing bridge reference parser chooses **id > name+type > name**. Its only
change is visibility within the private reasoning module, allowing reuse.

An ID links that existing node or nothing. A malformed or missing ID never
falls back to a supplied name/type. A typed reference uses the same prepared
`add_entity` policy/upsert as extracted entities, including U1 resolution defaults.
A name alone never creates a node and never uses fuzzy/vector evidence: only one
exact active surface match may link. Unknown and ambiguous names link nothing.
The bounded candidate port must order exact matches before other candidates;
two exact matches suffice to establish ambiguity. U2 reuses that port and
`matches_surface`, not the legacy lookup that returns an arbitrary first row.

Pinned `short_term.py:1005–1093` uses `FIND_ENTITY_IDS_BY_SURFACE_FORM` and links
only when there is exactly one result. Muninn reproduces that ambiguity rule,
with a disclosed normalization limitation: U1's helper trims and compares ASCII
case-insensitively, whereas the reference lowercases Unicode and replaces `|`
with spaces in its surface keys. U2 does not broaden shared U1 normalization.
These Unicode/pipe equivalences are **not claimed as parity**; no fuzzy fallback
is used to hide a missing match.

## Evidence, errors and replay

Pipeline stage results, batch item errors (`get_errors`) and streaming chunk
results record only the error category, such as `provider error`, never the
provider's message: an LLM provider's message can carry the HTTP response body.
Their warning logs carry the same category. Upstream records `str(e)`; this is a
deliberate divergence. A `fail_fast` batch or a pipeline without fallback still
returns the original error to the caller, as a direct extractor call does.

The one Neo4j MENTIONS writer uses `MERGE` and `ON CREATE SET`. New ingestion
links carry confidence, optional character offsets, `derived`, extractor name,
`support=1`, the single source message UUID and the supplied message content as
`evidence`. Explicit links have `derived=false`; direct ID/name links have no
extractor or span. Auto spaCy links have `derived=true` and `extractor="spacy"`.
Repeated links do not increment support or overwrite the first evidence. The
old confidence-only API delegates to the same writer with default provenance;
legacy adapters retain that API and explicitly reject the new provenance entry
point rather than silently dropping evidence.

Extraction and all required entity/message inference finish before opt-in
conversation creation or graph mutation. A provider failure or invalid extracted
entity leaves nodes, edges, stored counters and vectors unchanged. Validation
rejects unknown POLE+O types, non-finite/out-of-range confidence and malformed
spans. spaCy offsets are Unicode character positions, not UTF-8 byte offsets;
the stripped span must equal its reported name. An invalid item rejects the
whole response, including earlier valid entities.

The HTTP adapter rejects credential-bearing URLs and redirects, uses the
configured nonzero timeout, and bounds responses to 1 MiB before JSON decoding.
Timeout, connection, status and decode failures are explicit `MemoryError::Provider`
errors (HTTP 500 through the bridge), never silent empty extraction. Error
messages contain no request/response payload or credential-bearing URL. The
sidecar bounds request bodies to 1 MiB, returns static JSON errors (400 for invalid
input, 404 for an unknown endpoint, 500 for extraction failure), and does not log
request paths, headers or content. Only explicitly supplied message content is
read; provider-private reasoning is never captured or derived.

`operation_key` replays use the persisted message without inference or duplicate
links. Opt-in payloads include extraction controls, so changing the mode or
references conflicts rather than reusing stale links. Unconfigured payloads
remain byte-identical to the previous schema, including embedding and metadata
controls. These are sequential store calls, **not** a new graph transaction:
storage errors, races or concurrent deletion after inference can leave earlier
writes persisted. Replaying a message after a partial storage failure is not a
link-repair protocol. U2 does not claim that guarantee.

## Reference decisions and proof limits

Authority: agent-memory `9d45af5529ecb5f2fe352013468a11087f3163d4`,
`memory/short_term.py:894–1110`, `config/settings.py:293–420`, and
`extraction/spacy_extractor.py`. Documented differences are:

1. **Compatibility default:** pinned `add_message` defaults to auto/true; Muninn
   stays no-extraction unless explicitly requested, preserving existing clients.
2. **Failure ordering:** pinned ingestion writes the message before extraction;
   Muninn preflights providers first to satisfy the no-partial-provider-write rule.
3. **Chosen stage/floor:** the spaCy stage assigns constant **0.85**, not model
   scores. U2 uses the selected **0.85 inclusive filter**; upstream's general
   multi-stage pipeline defaults to 0.5 and enables other stages. U2 adds none.
4. **Name normalization limit:** ambiguity is enforced, but Unicode/pipe
   normalization parity and the remainder of U1 ontology resolution stay unclaimed.
5. **Additive evidence:** legacy confidence-only calls now initialize default
   provenance on new edges through the same writer. Existing edge properties and
   first evidence are not rewritten. New evidence columns are an explicit Muninn
   addition, not upstream serialization parity.
6. **Binary dispatch:** the shipped binary selects the stage from
   `--extraction-provider`/`NAM_EXTRACTION__*`, while the pinned reference
   enables extraction from its own settings object. The observable control
   surface of extraction (`extraction_mode`, `extract_entities`,
   `explicit_mentions`, `extract_relations`) is unchanged; only the way an
   operator supplies the stage differs, and the disabled default is preserved.

The documentation and Muninn source-file SHA-256 hashes (upstream reference files are pinned by revision instead), raw RED/GREEN streams,
command exits, and base/current differential are retained under
`.agents/rpi/plan/tasks/muninn-h4-extraction-connected-memory/evidence/u2-extraction/`.
The shipped-binary wiring and its real before/after invocations are retained
under
`.agents/rpi/plan/tasks/muninn-h4-extraction-connected-memory/evidence/u2c-binary-wiring/`.
`summary.json` hashes this document as the deviation disclosure; no statistical
quality tolerance was introduced. The differential normalizes only generated
UUID/timestamp values in API observations, not semantic results or error text.

Deterministic tests use frozen stages, wiremock loopback responses, one std-socket
fake sidecar for the binary path and synthetic vectors. They are not spaCy
accuracy measurements. The ignored
`neo4j/tests/extraction_mentions.rs` target requires a NEW authenticated empty
synthetic fixture with caller-owned teardown; ignored means **NOT_RUN**.
Silver38, live Neo4j and live spaCy-model execution are **NOT_RUN** here and belong
to U6 integrated evidence. U3 ABOUT, U4 enrichment and U5 harness work remain
outside U2. H3 stays accepted/committed; H2 A4 is neither retried nor replaced.
Independent item2 verification and human milestone acceptance remain parent-owned.
