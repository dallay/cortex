//! Dimension table, shared HTTP error mapping and the provider factory
//! (agent-memory 0.9.0 `llm/defaults.py`, `llm/factory.py` and the adapters'
//! error translation).

use muninn_providers::defaults::{
    legacy_bedrock_dimensions, legacy_openai_dimensions, legacy_sentence_transformers_dimensions,
    lookup_embedding_dimensions, unknown_dimensions_error, EMBEDDING_DIMENSIONS,
};

#[test]
fn dimension_table_matches_upstream() {
    assert_eq!(EMBEDDING_DIMENSIONS.len(), 38);
    assert!(EMBEDDING_DIMENSIONS.iter().all(|(_, dims)| *dims > 0));
    let mut keys: Vec<&str> = EMBEDDING_DIMENSIONS.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys[0], "openai/text-embedding-3-small");
    assert_eq!(keys[37], "intfloat/e5-large-v2");
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 38, "keys are unique");
    let total: usize = EMBEDDING_DIMENSIONS.iter().map(|(_, dims)| dims).sum();
    // Sum of upstream's 38 values, a cheap checksum of the copied table.
    assert_eq!(total, 34_816);
}

#[test]
fn dimension_lookup_rules() {
    assert_eq!(
        lookup_embedding_dimensions("openai/text-embedding-3-small"),
        Some(1536)
    );
    assert_eq!(
        lookup_embedding_dimensions("text-embedding-3-large"),
        Some(3072)
    );
    assert_eq!(lookup_embedding_dimensions("all-MiniLM-L6-v2"), Some(384));
    assert_eq!(
        lookup_embedding_dimensions("foo/BAAI/bge-small-en-v1.5"),
        Some(384)
    );
    assert_eq!(lookup_embedding_dimensions("BAAI/bge-m3"), Some(1024));
    assert_eq!(lookup_embedding_dimensions("vendor-x/unknown-v9"), None);
    assert_eq!(
        lookup_embedding_dimensions("vertex_ai/gemini-embedding-001"),
        None
    );
    assert_eq!(lookup_embedding_dimensions("unknown-model"), None);
    // Rule 3 strips one segment only and looks for an exact key.
    assert_eq!(lookup_embedding_dimensions("openai/all-MiniLM-L6-v2"), None);
    let message = unknown_dimensions_error("openai/acme-embed").to_string();
    assert!(
        message.contains(
            "Could not determine dimensions for embedding model 'openai/acme-embed'. Pass \
             dimensions=N explicitly or use a model in the defaults table"
        ),
        "{message}"
    );
}

#[test]
fn legacy_tables_match_upstream() {
    assert_eq!(legacy_openai_dimensions("text-embedding-3-small"), 1536);
    assert_eq!(legacy_openai_dimensions("text-embedding-3-large"), 3072);
    assert_eq!(legacy_openai_dimensions("text-embedding-ada-002"), 1536);
    assert_eq!(legacy_openai_dimensions("acme-embed"), 1536);

    assert_eq!(
        legacy_bedrock_dimensions("amazon.titan-embed-text-v2:0"),
        1024
    );
    assert_eq!(
        legacy_bedrock_dimensions("amazon.titan-embed-text-v1"),
        1536
    );
    assert_eq!(legacy_bedrock_dimensions("cohere.embed-english-v3"), 1024);
    assert_eq!(
        legacy_bedrock_dimensions("cohere.embed-multilingual-v3"),
        1024
    );
    assert_eq!(legacy_bedrock_dimensions("acme.embed"), 1024);

    for (model, dims) in [
        ("all-MiniLM-L6-v2", 384),
        ("all-MiniLM-L12-v2", 384),
        ("all-mpnet-base-v2", 768),
        ("paraphrase-MiniLM-L6-v2", 384),
        ("multi-qa-MiniLM-L6-cos-v1", 384),
        ("all-distilroberta-v1", 768),
        ("acme-mini", 384),
    ] {
        assert_eq!(
            legacy_sentence_transformers_dimensions(model),
            dims,
            "{model}"
        );
    }
}
