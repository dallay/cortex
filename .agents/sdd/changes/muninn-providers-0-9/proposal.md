# Proposal: LLM and embedding providers of agent-memory 0.9.0 (E4)

## Intent

Make Muninn's LLM and embedding provider layer behave like agent-memory 0.9.0 (`4ea5fb21`): the
provider contracts, the error hierarchy, structured output, the token usage ledger, the
`from_provider` factory, the dimension table and the adapters for OpenAI, Anthropic, Amazon Bedrock,
Google Vertex AI, LiteLLM-compatible gateways and local sentence-transformers models.

Muninn already has a thin `LlmProvider::complete -> String`, an `Embedder` port, and the
`OpenAiChat`, `AnthropicChat`, `OpenAiEmbedder`, Ollama, MiniLM and hash providers. Upstream has
richer contracts (`Completion` with usage and finish reason, structured extraction, typed provider
errors), model-specific request rules (GPT-5/o-series, Anthropic system and temperature handling) and
two cloud providers Muninn lacks. `exploration.md` is the behavior catalog of the pinned reference,
with file and line references; this proposal cites it instead of repeating it.

## Scope

### In Scope

1. **Contracts** (`llm/protocol.py`, `llm/types.py`; catalog §2-3).
   - `ChatMessage` gains the `tool` role and the optional `name` and `tool_call_id`, omitted from the
     wire when unset.
   - `Usage` (`prompt_tokens`, `completion_tokens`, `total_tokens`, `cached_tokens`, `cost_usd`) and
     `Completion` (`content`, reported `model`, `usage`, `finish_reason`, opt-in `raw`).
   - A chat contract with `temperature`, `max_tokens`, `stop` and a per-call `timeout`, returning a
     `Completion`. The existing `complete -> String` used by extraction keeps working on top of it.
   - A structured contract: `complete_structured(messages, schema, temperature, max_retries, timeout)`
     that returns a value deserialized into the caller's type.
   - The embedding contract exposes `model` and `embed_one` next to `dimensions` and batch `embed`.
2. **Errors** (`llm/errors.py`; catalog §4).
   - Typed provider errors: auth, rate limit (with `retry_after`), timeout, invalid request, service,
     structured extraction (attempt count, validation messages) and embedding dimension mismatch (with
     expected and actual dimensions and the index name).
   - The per-adapter mapping from HTTP status and SDK errors follows upstream, including its known
     unevenness (403 is "invalid request" for OpenAI and Anthropic, "auth" for Bedrock).
   - `MemoryError::category()` keeps its stable strings; the new kinds map onto "provider error" and
     "embedding dimension mismatch".
3. **Structured output** (`llm/structured.py`; catalog §6).
   - `schema_aligned_extract`: the verbatim system prompt, `max_retries + 1` attempts, retry only on
     parse or validation failure with the verbatim retry prompts, no retry on provider errors.
   - The tolerant JSON parser with upstream's rules: fences, first-`{`-to-last-`}`, smart quotes,
     trailing commas, and the top-level `[{...}]` quirk. Rust rejects `NaN`/`Infinity`; documented.
   - Validation is deserialization into the caller's type against a caller-supplied JSON Schema. No
     schema-derivation or schema-validation crate is added.
4. **Usage ledger** (`llm/usage.py`; catalog §5).
   - `record`, `record_response`, `snapshot`, `since` and `reset` with the upstream fields and
     semantics, keyed by the provider-reported model.
   - **Per client, not process-wide** (user decision): each `MemoryClient` owns its ledger, exposed as
     `client.usage()`. Documented divergence.
   - Only the OpenAI paths record, as upstream.
5. **Defaults and factory** (`llm/defaults.py`, `llm/factory.py`; catalog §7-8).
   - The 38-entry model→dimensions table and `lookup_embedding_dimensions` with its three lookup rules.
   - `from_provider(model, kind, prefer_litellm, options)`: bare-name defaulting, Hugging Face id
     detection with the 19 known prefixes, native-then-LiteLLM routing. A provider compiled out
     returns an error that names the cargo feature, in place of upstream's `pip install` hint.
6. **OpenAI adapter** (`llm/adapters/openai.py`; catalog §9).
   - Reasoning models (`gpt-5`, `o1`, `o3`, `o4` prefixes): no temperature,
     `max_completion_tokens = max_tokens + 8192`, client timeout at least 600 s; 60 s otherwise.
   - Structured output tries strict `json_schema` first and falls back to `schema_aligned_extract` on an
     invalid-request error or a parse failure.
   - `OpenAIEmbeddingProvider`: batch size 100, optional `dimensions`, usage recording.
   - The existing `OpenAiChat` and `OpenAiEmbedder` become these adapters.
7. **Anthropic adapter** (`llm/adapters/anthropic.py`; catalog §10).
   - Never sends temperature (one warning when it is not 0).
   - Only the first system message becomes the top-level `system`; later ones become user messages.
   - `default_max_tokens = 4096`; `cache_system` adds an ephemeral `cache_control` marker.
   - Structured output forces a tool call named `submit_extraction`.
   - Errors no longer carry the provider's response body (today's `AnthropicChat` does).
8. **Amazon Bedrock** (`llm/adapters/bedrock.py`, `embeddings/bedrock.py`; catalog §11, §18).
   - Chat through Converse; forced tool use for structured output only on `anthropic.` and
     `us.anthropic.` model ids, `schema_aligned_extract` otherwise.
   - Embeddings through InvokeModel for Titan v1/v2 and Cohere v3, batch 25, `normalize`.
   - **Official SDK crates behind the `bedrock` cargo feature, off by default** (user decision).
     Credentials only from the AWS default chain (environment, profile, IAM role); region and profile
     are configuration, keys are not.
9. **Google Vertex AI** (`llm/adapters/vertex_ai.py`, `embeddings/vertex_ai.py`,
   `embeddings/vertex_models.py`; catalog §12, §19).
   - Native embeddings with the upstream model table and task types.
   - Upstream routes Vertex LLMs through LiteLLM; Muninn routes them through Vertex's
     OpenAI-compatible chat endpoint with a Google access token, so no LiteLLM is needed.
   - **Official Google auth crate behind the `vertex` cargo feature, off by default** (user decision).
     Credentials only from Application Default Credentials.
10. **LiteLLM** (`llm/adapters/litellm.py`; catalog §13).
    - LiteLLM is a Python library. Muninn's equivalent is an OpenAI-compatible gateway (the LiteLLM
      proxy, Rook, Ollama): the `litellm/` route and the factory's fallback need an explicit
      `api_base`. Documented divergence.
11. **Instructor** (`llm/adapters/instructor.py`; catalog §14).
    - Instructor is a Python structured-output wrapper. Its behavior is `complete_structured` on the
      wrapped provider; `instructor/` resolves to that. Rows that only describe Python packaging are
      `no_aplica`.
12. **Local sentence-transformers** (`llm/adapters/sentence_transformers.py`,
    `embeddings/sentence_transformers.py`; catalog §15, §20).
    - The Candle loader generalizes from the pinned MiniLM bundle to any BERT-family
      sentence-transformers model in a local directory with a hash manifest (pooling and normalization
      read from the bundle).
    - **No download from the Hugging Face hub** (user decision); the operator fetches the model.
      Documented divergence.
13. **Legacy embedders** (`embeddings/base.py`, `embeddings/openai.py`; catalog §16-17).
    - The legacy OpenAI embedder's input truncation, using upstream's no-tiktoken path (32,000
      characters). No tokenizer dependency is added; documented.
    - The legacy unknown-model dimension fallbacks (OpenAI 1536, Bedrock 1024, sentence-transformers
      384).
14. **SDK and binary wiring.**
    - `NAM_LLM` and `NAM_EMBEDDING` accept upstream's `provider/model` strings and resolve through
      `from_provider`; the legacy `provider` + `model` settings keep working.
    - `client.usage()`; the extraction and enrichment paths use the new contracts unchanged.
15. **Parity overlay.** Record the E4 rows (about 113) with their tests, the divergences above and the
    rows that stay open.

### Out of Scope

- Streaming completions (upstream has none in this layer).
- `cost_usd` computation (no upstream adapter sets it).
- Hub download for local models, and any tokenizer-exact truncation.
- Distillation, judges and context assembly that consume these providers (E5, E6, E8).

## Approach

Contracts and errors go in `muninn-core` (no new dependencies). Adapters, the structured extractor,
the dimension table and the factory go in `muninn-providers`, with Bedrock and Vertex behind their own
features so a default build pulls no cloud SDK. The usage ledger is a small `Arc`-shared type owned by
the client and passed to the adapters that record. TDD throughout: adapter request shapes and error
mapping against local mock HTTP servers; Bedrock and Vertex against SDK-level fakes; real cloud calls
are not part of CI.

## Risks

- **New dependencies** (AWS SDK, Google auth): large transitive trees. Mitigation: optional features,
  the 14-day Cargo cooldown, `cargo audit`, and Bazel inventory updates.
- **Contract change in `muninn-core`**: every `LlmProvider` implementation (three test doubles,
  extraction, enrichment) moves to the new contract. Mitigation: keep `complete -> String` as a
  provided adapter over the new method.
- **Fidelity hazards from upstream** (catalog §24): retired Vertex default model, declared versus real
  Bedrock/Vertex dimensions, uneven error mapping. Muninn matches upstream where it is observable and
  documents each case; it does not silently "fix" parity.
- **Security**: provider response bodies and raw model outputs stay out of error messages and logs;
  the raw attempts of a structured failure are available on the error value only.

## Success Criteria

- Every E4 row is `implementado` with a test, `parcial` or `no_aplica` with a reason, or open with the
  epic that owns it; the parity gate does not regress.
- Default builds compile no AWS or Google crate; the `bedrock` and `vertex` features build and test.
- No API key, response body or raw model output appears in an error message or log line.
