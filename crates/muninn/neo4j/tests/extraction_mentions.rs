//! Opt-in live graph verification, never run against an existing database.
use async_trait::async_trait;
use muninn_application::{AddMessageOptions, MemoryClient, MemoryOptions, MemoryPorts};
use muninn_core::extraction::{EntityExtractor, ExtractOptions, ExtractionMode, ExtractionResult};
use muninn_core::model::{EntityRef, MessageRole};
use muninn_core::{MemoryError, MemoryResult};
use muninn_neo4j::{
    Neo4jClient, Neo4jConfig, Neo4jLongTermStore, Neo4jReasoningStore, Neo4jShortTermStore,
    SchemaManager,
};
use std::sync::Arc;

struct FailingStage;
#[async_trait]
impl EntityExtractor for FailingStage {
    async fn extract(&self, _: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        Err(MemoryError::provider("synthetic unavailable"))
    }
}

async fn snapshot(client: &Neo4jClient) -> String {
    let rows = client.execute("MATCH (n) WITH count(n) AS nodes OPTIONAL MATCH ()-[r]->() RETURN nodes, count(r) AS edges", vec![]).await.unwrap();
    format!(
        "{}:{}",
        rows[0].get::<i64>("nodes").unwrap(),
        rows[0].get::<i64>("edges").unwrap()
    )
}

#[tokio::test]
#[ignore = "requires a NEW authenticated empty synthetic Neo4j; caller owns teardown"]
async fn extraction_mentions_provenance_idempotency_and_failure_atomicity() {
    assert_eq!(
        std::env::var("MUNINN_EXTRACTION_FRESH_SYNTHETIC").as_deref(),
        Ok("1")
    );
    let client = Neo4jClient::connect(&Neo4jConfig {
        uri: std::env::var("MUNINN_FIXTURE_URI").expect("fixture URI required"),
        username: "neo4j".into(),
        password: std::env::var("MUNINN_FIXTURE_PASSWORD").expect("fixture password required"),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(snapshot(&client).await, "0:0");
    SchemaManager::new(&client, 2).setup_all().await.unwrap();
    let memory = MemoryClient::new(
        MemoryPorts {
            short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
            long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
            reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
            embedder: None,
            cypher_query: None,
        },
        &MemoryOptions::default(),
    )
    .unwrap()
    .with_extractor(Arc::new(FailingStage));
    let before = snapshot(&client).await;
    let error = memory
        .short_term()
        .add_message(
            "failure",
            MessageRole::User,
            "Alice",
            AddMessageOptions {
                extraction_mode: Some(ExtractionMode::Auto),
                user_identifier: Some("owner".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "provider error: synthetic unavailable");
    assert_eq!(snapshot(&client).await, before);
    let options = || AddMessageOptions {
        extraction_mode: Some(ExtractionMode::Explicit),
        operation_key: Some("once".into()),
        explicit_mentions: vec![EntityRef::NameType {
            name: "Alice".into(),
            entity_type: "PERSON".into(),
        }],
        generate_embedding: false,
        user_identifier: Some("owner".into()),
        ..Default::default()
    };
    let message = memory
        .short_term()
        .add_message("fixture", MessageRole::User, "Alice", options())
        .await
        .unwrap();
    let before = snapshot(&client).await;
    let replay = memory
        .short_term()
        .add_message("fixture", MessageRole::User, "Alice", options())
        .await
        .unwrap();
    assert_eq!(replay.id, message.id);
    assert_eq!(snapshot(&client).await, before);
    let rows = client.execute("MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message)-[r:MENTIONS]->(e:Entity) RETURN count(r) AS count, collect(r.derived) AS derived, collect(r.support) AS support, collect(r.source_message_ids) AS sources, collect(r.evidence) AS evidence",vec![]).await.unwrap();
    assert_eq!(rows[0].get::<i64>("count").unwrap(), 1);
    assert_eq!(rows[0].get::<Vec<bool>>("derived").unwrap(), vec![false]);
    assert_eq!(rows[0].get::<Vec<i64>>("support").unwrap(), vec![1]);
    assert_eq!(
        rows[0].get::<Vec<Vec<String>>>("sources").unwrap(),
        vec![vec![message.id.to_string()]]
    );
    assert_eq!(
        rows[0].get::<Vec<String>>("evidence").unwrap(),
        vec!["Alice"]
    );
    assert!(memory
        .short_term()
        .get_conversation("fixture", None, Some("other"), None)
        .await
        .unwrap()
        .messages
        .is_empty());
}

#[tokio::test]
#[ignore = "requires a NEW authenticated empty synthetic Neo4j; caller owns teardown"]
async fn batched_unwind_rollback_on_missing_mention_and_100_message_graph_parity() {
    use muninn_application::{AddMessagesBatchOptions, ExtractSessionOptions};
    use muninn_core::extraction::{ExtractedEntity, ExtractedRelation, MentionProvenance};
    use muninn_core::model::{Entity, NewMessage};
    use muninn_core::ports::{
        AtomicEntityResolution, AtomicExtractionBatch, AtomicExtractionEntity,
        AtomicExtractionRelation, MessageRecord, OwnerScope, ShortTermStore,
    };

    assert_eq!(
        std::env::var("MUNINN_EXTRACTION_FRESH_SYNTHETIC").as_deref(),
        Ok("1")
    );
    let client = Neo4jClient::connect(&Neo4jConfig {
        uri: std::env::var("MUNINN_FIXTURE_URI").expect("fixture URI required"),
        username: "neo4j".into(),
        password: std::env::var("MUNINN_FIXTURE_PASSWORD").expect("fixture password required"),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(snapshot(&client).await, "0:0");
    SchemaManager::new(&client, 2).setup_all().await.unwrap();

    // 1. Atomic rollback on missing explicit mention ID inside append_message_atomic.
    let short_store = Neo4jShortTermStore::new(client.clone());
    let scope = OwnerScope::from_option(Some("owner")).unwrap();
    let conversation_id = short_store
        .ensure_conversation("atomic-rollback", None, &scope)
        .await
        .unwrap();
    let before = snapshot(&client).await;
    let missing_id = uuid::Uuid::new_v4();
    let record = MessageRecord {
        id: uuid::Uuid::new_v4(),
        role: "user".into(),
        content: "should roll back".into(),
        embedding: None,
        embedding_identity: None,
        metadata: Default::default(),
        timestamp: None,
        operation_key: None,
        operation_payload: None,
    };
    let batch = AtomicExtractionBatch {
        existing_mentions: vec![(missing_id, MentionProvenance::default())],
        entities: vec![AtomicExtractionEntity {
            entity: Entity {
                id: uuid::Uuid::new_v4(),
                name: "RolledBackEntity".into(),
                canonical_name: Some("RolledBackEntity".into()),
                entity_type: "PERSON".into(),
                subtype: None,
                description: None,
                confidence: 0.95,
                aliases: Vec::new(),
                embedding: None,
                created_at: chrono::Utc::now(),
                updated_at: None,
                metadata: Default::default(),
            },
            provenance: MentionProvenance::default(),
            resolution: AtomicEntityResolution::Create,
        }],
        relations: vec![AtomicExtractionRelation {
            source_name: "RolledBackEntity".into(),
            target_name: "RolledBackEntity".into(),
            relation_type: "SELF".into(),
            confidence: 0.95,
        }],
    };
    let err = short_store
        .append_message_atomic(conversation_id, &scope, &record, &batch)
        .await
        .unwrap_err();
    assert!(matches!(err, MemoryError::NotFound(_)));
    assert_eq!(snapshot(&client).await, before);

    // 2. 100-message fixture (5 entities, 2 relations per message) via add_messages_batch.
    struct FixtureExtractor;
    #[async_trait]
    impl EntityExtractor for FixtureExtractor {
        async fn extract(&self, text: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
            let prefix = text.split_whitespace().next().unwrap_or("m");
            let specs = [
                ("PERSON", None),
                ("ORGANIZATION", Some("COMPANY")),
                ("LOCATION", Some("CITY")),
                ("PERSON", None),
                ("ORGANIZATION", Some("COMPANY")),
            ];
            let entities: Vec<ExtractedEntity> = specs
                .iter()
                .enumerate()
                .map(|(i, (kind, sub))| ExtractedEntity {
                    name: format!("{prefix}_e{i}"),
                    entity_type: (*kind).to_owned(),
                    subtype: sub.map(str::to_owned),
                    confidence: 0.95,
                    ..Default::default()
                })
                .collect();
            let relations = vec![
                ExtractedRelation {
                    source: format!("{prefix}_e0"),
                    target: format!("{prefix}_e1"),
                    relation_type: "WORKS_AT".into(),
                    confidence: 0.95,
                    ..Default::default()
                },
                ExtractedRelation {
                    source: format!("{prefix}_e1"),
                    target: format!("{prefix}_e2"),
                    relation_type: "LOCATED_IN".into(),
                    confidence: 0.91,
                    ..Default::default()
                },
            ];
            Ok(ExtractionResult {
                entities,
                relations,
                preferences: Vec::new(),
                source_text: None,
            })
        }
    }

    let memory = MemoryClient::new(
        MemoryPorts {
            short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
            long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
            reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
            embedder: None,
            cypher_query: None,
        },
        &MemoryOptions::default(),
    )
    .unwrap()
    .with_extractor(Arc::new(FixtureExtractor));

    let messages: Vec<NewMessage> = (0..100)
        .map(|i| NewMessage {
            role: MessageRole::User,
            content: format!("m{i} payload"),
            metadata: Default::default(),
            timestamp: None,
        })
        .collect();
    memory
        .short_term()
        .add_messages_batch(
            "bulk-100",
            &messages,
            AddMessagesBatchOptions {
                batch_size: 100,
                generate_embeddings: false,
                extract_entities: true,
                extract_relations: true,
                max_concurrency: 25,
                user_identifier: Some("owner".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let entity_rows = client
        .execute("MATCH (e:Entity) RETURN count(e) AS c", vec![])
        .await
        .unwrap();
    assert_eq!(entity_rows[0].get::<i64>("c").unwrap(), 500);
    let city_rows = client
        .execute(
            "MATCH (e:Entity:Location:City) RETURN count(e) AS c",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(city_rows[0].get::<i64>("c").unwrap(), 100);
    let mention_rows = client
        .execute(
            "MATCH (:Message)-[r:MENTIONS]->(:Entity) RETURN count(r) AS c",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(mention_rows[0].get::<i64>("c").unwrap(), 500);
    let rel_rows = client
        .execute(
            "MATCH (:Entity)-[r:RELATED_TO]->(:Entity) RETURN count(r) AS c",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(rel_rows[0].get::<i64>("c").unwrap(), 200);

    // Re-running extract_entities_from_session with skip_existing=true processes 0 messages.
    let stats = memory
        .short_term()
        .extract_entities_from_session(
            "bulk-100",
            ExtractSessionOptions {
                skip_existing: true,
                user_identifier: Some("owner".into()),
                generate_embeddings: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(stats.messages_processed, 0);
}
