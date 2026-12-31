use serde_json::json;

use std::time::Duration;

use muninn_core::config::{
    ExtractionConfig, ExtractorType, MergeStrategy, ResolutionConfig, ResolutionScope,
    ResolverStrategy,
};

use super::{Backend, EmbeddingProvider, MemorySettings};
use crate::SdkError;

fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn read(pairs: &[(&str, &str)]) -> Result<MemorySettings, SdkError> {
    MemorySettings::from_vars(vars(pairs))
}

fn epic(error: &SdkError) -> &'static str {
    match error {
        SdkError::NotImplemented { epic, .. } => epic,
        other => panic!("expected NotImplemented, got {other:?}"),
    }
}

fn configuration_message(error: SdkError) -> String {
    match error {
        SdkError::Configuration(message) => message,
        other => panic!("expected Configuration, got {other:?}"),
    }
}

#[test]
fn defaults_match_upstream_where_muninn_has_the_field() {
    let settings = MemorySettings::default();
    assert_eq!(settings.backend, Backend::Bolt);
    assert_eq!(settings.neo4j.uri, "bolt://localhost:7687");
    assert_eq!(settings.neo4j.username, "neo4j");
    assert!(settings.neo4j.password.is_empty());
    assert_eq!(settings.neo4j.database, None);
    assert_eq!(settings.neo4j.max_connection_pool_size, 16);
    assert_eq!(settings.embedding.provider, EmbeddingProvider::OpenAi);
    assert_eq!(settings.embedding.model, "text-embedding-3-small");
    assert_eq!(settings.embedding.dimensions, 1536);
    assert_eq!(settings.embedding.base_url, "https://api.openai.com/v1");
    assert!(settings.embedding.api_key.is_none());
    assert!(!settings.memory.multi_tenant);
}

#[test]
fn honored_variables_override_only_their_fields() {
    let settings = read(&[
        ("NAM_NEO4J__URI", "bolt://db:7687"),
        ("NAM_EMBEDDING__PROVIDER", "hash"),
        ("NAM_EMBEDDING__DIMENSIONS", "8"),
    ])
    .unwrap();
    assert_eq!(settings.neo4j.uri, "bolt://db:7687");
    assert_eq!(settings.embedding.provider, EmbeddingProvider::Hash);
    assert_eq!(settings.embedding.dimensions, 8);
    assert_eq!(settings.neo4j.username, "neo4j");
    assert_eq!(settings.embedding.model, "text-embedding-3-small");
}

#[test]
fn every_honored_variable_is_read_case_insensitively() {
    let settings = read(&[
        ("nam_neo4j__username", "reader"),
        ("NAM_NEO4J__PASSWORD", "pw"),
        ("NAM_NEO4J__DATABASE", "memory"),
        ("NAM_NEO4J__MAX_CONNECTION_POOL_SIZE", "4"),
        ("NAM_EMBEDDING__MODEL", "m"),
        ("NAM_EMBEDDING__API_KEY", "k"),
        ("NAM_EMBEDDING__BASE_URL", "http://localhost:11434/v1"),
        ("NAM_EMBEDDING__IDENTITY", "m@rev1"),
        ("NAM_EMBEDDING__BUNDLE_PATH", "/opt/minilm"),
        ("NAM_EMBEDDING__BUNDLE_ID", "minilm-l6"),
        ("NAM_MEMORY__MULTI_TENANT", "TRUE"),
        ("NAM_BACKEND", "Bolt"),
    ])
    .unwrap();
    assert_eq!(settings.neo4j.username, "reader");
    assert_eq!(settings.neo4j.password.expose(), "pw");
    assert_eq!(settings.neo4j.database.as_deref(), Some("memory"));
    assert_eq!(settings.neo4j.max_connection_pool_size, 4);
    assert_eq!(settings.embedding.model, "m");
    assert_eq!(settings.embedding.api_key.as_ref().unwrap().expose(), "k");
    assert_eq!(settings.embedding.base_url, "http://localhost:11434/v1");
    assert_eq!(settings.embedding.identity.as_deref(), Some("m@rev1"));
    assert_eq!(
        settings.embedding.bundle_path.as_deref(),
        Some(std::path::Path::new("/opt/minilm"))
    );
    assert_eq!(settings.embedding.bundle_id.as_deref(), Some("minilm-l6"));
    assert!(settings.memory.multi_tenant);
    assert_eq!(settings.backend, Backend::Bolt);
}

#[test]
fn unrelated_variables_are_ignored() {
    let settings = read(&[
        ("OPENAI_API_KEY", "x"),
        ("NEO4J_URI", "y"),
        ("PATH", "/bin"),
    ])
    .unwrap();
    assert_eq!(settings.neo4j.uri, "bolt://localhost:7687");
}

#[test]
fn unknown_nam_variable_is_rejected_by_name() {
    for name in ["NAM_NEO4J__URL", "NAM_COLOUR", "NAM_STORAGE__PATH"] {
        let message = configuration_message(read(&[(name, "bolt://db:7687")]).unwrap_err());
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn invalid_values_are_rejected_by_name() {
    for (name, value) in [
        ("NAM_EMBEDDING__DIMENSIONS", "zero"),
        ("NAM_EMBEDDING__DIMENSIONS", "0"),
        ("NAM_EMBEDDING__PROVIDER", "cohere"),
        ("NAM_NEO4J__MAX_CONNECTION_POOL_SIZE", "-1"),
        ("NAM_MEMORY__MULTI_TENANT", "sometimes"),
        ("NAM_BACKEND", "sqlite"),
    ] {
        let message = configuration_message(read(&[(name, value)]).unwrap_err());
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn deferred_sections_name_their_epic() {
    let cases = [
        ("NAM_LLM__MODEL", "E4"),
        ("NAM_LLM", "E4"),
        ("NAM_EMBEDDING", "E4"),
        ("NAM_EMBEDDING__AWS_REGION", "E4"),
        ("NAM_JUDGE", "E6"),
        ("NAM_SEARCH__DEFAULT_LIMIT", "E8"),
        ("NAM_SCHEMA_CONFIG__MODEL", "E9"),
        ("NAM_MEMORY__WRITE_MODE", "E2"),
    ];
    for (name, expected) in cases {
        let error = read(&[(name, "x")]).unwrap_err();
        assert!(error.is_not_implemented(), "{name}: {error}");
        assert_eq!(epic(&error), expected, "{name}");
    }
}

#[test]
fn neo4j_driver_tuning_is_not_implemented() {
    for name in [
        "NAM_NEO4J__CONNECTION_TIMEOUT",
        "NAM_NEO4J__MAX_TRANSACTION_RETRY_TIME",
        "NAM_NEO4J__MAX_CONNECTION_LIFETIME",
        "NAM_NEO4J__LIVENESS_CHECK_TIMEOUT",
        "NAM_NEO4J__KEEP_ALIVE",
    ] {
        assert!(
            read(&[(name, "1")]).unwrap_err().is_not_implemented(),
            "{name}"
        );
    }
}

#[test]
fn nams_backend_is_not_implemented() {
    assert_eq!(epic(&read(&[("NAM_BACKEND", "nams")]).unwrap_err()), "E12");
    assert_eq!(
        epic(&read(&[("NAM_NAMS__API_KEY", "k")]).unwrap_err()),
        "E12"
    );
    assert_eq!(
        epic(&read(&[("NAM_BACKEND", "bolt"), ("NAM_NAMS__ENDPOINT", "https://x")]).unwrap_err()),
        "E12"
    );
}

#[test]
fn errors_never_echo_values() {
    let error = read(&[("NAM_EMBEDDING__DIMENSIONS", "hunter2-secret")]).unwrap_err();
    assert!(!error.to_string().contains("hunter2-secret"));
    let error = read(&[("NAM_NEO4J__PASSWRD", "hunter2-secret")]).unwrap_err();
    assert!(!error.to_string().contains("hunter2-secret"));
}

#[test]
fn debug_output_redacts_secrets() {
    let settings = read(&[
        ("NAM_NEO4J__PASSWORD", "hunter2-secret"),
        ("NAM_EMBEDDING__API_KEY", "sk-very-secret"),
    ])
    .unwrap();
    let printed = format!("{settings:?}");
    assert!(!printed.contains("hunter2-secret"), "{printed}");
    assert!(!printed.contains("sk-very-secret"), "{printed}");
}

#[test]
fn from_dict_reads_nested_sections() {
    let settings = MemorySettings::from_dict(&json!({
        "neo4j": {"password": "s", "max_connection_pool_size": 2, "database": null},
        "memory": {"multi_tenant": true},
        "embedding": {"provider": "none", "dimensions": 384},
        "backend": "bolt"
    }))
    .unwrap();
    assert_eq!(settings.neo4j.password.expose(), "s");
    assert_eq!(settings.neo4j.max_connection_pool_size, 2);
    assert!(settings.memory.multi_tenant);
    assert_eq!(settings.embedding.provider, EmbeddingProvider::None);
    assert_eq!(settings.embedding.dimensions, 384);
    assert_eq!(settings.neo4j.uri, "bolt://localhost:7687");
}

#[test]
fn from_dict_applies_the_same_rules() {
    let message =
        configuration_message(MemorySettings::from_dict(&json!({"schema": {}})).unwrap_err());
    assert!(message.contains("schema"), "{message}");
    let error = MemorySettings::from_dict(&json!({"llm": {"model": "gpt"}})).unwrap_err();
    assert_eq!(epic(&error), "E4");
    let message = configuration_message(
        MemorySettings::from_dict(&json!({"neo4j": {"uri": {"nested": 1}}})).unwrap_err(),
    );
    assert!(message.contains("neo4j.uri"), "{message}");
    assert!(MemorySettings::from_dict(&json!(["not", "an", "object"])).is_err());
}

#[test]
fn extraction_defaults_match_upstream_with_no_sidecar() {
    let extraction = MemorySettings::default().extraction;
    assert_eq!(extraction.config, ExtractionConfig::default());
    assert_eq!(extraction.config.extractor_type, ExtractorType::Pipeline);
    assert_eq!(extraction.spacy_endpoint, None);
    assert_eq!(extraction.gliner_endpoint, None);
    assert_eq!(extraction.spacy_timeout, Duration::from_secs(10));
    assert_eq!(extraction.gliner_timeout, Duration::from_secs(60));
}

#[test]
fn extraction_variables_are_honored() {
    let settings = read(&[
        ("NAM_EXTRACTION__EXTRACTOR_TYPE", "GLINER"),
        ("NAM_EXTRACTION__ENABLE_SPACY", "false"),
        ("NAM_EXTRACTION__ENABLE_GLINER", "true"),
        ("NAM_EXTRACTION__ENABLE_LLM_FALLBACK", "0"),
        ("NAM_EXTRACTION__MERGE_STRATEGY", "cascade"),
        ("NAM_EXTRACTION__FALLBACK_ON_EMPTY", "no"),
        ("NAM_EXTRACTION__SPACY_CONFIDENCE", "0.9"),
        ("NAM_EXTRACTION__GLINER_THRESHOLD", "0.4"),
        ("NAM_EXTRACTION__GLINER_RELATION_THRESHOLD", "0.6"),
        ("NAM_EXTRACTION__GLINER_SCHEMA", "poleo"),
        ("NAM_EXTRACTION__GLINER_MAX_WORDS", "200"),
        ("NAM_EXTRACTION__GLINER_CHUNK_OVERLAP", "0"),
        ("NAM_EXTRACTION__GLINER_EXTRACT_ATTRIBUTES", "true"),
        ("NAM_EXTRACTION__ENTITY_TYPES", "[\"PERSON\", \"OBJECT\"]"),
        ("NAM_EXTRACTION__EXTRACT_RELATIONS", "false"),
        ("NAM_EXTRACTION__EXTRACT_PREFERENCES", "false"),
        ("NAM_EXTRACTION__CONFIDENCE_THRESHOLD", "0.7"),
        (
            "NAM_EXTRACTION__SPACY_ENDPOINT",
            "http://127.0.0.1:8765/extract",
        ),
        ("NAM_EXTRACTION__SPACY_TIMEOUT_SECS", "5"),
        ("NAM_EXTRACTION__GLINER_ENDPOINT", "http://127.0.0.1:8766"),
        ("NAM_EXTRACTION__GLINER_TIMEOUT_SECS", "90"),
    ])
    .unwrap();
    let extraction = settings.extraction;
    let config = &extraction.config;
    assert_eq!(config.extractor_type, ExtractorType::Gliner);
    assert!(!config.enable_spacy && config.enable_gliner && !config.enable_llm_fallback);
    assert_eq!(config.merge_strategy, MergeStrategy::Cascade);
    assert!(!config.fallback_on_empty);
    assert!((config.spacy_confidence - 0.9).abs() < f64::EPSILON);
    assert!((config.gliner_threshold - 0.4).abs() < f64::EPSILON);
    assert_eq!(config.gliner_relation_threshold, Some(0.6));
    assert_eq!(config.gliner_schema.as_deref(), Some("poleo"));
    assert_eq!(config.gliner_max_words, 200);
    assert_eq!(config.gliner_chunk_overlap, 0);
    assert!(config.gliner_extract_attributes);
    assert_eq!(config.entity_types, ["PERSON", "OBJECT"]);
    assert!(!config.extract_relations && !config.extract_preferences);
    assert!((config.confidence_threshold - 0.7).abs() < f64::EPSILON);
    assert_eq!(
        extraction.spacy_endpoint.as_deref(),
        Some("http://127.0.0.1:8765/extract")
    );
    assert_eq!(extraction.spacy_timeout, Duration::from_secs(5));
    assert_eq!(
        extraction.gliner_endpoint.as_deref(),
        Some("http://127.0.0.1:8766")
    );
    assert_eq!(extraction.gliner_timeout, Duration::from_secs(90));
}

#[test]
fn invalid_extraction_values_are_rejected_by_name() {
    for (name, value) in [
        ("NAM_EXTRACTION__EXTRACTOR_TYPE", "regex"),
        ("NAM_EXTRACTION__MERGE_STRATEGY", "first_success"),
        ("NAM_EXTRACTION__GLINER_THRESHOLD", "1.5"),
        ("NAM_EXTRACTION__CONFIDENCE_THRESHOLD", "-0.1"),
        ("NAM_EXTRACTION__SPACY_CONFIDENCE", "high"),
        ("NAM_EXTRACTION__GLINER_MAX_WORDS", "0"),
        ("NAM_EXTRACTION__GLINER_CHUNK_OVERLAP", "-1"),
        ("NAM_EXTRACTION__ENTITY_TYPES", "PERSON,OBJECT"),
        ("NAM_EXTRACTION__ENTITY_TYPES", "[\"\"]"),
        ("NAM_EXTRACTION__SPACY_TIMEOUT_SECS", "0"),
        ("NAM_EXTRACTION__ENABLE_GLINER", "maybe"),
        ("NAM_EXTRACTION__PROVIDER", "spacy"),
    ] {
        let message = configuration_message(read(&[(name, value)]).unwrap_err());
        assert!(message.contains(name), "{message}");
        assert!(!message.contains(value) || value.len() < 3, "{message}");
    }
}

#[test]
fn sidecar_owned_and_llm_extraction_fields_are_not_implemented() {
    for (name, expected) in [
        ("NAM_EXTRACTION__SPACY_MODEL", "unscheduled"),
        ("NAM_EXTRACTION__GLINER_MODEL", "unscheduled"),
        ("NAM_EXTRACTION__GLINER_DEVICE", "unscheduled"),
        ("NAM_EXTRACTION__GLINER_QUANTIZE", "unscheduled"),
        ("NAM_EXTRACTION__GLINER_COMPILE", "unscheduled"),
        ("NAM_EXTRACTION__GLINER_OVERLAP_POLICY", "unscheduled"),
        ("NAM_EXTRACTION__LLM_MODEL", "E4"),
    ] {
        assert_eq!(epic(&read(&[(name, "x")]).unwrap_err()), expected, "{name}");
    }
}

#[test]
fn from_dict_reads_extraction_lists_and_rejects_other_arrays() {
    let settings = MemorySettings::from_dict(&json!({
        "extraction": {"entity_types": ["PERSON"], "enable_spacy": false,
            "gliner_endpoint": "http://127.0.0.1:8766", "gliner_relation_threshold": null}
    }))
    .unwrap();
    assert_eq!(settings.extraction.config.entity_types, ["PERSON"]);
    assert!(!settings.extraction.config.enable_spacy);
    assert_eq!(settings.extraction.config.gliner_relation_threshold, None);
    let message = configuration_message(
        MemorySettings::from_dict(&json!({"extraction": {"gliner_schema": ["poleo"]}}))
            .unwrap_err(),
    );
    assert!(message.contains("extraction.gliner_schema"), "{message}");
}

#[test]
fn debug_output_hides_sidecar_endpoints() {
    let settings = read(&[(
        "NAM_EXTRACTION__GLINER_ENDPOINT",
        "http://user:sidecar-secret@127.0.0.1:8766",
    )])
    .unwrap();
    let printed = format!("{settings:?}");
    assert!(!printed.contains("sidecar-secret"), "{printed}");
}

#[test]
fn resolution_defaults_match_upstream_and_resolve() {
    let resolution = MemorySettings::default().resolution;
    assert_eq!(resolution.config, ResolutionConfig::default());
    assert_eq!(resolution.config.strategy, ResolverStrategy::Composite);
    assert!(resolution.config.resolve_on_ingest);
    assert!((resolution.config.auto_merge_threshold - 0.90).abs() < f64::EPSILON);
    assert!((resolution.config.review_threshold - 0.85).abs() < f64::EPSILON);
    assert_eq!(resolution.config.candidate_limit, 12);
    assert_eq!(resolution.config.fuzzy_scorer, "token_sort_ratio");
    assert_eq!(resolution.config.scope, ResolutionScope::Global);
}

#[test]
fn every_resolution_variable_is_honored() {
    let settings = read(&[
        ("NAM_RESOLUTION__STRATEGY", "COMPOSITE"),
        ("NAM_RESOLUTION__EXACT_THRESHOLD", "0.99"),
        ("NAM_RESOLUTION__FUZZY_THRESHOLD", "0.7"),
        ("NAM_RESOLUTION__SEMANTIC_THRESHOLD", "0.6"),
        ("NAM_RESOLUTION__FUZZY_SCORER", "ratio"),
        ("NAM_RESOLUTION__RESOLVE_ON_INGEST", "false"),
        ("NAM_RESOLUTION__AUTO_MERGE_THRESHOLD", "0.95"),
        ("NAM_RESOLUTION__REVIEW_THRESHOLD", "0.8"),
        ("NAM_RESOLUTION__CANDIDATE_LIMIT", "3"),
        ("NAM_RESOLUTION__USE_ALIAS_GAZETTEER", "no"),
        ("NAM_RESOLUTION__USE_EMBEDDING_BLOCKING", "0"),
        ("NAM_RESOLUTION__CONTEXT_WINDOW_CHARS", "0"),
        ("NAM_RESOLUTION__SCOPE", "user"),
    ])
    .unwrap();
    let config = settings.resolution.config;
    assert_eq!(
        config,
        ResolutionConfig {
            strategy: ResolverStrategy::Composite,
            exact_threshold: 0.99,
            fuzzy_threshold: 0.7,
            semantic_threshold: 0.6,
            fuzzy_scorer: "ratio".to_owned(),
            resolve_on_ingest: false,
            auto_merge_threshold: 0.95,
            review_threshold: 0.8,
            candidate_limit: 3,
            use_alias_gazetteer: false,
            use_embedding_blocking: false,
            context_window_chars: 0,
            scope: ResolutionScope::User,
        }
    );
    assert_eq!(
        read(&[("NAM_RESOLUTION__STRATEGY", "none")])
            .unwrap()
            .resolution
            .config
            .strategy,
        ResolverStrategy::None
    );
}

#[test]
fn invalid_resolution_values_are_rejected_by_name() {
    for (name, value) in [
        ("NAM_RESOLUTION__STRATEGY", "magic"),
        ("NAM_RESOLUTION__FUZZY_THRESHOLD", "1.5"),
        ("NAM_RESOLUTION__AUTO_MERGE_THRESHOLD", "-0.1"),
        ("NAM_RESOLUTION__CANDIDATE_LIMIT", "0"),
        ("NAM_RESOLUTION__CONTEXT_WINDOW_CHARS", "-1"),
        ("NAM_RESOLUTION__SCOPE", "tenant"),
        ("NAM_RESOLUTION__RESOLVE_ON_INGEST", "maybe"),
        ("NAM_RESOLUTION__FUZZY_SCORER", " "),
        ("NAM_RESOLUTION__UNKNOWN", "x"),
    ] {
        let message = configuration_message(read(&[(name, value)]).unwrap_err());
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn single_strategy_resolvers_are_not_implemented() {
    for strategy in ["exact", "fuzzy", "semantic"] {
        let error = read(&[("NAM_RESOLUTION__STRATEGY", strategy)]).unwrap_err();
        assert!(error.is_not_implemented(), "{strategy}: {error}");
        assert_eq!(epic(&error), "unscheduled", "{strategy}");
        assert!(error.to_string().contains(strategy), "{error}");
    }
}

#[test]
fn from_dict_reads_resolution() {
    let settings = MemorySettings::from_dict(&json!({
        "resolution": {
            "strategy": "none",
            "resolve_on_ingest": false,
            "auto_merge_threshold": 0.93,
            "candidate_limit": 20,
            "scope": "global",
        }
    }))
    .unwrap();
    let config = settings.resolution.config;
    assert_eq!(config.strategy, ResolverStrategy::None);
    assert!(!config.resolve_on_ingest);
    assert!((config.auto_merge_threshold - 0.93).abs() < f64::EPSILON);
    assert_eq!(config.candidate_limit, 20);
}

#[test]
fn review_band_above_auto_merge_is_rejected_after_reading() {
    let message = configuration_message(
        read(&[
            ("NAM_RESOLUTION__REVIEW_THRESHOLD", "0.95"),
            ("NAM_RESOLUTION__AUTO_MERGE_THRESHOLD", "0.9"),
        ])
        .unwrap_err(),
    );
    assert!(message.contains("review_threshold"), "{message}");
    // Order does not matter: both bands are read before the check.
    let settings = read(&[
        ("NAM_RESOLUTION__REVIEW_THRESHOLD", "0.95"),
        ("NAM_RESOLUTION__AUTO_MERGE_THRESHOLD", "0.97"),
    ])
    .unwrap();
    assert!((settings.resolution.config.review_threshold - 0.95).abs() < f64::EPSILON);
    let error = MemorySettings::from_dict(&json!({
        "resolution": {"review_threshold": 0.99}
    }))
    .unwrap_err();
    assert!(matches!(error, SdkError::Configuration(_)), "{error}");
}
