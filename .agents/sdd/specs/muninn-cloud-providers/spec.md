# Muninn Cloud Providers Specification

## Purpose

Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/llm/adapters/bedrock.py`,
`llm/adapters/vertex_ai.py`, `embeddings/bedrock.py`, `embeddings/vertex_ai.py` and
`embeddings/vertex_models.py`. Section numbers (§) refer to
`.agents/sdd/changes/archive/2027-01-01-muninn-providers-0-9/exploration.md`.

This is a new capability. Contracts, errors, the factory and schema-aligned extraction are in
`muninn-llm-providers`.

## Requirements

### Requirement: Cloud providers are opt-in cargo features

Amazon Bedrock MUST compile only with the `muninn-providers` cargo feature `bedrock`, and Google Vertex
AI only with `vertex`. Both MUST be off by default, so a default build compiles no AWS and no Google
crate. The SDK and the `muninn` binary MUST forward both features. When a feature is off, every path
that would build the provider (factory, SDK settings, binary flags) MUST fail with a configuration error
that names the feature.

#### Scenario: Default build has no cloud crates

- GIVEN `cargo tree -p muninn-providers -e normal` on a default build
- WHEN its output is inspected
- THEN it contains no AWS SDK crate (`aws-config`, `aws-sdk-*`, `aws-smithy-*`, `aws-runtime`, `aws-types`,
  `aws-sigv4`, `aws-credential-types`) and no `google-cloud-` crate; `aws-lc-rs`, the TLS backend of
  `reqwest`, is not an AWS SDK crate

#### Scenario: Vertex settings without the feature

- GIVEN a build without `vertex` and `NAM_EMBEDDING__PROVIDER=vertex_ai`
- WHEN the SDK builds the embedder
- THEN it fails with `SdkError::Configuration` naming the `vertex` feature

### Requirement: Cloud credentials come only from standard chains

Bedrock MUST take credentials only from the AWS default chain (environment, shared profile, web identity,
container and instance roles). The region and the profile name MUST be configuration; access keys MUST
NOT be accepted as settings or adapter options (documented divergence from upstream's
`aws_access_key_id` and `aws_secret_access_key` arguments). Vertex MUST take credentials only from
Google Application Default Credentials, with the `cloud-platform` scope; an explicit credentials object
is not accepted. Vertex MUST require an explicit project id (documented divergence from upstream's ADC
project fallback). No credential, token or signature MAY appear in an error, a log line or `Debug`
output, and a credential-chain failure MUST be an `auth` error that does not include file paths.

#### Scenario: Missing Google credentials

- GIVEN a Vertex embedder and an environment with no ADC source
- WHEN the first request needs a token
- THEN it fails with `auth` and the message names Application Default Credentials without any path

#### Scenario: Keys are not configuration

- GIVEN `NAM_EMBEDDING__AWS_ACCESS_KEY_ID=x`
- WHEN the settings are read
- THEN it fails with `SdkError::Configuration` naming the variable

### Requirement: Bedrock chat through Converse

The Bedrock chat adapter MUST:

- report `model()` as `bedrock/<bare>` and send the bare id as `modelId`;
- send every `system` message as a `system` block, in order (none when there is none), and every other
  message as `{role, content: [{text}]}` with `tool` sent as `user`;
- send `inferenceConfig` with `temperature`, `maxTokens` (the requested value or `default_max_tokens`,
  4096) and `stopSequences` when given;
- use a 60-second read timeout and the SDK's default retry policy; ignore the per-call `timeout`, as
  upstream does (documented hazard);
- return the concatenation of every text block, the configured bare id as `model` (not a reported one),
  usage from `inputTokens`, `outputTokens` and `totalTokens` without cached tokens, `stopReason` as the
  finish reason, and the raw response only when configured;
- not record usage.

#### Scenario: Converse request shape

- GIVEN messages `system("a")`, `system("b")`, `user("hi")`, `tool("r")` and `stop = ["END"]`
- WHEN `chat` runs against a Bedrock runtime fake
- THEN the call has `system` `[{text: a}, {text: b}]`, messages with roles `user`, `user`,
  `inferenceConfig.maxTokens` 4096 and `stopSequences` `["END"]`

#### Scenario: Completion model is the configured id

- GIVEN model `bedrock/anthropic.claude-3-haiku` and a response reporting usage 10/4/14
- WHEN `chat` runs
- THEN `Completion.model` is `anthropic.claude-3-haiku` and usage is 10, 4 and 14 with 0 cached

### Requirement: Bedrock structured output

For a bare model id starting with `anthropic.` or `us.anthropic.`, structured output MUST call Converse
with a tool `submit_extraction` (description `Submit a structured extraction matching the {Name}
schema.`, `inputSchema: {json: schema}`), `toolChoice` naming it, and `inferenceConfig` with
`temperature` and `maxTokens = default_max_tokens`. The first `toolUse` input is validated; a validation
failure or no `toolUse` falls back to schema-aligned extraction. Every other id, including the `eu.`,
`apac.` and `global.` inference profiles, MUST go straight to schema-aligned extraction (upstream
hazard, kept).

#### Scenario: EU inference profile uses schema-aligned extraction

- GIVEN model `bedrock/eu.anthropic.claude-3-haiku`
- WHEN structured extraction runs
- THEN no tool configuration is sent and the first message is the schema-aligned system template

### Requirement: Bedrock error mapping

Bedrock failures MUST map as follows:

| Failure | Kind |
|---|---|
| read or connect timeout | `timeout` |
| endpoint connection failure | `service` |
| `UnrecognizedClientException`, `InvalidSignatureException`, `AccessDeniedException` | `auth` |
| `ThrottlingException`, `TooManyRequestsException` | `rate_limit`, `retry_after` unset |
| `ValidationException` | `invalid_request` |
| `InternalServerException`, `ServiceUnavailableException`, `ModelTimeoutException` | `service` |
| any other code (`ExpiredTokenException`, `ResourceNotFoundException`, …) or failure | unclassified |

Messages MUST carry the error code and HTTP status, not the service message. Note that 403
`AccessDeniedException` is `auth` here while OpenAI and Anthropic map 403 to `invalid_request` (upstream
unevenness, kept).

#### Scenario: Access denied is auth

- GIVEN a Bedrock runtime that fails with code `AccessDeniedException`
- WHEN `chat` runs
- THEN the error kind is `auth`

#### Scenario: Expired token stays unclassified

- GIVEN code `ExpiredTokenException`
- WHEN `chat` runs
- THEN the error is an unclassified provider error naming the code

### Requirement: Bedrock embeddings through InvokeModel

The Bedrock embedder MUST call InvokeModel with content type and accept `application/json` and the body
chosen by model prefix:

- `amazon.titan*`: `{"inputText": text}`, plus `"normalize": true` when `normalize` (default true);
- `cohere*`: `{"texts": [text], "input_type": "search_document"}`, for documents and queries alike;
- otherwise `{"inputText": text}`.

It MUST read `embedding` (Titan), `embeddings[0]` (Cohere), or for other models `embedding` then
`embeddings[0]`, and otherwise fail with an unknown-response-format error naming only the keys. Batches
MUST be capped at 25 (a larger configured size becomes 25); texts inside a chunk are requested
concurrently, chunks run in order, and the output keeps input order. An empty input returns an empty
list without a request. It MUST NOT send a dimension parameter or truncate text. Failures MUST be
unclassified provider errors (upstream raises `EmbeddingError`, not a typed provider error).

Dimensions MUST be the explicit value, else the table entry (`bedrock/` prefix), else, for the factory
path, fail with `Could not determine dimensions for Bedrock model '<m>'. Pass dimensions=N explicitly or
use a model in the defaults table.`; the legacy settings path uses the legacy table and falls back to
1024. A returned vector whose length differs from the declared dimensions MUST fail with a dimension
mismatch (Muninn integrity rule; upstream returns it unchecked).

#### Scenario: Titan request body

- GIVEN model `amazon.titan-embed-text-v2:0`
- WHEN one text is embedded through a runtime fake
- THEN the body is `{"inputText": "<text>", "normalize": true}`

#### Scenario: Batch cap and order

- GIVEN a configured batch size of 100 and 30 texts
- WHEN they are embedded
- THEN 30 requests are made in two chunks of 25 and 5, and the vectors follow input order

#### Scenario: Unknown model on the factory path

- GIVEN `bedrock/acme.embed-v1` with no explicit dimensions
- WHEN the factory builds it
- THEN it fails with the upstream dimension message

#### Scenario: Unknown model on the legacy path

- GIVEN settings provider `bedrock`, model `acme.embed-v1` and no table entry
- WHEN the embedder is built
- THEN its dimensions are 1024

### Requirement: Vertex AI embeddings

The Vertex embedder MUST call the Vertex `predict` endpoint of the configured project and location
(default `us-central1`) with a bearer token from ADC, sending each text with the configured `task_type`
(default `RETRIEVAL_DOCUMENT`, for documents and queries alike) and `outputDimensionality` when set. It
MUST expose `model`, `task_type`, `dimensions` and `output_dimensionality`.

Upstream's model table MUST be carried: native dimensions `gemini-embedding-001` 3072,
`text-embedding-005` 768, `text-multilingual-embedding-002` 768; retired models `text-embedding-004`
(2026-01-14) and `textembedding-gecko`, `@001`, `@002`, `@003`, `textembedding-gecko-multilingual@001`
(2025-04-09); a batch cap of 250, or 1 for `gemini-embedding-001`, with one request per text for that
model. Chunks run in order; an empty input returns an empty list without a request.

Two construction paths MUST keep upstream's two behaviors:

- the legacy settings path defaults to `gemini-embedding-001` and `output_dimensionality` 768, rejects a
  retired model at construction with upstream's message
  (`Vertex AI embedding model '<m>' was retired by Google on <date> and no longer serves requests. Use
  one of: gemini-embedding-001, text-embedding-005, text-multilingual-embedding-002 (default:
  gemini-embedding-001).`), rejects `output_dimensionality < 1`, and reports `output_dimensionality`
  when set, else the native dimensions, else 768;
- the factory path defaults to `vertex_ai/text-embedding-004`, takes dimensions from the explicit
  value, else the table, else logs `VertexAIEmbeddingProvider: dimensions for '<m>' not in defaults
  table; assuming 768.` and uses 768; it does not forward explicit dimensions; a retired model builds but
  fails at the first embed with the retired message (upstream hazard, kept).

Failures MUST be unclassified provider errors, except a token failure, which is `auth`. A returned
vector whose length differs from the declared dimensions MUST fail with a dimension mismatch.

#### Scenario: Request shape

- GIVEN project `p`, location `europe-west4`, model `text-embedding-005` and a fake token source
- WHEN two texts are embedded against a mock
- THEN one request goes to `.../projects/p/locations/europe-west4/publishers/google/models/
  text-embedding-005:predict` with a bearer token and two instances carrying `task_type`
  `RETRIEVAL_DOCUMENT`

#### Scenario: gemini-embedding-001 sends one text per request

- GIVEN model `gemini-embedding-001` and a configured batch size of 500
- WHEN three texts are embedded
- THEN three requests are made and the batch size reads 1

#### Scenario: Retired model on each path

- GIVEN model `text-embedding-004`
- WHEN it is built from legacy settings, and separately from `vertex_ai/text-embedding-004` through the
  factory and then used
- THEN the settings path fails at construction and the factory path fails at the first embed, both with
  a message containing `retired` and `gemini-embedding-001`

#### Scenario: Unknown model on the factory path

- GIVEN `vertex_ai/acme-embed`
- WHEN the factory builds it
- THEN its dimensions are 768 and one warning naming the model is logged

### Requirement: Vertex AI chat through the OpenAI-compatible endpoint

Upstream routes Vertex LLMs through LiteLLM. Muninn MUST route `vertex_ai/<model>` chat to Vertex's
OpenAI-compatible chat endpoint for the configured project and location, sending `google/<model>` as
the model and an ADC bearer token, with the OpenAI chat adapter's request, response and error behavior
for a non-reasoning model. Structured output MUST use schema-aligned extraction. It MUST NOT record
usage. This is a documented divergence.

#### Scenario: Vertex chat request

- GIVEN `vertex_ai/gemini-2.5-flash`, project `p` and a fake token source
- WHEN `chat` runs against a mock
- THEN the request goes to the project's OpenAI-compatible `chat/completions` path with
  `model == "google/gemini-2.5-flash"` and a bearer token
