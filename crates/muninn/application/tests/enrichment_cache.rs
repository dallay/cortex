//! Per-provider enrichment cache and composite fallback
//! (`enrichment/factory.py` `CachedEnrichmentProvider`,
//! `CompositeEnrichmentProvider`, `create_enrichment_service`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use std::time::Duration;

use muninn_application::enrichment::{
    create_enrichment_provider, CachedEnrichmentProvider, CompositeEnrichmentProvider,
    EnrichmentService,
};
use muninn_core::enrichment::{
    ApiKey, EnrichmentAttributes, EnrichmentConfig, EnrichmentFailure, EnrichmentProvider,
    EnrichmentProviderKind, EnrichmentResult, EnrichmentStatus, EntityEnrichmentStore,
};
use muninn_core::model::{Entity, Metadata};
use muninn_core::MemoryResult;
use uuid::Uuid;

type Answer = Box<dyn Fn(&str, &str) -> EnrichmentResult + Send + Sync>;

struct Scripted {
    name: &'static str,
    types: &'static [&'static str],
    calls: AtomicUsize,
    answer: Answer,
}

#[async_trait]
impl EnrichmentProvider for Scripted {
    fn name(&self) -> &'static str {
        self.name
    }

    fn supported_entity_types(&self) -> Vec<String> {
        self.types.iter().map(|kind| (*kind).to_owned()).collect()
    }

    fn supports_entity_type(&self, entity_type: &str) -> bool {
        self.types
            .iter()
            .any(|kind| kind.eq_ignore_ascii_case(entity_type))
    }

    async fn enrich(
        &self,
        entity_name: &str,
        entity_type: &str,
        _context: Option<&str>,
        _language: &str,
    ) -> EnrichmentResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.answer)(entity_name, entity_type)
    }
}

fn scripted(name: &'static str, answer: Answer) -> Arc<Scripted> {
    typed(name, &["PERSON"], answer)
}

fn typed(name: &'static str, types: &'static [&'static str], answer: Answer) -> Arc<Scripted> {
    Arc::new(Scripted {
        name,
        types,
        calls: AtomicUsize::new(0),
        answer,
    })
}

fn failing(provider: &'static str, failure: EnrichmentFailure) -> Answer {
    Box::new(move |name, kind| EnrichmentResult::failed(name, kind, provider, failure))
}

fn calls(provider: &Scripted) -> usize {
    provider.calls.load(Ordering::SeqCst)
}

fn data(provider: &'static str) -> Answer {
    Box::new(move |name, kind| {
        let mut result = EnrichmentResult::absent(name, kind, provider);
        result.status = EnrichmentStatus::Success;
        result.description = Some(format!("{provider} description"));
        result
    })
}

fn not_found(provider: &'static str) -> Answer {
    Box::new(move |name, kind| EnrichmentResult::absent(name, kind, provider))
}

fn entity(name: &str) -> Entity {
    Entity {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        canonical_name: Some(name.to_owned()),
        entity_type: "PERSON".to_owned(),
        subtype: None,
        description: None,
        confidence: 1.0,
        aliases: Vec::new(),
        embedding: None,
        created_at: Utc::now(),
        updated_at: None,
        metadata: Metadata::new(),
    }
}

#[derive(Default)]
struct RecordingWriter {
    writes: Mutex<Vec<(Uuid, EnrichmentAttributes)>>,
}

#[async_trait]
impl EntityEnrichmentStore for RecordingWriter {
    async fn write_enrichment(
        &self,
        entity_id: Uuid,
        attributes: &EnrichmentAttributes,
    ) -> MemoryResult<bool> {
        self.writes
            .lock()
            .unwrap()
            .push((entity_id, attributes.clone()));
        Ok(true)
    }
}

fn both_providers() -> EnrichmentConfig {
    EnrichmentConfig {
        enabled: true,
        providers: vec![
            EnrichmentProviderKind::Wikimedia,
            EnrichmentProviderKind::Diffbot,
        ],
        diffbot_api_key: ApiKey::new("synthetic-key"),
        ..EnrichmentConfig::default()
    }
}

/// Regression: the service used to share one cache keyed only by
/// `TYPE:name`, so provider A's cached `not_found` answered for provider B.
#[tokio::test]
async fn one_providers_not_found_does_not_hide_another_provider() {
    let first = scripted("wikimedia", not_found("wikimedia"));
    let second = scripted("diffbot", data("diffbot"));
    let writer = Arc::new(RecordingWriter::default());
    let service = EnrichmentService::new(
        both_providers(),
        vec![first.clone(), second.clone()],
        Some(writer.clone()),
    )
    .unwrap();
    let ada = entity("Ada");
    for _ in 0..2 {
        let outcome = service.enrich(&ada).await.unwrap();
        assert_eq!(outcome.status, EnrichmentStatus::Success);
        assert_eq!(outcome.provider.as_deref(), Some("diffbot"));
        assert!(outcome.persisted);
    }
    assert_eq!(
        first.calls.load(Ordering::SeqCst),
        1,
        "A's answer is cached"
    );
    assert_eq!(
        second.calls.load(Ordering::SeqCst),
        1,
        "B's answer is cached"
    );
    let writes = writer.writes.lock().unwrap();
    assert_eq!(writes.len(), 2);
    assert!(writes
        .iter()
        .all(|(_, attributes)| attributes.enriched_description.as_deref()
            == Some("diffbot description")));
}

// --- CachedEnrichmentProvider (`TestCachedEnrichmentProvider`) ---

#[tokio::test]
async fn a_cache_hit_skips_the_provider_and_keys_are_normalized() {
    let inner = scripted("wikimedia", data("wikimedia"));
    let cached = CachedEnrichmentProvider::new(inner.clone());
    let first = cached.enrich("Albert Einstein", "PERSON", None, "en").await;
    let (second, hit) = cached
        .enrich_tracked("  albert einstein ", "person", None, "en")
        .await;
    assert!(hit);
    assert_eq!(first, second, "a hit repeats the stored answer verbatim");
    assert_eq!(calls(&inner), 1);
    assert_eq!(cached.cache_size(), 1);
    cached.clear_cache();
    assert_eq!(cached.cache_size(), 0);
    cached.enrich("Albert Einstein", "PERSON", None, "en").await;
    assert_eq!(calls(&inner), 2);
}

#[tokio::test]
async fn the_cache_delegates_identity_and_type_support() {
    let inner = typed("diffbot", &["PERSON", "ORGANIZATION"], data("diffbot"));
    let cached = CachedEnrichmentProvider::new(inner);
    assert_eq!(cached.name(), "diffbot");
    assert_eq!(cached.supported_entity_types(), ["PERSON", "ORGANIZATION"]);
    assert!(cached.supports_entity_type("organization"));
    assert!(!cached.supports_entity_type("EVENT"));
}

#[tokio::test]
async fn only_success_and_not_found_answers_are_cached() {
    for (answer, cached_expected) in [
        (data("wikimedia"), true),
        (not_found("wikimedia"), true),
        (failing("wikimedia", EnrichmentFailure::Service), false),
        (failing("wikimedia", EnrichmentFailure::RateLimited), false),
    ] {
        let inner = scripted("wikimedia", answer);
        let cached = CachedEnrichmentProvider::new(inner.clone());
        cached.enrich("Ada", "PERSON", None, "en").await;
        cached.enrich("Ada", "PERSON", None, "en").await;
        assert_eq!(cached.cache_size(), usize::from(cached_expected));
        assert_eq!(calls(&inner), if cached_expected { 1 } else { 2 });
    }
}

#[tokio::test]
async fn an_expired_entry_is_removed_when_read() {
    let inner = scripted("wikimedia", data("wikimedia"));
    let cached = CachedEnrichmentProvider::with_limits(inner.clone(), 10, Duration::ZERO);
    cached.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(cached.cache_size(), 1);
    let (_, hit) = cached.enrich_tracked("Ada", "PERSON", None, "en").await;
    assert!(!hit, "a zero TTL never hits");
    assert_eq!(calls(&inner), 2);
    assert_eq!(cached.cache_size(), 1, "the expired entry was replaced");
}

#[tokio::test]
async fn a_full_cache_evicts_the_oldest_tenth() {
    let inner = scripted("wikimedia", data("wikimedia"));
    let cached = CachedEnrichmentProvider::with_limits(inner.clone(), 20, Duration::from_secs(60));
    for index in 0..20 {
        cached
            .enrich(&format!("name-{index}"), "PERSON", None, "en")
            .await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(cached.cache_size(), 20);
    cached.enrich("name-20", "PERSON", None, "en").await;
    assert_eq!(cached.cache_size(), 19, "two evicted, one inserted");
    let before = calls(&inner);
    for evicted in ["name-0", "name-1"] {
        let (_, hit) = cached.enrich_tracked(evicted, "PERSON", None, "en").await;
        assert!(!hit, "{evicted} was among the oldest tenth");
    }
    assert_eq!(calls(&inner), before + 2);
    let (_, hit) = cached.enrich_tracked("name-19", "PERSON", None, "en").await;
    assert!(hit);
}

/// Upstream evicts `max // 10`, zero below ten; at least one entry goes here.
#[tokio::test]
async fn a_tiny_cache_still_holds_its_bound() {
    let inner = scripted("wikimedia", data("wikimedia"));
    let cached = CachedEnrichmentProvider::with_limits(inner, 1, Duration::from_secs(60));
    cached.enrich("a", "PERSON", None, "en").await;
    cached.enrich("b", "PERSON", None, "en").await;
    assert_eq!(cached.cache_size(), 1);
    assert!(cached.enrich_tracked("b", "PERSON", None, "en").await.1);
    assert!(!cached.enrich_tracked("a", "PERSON", None, "en").await.1);
}

// --- CompositeEnrichmentProvider (`TestCompositeEnrichmentProvider`) ---

#[test]
fn a_composite_requires_providers() {
    let error = CompositeEnrichmentProvider::new(Vec::new()).err().unwrap();
    assert_eq!(
        error.to_string(),
        "invalid input: composite enrichment requires at least one provider"
    );
}

#[tokio::test]
async fn the_composite_tries_providers_in_order_and_stops_on_data() {
    let first = scripted("diffbot", not_found("diffbot"));
    let second = scripted("wikimedia", data("wikimedia"));
    let third = scripted("wikimedia", data("unused"));
    let composite =
        CompositeEnrichmentProvider::new(vec![first.clone(), second.clone(), third.clone()])
            .unwrap();
    assert_eq!(composite.name(), "composite");
    let result = composite.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(result.provider, "wikimedia");
    assert!(result.has_data());
    assert_eq!((calls(&first), calls(&second), calls(&third)), (1, 1, 0));
}

#[tokio::test]
async fn the_composite_skips_unsupported_providers_and_unions_types() {
    let people = typed("diffbot", &["PERSON"], data("diffbot"));
    let places = typed("wikimedia", &["LOCATION", "PERSON"], data("wikimedia"));
    let composite = CompositeEnrichmentProvider::new(vec![people.clone(), places.clone()]).unwrap();
    assert_eq!(composite.supported_entity_types(), ["PERSON", "LOCATION"]);
    assert!(composite.supports_entity_type("location"));
    assert!(!composite.supports_entity_type("EVENT"));
    let result = composite.enrich("Paris", "LOCATION", None, "en").await;
    assert_eq!(result.provider, "wikimedia");
    assert_eq!(calls(&people), 0);
    assert_eq!(composite.providers().len(), 2);
}

#[tokio::test]
async fn the_composite_stops_on_rate_limit_and_otherwise_returns_the_last_answer() {
    let limited = scripted(
        "diffbot",
        failing("diffbot", EnrichmentFailure::RateLimited),
    );
    let unused = scripted("wikimedia", data("wikimedia"));
    let composite = CompositeEnrichmentProvider::new(vec![limited, unused.clone()]).unwrap();
    let result = composite.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(result.status, EnrichmentStatus::RateLimited);
    assert_eq!(calls(&unused), 0);

    let failed = scripted("diffbot", failing("diffbot", EnrichmentFailure::Service));
    let absent = scripted("wikimedia", not_found("wikimedia"));
    let composite = CompositeEnrichmentProvider::new(vec![failed, absent]).unwrap();
    let result = composite.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(result.status, EnrichmentStatus::NotFound);
    assert_eq!(result.provider, "wikimedia", "the last answer is returned");
}

#[tokio::test]
async fn the_composite_reports_not_found_when_no_provider_supports_the_type() {
    let provider = scripted("wikimedia", data("wikimedia"));
    let composite = CompositeEnrichmentProvider::new(vec![provider.clone()]).unwrap();
    let result = composite.enrich("Big Bang", "EVENT", None, "en").await;
    assert_eq!(result.status, EnrichmentStatus::NotFound);
    assert_eq!(result.provider, "composite");
    assert_eq!(result.failure, None);
    assert_eq!(calls(&provider), 0);
}

// --- create_enrichment_provider (`TestCreateEnrichmentService`) ---

fn adapters() -> (
    Arc<Scripted>,
    Arc<Scripted>,
    Vec<Arc<dyn EnrichmentProvider>>,
) {
    let wikimedia = scripted("wikimedia", data("wikimedia"));
    let diffbot = scripted("diffbot", data("diffbot"));
    let list: Vec<Arc<dyn EnrichmentProvider>> = vec![wikimedia.clone(), diffbot.clone()];
    (wikimedia, diffbot, list)
}

#[test]
fn the_factory_returns_none_when_disabled_or_none_is_selected() {
    let (_, _, list) = adapters();
    assert!(
        create_enrichment_provider(&EnrichmentConfig::default(), list)
            .unwrap()
            .is_none()
    );
    let (_, _, list) = adapters();
    let config = EnrichmentConfig {
        enabled: true,
        providers: vec![EnrichmentProviderKind::None],
        ..EnrichmentConfig::default()
    };
    assert!(create_enrichment_provider(&config, list).unwrap().is_none());
    let config = EnrichmentConfig {
        enabled: true,
        ..EnrichmentConfig::default()
    };
    assert!(
        create_enrichment_provider(&config, Vec::new())
            .unwrap()
            .is_none(),
        "no selected adapter, no provider"
    );
}

#[tokio::test]
async fn the_factory_wraps_a_single_provider_in_its_cache() {
    let (wikimedia, diffbot, list) = adapters();
    let config = EnrichmentConfig {
        enabled: true,
        ..EnrichmentConfig::default()
    };
    let provider = create_enrichment_provider(&config, list).unwrap().unwrap();
    assert_eq!(provider.name(), "wikimedia");
    provider.enrich("Ada", "PERSON", None, "en").await;
    provider.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(calls(&wikimedia), 1, "cached");
    assert_eq!(calls(&diffbot), 0, "not selected");

    let (wikimedia, _, list) = adapters();
    let config = EnrichmentConfig {
        enabled: true,
        cache_results: false,
        ..EnrichmentConfig::default()
    };
    let provider = create_enrichment_provider(&config, list).unwrap().unwrap();
    provider.enrich("Ada", "PERSON", None, "en").await;
    provider.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(calls(&wikimedia), 2, "uncached");
}

#[tokio::test]
async fn the_factory_combines_several_providers_in_a_composite() {
    let (wikimedia, diffbot, list) = adapters();
    let provider = create_enrichment_provider(&both_providers(), list)
        .unwrap()
        .unwrap();
    assert_eq!(provider.name(), "composite");
    let result = provider.enrich("Ada", "PERSON", None, "en").await;
    assert_eq!(result.provider, "wikimedia");
    assert_eq!((calls(&wikimedia), calls(&diffbot)), (1, 0));
}

/// Deliberate deviation: upstream warns and skips Diffbot without a key;
/// Muninn refuses the configuration instead of silently degrading.
#[test]
fn the_factory_refuses_diffbot_without_a_key() {
    let (_, _, list) = adapters();
    let config = EnrichmentConfig {
        enabled: true,
        providers: vec![EnrichmentProviderKind::Diffbot],
        ..EnrichmentConfig::default()
    };
    let error = create_enrichment_provider(&config, list).err().unwrap();
    assert_eq!(
        error.to_string(),
        "invalid input: enrichment.diffbot_api_key is required when the diffbot provider is selected"
    );
}
