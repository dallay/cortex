//! Live enrichment round trip (agent-memory 0.9.0
//! `BackgroundEnrichmentService._update_entity` and
//! `LongTermMemory._parse_entity`): `add_entity(enrich = true)` queues the
//! entity, the worker writes `enrichment_data`, and the read folds it back into
//! the entity metadata.
//!
//! The test needs no schema and no empty database: every entity name carries a
//! fresh UUID, so it can share a fixture. Set `MUNINN_ENRICHMENT_0_9_URI` (or
//! `MUNINN_FIXTURE_URI` with `MUNINN_FIXTURE_DISPOSABLE=1`), or let it start a
//! container; `MUNINN_REQUIRE_NEO4J=1` turns a missing fixture into a failure.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::background::{
    BackgroundEnrichmentConfig, BackgroundEnrichmentService, EnrichedCallback,
};
use muninn_application::{AddEntityOptions, LongTermMemory};
use muninn_core::enrichment::{EnrichmentProvider, EnrichmentResult, EnrichmentStatus};
use muninn_core::resolution::{DeduplicationAction, ResolutionConfig};
use muninn_neo4j::{Neo4jClient, Neo4jLongTermStore};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

#[path = "common/fixture.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::DockerFixture;

struct Mathematician;

#[async_trait]
impl EnrichmentProvider for Mathematician {
    fn name(&self) -> &'static str {
        "wikimedia"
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
        let mut result = EnrichmentResult {
            description: Some("English mathematician".into()),
            summary: Some("Mathematician".into()),
            wikipedia_url: Some("https://en.wikipedia.org/wiki/Ada_Lovelace".into()),
            source_url: Some("https://en.wikipedia.org/wiki/Ada_Lovelace".into()),
            confidence: 0.9,
            ..EnrichmentResult::success(entity_name, entity_type, "wikimedia")
        };
        result.metadata.insert("lang".into(), json!("en"));
        result
    }
}

async fn connect(fixture: &DockerFixture) -> Neo4jClient {
    for _ in 0..60 {
        if let Ok(client) = Neo4jClient::connect(&fixture.config).await {
            if client.execute("RETURN 1 AS one", vec![]).await.is_ok() {
                return client;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("Neo4j did not become ready")
}

#[tokio::test]
async fn enriched_entities_read_back_their_enrichment_data() {
    let Some(fixture) = DockerFixture::start("MUNINN_ENRICHMENT_0_9_URI") else {
        return;
    };
    let client = connect(&fixture).await;
    let store = Arc::new(Neo4jLongTermStore::new(client.clone()));
    let (sender, mut events) = mpsc::unbounded_channel();
    let callback: EnrichedCallback = Arc::new(move |id, result: &EnrichmentResult| {
        let _ = sender.send((id, result.status));
    });
    let service = Arc::new(BackgroundEnrichmentService::new(
        store.clone(),
        Arc::new(Mathematician),
        BackgroundEnrichmentConfig {
            retry_delay: Duration::from_millis(10),
            ..BackgroundEnrichmentConfig::default()
        },
        Some(callback),
    ));
    let memory = LongTermMemory::new(store.clone(), None, false)
        .unwrap()
        .with_background_enrichment(service.clone());
    service.start().await;

    // Spec scenario: an enriched entity reads back its data.
    let name = format!("Ada Lovelace {}", Uuid::new_v4());
    let (entity, _) = memory
        .add_entity(
            &name,
            "PERSON",
            AddEntityOptions {
                generate_embedding: false,
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap();
    let (id, status) = tokio::time::timeout(Duration::from_secs(30), events.recv())
        .await
        .expect("enrichment within 30 s")
        .unwrap();
    assert_eq!((id, status), (entity.id, EnrichmentStatus::Success));

    let read = memory.get_entity(entity.id).await.unwrap().unwrap();
    let metadata = &read.metadata;
    assert_eq!(metadata["enriched_summary"], json!("Mathematician"));
    assert_eq!(metadata["enrichment_metadata"], json!({"lang": "en"}));
    assert_eq!(
        metadata["enriched_description"],
        json!("English mathematician")
    );
    assert_eq!(metadata["enrichment_provider"], json!("wikimedia"));
    assert_eq!(metadata["enrichment_confidence"], json!(0.9));
    assert_eq!(
        metadata["wikipedia_url"],
        json!("https://en.wikipedia.org/wiki/Ada_Lovelace")
    );
    assert_eq!(
        metadata["source_url"],
        json!("https://en.wikipedia.org/wiki/Ada_Lovelace")
    );
    let enriched_at = metadata["enriched_at"].as_str().unwrap();
    assert!(
        chrono::DateTime::parse_from_rfc3339(enriched_at).is_ok(),
        "{enriched_at}"
    );

    // The stored blob is the redacted JSON of the answer's data fields.
    let rows = client
        .execute(
            "MATCH (e:Entity {id: $id}) RETURN e.enrichment_data AS data",
            vec![("id", entity.id.to_string().into())],
        )
        .await
        .unwrap();
    let blob: String = rows[0].get("data").unwrap();
    let blob: Value = serde_json::from_str(&blob).unwrap();
    assert_eq!(blob["summary"], json!("Mathematician"));
    assert_eq!(blob["metadata"], json!({"lang": "en"}));
    assert!(blob.get("diffbot_uri").is_none(), "null values are dropped");
    assert!(blob.get("image_url").is_none());

    // The auto-merge path returns the existing entity and queues nothing.
    let surface = format!("Grace Hopper {}", Uuid::new_v4());
    let (existing, _) = memory
        .add_entity(
            &surface,
            "PERSON",
            AddEntityOptions {
                generate_embedding: false,
                enrich: false,
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap();
    let (merged, deduplication) = memory
        .add_entity(
            &surface.to_lowercase(),
            "PERSON",
            AddEntityOptions {
                generate_embedding: false,
                resolution: Some(ResolutionConfig {
                    use_embedding_blocking: false,
                    ..ResolutionConfig::default()
                }),
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(deduplication.action, DeduplicationAction::Merged);
    assert_eq!(merged.id, existing.id);
    assert!(!service.is_pending(existing.id));
    assert_eq!(service.pending_count(), 0);

    assert_eq!(service.stop(Duration::from_secs(5)).await, 0);
    assert!(
        events.try_recv().is_err(),
        "nothing was enriched after the merge"
    );

    // Leave a shared fixture as it was found.
    client
        .execute(
            "MATCH (e:Entity) WHERE e.id IN $ids DETACH DELETE e",
            vec![(
                "ids",
                vec![entity.id.to_string(), existing.id.to_string()].into(),
            )],
        )
        .await
        .unwrap();
}
