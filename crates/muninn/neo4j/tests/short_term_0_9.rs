//! agent-memory 0.9.0 short-term deltas on Bolt: the newest-N window, the
//! append index and caller timestamps.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use muninn_application::{
    AddMessageOptions, AddMessagesBatchOptions, ExtractSessionOptions, MemoryClient, MemoryOptions,
    MemoryPorts, SearchMessagesOptions, UserMemory,
};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractionMode, ExtractionResult,
};
use muninn_core::model::{MessageRole, Metadata, NewMessage};
use muninn_core::ports::{Embedder, EmbeddingIdentity, OwnerScope, ShortTermStore};
use muninn_core::MemoryResult;
use muninn_neo4j::{
    Neo4jClient, Neo4jLongTermStore, Neo4jReasoningStore, Neo4jShortTermStore, Neo4jUserStore,
    SchemaManager,
};

#[path = "common/fixture.rs"]
mod fixture;
use fixture::DockerFixture;

async fn memory(client: &Neo4jClient) -> MemoryClient {
    memory_with(client, None).await
}

async fn memory_with(client: &Neo4jClient, embedder: Option<Arc<dyn Embedder>>) -> MemoryClient {
    SchemaManager::new(client, 3).setup_all().await.unwrap();
    MemoryClient::new(
        MemoryPorts {
            short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
            long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
            reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
            embedder,
            cypher_query: None,
        },
        &MemoryOptions::default(),
    )
    .unwrap()
}

/// A three-dimensional embedder that maps every text to the same unit vector.
struct UnitEmbedder;

#[async_trait]
impl Embedder for UnitEmbedder {
    fn dimensions(&self) -> usize {
        3
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        EmbeddingIdentity::new("test:short-term-0-9:v1", 3)
    }

    async fn embed(&self, _: &str) -> MemoryResult<Vec<f64>> {
        Ok(vec![1.0, 0.0, 0.0])
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0]).collect())
    }
}

/// Names the whole message as a PERSON. Later messages answer sooner, so a
/// concurrent run finishes out of order; it records how many calls overlap.
#[derive(Default)]
struct SlowExtractor {
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    calls: AtomicUsize,
}

#[async_trait]
impl EntityExtractor for SlowExtractor {
    async fn extract(&self, text: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        let position: u64 = text
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(40 * (4 - position.min(3)))).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(ExtractionResult {
            entities: vec![ExtractedEntity {
                name: text.to_owned(),
                entity_type: "PERSON".into(),
                subtype: None,
                start_pos: None,
                end_pos: None,
                confidence: 0.95,
                extractor: Some("test".into()),
                ..Default::default()
            }],
            ..ExtractionResult::default()
        })
    }
}

fn new_messages(contents: &[&str]) -> Vec<NewMessage> {
    contents
        .iter()
        .map(|content| NewMessage {
            role: MessageRole::User,
            content: (*content).to_owned(),
            metadata: Metadata::new(),
            timestamp: None,
        })
        .collect()
}

/// Entity names in creation order.
async fn entity_order(client: &Neo4jClient) -> Vec<String> {
    let rows = client
        .execute(
            "MATCH (e:Entity) RETURN e.name AS name ORDER BY e.created_at, e.name",
            vec![],
        )
        .await
        .unwrap();
    rows.iter()
        .map(|row| row.get::<String>("name").unwrap())
        .collect()
}

fn plain() -> AddMessageOptions {
    AddMessageOptions {
        generate_embedding: false,
        ..AddMessageOptions::default()
    }
}

async fn add(memory: &MemoryClient, session: &str, content: &str, options: AddMessageOptions) {
    memory
        .short_term()
        .add_message(session, MessageRole::User, content, options)
        .await
        .unwrap();
}

/// `(content, index)` of every message in the session, in index order.
async fn indexes(client: &Neo4jClient, session: &str) -> Vec<(String, Option<i64>)> {
    let rows = client
        .execute(
            "MATCH (:Conversation {session_id: $session})-[:HAS_MESSAGE]->(m:Message) \
             RETURN m.content AS content, m.index AS index ORDER BY m.index, m.timestamp",
            vec![("session", session.into())],
        )
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.get::<String>("content").unwrap(),
                row.get::<Option<i64>>("index").unwrap(),
            )
        })
        .collect()
}

fn contents(conversation: &muninn_core::model::Conversation) -> Vec<&str> {
    conversation
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect()
}

/// One fixture runs every scenario: `connect_fresh` needs an empty database,
/// and CI provisions a single dedicated service (`MUNINN_SHORT_TERM_0_9_URI`)
/// for this target. The scenarios use distinct sessions and owners.
#[tokio::test]
async fn short_term_0_9_live_scenarios() {
    let Some(fixture) = DockerFixture::start("MUNINN_SHORT_TERM_0_9_URI") else {
        return;
    };
    let client = fixture.connect_fresh().await;
    window_index_and_timestamp(&client).await;
    extraction_backfill_isolation_and_users(&client).await;
}

async fn window_index_and_timestamp(client: &Neo4jClient) {
    let client = client.clone();
    let memory = memory(&client).await;
    let short_term = memory.short_term();

    // Newest-N window, oldest first.
    for content in ["m0", "m1", "m2", "m3", "m4"] {
        add(&memory, "window", content, plain()).await;
    }
    let window = short_term
        .get_conversation("window", None, None, Some(2))
        .await
        .unwrap();
    assert_eq!(contents(&window), ["m3", "m4"]);
    let context = short_term
        .get_context_scoped("unused", Some("window"), 2, None)
        .await
        .unwrap();
    let m3 = context.find("m3").expect("recent context has m3");
    let m4 = context.find("m4").expect("recent context has m4");
    assert!(m3 < m4 && !context.contains("m0"), "{context}");

    // Append index: single appends, then a batch.
    for content in ["a", "b", "c"] {
        add(&memory, "index", content, plain()).await;
    }
    let batch: Vec<NewMessage> = ["d", "e"]
        .into_iter()
        .map(|content| NewMessage {
            role: MessageRole::Assistant,
            content: content.into(),
            metadata: Default::default(),
            timestamp: None,
        })
        .collect();
    short_term
        .add_messages_batch("index", &batch, Default::default())
        .await
        .unwrap();
    let expected: Vec<(String, Option<i64>)> = ["a", "b", "c", "d", "e"]
        .into_iter()
        .zip(0..)
        .map(|(content, index)| (content.to_owned(), Some(index)))
        .collect();
    assert_eq!(indexes(&client, "index").await, expected);

    // A historical timestamp is kept and does not change the append index.
    let historical: DateTime<Utc> = "2020-01-01T00:00:00Z".parse().unwrap();
    add(&memory, "history", "first", plain()).await;
    add(&memory, "history", "second", plain()).await;
    let old = short_term
        .add_message(
            "history",
            MessageRole::User,
            "said long ago",
            AddMessageOptions {
                timestamp: Some(historical),
                ..plain()
            },
        )
        .await
        .unwrap();
    assert_eq!(old.created_at, historical);
    let stored = indexes(&client, "history").await;
    assert_eq!(stored[2], ("said long ago".to_owned(), Some(2)));

    // A conversation written before the index existed continues from its count.
    add(&memory, "legacy", "old-1", plain()).await;
    add(&memory, "legacy", "old-2", plain()).await;
    client
        .execute(
            "MATCH (:Conversation {session_id: 'legacy'})-[:HAS_MESSAGE]->(m:Message) REMOVE m.index",
            vec![],
        )
        .await
        .unwrap();
    add(&memory, "legacy", "new", plain()).await;
    let legacy = indexes(&client, "legacy").await;
    assert!(legacy.contains(&("new".to_owned(), Some(2))), "{legacy:?}");

    // Session maintenance reads unindexed (older) messages before indexed ones.
    let store = Neo4jShortTermStore::new(client.clone());
    let unowned = OwnerScope::unowned();
    let for_extraction: Vec<String> = store
        .session_messages_for_extraction("legacy", &unowned, false)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.content)
        .collect();
    assert_eq!(for_extraction, ["old-1", "old-2", "new"]);
    let unembedded: Vec<String> = store
        .session_messages_without_embedding("legacy", &unowned)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.content)
        .collect();
    assert_eq!(unembedded, ["old-1", "old-2", "new"]);
}

async fn extraction_backfill_isolation_and_users(client: &Neo4jClient) {
    let client = client.clone();
    let extractor = Arc::new(SlowExtractor::default());
    let memory = memory_with(&client, Some(Arc::new(UnitEmbedder)))
        .await
        .with_extractor(extractor.clone());
    let short_term = memory.short_term();

    // Extraction is off by default.
    short_term
        .add_messages_batch("quiet", &new_messages(&["Quiet0"]), Default::default())
        .await
        .unwrap();
    assert_eq!(extractor.calls.load(Ordering::SeqCst), 0);

    // Concurrent extraction overlaps, yet entities are written in message order.
    short_term
        .add_messages_batch(
            "concurrent",
            &new_messages(&["Person0", "Person1", "Person2", "Person3"]),
            AddMessagesBatchOptions {
                extract_entities: true,
                max_concurrency: 4,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(extractor.max_in_flight.load(Ordering::SeqCst) > 1);
    assert_eq!(
        entity_order(&client).await,
        ["Person0", "Person1", "Person2", "Person3"]
    );

    // Session extraction over messages stored without it, in the caller's namespace.
    let skip = AddMessageOptions {
        extraction_mode: Some(ExtractionMode::Skip),
        generate_embedding: false,
        user_identifier: Some("owner-a".into()),
        ..AddMessageOptions::default()
    };
    for content in ["Later4", "Later5"] {
        short_term
            .add_message("later", MessageRole::User, content, skip.clone())
            .await
            .unwrap();
    }
    let as_owner = |owner: &str| ExtractSessionOptions {
        user_identifier: Some(owner.into()),
        ..ExtractSessionOptions::default()
    };
    let foreign = short_term
        .extract_entities_from_session("later", as_owner("owner-b"))
        .await
        .unwrap();
    assert_eq!(foreign.messages_processed, 0);
    let stats = short_term
        .extract_entities_from_session("later", as_owner("owner-a"))
        .await
        .unwrap();
    assert_eq!(
        (
            stats.messages_processed,
            stats.entities_extracted,
            stats.entities_created
        ),
        (2, 2, 2)
    );
    let again = short_term
        .extract_entities_from_session("later", as_owner("owner-a"))
        .await
        .unwrap();
    assert_eq!(
        again.messages_processed, 0,
        "skip_existing skips linked messages"
    );

    // Backfill: another owner reaches nothing; the owner's messages become searchable.
    assert_eq!(
        short_term
            .generate_embeddings_batch("later", 10, None, Some("owner-b"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        short_term
            .generate_embeddings_batch("later", 1, None, Some("owner-a"))
            .await
            .unwrap(),
        2
    );
    let found = short_term
        .search_messages(
            "anything",
            &SearchMessagesOptions {
                session_id: Some("later".into()),
                user_identifier: Some("owner-a".into()),
                ..SearchMessagesOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 2);

    // Users.
    let users = UserMemory::new(Arc::new(Neo4jUserStore::new(client.clone())), false);
    let plan = Metadata::from_iter([("plan".to_owned(), serde_json::Value::from("pro"))]);
    let alice = users.upsert_user("alice", Some(&plan), None).await.unwrap();
    let again = users.upsert_user("alice", None, None).await.unwrap();
    assert_eq!(
        (alice.id.clone(), again.attributes),
        (again.id.clone(), plan.clone())
    );
    // As upstream (`json.dumps(attributes) if attributes else None`), an
    // empty map keeps the stored attributes; a non-empty one replaces them.
    let empty = users
        .upsert_user("alice", Some(&Metadata::new()), None)
        .await
        .unwrap();
    assert_eq!(empty.attributes, plan);
    let team = Metadata::from_iter([("plan".to_owned(), serde_json::Value::from("team"))]);
    let replaced = users.upsert_user("alice", Some(&team), None).await.unwrap();
    assert_eq!(replaced.attributes, team);
    users.upsert_user("bob", None, None).await.unwrap();
    let listed: Vec<String> = users
        .list_users(None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|user| user.identifier)
        .collect();
    assert!(
        listed.starts_with(&["bob".to_owned(), "alice".to_owned()]),
        "{listed:?}"
    );
    assert!(users.get_user("carol", None).await.unwrap().is_none());
}
