# LLM and embedding providers

`muninn-providers` (`crates/muninn/providers`) holds the adapters behind Muninn's LLM, structured-output and
embedding ports, and the `from_provider` factory that selects one from a model string. They mirror the providers
of agent-memory 0.9.0. The SDK builds them from settings (see [the SDK](sdk.md#providers)), and the binary builds
the embedder from its flags.

## Adapters

| Model string | LLM | Embeddings | Cargo feature |
|---|---|---|---|
| `openai/<model>` or a bare model | `OpenAiChat`: chat, JSON mode, strict `json_schema` | `OpenAiEmbedder`, or `LegacyOpenAiEmbedder` from settings | default |
| `anthropic/<model>` | `AnthropicChat`: chat, a forced tool for structured output | none | default |
| `bedrock/<model>` | `BedrockChat` (Converse, with a forced tool on Anthropic models) | `BedrockEmbedder` (Titan, Cohere) | `bedrock` |
| `vertex_ai/<model>` | `VertexChat` (Vertex's OpenAI-compatible endpoint) | `VertexEmbedder` (`text-embedding-*`, `gemini-embedding-*`) | `vertex` |
| `sentence-transformers/<model>`, a Hugging Face id or a bare non-OpenAI model | none | `LocalBertEmbedder` over a verified local bundle | `local-bert` |
| `instructor/<model>` | `InstructorProvider`: structured output only, through the wrapped provider | none | default |
| any other `prefix/model`, with `api_base` | `GatewayChat` | `OpenAiEmbedder` in gateway mode, without usage records | default |

`from_provider(model, kind, prefer_litellm, options)` follows upstream's routing:

1. A bare LLM model is an OpenAI model.
2. A bare embedding model is an OpenAI model when it starts with `text-embedding-` or `embedding-`, and a
   sentence-transformers model otherwise.
3. A native adapter is used when its prefix has one and its feature is compiled in.
4. Otherwise the gateway adapter is used when `options.api_base` is set. Without it the error names the
   missing feature and `api_base`.

`ProviderOptions` carries every construction setting: key, base URL, timeout, retries, AWS region and
profile, Vertex project, location and task type, bundle path and id, device, dimensions, batch size and
the usage ledger.

### Retries

The OpenAI, Anthropic and gateway adapters retry like the upstream SDKs. They retry connection errors, timeouts,
429 and 5xx responses up to `max_retries` times (3 by default; 0 disables retries), with exponential backoff and
jitter. A numeric `Retry-After` of at most 60 seconds replaces the computed delay. Vertex AI chat goes through the OpenAI
adapter and honors the same `max_retries`. Bedrock uses the AWS SDK's standard retry policy. The SDK settings and the
binary accept `max_retries` from 0 to 10, so a failing call gives up in bounded time.

The HTTP adapters never follow redirects: a redirect would carry a custom key header such as Anthropic's
`x-api-key` to another origin. A redirect response is an error.

### Structured output

`StructuredExtractor::complete_structured` returns a value that matches a JSON schema. Each provider uses its
native mechanism: OpenAI strict `json_schema` (it falls back to schema-aligned JSON mode when the model rejects
strict mode), Anthropic a forced tool, Bedrock a forced tool on Anthropic models, and the others schema-aligned
JSON mode. An invalid
reply is sent back with the validation issue, up to `max_retries` times (2 by default).

The LLM entity extractor (`LlmEntityExtractor`) uses this path when its provider offers it, and falls back to
JSON mode otherwise. `LlmEntityExtractor::from_model(model, options, extractor_options)` builds its own provider
from a model string (`openai/gpt-4o-mini` by default), as upstream's constructor does. A remote native model
needs an API key or a base URL. An ontology other than POLE+O switches to the labelled payload, whose labels and
relation types come from the ontology.

### Usage

The native OpenAI chat and embedding adapters and the legacy OpenAI embedding adapter record provider-reported
token counts when they receive a `UsageLedger`. The gateway, Anthropic, Bedrock and Vertex adapters do not
currently write usage to the ledger. The hash, MiniLM and sentence-transformer adapters do not use a remote token
provider. An empty ledger for an unrecorded remote adapter does not mean that no tokens were consumed. Muninn
keeps one ledger per `MemoryClient` (`client.usage()`), because one process can serve several owners.
`snapshot()`, `since(before)` and `reset()` follow upstream.

## Credentials

- OpenAI, Anthropic and the gateway take their key from settings or `ProviderOptions`. No adapter reads
  `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `OPENAI_BASE_URL`.
- Bedrock takes no keys. Credentials come from the AWS default chain: environment variables, the shared config
  and credentials files (`aws_profile` selects a profile), SSO, container and instance roles. `aws_region` wins
  over the chain's region. `NAM_EMBEDDING__AWS_ACCESS_KEY_ID` and `__AWS_SECRET_ACCESS_KEY` are rejected as
  unknown variables.
- Vertex AI uses Google Application Default Credentials: `GOOGLE_APPLICATION_CREDENTIALS`, the gcloud user
  credentials, or the metadata server. It needs an explicit project id, and the location defaults to
  `us-central1`.

Keys are `Secret` values: their `Debug` output is redacted. No Muninn error or log line carries a key, a
response body or model output.

The AWS SDK writes its own log lines under the `aws_smithy_runtime` and `aws_sdk_bedrockruntime` targets. At
`TRACE` they include Bedrock error messages and the AWS access key id (the secret key stays redacted). The
binary logs at `info` by default; do not enable `TRACE` for those targets in production, or filter them out,
for example `RUST_LOG=trace,aws_smithy_runtime=info,aws_sdk_bedrockruntime=info`.

## Feature flags

The default build carries no AWS or Google SDK crate and no Candle model code. Enable the providers you use:

```sh
cargo build --locked -p muninn --features bedrock,vertex,local-bert
```

`muninn-sdk` and `apps/muninn` forward the three features to `muninn-providers`. A provider that is not compiled
in fails at construction with a configuration error that names its feature. `minilm-cpu` remains the separate
pinned MiniLM path (see [local MiniLM](minilm-product.md)).

The workspace baseline is Rust 1.81. `muninn-providers` declares Rust 1.94.1, the maximum required by its
optional cloud features: `bedrock` requires Rust 1.94.1 and `vertex` requires Rust 1.93.0. Cargo's
`rust-version` applies to the whole package, not to an individual feature, so a build of `muninn-providers`
uses its declared package minimum even when the cloud features are disabled.

The AWS SDK crates (`aws-config`, `aws-sdk-bedrockruntime`, `aws-smithy-types`) and `google-cloud-auth` are
Apache-2.0 dependencies resolved from crates.io. They are not vendored or patched, so they need no notice in
[`licenses/`](licenses/).

## Local BERT bundles

`local-bert` loads any BERT sentence-transformers model from a local directory, on CPU. Muninn never downloads
a model. A bundle is a sentence-transformers export plus a manifest, `muninn-bundle.json`:

```json
{
  "model_id": "BAAI/bge-small-en-v1.5",
  "revision": "<commit>",
  "files": [
    {"path": "config.json", "size": 743, "sha256": "<hex>"},
    {"path": "model.safetensors", "size": 133466304, "sha256": "<hex>"}
  ]
}
```

The manifest must list `config.json`, `model.safetensors`, `tokenizer.json`, `modules.json`,
`sentence_bert_config.json` and the pooling config that `modules.json` names (usually `1_Pooling/config.json`).
`modules.json` must list Transformer, then Pooling (CLS or mean), then an optional Normalize. The rules:

- Weights load only from `model.safetensors`. Other weight formats (`.bin`, `.pt`, `.onnx` and others) are
  rejected.
- The size limits are 2 GiB for the weights, 32 MiB for the tokenizer and 1 MiB for any other file.
- A manifest lists at most 64 files, each with a relative path and no `..`.
- Symbolic links are not followed.
- `model_id` must match the configured model. `all-MiniLM-L6-v2` also matches
  `sentence-transformers/all-MiniLM-L6-v2`.

The configured bundle id is the SHA-256 of the manifest bytes. Each file is hashed as it is read and checked
against the manifest before it is parsed. The embedder identity is
`st-bundle:<bundle id>:<pooling>:<normalize>`, so a different export is a different vector space.

To build a bundle:

1. Export the model with sentence-transformers and safetensors, for example
   `SentenceTransformer("BAAI/bge-small-en-v1.5").save("bundle", safe_serialization=True)`. You can also copy
   a pinned snapshot from the Hugging Face hub.
2. Remove the files you do not need: other weight formats, READMEs and the ONNX or OpenVINO directories.
3. Write `muninn-bundle.json` with the model id, the source revision, and the size and SHA-256 of every
   remaining file. List no file twice.
4. Take the SHA-256 of the manifest (`shasum -a 256 bundle/muninn-bundle.json`) and configure it as
   `bundle_id`.

Only BERT architectures load. The upstream table also lists `all-mpnet-base-v2`, `all-distilroberta-v1`,
`nomic-embed-text` and `bge-m3`, which cannot load. `device` accepts only `cpu`.

## Divergences from upstream

| Id | Divergence |
|---|---|
| D-1 | The usage ledger is per `MemoryClient`, not process-wide. |
| D-2 | The tolerant JSON parser rejects `NaN`, `Infinity` and `-Infinity`. |
| D-3 | A validation retry prompt lists one issue with path `$`; pydantic lists every issue with its location. |
| D-4 | Every embedder checks vector length against its declared dimensions, so the Bedrock and Vertex declared-versus-actual hazards surface as dimension-mismatch errors. |
| D-5 | Bedrock takes no access keys (AWS default chain only) and retries with the Rust SDK's policy, not botocore's counts. |
| D-6 | Vertex takes no credentials object and requires an explicit project id. |
| D-7 | There is no LiteLLM library. The gateway route needs an explicit `api_base`, extra keyword arguments are not forwarded, and the options are a typed struct. |
| D-8 | `instructor/` delegates to the wrapped provider's native structured path and translates errors. |
| D-9 | Legacy OpenAI truncation uses only the 32,000-character budget; there is no tokenizer. |
| D-10 | Sentence-transformers models load only from verified local BERT bundles, on CPU: no download, no device detection, no non-BERT architecture. |
| D-11 | Vertex chat goes through Vertex's OpenAI-compatible endpoint, not LiteLLM. |
| D-12 | A `NAM_EMBEDDING` or `NAM_LLM` shorthand keeps the other fields of its section. |
| D-13 | No adapter reads `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `OPENAI_BASE_URL`. The AWS and Google chains keep their own variables. |
| D-14 | Error messages carry the status or code, never the provider body. |
| D-15 | The Anthropic and Bedrock tool fallbacks log no validation text. |
| D-16 | The Muninn `json_object` hint is ignored by Anthropic. |
| D-17 | A compiled-out provider names its cargo feature instead of a `pip install` extra. |
| D-18 | The legacy OpenAI embedder keeps Muninn's configurable base URL (Rook, Ollama). |
| D-19 | Superseded by Q-1: the adapters retry like the SDKs, except that 408 and 409 are not retried (D-29). |
| D-20 | `usage.since()` saturates at 0; upstream can return negative deltas after `reset()`. |
| D-21 | The schema in the schema-aligned system prompt has sorted keys, not the caller's key order. |
| D-22 | The settings-built `llm` provider gets the model, key, base URL and retries. As upstream, `temperature` and `max_tokens` are validated but not forwarded. |
| D-23 | `extraction.llm_model` overrides only the settings-built LLM; a provider passed with `MemoryClientBuilder::llm` wins. Without an `llm` section it builds a default OpenAI provider only when an LLM stage is enabled. |
| D-24 | The embedding shorthand forwards `dimensions` and `base_url` only when they differ from the OpenAI defaults, so the model's table decides. |
| D-25 | `sentence_transformers` from settings takes its identity from the bundle and rejects `NAM_EMBEDDING__IDENTITY`. |
| D-26 | The labelled extraction prompt renders the ontology once, at construction. The per-call `extract_relations` flag changes only the relation note. |
| D-27 | An `instructor/` model in the `llm` settings is a configuration error: the extraction stage needs a chat provider. |
| D-28 | The connect-time index check reports a typed dimension mismatch whose message names the index and both sizes, without repair steps. |
| D-29 | The retrying adapters do not retry 408 and 409 responses, which the upstream SDKs retry. |

Hazards kept on purpose: the retired default Vertex model on the factory path, stale Vertex table entries, the
uneven 403 mapping, Bedrock tool detection limited to `anthropic.` and `us.anthropic.` models, Bedrock ignoring
the per-call timeout and reporting the configured model, strict-mode fallback on any 4xx, and the trailing-comma
rule inside strings.
