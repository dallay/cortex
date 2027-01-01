//! `resolution` settings through the SDK client (upstream
//! `MemoryClient.connect` building `OntologyResolver` for the default
//! `composite` strategy).
//!
//! The offline tests target a closed port and must fail before reaching it.
//! The live test resolves a titled name variant onto the stored entity with
//! default settings and keeps both surface forms with strategy `none` or
//! with the resolver disabled through the builder. Names carry a fresh UUID,
//! so it needs no empty database and shares the enrichment fixture: set
//! `MUNINN_ENRICHMENT_0_9_URI` (or `MUNINN_FIXTURE_URI` with
//! `MUNINN_FIXTURE_DISPOSABLE=1`), or let it start a container;
//! `MUNINN_REQUIRE_NEO4J=1` turns a missing fixture into a failure.

#[path = "../../neo4j/tests/common/fixture.rs"]
#[allow(dead_code)]
mod fixture;

use std::time::Duration;

use muninn_application::AddMessageOptions;
use muninn_core::config::ResolverStrategy;
use muninn_core::extraction::ExtractionMode;
use muninn_core::model::{EntityRef, MessageRole};
use muninn_neo4j::Neo4jClient;
use muninn_sdk::settings::{EmbeddingProvider, MemorySettings};
use muninn_sdk::{MemoryClient, MemoryClientBuilder, SdkError, Secret};
use uuid::Uuid;

/// Settings that can only fail: nothing listens on port 1.
fn offline() -> MemorySettings {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri = "bolt://127.0.0.1:1".to_owned();
    settings.neo4j.password = Secret::new("synthetic");
    settings.embedding.provider = EmbeddingProvider::None;
    settings
}

#[tokio::test]
async fn single_strategy_resolver_fails_before_connecting() {
    let mut settings = offline();
    settings.resolution.config.strategy = ResolverStrategy::Fuzzy;
    let error = MemoryClient::connect(settings)
        .await
        .err()
        .expect("fuzzy is not wired");
    assert!(error.is_not_implemented(), "{error}");
}

#[tokio::test]
async fn inverted_bands_fail_before_connecting() {
    let mut settings = offline();
    settings.resolution.config.review_threshold = 0.95;
    settings.resolution.config.auto_merge_threshold = 0.9;
    let error = MemoryClient::connect(settings)
        .await
        .err()
        .expect("review band above auto-merge");
    assert!(matches!(error, SdkError::Configuration(_)), "{error}");
}

#[tokio::test]
async fn disabled_resolver_skips_the_resolution_checks() {
    let mut settings = offline();
    settings.resolution.config.strategy = ResolverStrategy::Fuzzy;
    let error = MemoryClient::builder(settings)
        .without_resolver()
        .connect()
        .await
        .err()
        .expect("nothing listens on port 1");
    assert!(error.is_operational(), "{error}");
}

fn settings(config: &muninn_neo4j::Neo4jConfig) -> MemorySettings {
    let mut settings = MemorySettings::default();
    settings.neo4j.uri.clone_from(&config.uri);
    settings.neo4j.username.clone_from(&config.username);
    settings.neo4j.password = Secret::new(config.password.clone());
    settings.embedding.provider = EmbeddingProvider::Hash;
    settings.embedding.dimensions = 8;
    settings
}

async fn wait_until_ready(fixture: &fixture::DockerFixture) -> Neo4jClient {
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

/// Store a message that mentions `name` as a person; no extractor needed.
async fn mention(client: &MemoryClient, name: &str) -> Uuid {
    client
        .short_term()
        .add_message(
            "sdk-resolution",
            MessageRole::User,
            "message",
            AddMessageOptions {
                generate_embedding: false,
                extraction_mode: Some(ExtractionMode::Explicit),
                explicit_mentions: vec![EntityRef::NameType {
                    name: name.to_owned(),
                    entity_type: "PERSON".to_owned(),
                }],
                ..AddMessageOptions::default()
            },
        )
        .await
        .expect("add message")
        .id
}

async fn entities_named(graph: &Neo4jClient, name: &str) -> i64 {
    graph
        .execute(
            "MATCH (e:Entity {name: $name}) RETURN count(e) AS count",
            vec![("name", name.into())],
        )
        .await
        .unwrap()[0]
        .get::<i64>("count")
        .unwrap()
}

/// Names of the entities a message mentions.
async fn mentioned(graph: &Neo4jClient, message: Uuid) -> Vec<String> {
    graph
        .execute(
            "MATCH (:Message {id: $id})-[:MENTIONS]->(e:Entity) RETURN e.name AS name",
            vec![("id", message.to_string().into())],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get::<String>("name").unwrap())
        .collect()
}

/// Mention `Ada Lovelace <uuid>` then `Dr. Ada Lovelace <uuid>`; return the
/// names the second message mentions and the entity count per surface form.
async fn two_variants(
    builder: MemoryClientBuilder,
    graph: &Neo4jClient,
) -> (Vec<String>, i64, i64) {
    let client = builder.connect().await.expect("connect over Bolt");
    let plain = format!("Ada Lovelace {}", Uuid::new_v4().simple());
    let titled = format!("Dr. {plain}");
    mention(&client, &plain).await;
    let second = mention(&client, &titled).await;
    let result = (
        mentioned(graph, second).await,
        entities_named(graph, &plain).await,
        entities_named(graph, &titled).await,
    );
    client.close().await.expect("close");
    result
}

#[tokio::test]
async fn default_settings_resolve_name_variants_and_none_keeps_them_apart() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_ENRICHMENT_0_9_URI") else {
        return;
    };
    let graph = wait_until_ready(&fixture).await;

    // Default `composite`: the titled variant merges onto the stored person.
    let (names, plain, titled) =
        two_variants(MemoryClient::builder(settings(&fixture.config)), &graph).await;
    assert_eq!(plain, 1);
    assert_eq!(titled, 0, "the variant is an alias, not a node");
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("Ada Lovelace "), "{names:?}");

    // `strategy = none`: one node per surface form.
    let mut none = settings(&fixture.config);
    none.resolution.config.strategy = ResolverStrategy::None;
    let (names, plain, titled) = two_variants(MemoryClient::builder(none), &graph).await;
    assert_eq!((plain, titled), (1, 1));
    assert!(names[0].starts_with("Dr. "), "{names:?}");

    // The builder override disables resolution whatever the settings say.
    let (_, plain, titled) = two_variants(
        MemoryClient::builder(settings(&fixture.config)).without_resolver(),
        &graph,
    )
    .await;
    assert_eq!((plain, titled), (1, 1));
}
