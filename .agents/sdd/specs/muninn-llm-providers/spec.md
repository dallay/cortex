# Muninn LLM Providers Specification

## Purpose

Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/llm/` (`protocol.py`, `types.py`,
`errors.py`, `structured.py`, `usage.py`, `defaults.py`, `factory.py`, `adapters/openai.py`,
`adapters/anthropic.py`, `adapters/litellm.py`, `adapters/instructor.py`). Section numbers (§) refer to
`.agents/sdd/changes/archive/2027-01-01-muninn-providers-0-9/exploration.md`.

This is a new capability. Cloud adapters are in `muninn-cloud-providers`; embedding adapters are in
`muninn-embedding-providers`.

## Requirements

### Requirement: Chat message, usage and completion types

`ChatMessage` MUST carry a role from the closed set `system`, `user`, `assistant` and `tool`, a text
`content`, and the optional `name` and `tool_call_id`. An unset `name` or `tool_call_id` MUST be omitted
from every serialized request, not sent as `null`. A role outside the set MUST NOT be representable.

`Usage` MUST carry `prompt_tokens`, `completion_tokens`, `total_tokens` and `cached_tokens` (unsigned,
default 0) and `cost_usd` (optional, default unset). No adapter sets `cost_usd`.

`Completion` MUST carry `content`, the provider-reported `model`, an optional `usage`, an optional
provider-native `finish_reason`, and an optional `raw` response that is present only when the adapter
was configured to return it.

#### Scenario: Optional message fields stay off the wire

- GIVEN `ChatMessage::user("hi")` with no name and no tool call id
- WHEN it is serialized to JSON
- THEN the object is `{"role": "user", "content": "hi"}`

#### Scenario: Tool messages keep their identifiers

- GIVEN a `tool` message with `tool_call_id = "call_1"` and `name = "lookup"`
- WHEN it is serialized
- THEN the object has `role: "tool"`, `tool_call_id: "call_1"` and `name: "lookup"`

#### Scenario: Raw response is opt-in

- GIVEN an adapter built without `return_raw`
- WHEN a completion succeeds
- THEN `Completion.raw` is unset

### Requirement: Chat contract with a legacy text method

`LlmProvider` MUST expose:

- `model()`, the canonical `provider/model` name (`"unknown"` when an implementation does not set one);
- `chat(messages, options)`, upstream's `complete`, returning a `Completion`. `options` carries
  `temperature` (default 0.0), `max_tokens` (optional), `stop` (optional list), a per-call `timeout`
  (optional) and the Muninn `json_object` hint;
- `complete(messages, options)`, a provided method that returns `chat(...)`'s `content`, so existing
  callers keep a `String` result;
- `as_structured()`, a provided capability query that returns no structured extractor unless the
  adapter offers one.

Implementations MUST be safe to share across tasks and MUST translate transport and HTTP failures into
the typed provider errors of this spec.

#### Scenario: The legacy text method delegates to chat

- GIVEN a provider whose `chat` returns a completion with content `"{\"ok\":true}"`
- WHEN a caller uses `complete`
- THEN it receives `"{\"ok\":true}"` and `chat` ran exactly once

#### Scenario: Extraction keeps working on the new contract

- GIVEN `LlmEntityExtractor` over a provider that only implements `chat`
- WHEN it extracts from a text whose reply is a valid extraction payload
- THEN the extraction result is the same as before the contract change

#### Scenario: Plain providers are not structured extractors

- GIVEN a test double that implements only `chat`
- WHEN `as_structured()` is called
- THEN it returns none

### Requirement: Structured extraction contract

`StructuredExtractor` MUST accept messages, a caller-supplied JSON Schema with a schema name,
`temperature` (default 0.0), `max_retries` (default 2, retries after the first attempt) and an optional
`timeout`, and return a JSON value that the caller's validator accepted. A generic helper
`complete_structured::<T>` MUST validate by deserializing into `T` and return the `T`. No
schema-derivation or schema-validation crate is added. Upstream's negative `max_retries` is not
representable (`max_retries` is unsigned).

#### Scenario: Typed result

- GIVEN a structured extractor that returns `{"name": "Ada", "age": 36}` and a target type with
  `name: String` and `age: u32`
- WHEN `complete_structured::<Person>` runs
- THEN it returns `Person { name: "Ada", age: 36 }`

### Requirement: Typed provider errors

Provider failures MUST be typed with one of the kinds `auth`, `rate_limit` (with an optional
`retry_after`), `timeout`, `invalid_request`, `service` and `structured_extraction` (with the attempt
count, the raw text of every attempt and the validation messages). An embedding dimension mismatch MUST
carry the expected and actual dimensions and the index name. A provider failure that no adapter table
classifies MUST remain an unclassified provider error, as upstream re-raises it unchanged.

`MemoryError::category()` MUST keep its stable strings: every provider kind maps to `"provider error"`
and the dimension mismatch maps to `"embedding dimension mismatch"`.

`retry_after` MUST be parsed only from a numeric `Retry-After` header value in seconds. An HTTP-date, a
negative or non-finite value, or `retry-after-ms` MUST leave it unset. The OpenAI, Anthropic and gateway
adapters MUST wait a numeric `Retry-After` of at most 60 seconds before their next retry (Q-1, task 2.12);
a longer or missing value falls back to the computed backoff. Other adapters do not sleep on it.

#### Scenario: Rate limit with a numeric Retry-After

- GIVEN an HTTP 429 response with `Retry-After: 2.5`
- WHEN an OpenAI or Anthropic adapter maps it
- THEN the error kind is `rate_limit` with `retry_after` 2.5 seconds and the category is
  `"provider error"`

#### Scenario: HTTP-date Retry-After is ignored

- GIVEN an HTTP 429 response with `Retry-After: Wed, 21 Oct 2026 07:28:00 GMT`
- WHEN it is mapped
- THEN the kind is `rate_limit` and `retry_after` is unset

#### Scenario: Dimension mismatch carries its fields

- GIVEN an embedder of 384 dimensions and a vector index `message_embedding_idx` of 1536
- WHEN the mismatch error is built
- THEN it exposes expected 1536, actual 384 and the index name, and its category is
  `"embedding dimension mismatch"`

### Requirement: Errors and logs never carry secrets, bodies or model output

No error message (`Display`) and no log line produced by this layer MAY contain an API key, an
authorization header, a provider response body, a prompt, or raw model output. The raw attempts and
validation messages of a structured failure MUST be available on the error value only. `Debug` output of
every adapter MUST NOT contain its key. Logs MAY contain counts, model names, attempt numbers, schema
names, error kinds and HTTP status codes.

#### Scenario: A failed request does not echo the body

- GIVEN a provider that answers HTTP 400 with the body `{"error": "bad input sk-test-SECRET echo"}`
- WHEN an OpenAI, Anthropic or gateway adapter maps the failure
- THEN the error message contains neither `sk-test-SECRET` nor `echo`, and names the status

#### Scenario: Structured failure keeps raw output off the message

- GIVEN three unparseable model replies containing the text `private-user-data`
- WHEN schema-aligned extraction gives up
- THEN the error's `Display` does not contain `private-user-data`, and its attempts hold the three replies

#### Scenario: Debug output redacts the key

- GIVEN an OpenAI adapter with key `sk-test-SECRET`
- WHEN it is formatted with `{:?}`
- THEN the output does not contain `sk-test-SECRET`

### Requirement: Schema-aligned extraction

`schema_aligned_extract(provider, messages, schema, options)` MUST:

- prepend one system message built from upstream's `SYSTEM_TEMPLATE` verbatim, with the schema
  pretty-printed with an indent of 2, followed by the caller's messages unchanged;
- call `chat` at most `max_retries + 1` times, passing `temperature` and `timeout` and no `max_tokens`
  or `stop`;
- parse each reply with the tolerant parser, then validate it;
- on a parse or validation failure that is not the last attempt, append the failed reply as an
  `assistant` message and upstream's retry prompt as a `user` message, so the conversation grows;
- never retry on a provider error, which propagates at once;
- after the last failure, fail with `structured_extraction` whose message is
  `Failed to produce valid {Name} after {N} attempts.` plus the failure kind, with every attempt recorded.

The retry prompts MUST be upstream's verbatim texts (validation and invalid-JSON variants, with the em
dash). The validation variant lists one `- {path}: {message}` line per issue, or `(no details available)`
when there is none. Serde reports one issue without a JSON path, so the line uses `$` as its path.
Retry logging MUST be at info level and carry only the attempt number, the retry limit, the schema name
and the failure kind.

#### Scenario: Success on the first reply

- GIVEN a provider whose first reply is a valid object
- WHEN schema-aligned extraction runs with `max_retries = 2`
- THEN `chat` runs once and the first message sent is the system template containing the schema

#### Scenario: A validation failure is retried with feedback

- GIVEN a first reply missing the required field `age` and a valid second reply
- WHEN schema-aligned extraction runs
- THEN `chat` runs twice, the second call ends with an assistant message holding the first reply and a
  user message containing `failed schema validation`, `age` and the schema name, and the result is valid

#### Scenario: Exhausted retries

- GIVEN three invalid replies and `max_retries = 2`
- WHEN schema-aligned extraction runs
- THEN it fails with `structured_extraction` recording 3 attempts

#### Scenario: Zero retries

- GIVEN `max_retries = 0` and an invalid reply
- WHEN schema-aligned extraction runs
- THEN `chat` runs exactly once before the error

#### Scenario: Provider errors are not retried

- GIVEN a provider whose first call fails with `rate_limit`
- WHEN schema-aligned extraction runs
- THEN the `rate_limit` error propagates and `chat` ran once

### Requirement: Tolerant JSON parser

The tolerant parser MUST, in order:

1. trim the text;
2. when it contains a triple backtick, take the content of the first fence with an optional `json` or
   `JSON` tag (other language tags stay in the captured text);
3. return the value when the text parses as a JSON object;
4. otherwise take the span from the first `{` to the last `}`, failing with "no JSON object found in
   response" when there is none;
5. replace the curly double quotes U+201C and U+201D with `"` and the curly single quotes U+2018 and
   U+2019 with `'`;
6. remove every comma followed only by whitespace and `}` or `]`, without regard to string literals;
7. parse again and fail unless the result is an object.

A top-level array that contains an object therefore yields that object (upstream quirk). `NaN`,
`Infinity` and `-Infinity` MUST be rejected (serde_json, documented divergence from Python `json`).

#### Scenario: Fenced JSON with a reasoning prefix

- GIVEN ``Thinking... ```json {"a": 1} ``` ``
- WHEN the parser runs
- THEN it returns `{"a": 1}`

#### Scenario: Smart quotes and trailing commas

- GIVEN `Result: {“a”: [1, 2,], }`
- WHEN the parser runs
- THEN it returns `{"a": [1, 2]}`

#### Scenario: Array quirk and scalar arrays

- GIVEN `[{"a": 1}]` and `[1, 2, 3]`
- WHEN the parser runs on each
- THEN the first returns `{"a": 1}` and the second fails with "no JSON object found in response"

#### Scenario: Truncated JSON fails

- GIVEN `{"a": 1`
- WHEN the parser runs
- THEN it fails with a parse error

### Requirement: Per-client usage ledger

A `UsageLedger` MUST keep, per provider-reported model, the counters `requests`, `input_tokens`,
`cached_tokens`, `output_tokens` and `reasoning_tokens`, with upstream's operations:

- `record(model, input, cached, output, reasoning, requests = 1)` adds to the model's row;
- `record_response(model, usage)` reads an OpenAI-shaped usage: `prompt_tokens` → input,
  `prompt_tokens_details.cached_tokens` → cached, `completion_tokens` → output,
  `completion_tokens_details.reasoning_tokens` → reasoning; every missing value counts 0; an absent usage
  records one request with no tokens. Reasoning tokens stay inside output and are also counted apart;
- `snapshot()` returns a copy;
- `since(before)` returns, for each model currently recorded, the per-field difference against
  `before`, including only models with a non-zero difference; models only in `before` are ignored;
- `reset()` clears it.

The ledger MUST be owned per `MemoryClient`, not process-wide (user decision, documented divergence), and
safe to share across tasks. Only the OpenAI chat, OpenAI strict structured and OpenAI embedding paths,
including the legacy OpenAI embedder, record, as upstream. The key is the model the response reports,
falling back to the configured bare model.

#### Scenario: Two chat calls aggregate

- GIVEN two OpenAI chat responses for `gpt-5-mini` with usage 5 prompt and 3 completion tokens each
- WHEN both are recorded
- THEN the snapshot is `{"gpt-5-mini": {requests: 2, input_tokens: 10, cached_tokens: 0,
  output_tokens: 6, reasoning_tokens: 0}}`

#### Scenario: A response without usage still counts

- GIVEN an embedding response with no usage object
- WHEN it is recorded
- THEN the model's `requests` is 1 and every token count is 0

#### Scenario: Since an unchanged snapshot is empty

- GIVEN a snapshot taken now
- WHEN `since(snapshot)` runs without further calls
- THEN it returns an empty map

#### Scenario: Two clients do not share counters

- GIVEN two `MemoryClient` values in one process, each with an OpenAI chat provider
- WHEN only the first makes a call
- THEN the first client's `usage()` has one request and the second client's is empty

#### Scenario: Non-OpenAI adapters do not record

- GIVEN an Anthropic provider sharing a client's ledger
- WHEN it completes a chat
- THEN the ledger stays empty

### Requirement: Embedding dimension table

The providers crate MUST carry upstream's 38-entry `EMBEDDING_DIMENSIONS` table verbatim (§7).
`lookup_embedding_dimensions(model)` MUST:

1. return the exact entry;
2. for a name without `/`, return the first entry, in table order, whose key ends with `/` plus the name;
3. for a name with `/` and no exact entry, look up the name without its first segment.

It returns none otherwise. The stale Vertex entries and the missing `gemini-embedding-001` are kept as
upstream has them (documented hazard).

#### Scenario: Prefixed, bare and nested names

- GIVEN `openai/text-embedding-3-small`, `all-MiniLM-L6-v2` and `foo/BAAI/bge-small-en-v1.5`
- WHEN each is looked up
- THEN the results are 1536, 384 and 384

#### Scenario: Unknown names

- GIVEN `vendor-x/unknown-v9` and `vertex_ai/gemini-embedding-001`
- WHEN each is looked up
- THEN both return none

### Requirement: Provider factory

`from_provider(model, kind, prefer_litellm, options)` MUST resolve as upstream (§8):

1. without `/`: kind `llm` becomes `openai/<model>`; kind `embedding` becomes `openai/<model>` when the
   name starts with `text-embedding-` or `embedding-`, and otherwise routes to sentence-transformers with
   the name unchanged;
2. kind `embedding` with a Hugging Face id routes to sentence-transformers. An id looks like Hugging Face
   when it has `/` and its first segment is none of the 19 known provider prefixes (`openai`,
   `anthropic`, `bedrock`, `vertex_ai`, `gemini`, `azure`, `cohere`, `mistral`, `groq`, `together_ai`,
   `ollama`, `openrouter`, `voyage`, `deepseek`, `fireworks_ai`, `perplexity`, `replicate`, `anyscale`,
   `palm`);
3. unless `prefer_litellm`, a native adapter is used: LLM `openai`, `anthropic`, `bedrock` and (Muninn)
   `vertex_ai`; embedding `openai`, `sentence-transformers`, `vertex_ai` and `bedrock`;
4. otherwise the OpenAI-compatible gateway adapter is used with the full prefixed model, which requires
   an explicit `api_base` (documented divergence: no LiteLLM library);
5. when no route is available, it fails with `No {kind} adapter available for provider '{prefix}'.`
   followed by the remedy. A native provider compiled out names its cargo feature (`bedrock`, `vertex`
   or `local-bert`) in place of upstream's `pip install` hint; a missing gateway names `api_base`.

The prefix `instructor/` MUST resolve to the structured-only wrapper of the remaining model. Options are
a typed struct, so an unknown option is a compile error and an invalid kind is not representable
(upstream `TypeError` and `ValueError`). Each route MUST log the model id at debug level.

#### Scenario: Bare LLM name defaults to OpenAI

- GIVEN `gpt-4o-mini` with kind `llm`
- WHEN the factory resolves it
- THEN it returns the OpenAI adapter with `model() == "openai/gpt-4o-mini"`

#### Scenario: Embedding name routing

- GIVEN `text-embedding-3-large`, `all-MiniLM-L6-v2` and `BAAI/bge-small-en-v1.5` with kind `embedding`
- WHEN the factory resolves each
- THEN the first routes to OpenAI and the other two to sentence-transformers

#### Scenario: Unknown prefix goes to the gateway

- GIVEN `groq/llama-3.1-8b` with kind `llm` and an `api_base`
- WHEN the factory resolves it
- THEN it returns the gateway adapter with `model() == "groq/llama-3.1-8b"`

#### Scenario: prefer_litellm overrides native routing

- GIVEN `openai/gpt-4o-mini`, `prefer_litellm = true` and an `api_base`
- WHEN the factory resolves it
- THEN it returns the gateway adapter

#### Scenario: No gateway configured

- GIVEN `groq/llama-3.1-8b` with kind `llm` and no `api_base`
- WHEN the factory resolves it
- THEN it fails with `No llm adapter available for provider 'groq'.` and the message names `api_base`

#### Scenario: Provider compiled out

- GIVEN a build without the `bedrock` feature
- WHEN the factory resolves `bedrock/amazon.titan-embed-text-v2:0` with kind `embedding` and no
  `api_base`
- THEN it fails with a configuration error that names the `bedrock` cargo feature and contains no
  `pip install`

### Requirement: OpenAI chat adapter

The OpenAI adapter (today's `OpenAiChat`) MUST:

- report `model()` as `openai/<bare>` and send the bare name;
- treat a bare model starting with `gpt-5`, `o1`, `o3` or `o4` as a reasoning model
  (`is_reasoning_model`, plain prefix match): send no `temperature`, send
  `max_completion_tokens = max_tokens + 8192` only when `max_tokens` is set, and use a client timeout of
  at least 600 seconds;
- for other models send `temperature` and, when set, `max_tokens`, with a default client timeout of
  60 seconds;
- send `stop` when given, apply a per-call `timeout` unclamped, send `response_format: json_object` when
  the Muninn `json_object` hint is set, and send the configured organization as `OpenAI-Organization`;
- return `choices[0].message.content` (empty when null), the reported `model`, `finish_reason` and usage
  (`cached_tokens` from `prompt_tokens_details`), and record usage in the ledger;
- map failures: 401 → auth; 429 → rate limit; timeout → timeout; 400 → invalid request; connection
  failure → service; any other status ≥ 500 → service; any other status (403, 404, 409, 422…) → invalid
  request.

#### Scenario: Reasoning model request shape

- GIVEN model `gpt-5-mini` and `max_tokens = 260`
- WHEN `chat` runs against a mock server
- THEN the body has no `temperature` and no `max_tokens`, has `max_completion_tokens` 8452, and the
  client timeout is at least 600 seconds

#### Scenario: Standard model request shape

- GIVEN model `gpt-4o-mini`, `temperature = 0.0` and `max_tokens = 260`
- WHEN `chat` runs
- THEN the body has `temperature` 0.0 and `max_tokens` 260 and the client timeout is 60 seconds

#### Scenario: 403 is an invalid request

- GIVEN a mock answering HTTP 403
- WHEN `chat` runs
- THEN the error kind is `invalid_request`

### Requirement: OpenAI structured output

The OpenAI adapter MUST first send a strict `json_schema` request: `response_format` with the schema
name, `strict: true` and the schema, where a top-level `type: object` gets `additionalProperties: false`
unless set (top level only), with `temperature` handled as for chat and no `max_tokens`. It records
usage. The reply is parsed with plain JSON (not the tolerant parser) and validated. On an
`invalid_request` error, a parse failure or a validation failure, it MUST fall back to schema-aligned
extraction with the same `max_retries`. Other errors propagate. The worst case is one strict call plus
`max_retries + 1` fallback calls.

#### Scenario: Strict mode request

- GIVEN a schema named `Person`
- WHEN structured extraction runs on `gpt-4o-mini`
- THEN the first request has `response_format.type == "json_schema"`,
  `json_schema.name == "Person"`, `json_schema.strict == true` and top-level
  `additionalProperties == false`

#### Scenario: Fallback after a 400

- GIVEN a mock that answers the strict request with HTTP 400 and the next request with a valid object
- WHEN structured extraction runs
- THEN two requests are made, the second starts with the schema-aligned system template, and the
  result is valid

#### Scenario: Auth errors do not fall back

- GIVEN a mock that answers the strict request with HTTP 401
- WHEN structured extraction runs
- THEN it fails with `auth` after one request

### Requirement: Anthropic adapter

The Anthropic adapter (today's `AnthropicChat`) MUST:

- report `model()` as `anthropic/<bare>`;
- never send `temperature`, and log one process-wide warning, with the value only, the first time a
  non-zero temperature is requested;
- lift only the first `system` message to the top-level `system` field; later `system` and all `tool`
  messages become `user` messages, dropping `name` and `tool_call_id`, with no merging of turns;
- send `max_tokens` as the requested value or `default_max_tokens` (4096), `stop_sequences` when given,
  and the per-call timeout, with a default client timeout of 60 seconds;
- with `cache_system`, send `system` as one text block carrying `cache_control: {type: ephemeral}`;
- ignore the `json_object` hint (the Messages API has no such field);
- return the concatenation of every `text` block, the reported `model`, `stop_reason` as the finish
  reason and usage (`input_tokens`, `output_tokens`, their sum, `cache_read_input_tokens` as cached);
- map failures with the OpenAI table (403 and 404 → invalid request; 529 → service);
- not record usage.

Structured output MUST force a tool call: a tool named `submit_extraction` with the description
`Submit a structured extraction matching the {Name} schema.` and the schema as `input_schema`,
`tool_choice: {type: tool, name: submit_extraction}`, `max_tokens = default_max_tokens`. The first
`tool_use` block's input is validated; a validation failure or a reply without `tool_use` falls back to
schema-aligned extraction. The tool path itself does not retry. Validation text MUST NOT be logged.

#### Scenario: System lifting and no sampling parameters

- GIVEN messages `system("a")`, `user("hi")`, `system("b")`, `max_tokens = 64` and `stop = ["END"]`
- WHEN `chat` runs against a mock
- THEN the body has `system: "a"`, messages `[{"role":"user","content":"hi"},
  {"role":"user","content":"b"}]`, `max_tokens` 64, `stop_sequences` `["END"]`, and no `temperature`,
  `top_p` or `top_k`

#### Scenario: Temperature warning once

- GIVEN two calls with temperature 0.7 and one with 0.0
- WHEN they run
- THEN exactly one warning is logged and it contains `0.7` and no message text

#### Scenario: Forced tool use

- GIVEN a schema named `Person`
- WHEN structured extraction runs
- THEN the request has the `submit_extraction` tool and `tool_choice` naming it, and a valid `tool_use`
  input is returned without a second request

### Requirement: OpenAI-compatible gateway adapter (LiteLLM)

The gateway adapter MUST call an OpenAI-compatible endpoint at an explicit `api_base` (LiteLLM proxy,
Rook, Ollama). It MUST:

- keep `model()` verbatim and send it verbatim;
- always send `temperature`, with no reasoning-model branch, plus `max_tokens`, `stop` and the per-call
  timeout when given, and a default timeout of 60 seconds;
- return content (empty when null), the reported model or the configured one, usage without cached
  tokens, and `finish_reason`;
- answer structured requests only through schema-aligned extraction;
- map failures like LiteLLM: 401 → auth; 429 → rate limit with `retry_after`; timeout → timeout; 400 →
  invalid request; 503 and connection failures → service; every other status (403, 404, 500…) stays
  an unclassified provider error;
- for embeddings, send batches of 100 in order, sort by `index`, never send `dimensions`, and take
  dimensions from the explicit value, else the table, else fail with upstream's message.

#### Scenario: Temperature always sent

- GIVEN model `openai/gpt-5-mini` through the gateway
- WHEN `chat` runs
- THEN the body has `temperature` and `model == "openai/gpt-5-mini"`

#### Scenario: 500 stays unclassified

- GIVEN a gateway answering HTTP 500
- WHEN `chat` runs
- THEN the error is an unclassified provider error, not `service`

### Requirement: Structured-only wrapper (Instructor)

`instructor/<model>` MUST build a structured extractor over the provider that `<model>` resolves to, and
MUST delegate `complete_structured` to that provider's native structured path. It MUST NOT expose chat.
Python packaging behavior (the `instructor` import check and the `async_client` rejection) is not
applicable.

#### Scenario: Delegation

- GIVEN `instructor/openai/gpt-4o-mini`
- WHEN structured extraction runs against a mock
- THEN the request is the OpenAI strict `json_schema` request
