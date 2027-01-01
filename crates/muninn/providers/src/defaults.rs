//! Embedding dimension tables (`llm/defaults.py` and the legacy embedders'
//! tables).
//!
//! The stale Vertex entries and the missing `gemini-embedding-001` are kept
//! as upstream has them (documented hazard).

use muninn_core::MemoryError;

/// Upstream's `EMBEDDING_DIMENSIONS`, verbatim and in order (lookup rule 2
/// depends on the order).
pub const EMBEDDING_DIMENSIONS: [(&str, usize); 38] = [
    // OpenAI
    ("openai/text-embedding-3-small", 1536),
    ("openai/text-embedding-3-large", 3072),
    ("openai/text-embedding-ada-002", 1536),
    // Cohere
    ("cohere/embed-english-v3.0", 1024),
    ("cohere/embed-english-light-v3.0", 384),
    ("cohere/embed-multilingual-v3.0", 1024),
    ("cohere/embed-multilingual-light-v3.0", 384),
    // Voyage AI
    ("voyage/voyage-3", 1024),
    ("voyage/voyage-3-lite", 512),
    ("voyage/voyage-large-2", 1536),
    ("voyage/voyage-code-2", 1536),
    // Google Vertex AI
    ("vertex_ai/textembedding-gecko", 768),
    ("vertex_ai/textembedding-gecko@001", 768),
    ("vertex_ai/textembedding-gecko@002", 768),
    ("vertex_ai/textembedding-gecko@003", 768),
    ("vertex_ai/text-embedding-004", 768),
    ("vertex_ai/textembedding-gecko-multilingual@001", 768),
    // AWS Bedrock
    ("bedrock/amazon.titan-embed-text-v2:0", 1024),
    ("bedrock/amazon.titan-embed-text-v1", 1536),
    ("bedrock/cohere.embed-english-v3", 1024),
    ("bedrock/cohere.embed-multilingual-v3", 1024),
    // Sentence Transformers (Hugging Face ids)
    ("BAAI/bge-small-en-v1.5", 384),
    ("BAAI/bge-base-en-v1.5", 768),
    ("BAAI/bge-large-en-v1.5", 1024),
    ("BAAI/bge-m3", 1024),
    ("sentence-transformers/all-MiniLM-L6-v2", 384),
    ("sentence-transformers/all-MiniLM-L12-v2", 384),
    ("sentence-transformers/all-mpnet-base-v2", 768),
    ("sentence-transformers/all-distilroberta-v1", 768),
    ("sentence-transformers/paraphrase-MiniLM-L6-v2", 384),
    ("sentence-transformers/multi-qa-MiniLM-L6-cos-v1", 384),
    ("mixedbread-ai/mxbai-embed-large-v1", 1024),
    ("mixedbread-ai/mxbai-embed-2d-large-v1", 1024),
    ("nomic-ai/nomic-embed-text-v1", 768),
    ("nomic-ai/nomic-embed-text-v1.5", 768),
    ("intfloat/e5-small-v2", 384),
    ("intfloat/e5-base-v2", 768),
    ("intfloat/e5-large-v2", 1024),
];

fn exact(model: &str) -> Option<usize> {
    EMBEDDING_DIMENSIONS
        .iter()
        .find(|(key, _)| *key == model)
        .map(|(_, dims)| *dims)
}

/// Known dimensions of `model` (`lookup_embedding_dimensions`):
///
/// 1. the exact entry;
/// 2. for a name without `/`, the first entry ending with `/` + the name;
/// 3. for a name with `/`, the exact entry of the name without its first
///    segment.
pub fn lookup_embedding_dimensions(model: &str) -> Option<usize> {
    if let Some(dims) = exact(model) {
        return Some(dims);
    }
    match model.split_once('/') {
        None => EMBEDDING_DIMENSIONS
            .iter()
            .find(|(key, _)| {
                key.strip_suffix(model)
                    .is_some_and(|prefix| prefix.ends_with('/'))
            })
            .map(|(_, dims)| *dims),
        Some((_, bare)) => exact(bare),
    }
}

/// Upstream's error when neither an explicit value nor the table gives the
/// dimensions of `model`.
pub fn unknown_dimensions_error(model: &str) -> MemoryError {
    MemoryError::invalid(format!(
        "Could not determine dimensions for embedding model '{model}'. Pass dimensions=N \
         explicitly or use a model in the defaults table (see \
         muninn_providers::defaults::EMBEDDING_DIMENSIONS)."
    ))
}

/// Legacy OpenAI embedder table (`embeddings/openai.py:MODEL_DIMENSIONS`).
pub const LEGACY_OPENAI_DIMENSIONS: [(&str, usize); 3] = [
    ("text-embedding-3-small", 1536),
    ("text-embedding-3-large", 3072),
    ("text-embedding-ada-002", 1536),
];

/// Legacy Bedrock embedder table (`embeddings/bedrock.py`).
pub const LEGACY_BEDROCK_DIMENSIONS: [(&str, usize); 4] = [
    ("amazon.titan-embed-text-v2:0", 1024),
    ("amazon.titan-embed-text-v1", 1536),
    ("cohere.embed-english-v3", 1024),
    ("cohere.embed-multilingual-v3", 1024),
];

/// Legacy sentence-transformers table (`embeddings/sentence_transformers.py`).
pub const LEGACY_SENTENCE_TRANSFORMERS_DIMENSIONS: [(&str, usize); 6] = [
    ("all-MiniLM-L6-v2", 384),
    ("all-MiniLM-L12-v2", 384),
    ("all-mpnet-base-v2", 768),
    ("paraphrase-MiniLM-L6-v2", 384),
    ("multi-qa-MiniLM-L6-cos-v1", 384),
    ("all-distilroberta-v1", 768),
];

fn lookup_or(table: &[(&str, usize)], model: &str, fallback: usize) -> usize {
    table
        .iter()
        .find(|(key, _)| *key == model)
        .map_or(fallback, |(_, dims)| *dims)
}

/// Legacy OpenAI dimensions; an unknown model is 1536.
pub fn legacy_openai_dimensions(model: &str) -> usize {
    lookup_or(&LEGACY_OPENAI_DIMENSIONS, model, 1536)
}

/// Legacy Bedrock dimensions; an unknown model is 1024.
pub fn legacy_bedrock_dimensions(model: &str) -> usize {
    lookup_or(&LEGACY_BEDROCK_DIMENSIONS, model, 1024)
}

/// Legacy sentence-transformers dimensions before a model is loaded; an
/// unknown model is 384.
pub fn legacy_sentence_transformers_dimensions(model: &str) -> usize {
    lookup_or(&LEGACY_SENTENCE_TRANSFORMERS_DIMENSIONS, model, 384)
}

/// Default model of Vertex AI embedding settings
/// (`VERTEX_DEFAULT_EMBEDDING_MODEL`).
pub const VERTEX_DEFAULT_EMBEDDING_MODEL: &str = "gemini-embedding-001";
/// Default Vertex AI truncation target of the settings path.
pub const VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY: usize = 768;
/// Supported Vertex AI models and their native dimensions
/// (`VERTEX_EMBEDDING_MODELS`).
pub const VERTEX_EMBEDDING_MODELS: [(&str, usize); 3] = [
    ("gemini-embedding-001", 3072),
    ("text-embedding-005", 768),
    ("text-multilingual-embedding-002", 768),
];
/// Retired Vertex AI models and the date Google stopped serving them
/// (`VERTEX_RETIRED_EMBEDDING_MODELS`).
pub const VERTEX_RETIRED_EMBEDDING_MODELS: [(&str, &str); 6] = [
    ("text-embedding-004", "2026-01-14"),
    ("textembedding-gecko", "2025-04-09"),
    ("textembedding-gecko@001", "2025-04-09"),
    ("textembedding-gecko@002", "2025-04-09"),
    ("textembedding-gecko@003", "2025-04-09"),
    ("textembedding-gecko-multilingual@001", "2025-04-09"),
];

/// Native dimensions of a supported Vertex AI model.
pub fn vertex_native_dimensions(model: &str) -> Option<usize> {
    VERTEX_EMBEDDING_MODELS
        .iter()
        .find(|(name, _)| *name == model)
        .map(|(_, dims)| *dims)
}

/// Upstream's retired-model message, if `model` is a retired Vertex AI
/// model.
pub fn vertex_retired_message(model: &str) -> Option<String> {
    let (_, shutdown) = VERTEX_RETIRED_EMBEDDING_MODELS
        .iter()
        .find(|(name, _)| *name == model)?;
    let mut supported: Vec<&str> = VERTEX_EMBEDDING_MODELS
        .iter()
        .map(|(name, _)| *name)
        .collect();
    supported.sort_unstable();
    Some(format!(
        "Vertex AI embedding model '{model}' was retired by Google on {shutdown} and no longer \
         serves requests. Use one of: {} (default: {VERTEX_DEFAULT_EMBEDDING_MODEL}).",
        supported.join(", ")
    ))
}
