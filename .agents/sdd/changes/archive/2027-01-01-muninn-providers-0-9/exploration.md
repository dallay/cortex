# neo4j-agent-memory 0.9.0 — LLM & embedding provider layer: behavior catalog

Source root: `src/neo4j_agent_memory/` (pinned checkout). Paths are relative to it; `L` = line.
Tests: `tests/unit/llm/*`, `tests/unit/embeddings/*`.

Two layers coexist:
- **New Provider Protocol** (`llm/`): `LLMProvider`, `StructuredExtractor`, `EmbeddingProvider`; adapters in `llm/adapters/`; `from_provider` factory.
- **Legacy embedders** (`embeddings/`): `Embedder` protocol + `BaseEmbedder` + concrete `OpenAIEmbedder`, `BedrockEmbedder`, `VertexAIEmbedder`, `SentenceTransformerEmbedder`. The new Bedrock/Vertex/ST embedding adapters are thin wrappers around these legacy classes. The new OpenAI embedding adapter is **not** (separate code, no truncation).

No module in scope reads an environment variable directly (`grep environ|getenv` = 0 hits). All env/credential discovery is delegated to SDKs (see §Security).

---

## 1. `llm/__init__.py`

- Re-exports (L40-81): protocols `LLMProvider, StructuredExtractor, EmbeddingProvider`; types `ChatMessage, Completion, Usage`; errors (8 classes, §4); `from_provider`; `schema_aligned_extract`.
- Adapters are **not** imported (lazy; bare core import stays SDK-free). `usage` is a submodule reached as `from neo4j_agent_memory.llm import usage`.

## 2. `llm/protocol.py` — contracts

All `@runtime_checkable Protocol` (isinstance checks method/attr *presence* only).

### `LLMProvider` (L38-97)
- attr `model: str` — canonical `"provider/model"`; adapters normalize bare names by adding prefix.
- `async complete(messages: Sequence[ChatMessage], *, temperature: float = 0.0, max_tokens: int|None = None, stop: Sequence[str]|None = None, timeout: float|None = None) -> Completion`.
- MUST: concurrency-safe (no shared mutable state); translate SDK errors to `ProviderError` subclasses; honor `temperature=0.0` as deterministic where supported. Adapters may lift `role=system` to a top-level param. `max_tokens` default "sensible" (4096) where provider requires it. `stop` may be ignored.
- Documented raises: Auth / RateLimit / Timeout / InvalidRequest / Service.

### `StructuredExtractor` (L100-153)
- `async complete_structured(messages, response_model: type[T<:BaseModel], *, temperature=0.0, max_retries: int = 2, timeout=None) -> T`.
- `max_retries` = retries **after** initial attempt (default 2 → 3 total).
- MUST use the best native mode (OpenAI strict json_schema, Anthropic forced tool use, …), retry on validation error with feedback, raise `StructuredExtractionError` with all attempts.
- Separate from `LLMProvider` (an adapter can be Silver-only, e.g. Instructor).

### `EmbeddingProvider` (L156-206)
- attrs `model: str`, `dimensions: int` (required at construction; sized into Neo4j vector index; mismatch at connect → `EmbeddingDimensionMismatchError`).
- `async embed(texts: Sequence[str]) -> list[list[float]]` — same order as input; `[]` → `[]`; every vector len == `dimensions` (contract; **no adapter verifies it at runtime**).
- `async embed_one(text) -> list[float]` ≡ `embed([text])[0]`.

## 3. `llm/types.py`

| Type | Fields (default) | Notes |
|---|---|---|
| `ChatMessage` L31-57 | `role: Literal["system","user","assistant","tool"]` (required), `content: str` (required), `name: str\|None=None`, `tool_call_id: str\|None=None` | `frozen=True` (mutation → pydantic `ValidationError`, test_foundations:68). Text-only content. Serialized to OpenAI/LiteLLM with `model_dump(exclude_none=True)` → `name`/`tool_call_id` omitted when None. |
| `Usage` L60-81 | `prompt_tokens=0`, `completion_tokens=0`, `total_tokens=0`, `cached_tokens=0` (all `ge=0`), `cost_usd: float\|None=None` | Negative counts rejected (test_foundations:95). No adapter sets `cost_usd`. |
| `Completion` L84-119 | `content: str`, `model: str` (model actually used, as reported), `usage: Usage\|None=None`, `finish_reason: str\|None=None` (provider-native passthrough), `raw: dict\|None=None` | `raw` only when adapter `return_raw=True`. |

## 4. `llm/errors.py` — hierarchy

```
Exception
└─ ProviderError                      (L19)   base; deliberately NOT under core MemoryError
   ├─ ProviderAuthError               (L27)
   ├─ ProviderRateLimitError          (L36)   .retry_after: float|None  (kw-only ctor arg, default None)
   ├─ ProviderTimeoutError            (L54)
   ├─ ProviderInvalidRequestError     (L62)
   ├─ ProviderServiceError            (L70)   "5xx, retriable"
   ├─ StructuredExtractionError       (L79)   .last_attempts: list[str] (raw text of every attempt), .validation_errors: list[ValidationError] (may be shorter: JSON-parse failures add none). Both default [].
   └─ EmbeddingDimensionMismatchError (L109)  ctor(message, *, expected_dimensions:int, actual_dimensions:int, index_name:str); all stored as attrs
```
- Legacy embedders raise `core.exceptions.EmbeddingError` (subclass of `core.exceptions.MemoryError`, **not** `ProviderError`). Bedrock/Vertex/ST embedding *adapters* propagate `EmbeddingError` un-translated.
- Per-adapter HTTP/SDK→error mapping: see each adapter. Translated errors always `raise X(str(exc)) from exc` (cause chained); unrecognized exceptions re-raised unchanged.

## 5. `llm/usage.py` — process-wide token ledger

- `FIELDS = ("requests","input_tokens","cached_tokens","output_tokens","reasoning_tokens")` (L23).
- State: module-global `_TOTALS: dict[model:str, dict[field:str,int]]` (L25). Not persisted, not locked (GIL only), not per-client.
- `record(model, *, input_tokens=0, cached_tokens=0, output_tokens=0, reasoning_tokens=0, requests=1)` (L28): setdefault zeroed row, add each field.
- `record_response(model, usage)` (L46): OpenAI-shaped usage object. `usage is None` → `record(model)` (counts 1 request, 0 tokens). Else: `input=usage.prompt_tokens`, `cached=usage.prompt_tokens_details.cached_tokens`, `output=usage.completion_tokens`, `reasoning=usage.completion_tokens_details.reasoning_tokens`; every missing/None attr → 0 (getattr + `or 0`). Reasoning tokens are **included in** output_tokens and also counted separately.
- `snapshot()` (L65): deep-ish copy `{model: dict(totals)}`.
- `since(before)` (L70): for each model currently in `_TOTALS`, `delta[f] = now[f] - before.get(model,{}).get(f,0)`; include model only if any delta ≠ 0. Models only in `before` are ignored. `since(snapshot()) == {}`.
- `reset()` (L81): clear (tests).
- **Who records**: only OpenAI paths — `OpenAIProvider.complete` + `_strict_structured` (adapters/openai.py L260, L349), `OpenAIEmbeddingProvider.embed` per batch (L444), legacy `OpenAIEmbedder.embed`/`embed_batch` per call (embeddings/openai.py L150, L175). Key = `response.model` (provider-reported, e.g. `"gpt-5-2025-08-07"`, no `openai/` prefix) falling back to bare configured model. Anthropic, Bedrock, LiteLLM, Vertex, ST **never record**.
- Tests (test_provider_request_shape.py L358-403): two chat calls with usage 5/3 → `{"requests":2,"input_tokens":10,"cached_tokens":0,"output_tokens":6,"reasoning_tokens":0}` keyed `"gpt-5-mini"`; embedding response without usage → requests 1; reasoning/cached details extracted.

## 6. `llm/structured.py` — `schema_aligned_extract` (SAP)

Signature (L73): `async schema_aligned_extract(provider: LLMProvider, messages, response_model, *, temperature=0.0, max_retries=2, timeout=None) -> T`.

Algorithm:
1. `schema_json = json.dumps(response_model.model_json_schema(), indent=2)` (pydantic JSON Schema, incl. `$defs`).
2. Prepend system message `SYSTEM_TEMPLATE.format(schema=schema_json)` (L53-64), verbatim:
   ```
   You are a structured data extraction system.

   Return ONLY a JSON object that validates against this schema:

   {schema}

   Rules:
   - Output JSON only. No prose, no markdown fences, no preamble.
   - All required fields must be present.
   - Use null for unknown optional fields.
   - Do not include any explanation outside the JSON object.
   ```
   (trailing newline). Caller messages follow unchanged — a caller `system` message becomes a *second* system message (Anthropic adapter then demotes it to `user`, see §8).
3. Loop `attempt in range(max_retries + 1)`: `provider.complete(convo, temperature=temperature, timeout=timeout)` — **no max_tokens, no stop**. Append `completion.content` to `attempts`.
4. `_tolerant_json_parse` then `response_model.model_validate(payload)`; success → return.
5. On `JSONDecodeError | ValidationError` only: record (ValidationError also appended to `validation_errors`); if last attempt break; else `logger.info("SAP retry %d/%d for %s due to %s", attempt+1, max_retries, Model.__name__, ExcTypeName)` and extend convo with `assistant(content=<failed text>)` + `user(content=_format_retry_prompt(exc, model))`. Conversation grows cumulatively.
6. Raise `StructuredExtractionError(f"Failed to produce valid {Name} after {max_retries+1} attempts. Last error: {last_exception}", last_attempts=attempts, validation_errors=...) from last_exception`.
- Provider errors (`ProviderError` etc.) propagate immediately — **no retry/backoff on provider failures** in SAP.
- `max_retries=0` → 1 call. Negative → 0 calls, raises with "Last error: None".

### `_tolerant_json_parse(text) -> dict` (L154-210)
1. `text.strip()`.
2. If ```` ``` ```` in text: `_FENCE_RE = r"```(?:json|JSON)?\s*(.*?)\s*```"` DOTALL, first match → group(1).strip(). (Other language tags such as `python` stay in the captured text.)
3. `json.loads(text)`; dict → return. Non-dict raises `JSONDecodeError` **inside the same try → swallowed**, falls through to step 4 (so `[{"a":1}]` yields `{"a":1}`; `[1,2,3]` → "no JSON object found").
4. `_OBJECT_RE = r"\{.*\}"` DOTALL — greedy, first `{` to last `}`. None → `JSONDecodeError("no JSON object found in response")`.
5. Replace U+201C/U+201D → `"`, U+2018/U+2019 → `'`.
6. `re.sub(r",(\s*[}\]])", r"\1", candidate)` — strips trailing commas globally (also inside string literals; not string-aware).
7. `json.loads(candidate)`; non-dict → `JSONDecodeError("Expected JSON object, got <type>")`.
- Truncated JSON → `JSONDecodeError` (retry). Python `json.loads` accepts `NaN`/`Infinity`/`-Infinity` (Rust serde_json does not — parity note).

### `_format_retry_prompt(error, model)` (L213-238), verbatim
- ValidationError: one line per `error.errors()` item: `f"- {'.'.join(str(p) for p in loc)}: {msg}"` (empty list → `(no details available)`):
  ```
  Your previous response failed schema validation:
  {issues}

  Return a corrected JSON object that validates against the {Model} schema. Output JSON only — no prose, no markdown.
  ```
- Else (JSONDecodeError):
  ```
  Your previous response was not valid JSON: {error}

  Return a valid JSON object that matches the {Model} schema. Output JSON only — no prose, no markdown.
  ```
  (`{error}` = Python decode message, e.g. `Expecting value: line 1 column 1 (char 0)`; em-dash U+2014.)
- Tests (test_foundations L292-404): plain, fenced, CoT prefix, smart quotes inside object, trailing comma, truncated raises, top-level list of scalars raises; retry prompt cites missing field `age` and model name; SAP success in 1 call; retry succeeds on 2nd call with a user message containing "validation"; 3 bad responses with max_retries=2 → error with 3 `last_attempts`.

## 7. `llm/defaults.py` — dimension table

`EMBEDDING_DIMENSIONS` (L24-69), complete:

| key | dims |
|---|---|
| openai/text-embedding-3-small | 1536 |
| openai/text-embedding-3-large | 3072 |
| openai/text-embedding-ada-002 | 1536 |
| cohere/embed-english-v3.0 | 1024 |
| cohere/embed-english-light-v3.0 | 384 |
| cohere/embed-multilingual-v3.0 | 1024 |
| cohere/embed-multilingual-light-v3.0 | 384 |
| voyage/voyage-3 | 1024 |
| voyage/voyage-3-lite | 512 |
| voyage/voyage-large-2 | 1536 |
| voyage/voyage-code-2 | 1536 |
| vertex_ai/textembedding-gecko | 768 |
| vertex_ai/textembedding-gecko@001 | 768 |
| vertex_ai/textembedding-gecko@002 | 768 |
| vertex_ai/textembedding-gecko@003 | 768 |
| vertex_ai/text-embedding-004 | 768 |
| vertex_ai/textembedding-gecko-multilingual@001 | 768 |
| bedrock/amazon.titan-embed-text-v2:0 | 1024 |
| bedrock/amazon.titan-embed-text-v1 | 1536 |
| bedrock/cohere.embed-english-v3 | 1024 |
| bedrock/cohere.embed-multilingual-v3 | 1024 |
| BAAI/bge-small-en-v1.5 | 384 |
| BAAI/bge-base-en-v1.5 | 768 |
| BAAI/bge-large-en-v1.5 | 1024 |
| BAAI/bge-m3 | 1024 |
| sentence-transformers/all-MiniLM-L6-v2 | 384 |
| sentence-transformers/all-MiniLM-L12-v2 | 384 |
| sentence-transformers/all-mpnet-base-v2 | 768 |
| sentence-transformers/all-distilroberta-v1 | 768 |
| sentence-transformers/paraphrase-MiniLM-L6-v2 | 384 |
| sentence-transformers/multi-qa-MiniLM-L6-cos-v1 | 384 |
| mixedbread-ai/mxbai-embed-large-v1 | 1024 |
| mixedbread-ai/mxbai-embed-2d-large-v1 | 1024 |
| nomic-ai/nomic-embed-text-v1 | 768 |
| nomic-ai/nomic-embed-text-v1.5 | 768 |
| intfloat/e5-small-v2 | 384 |
| intfloat/e5-base-v2 | 768 |
| intfloat/e5-large-v2 | 1024 |

Stale vs `embeddings/vertex_models.py`: table lists the *retired* Vertex models and lacks `gemini-embedding-001` (3072 native) / `text-embedding-005` / `text-multilingual-embedding-002`.

`lookup_embedding_dimensions(model) -> int|None` (L72-95):
1. exact key hit.
2. no `/` in model → first key ending with `"/"+model` (dict insertion order) → dims; else None. (`text-embedding-3-small` → 1536; `all-MiniLM-L6-v2` → 384.)
3. has `/` but no hit → strip first segment, exact lookup of remainder (`foo/BAAI/bge-small-en-v1.5` → 384; `vertex_ai/gemini-embedding-001` → None).
- Tests: all dims positive ints; prefixed + unprefixed hits; `vendor-x/unknown-v9` → None.

Other dimension tables (legacy, separate):
- `embeddings/openai.py MODEL_DIMENSIONS` L17: 3-small 1536, 3-large 3072, ada-002 1536; unknown → 1536.
- `embeddings/bedrock.py BEDROCK_MODEL_DIMENSIONS` L24: titan-v2:0 1024, titan-v1 1536, cohere english/multilingual v3 1024; unknown → 1024.
- `embeddings/sentence_transformers.py MODEL_DIMENSIONS` L38: all-MiniLM-L6-v2 384, all-MiniLM-L12-v2 384, all-mpnet-base-v2 768, paraphrase-MiniLM-L6-v2 384, multi-qa-MiniLM-L6-cos-v1 384, all-distilroberta-v1 768; unknown → 384 until model loaded, then model-reported.
- `embeddings/vertex_models.py` §15.

## 8. `llm/factory.py` — `from_provider`

Signature (L120): `from_provider(model: str, *, kind: Literal["llm","embedding"]="llm", prefer_litellm: bool=False, **kwargs) -> LLMProvider|EmbeddingProvider`. `kwargs` passed verbatim to adapter ctor (unknown kw → adapter `TypeError`, except LiteLLM which forwards them to the SDK).

Constants: `_NATIVE_LLM_PROVIDERS = {openai, anthropic, bedrock}` (L35); `_NATIVE_EMBEDDING_PROVIDERS = {openai, vertex_ai, bedrock, sentence-transformers}` (L38). **Vertex AI LLM is not native** → LiteLLM.

`_has(extra)` (L43): `importlib.util.find_spec(pkg) is not None` (no import), map: openai→`openai`, anthropic→`anthropic`, bedrock→`boto3`, litellm→`litellm`, instructor→`instructor`, sentence-transformers→`sentence_transformers`, vertex_ai→`vertexai`; ImportError/ValueError → False.

`_looks_like_huggingface_id(model)` (L65): False if no `/`; else True iff first segment ∉ {openai, anthropic, bedrock, vertex_ai, gemini, azure, cohere, mistral, groq, together_ai, ollama, openrouter, voyage, deepseek, fireworks_ai, perplexity, replicate, anyscale, palm}. (`sentence-transformers/...` → True.)

Resolution (L160-186):
1. `provider_prefix = model.partition("/")[0]`.
2. No `/`:
   - kind=llm → prefix `openai`, model := `openai/<model>`.
   - otherwise (embedding, or invalid kind): if model startswith `text-embedding-` or `embedding-` → prefix `openai`, model := `openai/<model>`; else prefix `sentence-transformers`, model **unchanged** (bare).
3. kind=embedding and HF-looking id → prefix `sentence-transformers`.
4. kind=llm → `_resolve_llm`; kind=embedding → `_resolve_embedding`; else `ValueError("kind must be 'llm' or 'embedding', got ...")`.

`_resolve_llm` (L189): if not prefer_litellm and prefix native: openai+`_has(openai)` → `OpenAIProvider(model, **kw)`; anthropic → `AnthropicProvider`; bedrock+boto3 → `BedrockProvider`. Then if litellm installed → `LiteLLMProvider(model, **kw)` (full prefixed string). Else `ImportError(_install_hint(prefix,"llm"))`.
`_resolve_embedding` (L224): native order openai → `OpenAIEmbeddingProvider`, sentence-transformers → `SentenceTransformersProvider`, vertex_ai (`vertexai` pkg) → `VertexAIEmbeddingProvider`, bedrock → `BedrockEmbeddingProvider`; else `LiteLLMEmbeddingProvider`; else ImportError.
- Each route logs `logger.debug("from_provider: routing %r to <Class>", model)`.

`_install_hint(prefix, kind)` (L265-299): ValueError on bad kind. Native extras: llm {openai:openai, anthropic:anthropic, bedrock:bedrock}; embedding {openai:openai, bedrock:bedrock, vertex_ai:vertex-ai, sentence-transformers:sentence-transformers}. Message (joined `\n`):
```
No {kind} adapter available for provider {prefix!r}.

Install one of the following:
  pip install 'neo4j-agent-memory[<extra>]'      # native adapter        (only if native extra exists)
  pip install 'neo4j-agent-memory[litellm]'  # universal adapter (recommended)
```
Tests (test_foundations L178-284): no extras → ImportError mentioning `openai` and `litellm`; native openai routing keeps `model == "openai/gpt-4o-mini"`; unknown prefix → LiteLLM; `prefer_litellm=True` overrides native; bad kind → ValueError; `vertex_ai/...` llm hint lacks `vertex-ai`, embedding hint has it.

Callers: `MemorySettings._resolve_providers` (config/settings.py L919-979) calls `from_provider(str, kind="embedding"|"llm")` for string settings (env prefix `NAM_`, e.g. `NAM_EMBEDDING`). `MemoryClient._resolve_llm_provider` (`__init__.py` L1167-1194) maps legacy `LLMConfig` → `"{provider}/{model}"` (unless `custom` or already has `/`), passes `api_key=SecretStr.get_secret_value()`, swallows ImportError → None. Legacy `EmbeddingConfig` bypasses the factory and builds `OpenAIEmbedder`/`SentenceTransformerEmbedder` directly (`__init__.py` L1957-1979; OpenAI `dimensions` passed only if ≠ 1536).

## 9. `llm/adapters/openai.py`

Helpers:
- `_strip_provider_prefix` strips leading `openai/` (L50).
- `_REASONING_PREFIXES = ("gpt-5","o1","o3","o4")`; `is_reasoning_model(m)` = bare startswith any (L59-73). Note plain prefix match: `o1`… also matches e.g. `o1-mini`; `gpt-4o` not matched.
- `_REASONING_HEADROOM = 8192`; `_REASONING_TIMEOUT = 600.0`.
- `_translate_usage` (L76): `Usage(prompt_tokens, completion_tokens, total_tokens, cached_tokens=prompt_tokens_details.cached_tokens)`, None-safe; reasoning tokens not surfaced in `Usage`.

`_OpenAISDKMixin._ensure_client` (L104): lazy `AsyncOpenAI(api_key, base_url=api_base, organization, timeout, max_retries, default_headers)`; missing SDK → `ImportError("OpenAI SDK not installed. Install with: pip install 'neo4j-agent-memory[openai]'")`. Client cached per instance. Retries/backoff = **SDK built-in** (`max_retries` default 3 here; SDK retries connection errors, 408/409/429/5xx with exponential backoff and honors Retry-After).

`_translate_openai_exception` (L124-169), checked in order:

| SDK exception | → |
|---|---|
| `AuthenticationError` (401) | `ProviderAuthError` |
| `RateLimitError` (429) | `ProviderRateLimitError(retry_after=float(headers["retry-after"] or ["Retry-After"]))`; unparseable (e.g. HTTP-date) → None; `retry-after-ms` ignored |
| `APITimeoutError` | `ProviderTimeoutError` |
| `BadRequestError` (400) | `ProviderInvalidRequestError` |
| `APIConnectionError` | `ProviderServiceError` |
| other `APIStatusError` | status ≥500 → `ProviderServiceError`; else (403, 404, 409, 422 …) → `ProviderInvalidRequestError` |
| anything else / SDK absent | re-raised unchanged |

Message = `str(exc)` (OpenAI SDK: `"Error code: N - {response body}"`).

### `OpenAIProvider(model, *, api_key=None, api_base=None, organization=None, timeout=60.0, max_retries=3, return_raw=False, default_headers=None)` (L189)
- `self.model = "openai/<bare>"`; SDK gets bare.
- Reasoning model → `self._timeout = max(timeout, 600.0)` (client-level). Per-call `timeout` is passed through unclamped.
- `_sampling(temperature, max_tokens)` (L216): non-reasoning → `{"temperature": t}` + `{"max_tokens": n}` if given. Reasoning → no temperature; `max_tokens None` → `{}`; else `{"max_completion_tokens": n + 8192}`.
- `complete` (L232): kwargs `model`, `messages=[m.model_dump(exclude_none=True)]` (roles passed as-is incl. `system`/`tool`), sampling, `stop=list(stop)` if given, `timeout` if given → `client.chat.completions.create`. Records usage. Returns `Completion(content=choices[0].message.content or "", model=response.model, usage, finish_reason=choice.finish_reason, raw=model_dump() if return_raw)`.
- `complete_structured` (L272): try `_strict_structured`; on `ProviderInvalidRequestError` **or** `StructuredExtractionError` → debug log, fall back to `schema_aligned_extract(self, …, max_retries)`. Other errors propagate.
- `_strict_structured` (L307): `schema = model_json_schema()`; if top-level `type=="object"` → `setdefault("additionalProperties", False)` (**top level only**; nested objects / optional-with-default fields usually violate OpenAI strict rules → 400 → SAP fallback = extra round trip). Request: model, messages, `_sampling(temperature)` (no max_tokens), `response_format={"type":"json_schema","json_schema":{"name": Model.__name__, "strict": True, "schema": schema}}`, optional timeout. Records usage. Parse: plain `json.loads` (not tolerant) → fail → `StructuredExtractionError("OpenAI strict mode returned unparseable JSON: …", last_attempts=[content])`; validation fail → `StructuredExtractionError("OpenAI strict mode response failed Pydantic validation: …", last_attempts, validation_errors=[exc])`. Refusal (content None) → "" → parse error → SAP.
- Worst case calls: 1 strict + (max_retries+1) SAP.

### `OpenAIEmbeddingProvider(model="openai/text-embedding-3-small", *, api_key=None, api_base=None, organization=None, dimensions=None, batch_size=100, timeout=60.0, max_retries=3)` (L386)
- `self.model="openai/<bare>"`. `dimensions` explicit → used and **sent to API** as `dimensions=` (even if equal to native). Else `lookup_embedding_dimensions`; None → `ValueError("Could not determine dimensions for embedding model '<m>'. Pass dimensions=N explicitly or use a model in the defaults table (see neo4j_agent_memory.llm.defaults.EMBEDDING_DIMENSIONS).")`.
- `embed`: `[]` → `[]` without client. Sequential batches of `batch_size` → `embeddings.create(model, input=batch[, dimensions])`; error translation as above; usage recorded per batch; results sorted by `data[i].index`. **No token truncation** in this class. No vector-length check.
- `embed_one` = `embed([t])[0]`.
- Tests: reasoning model omits temperature/max_tokens, `max_completion_tokens > 260`, `_timeout >= 600`, structured also omits temperature; gpt-4o-mini keeps `temperature=0.0`, `max_tokens=260`, `_timeout==60`; strict request has `response_format.type=="json_schema"`, `strict is True`; embed sends `dimensions=256`; all kwargs must exist in installed SDK signature.

## 10. `llm/adapters/anthropic.py`

- `_DEFAULT_MAX_TOKENS = 4096`.
- **Temperature never sent** (SDK 1.x removed sampling params). `_note_dropped_temperature(t)` (L62): if `t != 0.0` and not yet warned → one process-wide `logger.warning("Anthropic no longer accepts sampling parameters (temperature=%s ignored); current Claude models reject them. Use output_config.effort instead.")`. Global flag `_sampling_warning_emitted`.
- `_split_system_message` (L87): **first** `system` message → top-level `system`; later `system` messages and `tool` messages → `role:"user"`; `name`/`tool_call_id` dropped; content as plain string. No merging of consecutive same-role turns.
- `_translate_usage` (L110): prompt=`input_tokens`, completion=`output_tokens`, total=sum, cached=`cache_read_input_tokens`; `cache_creation_input_tokens` ignored.
- `_translate_anthropic_exception` (L127): identical table to OpenAI (Auth, RateLimit+retry-after header float, Timeout, BadRequest→Invalid, Connection→Service, Status ≥500→Service else Invalid — incl. 403 permission, 404, 413, 529 overloaded→Service since ≥500).

### `AnthropicProvider(model, *, api_key=None, api_base=None, timeout=60.0, max_retries=3, return_raw=False, cache_system=False, default_max_tokens=4096)` (L187)
- `model="anthropic/<bare>"`. Lazy `AsyncAnthropic(api_key, timeout, max_retries[, base_url])`; missing SDK → `ImportError("Anthropic SDK not installed. Install with: pip install 'neo4j-agent-memory[anthropic]'")`.
- `_build_system_param` (L230): `cache_system=False` → string; True → `[{"type":"text","text":system,"cache_control":{"type":"ephemeral"}}]`.
- `complete` (L249): `model, messages, max_tokens = max_tokens ?? default_max_tokens`, `system` if any, `stop_sequences=list(stop)`, `timeout`. Content = concat of all `type=="text"` blocks. `Completion(model=response.model, finish_reason=response.stop_reason, usage, raw)`.
- `complete_structured` (L296): forced tool use. Tool `{"name":"submit_extraction","description":"Submit a structured extraction matching the {Model} schema.","input_schema": model_json_schema()}`, `tool_choice={"type":"tool","name":"submit_extraction"}`, `max_tokens=default_max_tokens`, system param, timeout. First `tool_use` block → `model_validate(block.input or {})`; ValidationError → debug log (includes error text) → full SAP with `max_retries`. No tool_use block → SAP. Tool path itself does not retry.
- Tests: system lifted, messages `[{"role":"user","content":"hi"}]`, `max_tokens==64`, `stop_sequences==["END"]`, no temperature/top_p/top_k; structured tool_choice shape; warning emitted exactly once and not for 0.0.

## 11. `llm/adapters/bedrock.py` (Converse)

- `_DEFAULT_MAX_TOKENS = 4096`; `_strip_provider_prefix` strips `bedrock/`.
- `_is_anthropic_on_bedrock(bare)` (L63): startswith `anthropic.` or `us.anthropic.` only (`eu.`/`apac.`/`global.` inference profiles → treated as non-Anthropic → SAP).
- `_translate_bedrock_exception` (L72):
| botocore | → |
|---|---|
| `ReadTimeoutError`, `ConnectTimeoutError` | Timeout |
| `EndpointConnectionError` | Service |
| `ClientError` code ∈ {UnrecognizedClientException, InvalidSignatureException, AccessDeniedException} | Auth |
| code ∈ {ThrottlingException, TooManyRequestsException} | RateLimit (`retry_after` always None) |
| code = ValidationException | InvalidRequest |
| code ∈ {InternalServerException, ServiceUnavailableException, ModelTimeoutException} | Service |
| other codes (e.g. ExpiredTokenException, ResourceNotFoundException, ModelNotReadyException, ModelErrorException), other exceptions | re-raised unchanged |
- `_converse_messages` (L112): **all** system messages → `system=[{"text":…}, …]` (None if none); others `{"role": user|assistant (tool→user), "content":[{"text":…}]}`.

### `BedrockProvider(model, *, aws_region=None, aws_profile=None, aws_access_key_id=None, aws_secret_access_key=None, timeout=60.0, return_raw=False, default_max_tokens=4096)` (L143)
- `model="bedrock/<bare>"`. Lazy `boto3.Session(profile_name?, region_name?)`; `session.client("bedrock-runtime", config=Config(read_timeout=timeout), aws_access_key_id?, aws_secret_access_key?)` — each key passed independently; no session-token param. Missing boto3 → `ImportError("boto3 not installed. Install with: pip install 'neo4j-agent-memory[bedrock]'")`. Retries = botocore default retry config (adapter sets none).
- `complete` (L192): `inferenceConfig={"temperature": t, "maxTokens": max_tokens ?? default[, "stopSequences"]}`, `modelId=bare`, `messages`, `system?`; `client.converse` via `asyncio.to_thread`. **Per-call `timeout` ignored.** Content = concat of blocks containing `text`. `Completion(model=bare (not API-reported), usage=Usage(inputTokens, outputTokens, totalTokens), finish_reason=stopReason, raw=response dict)`. No cached tokens.
- `complete_structured` (L242): non-Anthropic → SAP directly. Anthropic → Converse with `toolConfig={"tools":[{"toolSpec":{"name":"submit_extraction","description":"Submit a structured extraction matching the {Model} schema.","inputSchema":{"json": schema}}}],"toolChoice":{"tool":{"name":"submit_extraction"}}}`, `inferenceConfig={"temperature", "maxTokens": default}`. First block with `toolUse` → validate `toolUse.input`; ValidationError or no toolUse → SAP.
- Invoke API (`invoke_model`) used only by the embedder (§14), never for chat.

### `BedrockEmbeddingProvider(model="bedrock/amazon.titan-embed-text-v2:0", *, aws_region, aws_profile, aws_access_key_id, aws_secret_access_key, dimensions=None, batch_size=25, normalize=True)` (L335)
- Dimensions: explicit, else table, else `ValueError("Could not determine dimensions for Bedrock model '<m>'. Pass dimensions=N explicitly or use a model in the defaults table.")`.
- Lazily wraps legacy `BedrockEmbedder(model=bare, region_name, profile_name, keys, batch_size, normalize)`. **`dimensions` is not forwarded** (Titan v2's 256/512 reduction never requested → declared dims can disagree with vectors).
- `embed([])` → `[]`; `embed` → `embed_batch`; `embed_one` → `embed`. Errors are `EmbeddingError`, not ProviderError.

## 12. `llm/adapters/vertex_ai.py` — `VertexAIEmbeddingProvider` (embedding only)

`(model="vertex_ai/text-embedding-004", *, project_id=None, location="us-central1", task_type="RETRIEVAL_DOCUMENT", dimensions=None, batch_size=250)` (L60)
- `model="vertex_ai/<bare>"`. Dimensions: explicit > table > **warn and assume 768** (`"VertexAIEmbeddingProvider: dimensions for %r not in defaults table; assuming 768."`) — no ValueError, unlike other adapters.
- Lazily wraps `VertexAIEmbedder(model=bare, project_id, location, batch_size, task_type)`; `output_dimensionality` not passed → underlying default 768 truncation. Explicit `dimensions` not forwarded (declared vs. actual can diverge).
- **Default model `text-embedding-004` is retired**: construction OK, first `embed` raises `EmbeddingError` ("retired by Google on 2026-01-14"). Missing package at wrapper import → `ImportError("google-cloud-aiplatform not installed. Install with: pip install 'neo4j-agent-memory[vertex-ai]'")`.
- `task_type` is fixed for both documents and queries (no query/document split).
- Vertex LLMs: via LiteLLM (`from_provider("vertex_ai/gemini-…", vertex_project=…, vertex_location=…)`).

## 13. `llm/adapters/litellm.py`

- `_ensure_litellm` (L48): lazy import; missing → `ImportError("LiteLLM not installed. Install with: pip install 'neo4j-agent-memory[litellm]'")`.
- `_translate_litellm_exception` (L59): `AuthenticationError`→Auth; `RateLimitError`→RateLimit (`retry_after = float(exc.retry_after)` attr if present/parsable); `Timeout`→Timeout; `BadRequestError` (incl. subclasses like ContextWindowExceeded)→Invalid; `ServiceUnavailableError|APIConnectionError`→Service; everything else (NotFound, PermissionDenied, InternalServerError, …) re-raised unchanged.
- `_translate_usage` (L93): dict or object; total defaults to prompt+completion only in object branch; no cached tokens.

### `LiteLLMProvider(model, *, api_key=None, api_base=None, aws_region=None, timeout=60.0, max_retries=3, return_raw=False, **default_kwargs)` (L146)
- `self.model = model` **verbatim** (no normalization; routing = LiteLLM's own `provider/model` parsing).
- `_call_kwargs = {"timeout": timeout, "num_retries": max_retries, api_key?, api_base?, "aws_region_name": aws_region?, **{k:v for default_kwargs if v is not None}}` — forwarded to every call (e.g. `api_version`, `vertex_project`, `vertex_location`).
- `complete` (L180): `litellm.acompletion(model, messages=model_dump(exclude_none), temperature, **call_kwargs, max_tokens?, stop?, timeout?)` (per-call timeout overrides). Always sends temperature (no reasoning-model branch). Completion: `content or ""`, `model=response.model` (fallback self.model), usage, finish_reason, raw (model_dump or dict fallback).
- `complete_structured` → always SAP.

### `LiteLLMEmbeddingProvider(model, *, dimensions=None, api_key, api_base, aws_region, timeout=60.0, max_retries=3, batch_size=100, **default_kwargs)` (L264)
- Dimensions explicit > table > `ValueError` (same text as OpenAI embedder). `dimensions` **not sent** to LiteLLM.
- `embed`: sequential batches → `litellm.aembedding(model, input=batch, **call_kwargs)`; data from `.data` or dict `["data"]`; sort by `index`; extract `embedding`.

## 14. `llm/adapters/instructor.py` — `InstructorProvider(model, **provider_kwargs)` (L55)

- StructuredExtractor only (no `complete`). Import of `instructor` at ctor → `ImportError("Instructor not installed. …[instructor]'")`. `async_client` kw → `TypeError("InstructorProvider no longer accepts an 'async_client' argument; …")`. Client = `instructor.from_provider(model, async_client=True, **provider_kwargs)`.
- `complete_structured`: `client.create(response_model, messages=model_dump(exclude_none), temperature, max_retries[, timeout])`. Errors **not translated**.

## 15. `llm/adapters/sentence_transformers.py` — `SentenceTransformersProvider`

`(model="BAAI/bge-small-en-v1.5", *, device=None, dimensions=None)` (L85)
- `self.model = model` verbatim (HF id, no prefix added/stripped — `sentence-transformers/all-MiniLM-L6-v2` passed whole to HF).
- `device`: explicit else `_auto_device()` (L39): `cuda` if `torch.cuda.is_available()`, `mps` if available **and** built, else `cpu`; torch missing/any error → `cpu`.
- Dimensions: explicit (not validated >0, not checked against loaded model) > table > `ValueError("Unknown sentence-transformers model dimensions for '<m>'. Pass dimensions=<positive-int> explicitly.")`.
- Lazily wraps `SentenceTransformerEmbedder(model_name=model, device)` → `SentenceTransformer(model_name)` **downloads from HF Hub on first use** if not cached (no revision pin, no hash check).
- `embed([])`→`[]`; `embed`→`embed_batch`; `embed_one`→`embed`.
- Tests: unknown model without dims → ValueError "Pass dimensions=<positive-int> explicitly"; explicit 384 accepted.

## 16. `embeddings/__init__.py`, `embeddings/base.py`

- Exports `BaseEmbedder, Embedder, OpenAIEmbedder, VertexAIEmbedder, BedrockEmbedder, SentenceTransformerEmbedder, EmbeddingProvider, adapt_to_embedding_provider`; Vertex/Bedrock/ST lazy via module `__getattr__`.
- `Embedder` Protocol (base L25): `dimensions` property, `embed(text)->vec`, `embed_batch(texts)->vecs`. `BaseEmbedder` ABC: default `embed_batch` = sequential `embed` per text.
- `adapt_to_embedding_provider(obj)` (L124): new-protocol → as-is; `Embedder` → `_EmbedderToProviderAdapter` (model = explicit or `embedder.model` or class name); else `TypeError`.
- `adapt_to_legacy_embedder(obj)` (L185): `Embedder` → as-is (checked **first**; a class with `embed`, `embed_batch`, `dimensions` matches); `EmbeddingProvider` → `_ProviderToEmbedderAdapter` (embed→embed_one, embed_batch→embed); else TypeError. Used by `MemoryClient._create_embedder`.

## 17. `embeddings/openai.py` — legacy `OpenAIEmbedder` (has the 8k truncation)

- Constants: `MODEL_MAX_INPUT_TOKENS` = 8192 for 3-small/3-large/ada-002; `_DEFAULT_MAX_INPUT_TOKENS=8192`; `_TOKEN_HEADROOM=192` → budget **8000 tokens** for every model (L27-38).
- `_truncate_to_tokens(text, model)` (L41): tokenizer = `tiktoken.encoding_for_model(model)` (3-small/large/ada → `cl100k_base`), `KeyError` → `tiktoken.get_encoding("cl100k_base")`. If tokens ≤ 8000 → unchanged; else WARNING `"embedding input exceeds token budget (%d tokens > %d budget) for model %s; truncating"` and return `enc.decode(toks[:8000])`. **Any** exception (tiktoken not installed — it is an undeclared optional dep) → char fallback: budget×4 = **32000 chars**, `text[:32000]` with WARNING `"embedding input exceeds char-estimate budget (%d chars > %d) for model %s (tiktoken unavailable); truncating"`. Logs counts + model only, not text.
- `OpenAIEmbedder(model="text-embedding-3-small", *, api_key=None, dimensions=None, batch_size=100)` (L84): dims explicit else table else 1536 (no error). Lazy `AsyncOpenAI(api_key=api_key)` only (SDK defaults: env `OPENAI_API_KEY`, 2 retries, 600 s timeout). Missing SDK → `EmbeddingError` with multi-line guidance (pins: mentions `pip install 'neo4j-agent-memory[openai]'`, `OPENAI_API_KEY`, `[sentence-transformers]`, `--embedding sentence-transformers/all-MiniLM-L6-v2`, `NAM_EMBEDDING=sentence-transformers/all-MiniLM-L6-v2`, docs URL `https://neo4j.com/labs/agent-memory/how-to/configure-embedding-provider/`).
- `embed(text)`: truncate → `create(input=text, model[, dimensions])` → usage recorded → `data[0].embedding`. Any error → `EmbeddingError(f"Failed to generate embedding: {e}")` (no ProviderError mapping).
- `embed_batch`: `[]` → `[]` before SDK check; truncate every item; sequential batches; sort by index; errors → `EmbeddingError("Failed to generate embeddings: …")`.
- Tests (test_openai.py): missing-SDK message contents; client constructed once, lazily, with only `api_key`; request `input`/`model`/`dimensions`; empty batch needs no SDK; char-fallback under/over budget + warning; unknown model uses default budget; real tiktoken truncates to ≤ 8000 tokens, unknown model falls back to cl100k_base, never longer than original.

## 18. `embeddings/bedrock.py` — legacy `BedrockEmbedder` (InvokeModel)

- `DEFAULT_BATCH_SIZE = 25`; `batch_size = min(batch_size, 25)` (test pins 100→25).
- ctor `(model="amazon.titan-embed-text-v2:0", *, region_name, profile_name, aws_access_key_id, aws_secret_access_key, batch_size=25, normalize=True)`; dims from legacy table, unknown → 1024.
- `_ensure_client` (L108): `boto3.Session(profile_name?)`; `session.client(service_name="bedrock-runtime", region_name?, keys only if **both** id and secret)`. Missing boto3 → `EmbeddingError("boto3 package not installed. …")`; init failure → `EmbeddingError("Failed to initialize Bedrock client: …")`.
- Request body (L152), by model prefix:
  - `amazon.titan*` → `{"inputText": text}` + `"normalize": true` if normalize.
  - `cohere*` → `{"texts":[text], "input_type":"search_document"}` (always document type, also for queries).
  - else → `{"inputText": text}`.
- `invoke_model(modelId, body=json, contentType="application/json", accept="application/json")` on default executor.
- Response (L182): titan → `["embedding"]`; cohere → `["embeddings"][0]`; else `embedding` or `embeddings[0]` or `EmbeddingError("Unknown response format: …keys")`.
- `embed_batch`: chunks of ≤25, each chunk embedded **one request per text concurrently** (`asyncio.gather`), chunks sequential. Errors → `EmbeddingError` (re-raise if type name contains "EmbeddingError").
- No dimension request param sent; no text truncation.

## 19. `embeddings/vertex_models.py` + `embeddings/vertex_ai.py` — legacy `VertexAIEmbedder`

vertex_models.py:
- `VERTEX_DEFAULT_EMBEDDING_MODEL = "gemini-embedding-001"`; `VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY = 768`.
- `VERTEX_EMBEDDING_MODELS` (native dims): `gemini-embedding-001` 3072, `text-embedding-005` 768, `text-multilingual-embedding-002` 768.
- `VERTEX_RETIRED_EMBEDDING_MODELS`: `text-embedding-004` → 2026-01-14; `textembedding-gecko`, `@001`, `@002`, `@003`, `textembedding-gecko-multilingual@001` → 2025-04-09.
- `VERTEX_MAX_BATCH_SIZE = 250`; `VERTEX_MODEL_MAX_BATCH = {"gemini-embedding-001": 1}`.

vertex_ai.py `VertexAIEmbedder(model="gemini-embedding-001", *, project_id=None, location="us-central1", credentials=None, batch_size=250, task_type="RETRIEVAL_DOCUMENT", output_dimensionality: int|None = 768)` (L109):
- Retired model → `EmbeddingError(f"Vertex AI embedding model '{m}' was retired by Google on {date} and no longer serves requests. Use one of: gemini-embedding-001, text-embedding-005, text-multilingual-embedding-002 (default: gemini-embedding-001).")` at construction.
- `output_dimensionality < 1` → `EmbeddingError("output_dimensionality must be a positive int or None, got …")`.
- `batch_size = max(1, min(batch_size, model_cap))`, cap = 1 for gemini-embedding-001 else 250.
- `dimensions` = `output_dimensionality` if set else native (unknown model → 768).
- Init (lazy, `asyncio.Lock` double-checked, runs on thread): try `vertexai` + `vertexai.language_models.TextEmbeddingModel` → `vertexai.init(project, location, credentials)` (process-global state) + `from_pretrained(model)`; ImportError → `google.genai.Client(vertexai=True, project, location, credentials)`; neither → `EmbeddingError("Vertex AI package not installed. …")`; failures → `EmbeddingError("Failed to initialize Vertex AI: …")`. Credentials = ADC when None.
- `_embed_sync`: genai → `models.embed_content(model, contents=list, config=EmbedContentConfig(task_type, output_dimensionality))`; legacy → `get_embeddings([TextEmbeddingInput(t, task_type)], output_dimensionality=?)` (kwarg omitted when None).
- `embed_batch`: sequential chunks via `asyncio.to_thread`; gemini → one request per text. Errors → `EmbeddingError`.
- Properties: `model`, `task_type`, `dimensions`, `output_dimensionality`.
- Tests pin: defaults, 768 default dims, native dims when None, invalid dims raise, retired ids raise with "retired" and "gemini-embedding-001", batch caps (500→250 / 500→1), 3 texts → 3 calls for gemini, chunking, error wrapping, genai fallback + its install hint.

## 20. `embeddings/sentence_transformers.py` — legacy `SentenceTransformerEmbedder`

- `preload()` (L24): imports `sentence_transformers` if spec exists (Windows DLL-lock workaround; call before event loop).
- `_ENCODE_LOCK = threading.Lock()` process-wide; `_encode` holds it around `model.encode(sentences, convert_to_numpy=True)` (MPS thread-safety; serializes all inference on all devices). No `normalize_embeddings`, no batch_size arg (ST default 32), no query/doc prefixes; truncation to the model's `max_seq_length` happens silently inside ST.
- `_embedding_dimension(model)`: `get_embedding_dimension()` else `get_sentence_embedding_dimension()`.
- ctor `(model_name="all-MiniLM-L6-v2", *, device="cpu")`. `_ensure_model`: missing package → `EmbeddingError`; `SentenceTransformer(model_name, device=device)`; sets dims from model.
- `dimensions`: loaded value else legacy table else 384.
- `embed`/`embed_batch`: model load **and** encode both on default executor (`run_in_executor`) so the loop isn't blocked; errors → `EmbeddingError("Failed to generate embedding(s): …")`; `[]` → `[]`.
- Tests: concurrent embeds never overlap `encode`; model load happens off the loop thread (both paths); preload no-op when absent / imports when present.

## 21. Retry / backoff / timeout summary

| Adapter | App-level retry | SDK retry | Default timeout | Per-call timeout |
|---|---|---|---|---|
| OpenAIProvider | none (SAP only for parse/validation) | SDK `max_retries=3` | 60 s; reasoning ≥600 s | forwarded |
| OpenAIEmbeddingProvider | none | SDK 3 | 60 s | n/a |
| OpenAIEmbedder (legacy) | none | SDK default (2) | SDK default (600 s) | n/a |
| AnthropicProvider | none | SDK 3 | 60 s | forwarded |
| BedrockProvider | none | botocore default | read_timeout 60 s | **ignored** |
| Bedrock/Vertex/ST embedders | none | botocore / Google defaults | none set | n/a |
| LiteLLM (chat/embed) | none | `num_retries=3` | 60 s | forwarded (chat) |
| SAP | `max_retries` (default 2) re-prompts on JSON/validation failure only; no delay | — | — | passes `timeout` |

No adapter honors `retry_after` itself; it's only surfaced on the error.

## 22. Batching summary

| Path | Batch | Concurrency |
|---|---|---|
| OpenAIEmbeddingProvider / OpenAIEmbedder | 100 texts/request (configurable, no cap) | sequential |
| LiteLLMEmbeddingProvider | 100 | sequential |
| BedrockEmbedder | ≤25 per chunk (hard cap), 1 text/request | concurrent within chunk |
| VertexAIEmbedder | ≤250 (gemini-embedding-001: 1) | sequential |
| SentenceTransformer | whole list in one `encode` | global lock |

## 23. Security-relevant observations

- **Credentials source**: explicit ctor args (`api_key`, AWS keys, Google `credentials`) else SDK defaults — OpenAI SDK: `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_ORG_ID`; Anthropic SDK: `ANTHROPIC_API_KEY`, `ANTHROPIC_BASE_URL`; boto3 chain: `AWS_ACCESS_KEY_ID/SECRET/SESSION_TOKEN`, `AWS_PROFILE`, `AWS_REGION/AWS_DEFAULT_REGION`, config files, IMDS; Google ADC (`GOOGLE_APPLICATION_CREDENTIALS`, gcloud, metadata server); LiteLLM: provider-specific env. Settings layer: `NAM_*` (pydantic-settings), `LLMConfig.api_key` / `EmbeddingConfig.api_key` are `SecretStr`, unwrapped with `get_secret_value()` right before adapter construction.
- Keys are held in plain instance attributes (`_api_key`, LiteLLM `_call_kwargs["api_key"]`); classes define no `__repr__`, so default repr doesn't print them. No key is ever logged or put in an error message by adapter code.
- **Error messages include provider response bodies**: translated errors use `str(sdk_exc)` (OpenAI/Anthropic: `"Error code: N - {body dict}"`; botocore: operation + server message; LiteLLM: provider message). Legacy embedders wrap as `f"Failed to generate embedding: {e}"`. Bodies can echo request fragments but not the key.
- `StructuredExtractionError` message embeds `str(last_exception)`; pydantic `ValidationError` str includes `input_value=` snippets of model output (can contain user data). `.last_attempts` holds full raw model outputs.
- **Logging**: no prompt/response text logged at INFO+. DEBUG: Anthropic/Bedrock log the ValidationError text (model output fragments) on tool-use fallback; factory logs model id. INFO: SAP logs attempt numbers + model class + exception type only. WARNING: Anthropic dropped temperature (value only); OpenAI truncation (token/char counts + model name); Vertex unknown-dims (model name).
- `Completion.raw` (full provider response) only when `return_raw=True`.
- `api_base` / `default_headers` / LiteLLM `**default_kwargs` are trusted config forwarded verbatim (endpoint redirection = config trust boundary).
- Sentence-transformers: arbitrary HF model id downloaded at first use, unpinned revision, no integrity check (ST may execute remote code only if `trust_remote_code`, which is not set → False).
- OpenAI strict schema: only top-level `additionalProperties:false`.
- No input size limits except OpenAI legacy truncation (8000 tokens / 32000 chars); no limit on batch count, message count, or response size. SAP conversation grows with each retry (bounded by `max_retries`).

## 24. Surprises / parity hazards

1. 8k truncation exists only in legacy `OpenAIEmbedder`; the factory path (`OpenAIEmbeddingProvider`) does not truncate → oversize input yields a 400 → `ProviderInvalidRequestError`.
2. Usage ledger is global, OpenAI-only, keyed by the API-reported dated model name.
3. `VertexAIEmbeddingProvider` default model (`text-embedding-004`) is retired → fails on first embed; defaults table is stale for Vertex; unknown Vertex models silently assume 768.
4. Bedrock & Vertex embedding adapters don't forward `dimensions` → declared vs actual mismatch possible; their errors are `EmbeddingError`, not `ProviderError`.
5. `ProviderRateLimitError.retry_after` is never set for Bedrock; OpenAI/Anthropic parse only numeric `Retry-After`.
6. 403 → `ProviderInvalidRequestError` on OpenAI/Anthropic, but Bedrock `AccessDeniedException` → `ProviderAuthError`; Bedrock `ExpiredTokenException` not mapped.
7. Anthropic demotes every system message after the first to `user` — SAP fallback prepends its own system, so the caller's system prompt becomes a user turn. Bedrock keeps all system blocks.
8. Tolerant parser: top-level array containing an object returns that object (docstring says list raises); trailing-comma regex not string-aware.
9. BedrockProvider ignores per-call `timeout`; `Completion.model` is the configured bare id (others use API-reported model).
10. OpenAI strict mode falls back to SAP on *any* non-auth/non-ratelimit 4xx (incl. 404 model-not-found), so a bad model id costs 2 failing requests before surfacing.
11. Anthropic never sends temperature (warns once if ≠ 0.0); OpenAI reasoning models (`gpt-5*`, `o1*`, `o3*`, `o4*`) send no temperature and `max_completion_tokens = max_tokens + 8192`, client timeout ≥ 600 s.
12. Bedrock Anthropic detection only `anthropic.` / `us.anthropic.`.
