//! Live background enrichment through the SDK client (upstream
//! `MemoryClient.connect` / `close` with `enrichment.enabled` and
//! `background_enabled`): `add_entity` queues the entity, the worker writes
//! the enrichment data, and `close` stops the worker.
//!
//! The provider is a fake injected with `MemoryClientBuilder`, so nothing
//! leaves the machine. Entity names carry a fresh UUID, so the test needs no
//! empty database and shares the enrichment fixture: set
//! `MUNINN_ENRICHMENT_0_9_URI` (or `MUNINN_FIXTURE_URI` with
//! `MUNINN_FIXTURE_DISPOSABLE=1`), or let it start a container;
//! `MUNINN_REQUIRE_NEO4J=1` turns a missing fixture into a failure.

#[path = "../../neo4j/tests/common/fixture.rs"]
#[allow(dead_code)]
mod fixture;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::AddEntityOptions;
use muninn_core::enrichment::{EnrichmentProvider, EnrichmentResult};
use muninn_neo4j::Neo4jClient;
use muninn_sdk::settings::{EmbeddingProvider, MemorySettings};
use muninn_sdk::{MemoryClient, Secret};
use serde_json::json;
use uuid::Uuid;

#[derive(Default)]
struct Mathematician {
    calls: AtomicUsize,
}

#[async_trait]
impl EnrichmentProvider for Mathematician {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn supports_entity_type(&self, entity_type: &str) -> bool {
        entity_type.eq_ignore_ascii_case("PERSON")
    }

    async fn enrich(
        &self,
        entity_name: &str,
        entity_type: &str,
        _context: Option<&str>,
        _language: &str,
    ) -> EnrichmentResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        EnrichmentResult {
            description: Some("English mathematician".into()),
            summary: Some("Mathematician".into()),
            confidence: 0.9,
            ..EnrichmentResult::success(entity_name, entity_type, "fake")
        }
    }
}

fn settings(config: &muninn_neo4j::Neo4jConfig) -> MemorySettings {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri.clone_from(&config.uri);
    settings.neo4j.username.clone_from(&config.username);
    settings.neo4j.password = Secret::new(config.password.clone());
    settings.embedding.provider = EmbeddingProvider::Hash;
    settings.embedding.dimensions = 8;
    settings.enrichment.config.enabled = true;
    settings
}

async fn wait_until_ready(fixture: &fixture::DockerFixture) {
    for _ in 0..60 {
        if let Ok(client) = Neo4jClient::connect(&fixture.config).await {
            if client.execute("RETURN 1 AS one", vec![]).await.is_ok() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("Neo4j did not become ready")
}

fn options() -> AddEntityOptions {
    AddEntityOptions {
        generate_embedding: false,
        ..AddEntityOptions::default()
    }
}

#[tokio::test]
async fn add_entity_is_enriched_in_the_background_and_close_stops_the_worker() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_ENRICHMENT_0_9_URI") else {
        return;
    };
    wait_until_ready(&fixture).await;
    let provider = Arc::new(Mathematician::default());
    let client = MemoryClient::builder(settings(&fixture.config))
        .enrichment_provider(provider.clone())
        .connect()
        .await
        .expect("connect over Bolt");
    let service = client
        .background_enrichment()
        .expect("enabled + background_enabled starts the service");
    assert!(service.is_running());

    let name = format!("Ada Lovelace {}", Uuid::new_v4());
    let (entity, _) = client
        .long_term()
        .add_entity(&name, "PERSON", options())
        .await
        .expect("add entity");
    let mut metadata = None;
    for _ in 0..300 {
        let read = client
            .long_term()
            .get_entity(entity.id)
            .await
            .unwrap()
            .unwrap();
        if read.metadata.contains_key("enriched_summary") {
            metadata = Some(read.metadata);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let metadata = metadata.expect("enrichment within 30 s");
    assert_eq!(metadata["enriched_summary"], json!("Mathematician"));
    assert_eq!(
        metadata["enriched_description"],
        json!("English mathematician")
    );
    assert_eq!(metadata["enrichment_provider"], json!("fake"));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    client.close().await.expect("close");
    // The worker held the provider; once it is stopped and the client is
    // gone, the test owns the only reference.
    assert_eq!(Arc::strong_count(&provider), 1);
}

#[tokio::test]
async fn background_disabled_starts_no_service_like_upstream() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_ENRICHMENT_0_9_URI") else {
        return;
    };
    wait_until_ready(&fixture).await;
    let provider = Arc::new(Mathematician::default());
    let mut settings = settings(&fixture.config);
    settings.enrichment.config.background_enabled = false;
    let client = MemoryClient::builder(settings)
        .enrichment_provider(provider.clone())
        .connect()
        .await
        .expect("connect over Bolt");
    assert!(client.background_enrichment().is_none());
    let name = format!("Charles Babbage {}", Uuid::new_v4());
    client
        .long_term()
        .add_entity(&name, "PERSON", options())
        .await
        .expect("add entity");
    client.close().await.expect("close");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}
