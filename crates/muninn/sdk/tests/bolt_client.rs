//! Live Bolt tests of the SDK client. They start a disposable Neo4j 5.26 in
//! Docker and skip without a Linux-capable daemon unless
//! `MUNINN_REQUIRE_NEO4J=1` is set (see the shared fixture).

#[path = "../../neo4j/tests/common/fixture.rs"]
mod fixture;

use muninn_sdk::model::{MemoryStats, MessageRole};
use muninn_sdk::settings::{EmbeddingProvider, MemorySettings};
use muninn_sdk::{AddMessageOptions, Backend, MemoryClient, SdkError, Secret};

fn settings(config: &muninn_neo4j::Neo4jConfig) -> MemorySettings {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri.clone_from(&config.uri);
    settings.neo4j.username.clone_from(&config.username);
    settings.neo4j.password = Secret::new(config.password.clone());
    settings.embedding.provider = EmbeddingProvider::Hash;
    settings.embedding.dimensions = 8;
    settings
}

#[tokio::test]
async fn client_round_trip_over_bolt() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_SDK_URI") else {
        return;
    };
    // Wait until the database is ready and empty; the SDK opens its own pool.
    drop(fixture.connect_fresh().await);

    let client = MemoryClient::connect(settings(&fixture.config))
        .await
        .expect("connect over Bolt");
    assert_eq!(client.backend(), Backend::Bolt);
    assert!(!client.is_nams());
    assert!(client.is_connected());
    assert_eq!(client.get_stats().await.unwrap(), MemoryStats::default());

    let message = client
        .short_term()
        .add_message(
            "sdk-session",
            MessageRole::User,
            "The sample is ready",
            AddMessageOptions::default(),
        )
        .await
        .expect("add message");
    let conversation = client
        .short_term()
        .get_conversation("sdk-session", None, None, None)
        .await
        .expect("read conversation");
    assert_eq!(conversation.messages.len(), 1);
    assert_eq!(conversation.messages[0].id, message.id);
    assert!(client
        .long_term()
        .list_entities(None, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(client
        .reasoning()
        .get_tool_stats(None)
        .await
        .unwrap()
        .is_empty());
    let user = client
        .users()
        .upsert_user("sdk-user", None, None)
        .await
        .expect("upsert user");
    let found = client.users().get_user("sdk-user", None).await.unwrap();
    assert_eq!(found.map(|u| u.id), Some(user.id));

    let stats = client.get_stats().await.unwrap();
    assert_eq!(
        stats,
        MemoryStats {
            conversations: 1,
            messages: 1,
            ..MemoryStats::default()
        }
    );
    client.close().await.expect("close");
}

#[tokio::test]
async fn unreachable_database_is_a_connection_error() {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri = "bolt://127.0.0.1:1".to_owned();
    settings.neo4j.password = Secret::new("synthetic");
    settings.embedding.provider = EmbeddingProvider::None;
    match MemoryClient::connect(settings).await {
        Err(SdkError::Connection(message)) => assert!(!message.contains("synthetic")),
        Err(other) => panic!("expected Connection, got {other:?}"),
        Ok(_) => panic!("nothing listens on port 1"),
    }
}
