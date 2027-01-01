# Muninn Embedding Providers Specification

## Purpose

Reference: agent-memory 0.9.0 (`4ea5fb21`), `src/neo4j_agent_memory/llm/protocol.py`
(`EmbeddingProvider`), `llm/adapters/openai.py` (`OpenAIEmbeddingProvider`),
`llm/adapters/sentence_transformers.py`, `embeddings/base.py`, `embeddings/openai.py` and
`embeddings/sentence_transformers.py`. Section numbers (§) refer to
`.agents/sdd/changes/archive/2027-01-01-muninn-providers-0-9/exploration.md`.

This is a new capability. Bedrock and Vertex embedders are in `muninn-cloud-providers`; the dimension
table and the factory are in `muninn-llm-providers`.

## Requirements

### Requirement: Embedding contract

The `Embedder` port MUST keep `dimensions()`, `identity()`, `embed(text)` and `embed_batch(texts)`, and
gain two provided methods: `model()` (`"unknown"` unless set) and `embed_one(text)`, equal to
`embed(text)`. Upstream's new protocol `embed(texts)` maps to `embed_batch`, and its `embed_one` to
`embed`; upstream's legacy `Embedder` and `BaseEmbedder` map to the same trait, whose default
`embed_batch` embeds each text in order. One trait serves both upstream protocols, so the adapters
between them (`adapt_to_embedding_provider`, `adapt_to_legacy_embedder`) are not applicable. Every
existing implementor MUST keep compiling without change.

`embed_batch` MUST return vectors in input order, and an empty input MUST return an empty list without a
network request or a model load. Every Muninn embedder MUST check that each returned vector has the
declared dimensions and fail with a dimension mismatch otherwise (Muninn integrity rule; upstream's
contract states it but no adapter checks it).

#### Scenario: Default batch is sequential

- GIVEN an embedder that implements only `embed` and records call order
- WHEN `embed_batch(["a", "b", "c"])` runs
- THEN `embed` ran for `a`, `b` and `c` in that order

#### Scenario: Empty input makes no request

- GIVEN an OpenAI embedder pointed at a mock that fails every request
- WHEN `embed_batch([])` runs
- THEN it returns an empty list and the mock received nothing

#### Scenario: embed_one equals embed

- GIVEN the hash embedder
- WHEN `embed_one("hello")` and `embed("hello")` run
- THEN they return the same vector

### Requirement: OpenAI embedding provider

The OpenAI embedder on the factory path (upstream `OpenAIEmbeddingProvider`) MUST:

- report `model()` as `openai/<bare>`, defaulting to `openai/text-embedding-3-small`, and send the bare
  name;
- take dimensions from the explicit value, which is then sent as `dimensions` on every request even when
  it equals the native size, else from the table, else fail with upstream's message (`Could not determine
  dimensions for embedding model '<m>'. Pass dimensions=N explicitly or use a model in the defaults
  table …`);
- send sequential batches of `batch_size` (default 100) and sort each response by `index`;
- not truncate input;
- map failures with the OpenAI chat table and record usage per batch;
- use a default timeout of 60 seconds.

The existing `OpenAiEmbedder` becomes this adapter; its base URL, optional key and explicit identity
remain.

#### Scenario: Explicit dimensions are sent

- GIVEN `openai/text-embedding-3-small` with `dimensions = 256`
- WHEN one text is embedded against a mock
- THEN the request body has `dimensions` 256 and the ledger has one request for the reported model

#### Scenario: Batches of 100

- GIVEN 250 texts
- WHEN they are embedded
- THEN three requests of 100, 100 and 50 inputs are made and the 250 vectors keep input order

#### Scenario: Unknown model without dimensions

- GIVEN `openai/acme-embed` with no explicit dimensions
- WHEN the adapter is built
- THEN it fails with the upstream dimension message

### Requirement: Legacy OpenAI embedder

The OpenAI embedder on the legacy settings path (upstream `embeddings/openai.py`) MUST:

- default to `text-embedding-3-small` and take dimensions from the explicit value, else the legacy table
  (3-small 1536, 3-large 3072, ada-002 1536), else 1536, without an error;
- send `dimensions` only when the configured value differs from 1536, as upstream's client does;
- truncate each input longer than 32,000 characters to its first 32,000 characters (upstream's path
  without `tiktoken`) and log one warning per truncated input with the character count, the budget and
  the model only;
- send sequential batches of `batch_size` (default 100), sort by `index` and record usage per call;
- wrap every failure as an unclassified provider error `failed to generate embedding` or `failed to
  generate embeddings` naming only the failure kind, not the provider message.

Token-exact truncation is out of scope; no tokenizer dependency is added (documented divergence).

#### Scenario: Long input is truncated by characters

- GIVEN a 40,000-character input
- WHEN it is embedded against a mock
- THEN the request input has 32,000 characters and one warning without the text is logged

#### Scenario: Input under the budget is unchanged

- GIVEN a 31,999-character input
- WHEN it is embedded
- THEN the request input is unchanged and no warning is logged

#### Scenario: Unknown model falls back to 1536

- GIVEN legacy settings with model `acme-embed` and no explicit dimensions
- WHEN the embedder is built
- THEN its dimensions are 1536

### Requirement: Local sentence-transformers bundles

The sentence-transformers provider MUST load any BERT-family sentence-transformers model from a local
bundle directory, with no network access and no download (user decision, documented divergence from
upstream's Hugging Face hub download). It MUST compile only with the `local-bert` cargo feature, off by
default. The pinned MiniLM path (`minilm`, `minilm-cpu`) MUST stay unchanged.

A bundle MUST contain a manifest `muninn-bundle.json` that names the model id, its revision and every
file with its size and SHA-256. The configured `bundle_id` MUST equal the SHA-256 of the manifest bytes.
Before parsing anything, the loader MUST verify every manifest file and MUST reject:

- a manifest digest that differs from `bundle_id`;
- a path that is absolute, contains `..`, is a symbolic link or is not a regular file;
- a size or digest mismatch, or a file above the size limit;
- a model id that differs from the configured model;
- weights other than `model.safetensors` (no pickle formats);
- a `config.json` whose `model_type` is not `bert`, or that declares `auto_map` (remote code);
- a module list with anything but Transformer, Pooling and Normalize;
- a pooling mode other than mean or CLS.

It MUST parse only the verified bytes, read pooling from `1_Pooling/config.json`, apply L2
normalization only when `modules.json` lists Normalize, and truncate to `max_seq_length` from
`sentence_bert_config.json`. The identity key MUST pin the bundle id.

Declared dimensions MUST come from the explicit value, else the table, else fail with upstream's message
(`Unknown sentence-transformers model dimensions for '<m>'. Pass dimensions=<positive-int>
explicitly.`); they MUST then equal the bundle's hidden size, or loading fails with a dimension
mismatch. Only the CPU device is supported: `device` accepts `cpu`, and any other value fails with a
configuration error. Inference MUST run off the async runtime, one inference at a time per embedder, in
chunks of 32. A missing bundle MUST fail with a message that names the model and the configured path and
says that Muninn never downloads models. Errors MUST NOT include file contents.

#### Scenario: A verified BERT bundle embeds

- GIVEN a synthetic BERT bundle with mean pooling, Normalize, hidden size 8 and a matching manifest
- WHEN it is loaded with its bundle id and two texts are embedded
- THEN two vectors of length 8 with unit L2 norm are returned and the identity names the bundle id

#### Scenario: CLS pooling without normalization

- GIVEN the same bundle with CLS pooling and no Normalize module
- WHEN a text is embedded
- THEN the vector is the first token's hidden state and is not normalized

#### Scenario: Tampered file

- GIVEN a bundle whose `model.safetensors` differs from its manifest digest
- WHEN it is loaded
- THEN loading fails before any weight is parsed and the message names the file but not its content

#### Scenario: Path traversal and symbolic links

- GIVEN manifests listing `../secret` and a symbolic link
- WHEN each is loaded
- THEN both fail

#### Scenario: Not a BERT model

- GIVEN a bundle whose `config.json` has `model_type: "mpnet"`
- WHEN it is loaded
- THEN it fails naming the unsupported model type

#### Scenario: Missing bundle does not download

- GIVEN `sentence-transformers/all-MiniLM-L6-v2` and a path with no bundle
- WHEN the factory builds it
- THEN it fails with a message that names the model, the path and that Muninn never downloads models,
  and no network connection is attempted

#### Scenario: Unknown model without dimensions

- GIVEN a bundle for `acme/bert-tiny` not in the table and no explicit dimensions
- WHEN it is built through the factory
- THEN it fails with the upstream dimension message

#### Scenario: Feature off

- GIVEN a build without `local-bert`
- WHEN the factory resolves `BAAI/bge-small-en-v1.5` with kind `embedding`
- THEN it fails with a configuration error naming the `local-bert` feature

### Requirement: Legacy sentence-transformers dimensions

On the legacy settings path, the sentence-transformers embedder MUST default to `all-MiniLM-L6-v2` and
report the loaded model's dimensions. Before a model is loaded, for example when the settings are
validated, the legacy table (`all-MiniLM-L6-v2` 384, `all-MiniLM-L12-v2` 384, `all-mpnet-base-v2` 768,
`paraphrase-MiniLM-L6-v2` 384, `multi-qa-MiniLM-L6-cos-v1` 384, `all-distilroberta-v1` 768) MUST apply,
with 384 for an unknown model. `preload()` (a Windows import workaround) is not applicable.

#### Scenario: Unknown legacy model

- GIVEN legacy settings with model `acme-mini` before loading
- WHEN the declared dimensions are read
- THEN they are 384
