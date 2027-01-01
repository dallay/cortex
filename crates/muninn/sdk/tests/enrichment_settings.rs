//! `enrichment` and `geocoding` settings (upstream `EnrichmentConfig` and
//! `GeocodingConfig`) and how `MemoryClient::connect` validates them before
//! it opens a connection. Nothing here touches the network or a database:
//! every connect targets a closed port and must fail before reaching it, or
//! with a connection error after the providers were built.

use muninn_core::enrichment::{EnrichmentProviderKind, GeocodingProviderKind};
use muninn_sdk::settings::{EmbeddingProvider, MemorySettings};
use muninn_sdk::{MemoryClient, SdkError, Secret};
use serde_json::json;

fn read(pairs: &[(&str, &str)]) -> Result<MemorySettings, SdkError> {
    MemorySettings::from_vars(
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    )
}

fn configuration_message(error: SdkError) -> String {
    match error {
        SdkError::Configuration(message) => message,
        other => panic!("expected Configuration, got {other:?}"),
    }
}

/// Settings that can only fail: nothing listens on port 1.
fn offline() -> MemorySettings {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri = "bolt://127.0.0.1:1".to_owned();
    settings.neo4j.password = Secret::new("synthetic");
    settings.embedding.provider = EmbeddingProvider::None;
    settings
}

#[test]
fn defaults_match_upstream_and_keep_both_features_off() {
    let settings = MemorySettings::default();
    let enrichment = settings.enrichment.core_config();
    assert!(!enrichment.enabled);
    assert_eq!(enrichment.providers, [EnrichmentProviderKind::Wikimedia]);
    assert!(!enrichment.diffbot_api_key.is_set());
    assert!((enrichment.wikimedia_rate_limit - 0.5).abs() < f64::EPSILON);
    assert!((enrichment.diffbot_rate_limit - 0.2).abs() < f64::EPSILON);
    assert!(enrichment.cache_results);
    assert_eq!(enrichment.cache_ttl_hours, 168);
    assert!(enrichment.background_enabled);
    assert_eq!(enrichment.queue_max_size, 1000);
    assert_eq!(enrichment.max_retries, 3);
    assert!((enrichment.retry_delay_seconds - 60.0).abs() < f64::EPSILON);
    assert_eq!(
        enrichment.entity_types,
        ["PERSON", "ORGANIZATION", "LOCATION", "EVENT"]
    );
    assert!((enrichment.min_confidence - 0.7).abs() < f64::EPSILON);
    assert_eq!(enrichment.language, "en");
    assert_eq!(enrichment.user_agent, "neo4j-agent-memory/1.0");

    let geocoding = settings.geocoding.core_config();
    assert!(!geocoding.enabled);
    assert_eq!(geocoding.provider, GeocodingProviderKind::Nominatim);
    assert!(!geocoding.api_key.is_set());
    assert!(geocoding.cache_results);
    assert!((geocoding.rate_limit_per_second - 1.0).abs() < f64::EPSILON);
    assert_eq!(geocoding.user_agent, "neo4j-agent-memory");
}

#[test]
fn every_enrichment_variable_is_honored() {
    let settings = read(&[
        ("NAM_ENRICHMENT__ENABLED", "true"),
        ("NAM_ENRICHMENT__PROVIDERS", r#"["diffbot","Wikimedia"]"#),
        ("NAM_ENRICHMENT__DIFFBOT_API_KEY", "diffbot-secret"),
        ("NAM_ENRICHMENT__WIKIMEDIA_RATE_LIMIT", "1.5"),
        ("NAM_ENRICHMENT__DIFFBOT_RATE_LIMIT", "0.25"),
        ("NAM_ENRICHMENT__CACHE_RESULTS", "false"),
        ("NAM_ENRICHMENT__CACHE_TTL_HOURS", "2"),
        ("NAM_ENRICHMENT__BACKGROUND_ENABLED", "no"),
        ("NAM_ENRICHMENT__QUEUE_MAX_SIZE", "5"),
        ("NAM_ENRICHMENT__MAX_RETRIES", "0"),
        ("NAM_ENRICHMENT__RETRY_DELAY_SECONDS", "1.5"),
        ("NAM_ENRICHMENT__ENTITY_TYPES", "[]"),
        ("NAM_ENRICHMENT__MIN_CONFIDENCE", "0.2"),
        ("nam_enrichment__language", "de"),
        ("NAM_ENRICHMENT__USER_AGENT", "agent/2"),
    ])
    .unwrap();
    let config = settings.enrichment.core_config();
    assert!(config.enabled);
    assert_eq!(
        config.providers,
        [
            EnrichmentProviderKind::Diffbot,
            EnrichmentProviderKind::Wikimedia
        ]
    );
    assert_eq!(config.diffbot_api_key.as_deref(), Some("diffbot-secret"));
    assert!((config.wikimedia_rate_limit - 1.5).abs() < f64::EPSILON);
    assert!((config.diffbot_rate_limit - 0.25).abs() < f64::EPSILON);
    assert!(!config.cache_results);
    assert_eq!(config.cache_ttl_hours, 2);
    assert!(!config.background_enabled);
    assert_eq!(config.queue_max_size, 5);
    assert_eq!(config.max_retries, 0);
    assert!((config.retry_delay_seconds - 1.5).abs() < f64::EPSILON);
    assert!(config.entity_types.is_empty(), "empty means every type");
    assert!((config.min_confidence - 0.2).abs() < f64::EPSILON);
    assert_eq!(config.language, "de");
    assert_eq!(config.user_agent, "agent/2");
}

#[test]
fn every_geocoding_variable_is_honored() {
    let settings = read(&[
        ("NAM_GEOCODING__ENABLED", "1"),
        ("NAM_GEOCODING__PROVIDER", "GOOGLE"),
        ("NAM_GEOCODING__API_KEY", "maps-secret"),
        ("NAM_GEOCODING__CACHE_RESULTS", "off"),
        ("NAM_GEOCODING__RATE_LIMIT_PER_SECOND", "0.5"),
        ("NAM_GEOCODING__USER_AGENT", "geo/1"),
    ])
    .unwrap();
    let config = settings.geocoding.core_config();
    assert!(config.enabled);
    assert_eq!(config.provider, GeocodingProviderKind::Google);
    assert_eq!(config.api_key.as_deref(), Some("maps-secret"));
    assert!(!config.cache_results);
    assert!((config.rate_limit_per_second - 0.5).abs() < f64::EPSILON);
    assert_eq!(config.user_agent, "geo/1");
}

#[test]
fn out_of_range_values_are_rejected_by_name_like_upstream() {
    for (name, value) in [
        ("NAM_ENRICHMENT__ENABLED", "maybe"),
        ("NAM_ENRICHMENT__PROVIDERS", "wikimedia"),
        ("NAM_ENRICHMENT__PROVIDERS", r#"["dbpedia"]"#),
        ("NAM_ENRICHMENT__WIKIMEDIA_RATE_LIMIT", "0"),
        ("NAM_ENRICHMENT__DIFFBOT_RATE_LIMIT", "-1"),
        ("NAM_ENRICHMENT__CACHE_TTL_HOURS", "0"),
        ("NAM_ENRICHMENT__QUEUE_MAX_SIZE", "0"),
        ("NAM_ENRICHMENT__MAX_RETRIES", "-1"),
        ("NAM_ENRICHMENT__RETRY_DELAY_SECONDS", "0.5"),
        ("NAM_ENRICHMENT__MIN_CONFIDENCE", "1.5"),
        ("NAM_ENRICHMENT__USER_AGENT", "  "),
        ("NAM_ENRICHMENT__LANGUAGE", ""),
        ("NAM_ENRICHMENT__COLOR", "blue"),
        ("NAM_GEOCODING__PROVIDER", "mapbox"),
        ("NAM_GEOCODING__RATE_LIMIT_PER_SECOND", "0"),
        ("NAM_GEOCODING__CACHE_RESULTS", "sometimes"),
        ("NAM_GEOCODING__USER_AGENT", ""),
        ("NAM_GEOCODING__ZOOM", "3"),
    ] {
        let message = configuration_message(read(&[(name, value)]).unwrap_err());
        assert!(message.contains(name), "{name}: {message}");
    }
}

#[test]
fn from_dict_reads_both_sections_with_list_fields() {
    let settings = MemorySettings::from_dict(&json!({
        "enrichment": {
            "enabled": true,
            "providers": ["wikimedia"],
            "entity_types": ["PERSON"],
            "diffbot_api_key": null,
            "queue_max_size": 7
        },
        "geocoding": {"enabled": true, "api_key": "k", "rate_limit_per_second": 2}
    }))
    .unwrap();
    let enrichment = settings.enrichment.core_config();
    assert!(enrichment.enabled);
    assert_eq!(enrichment.entity_types, ["PERSON"]);
    assert_eq!(enrichment.queue_max_size, 7);
    assert!(!enrichment.diffbot_api_key.is_set());
    let geocoding = settings.geocoding.core_config();
    assert!(geocoding.enabled);
    assert_eq!(geocoding.api_key.as_deref(), Some("k"));
    assert!((geocoding.rate_limit_per_second - 2.0).abs() < f64::EPSILON);

    let message = configuration_message(
        MemorySettings::from_dict(&json!({"geocoding": {"provider": ["google"]}})).unwrap_err(),
    );
    assert!(message.contains("geocoding.provider"), "{message}");
}

#[test]
fn secrets_never_reach_debug_output_or_errors() {
    let settings = read(&[
        ("NAM_ENRICHMENT__DIFFBOT_API_KEY", "diffbot-secret"),
        ("NAM_GEOCODING__API_KEY", "maps-secret"),
    ])
    .unwrap();
    let printed = format!("{settings:?} {:?}", settings.enrichment.core_config());
    assert!(!printed.contains("diffbot-secret"), "{printed}");
    assert!(!printed.contains("maps-secret"), "{printed}");
    let error = read(&[("NAM_ENRICHMENT__QUEUE_MAX_SIZE", "hunter2-secret")]).unwrap_err();
    assert!(!error.to_string().contains("hunter2-secret"));
}

#[tokio::test]
async fn diffbot_without_a_key_fails_before_connecting() {
    let mut settings = offline();
    settings.enrichment.config.enabled = true;
    settings.enrichment.config.providers = vec![EnrichmentProviderKind::Diffbot];
    match MemoryClient::connect(settings).await {
        Err(SdkError::Validation(message)) => {
            assert!(message.contains("diffbot_api_key"), "{message}");
        }
        Err(other) => panic!("expected Validation, got {other:?}"),
        Ok(_) => panic!("nothing listens on port 1"),
    }
}

#[tokio::test]
async fn an_invalid_wikimedia_language_fails_before_connecting() {
    let mut settings = offline();
    settings.enrichment.config.enabled = true;
    settings.enrichment.config.language = "en/../../evil".to_owned();
    match MemoryClient::connect(settings).await {
        Err(SdkError::Configuration(message)) => {
            assert!(message.contains("enrichment"), "{message}");
        }
        Err(other) => panic!("expected Configuration, got {other:?}"),
        Ok(_) => panic!("nothing listens on port 1"),
    }
}

#[tokio::test]
async fn a_disabled_section_is_not_validated_like_upstream() {
    // Upstream's factory returns None before looking at the providers.
    let mut settings = offline();
    settings.enrichment.config.providers = vec![EnrichmentProviderKind::Diffbot];
    assert!(matches!(
        MemoryClient::connect(settings).await,
        Err(SdkError::Connection(_))
    ));
}

#[tokio::test]
async fn google_geocoding_is_not_implemented_and_fails_before_connecting() {
    let mut settings = offline();
    settings.geocoding.config.enabled = true;
    settings.geocoding.config.provider = GeocodingProviderKind::Google;
    settings.geocoding.api_key = Some(Secret::new("maps-secret"));
    match MemoryClient::connect(settings).await {
        Err(error @ SdkError::NotImplemented { .. }) => {
            assert!(!error.to_string().contains("maps-secret"), "{error}");
        }
        Err(other) => panic!("expected NotImplemented, got {other:?}"),
        Ok(_) => panic!("nothing listens on port 1"),
    }
}

#[tokio::test]
async fn google_geocoding_without_a_key_is_a_validation_error() {
    let mut settings = offline();
    settings.geocoding.config.enabled = true;
    settings.geocoding.config.provider = GeocodingProviderKind::Google;
    assert!(matches!(
        MemoryClient::connect(settings).await,
        Err(SdkError::Validation(_))
    ));
}

#[tokio::test]
async fn enabled_wikimedia_and_nominatim_build_offline_then_reach_the_database() {
    let mut settings = offline();
    settings.enrichment.config.enabled = true;
    settings.geocoding.config.enabled = true;
    assert!(matches!(
        MemoryClient::connect(settings).await,
        Err(SdkError::Connection(_))
    ));
}
