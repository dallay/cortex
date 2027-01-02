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

/// An OpenAI-compatible mock reporting 7 prompt tokens per request for
/// `text-embedding-3-small`, with one 8-dimension vector per input.
async fn embeddings_server() -> wiremock::MockServer {
    use wiremock::matchers::{method, path};
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(|request: &wiremock::Request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let count = body["input"].as_array().map_or(1, Vec::len);
            let data: Vec<serde_json::Value> = (0..count)
                .map(|index| serde_json::json!({"index": index, "embedding": vec![0.25; 8]}))
                .collect();
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": data,
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 7, "total_tokens": 7}
            }))
        })
        .mount(&server)
        .await;
    server
}

fn openai_settings(
    config: &muninn_neo4j::Neo4jConfig,
    server: &wiremock::MockServer,
) -> MemorySettings {
    let mut settings = settings(config);
    settings.embedding.provider = EmbeddingProvider::OpenAi;
    settings.embedding.base_url = format!("{}/v1", server.uri());
    settings.embedding.api_key = Some(Secret::new("sk-test-SECRET"));
    settings.embedding.identity = Some("openai:3-small:d8:v1".to_owned());
    settings
}

async fn add_one_message(client: &MemoryClient, session: &str) {
    client
        .short_term()
        .add_message(
            session,
            MessageRole::User,
            "The sample is ready",
            AddMessageOptions::default(),
        )
        .await
        .expect("add message");
}

/// The per-client usage and dimension-mismatch scenarios share one fixture and
/// run in order: every live test needs a database of its own (`MUNINN_SDK_USAGE_URI`
/// in CI), and fewer Neo4j containers keep a loaded runner under the fixture's
/// 5-second transaction timeout.
#[tokio::test]
async fn client_usage_and_dimension_checks_over_bolt() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_SDK_USAGE_URI") else {
        return;
    };
    drop(fixture.connect_fresh().await);
    let server = embeddings_server().await;
    usage_after_an_openai_embedding(&fixture.config, &server).await;
    two_clients_do_not_share_counters(&fixture.config, &server).await;
    caller_supplied_ledger_is_shared(&fixture.config, &server).await;
    connect_reports_the_embedding_dimension_mismatch(&fixture.config).await;
}

async fn usage_after_an_openai_embedding(
    config: &muninn_neo4j::Neo4jConfig,
    server: &wiremock::MockServer,
) {
    let client = MemoryClient::connect(openai_settings(config, server))
        .await
        .expect("connect over Bolt");
    add_one_message(&client, "usage-session").await;
    let snapshot = client.usage().snapshot();
    let totals = snapshot
        .get("text-embedding-3-small")
        .expect("usage for the reported model");
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.input_tokens, 7);
    client.close().await.expect("close");
}

async fn two_clients_do_not_share_counters(
    config: &muninn_neo4j::Neo4jConfig,
    server: &wiremock::MockServer,
) {
    let first = MemoryClient::connect(openai_settings(config, server))
        .await
        .expect("first client");
    let second = MemoryClient::connect(openai_settings(config, server))
        .await
        .expect("second client");
    add_one_message(&first, "first-session").await;
    assert_eq!(
        first.usage().snapshot()["text-embedding-3-small"].requests,
        1
    );
    assert!(second.usage().snapshot().is_empty());
    first.close().await.expect("close");
    second.close().await.expect("close");
}

async fn caller_supplied_ledger_is_shared(
    config: &muninn_neo4j::Neo4jConfig,
    server: &wiremock::MockServer,
) {
    let ledger = std::sync::Arc::new(muninn_sdk::UsageLedger::new());
    let client = MemoryClient::builder(openai_settings(config, server))
        .usage(ledger.clone())
        .connect()
        .await
        .expect("connect over Bolt");
    assert!(std::sync::Arc::ptr_eq(client.usage(), &ledger));
    add_one_message(&client, "shared-session").await;
    assert_eq!(ledger.snapshot()["text-embedding-3-small"].input_tokens, 7);
    client.close().await.expect("close");
}

async fn connect_reports_the_embedding_dimension_mismatch(config: &muninn_neo4j::Neo4jConfig) {
    let client = MemoryClient::connect(settings(config))
        .await
        .expect("8-dimension schema");
    client.close().await.expect("close");
    let mut wider = settings(config);
    wider.embedding.dimensions = 16;
    match MemoryClient::connect(wider).await {
        Err(SdkError::DimensionMismatch(message)) => {
            assert!(message.contains("expects 8 dimensions"), "{message}");
            assert!(message.contains("produces 16"), "{message}");
            assert!(message.contains("index "), "{message}");
        }
        Err(other) => panic!("expected DimensionMismatch, got {other:?}"),
        Ok(_) => panic!("16-dimension embedder against 8-dimension indexes"),
    }
}
