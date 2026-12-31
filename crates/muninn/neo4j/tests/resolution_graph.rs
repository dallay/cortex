//! agent-memory 0.9.0 resolution on the graph: the ontology resolver's
//! blocking adapter, ingest-time resolution, the duplicate review flows,
//! ontology enforcement on ingest, deferred entity embeddings, the
//! `surface_keys` adoption fix and the enrichment-fold write guard.
//!
//! The scenarios share one empty fixture and run in order: the embedding
//! backfill counts every entity without a vector, so it runs first. Set
//! `MUNINN_RESOLUTION_0_9_URI` (or `MUNINN_FIXTURE_URI` with
//! `MUNINN_FIXTURE_DISPOSABLE=1`), or let it start a container;
//! `MUNINN_REQUIRE_NEO4J=1` turns a missing fixture into a failure.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use muninn_application::ontology_resolver::{
    CandidateScope, OntologyResolver, ResolutionCandidates, PREFIX_BUCKET_LIMIT,
};
use muninn_application::{
    AddEntityOptions, AddMessageOptions, ExtractSessionOptions, LongTermMemory, MemoryClient,
    MemoryOptions, MemoryPorts,
};
use muninn_core::config::{ResolutionConfig, ResolverStrategy, ValidationMode};
use muninn_core::enrichment::{EnrichmentResult, EntityEnrichmentStore};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedRelation, ExtractionMode,
    ExtractionResult,
};
use muninn_core::model::{Entity, EntityRef, MessageRole, Metadata};
use muninn_core::ontology::{OntologyEntityType, OntologyView};
use muninn_core::ports::{AdoptGraphOptions, Embedder, LongTermStore, OwnerScope};
use muninn_core::{MemoryError, MemoryResult};
use muninn_neo4j::{
    Neo4jClient, Neo4jLongTermStore, Neo4jReasoningStore, Neo4jResolutionCandidates,
    Neo4jShortTermStore, SchemaManager,
};
use serde_json::{json, Value};
use uuid::Uuid;

#[path = "common/fixture.rs"]
mod fixture;
use fixture::DockerFixture;

const DIMENSIONS: usize = 3;

// =============================================================================
// Doubles
// =============================================================================

/// Embeds every name onto the same axis, except `Broken`, which always fails;
/// a batch containing it fails as a whole.
struct OneFails;

#[async_trait]
impl Embedder for OneFails {
    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        if text.starts_with("Broken") {
            return Err(MemoryError::provider("embedding unavailable"));
        }
        Ok(vec![1.0, 0.0, 0.0])
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        if texts.iter().any(|text| text.starts_with("Broken")) {
            return Err(MemoryError::provider("embedding unavailable"));
        }
        Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0]).collect())
    }
}

/// Counts calls so a disabled embedding can be told from an enabled one.
#[derive(Default)]
struct Counting(AtomicUsize);

#[async_trait]
impl Embedder for Counting {
    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    async fn embed(&self, _: &str) -> MemoryResult<Vec<f64>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![0.0, 0.0, 1.0])
    }
}

/// Returns a fixed extraction for every text.
struct Fixed(ExtractionResult);

#[async_trait]
impl EntityExtractor for Fixed {
    async fn extract(&self, _: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        Ok(self.0.clone())
    }
}

/// A blocking port whose every bucket fails.
struct Unavailable;

#[async_trait]
impl ResolutionCandidates for Unavailable {
    async fn exact(
        &self,
        _: &[String],
        _: &str,
        _: i64,
        _: &CandidateScope,
    ) -> MemoryResult<Vec<muninn_application::ontology_resolver::Candidate>> {
        Err(MemoryError::storage("blocking unavailable"))
    }

    async fn token_prefix(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: &str,
        _: &CandidateScope,
    ) -> MemoryResult<Vec<muninn_application::ontology_resolver::Candidate>> {
        Err(MemoryError::storage("blocking unavailable"))
    }

    async fn vector(
        &self,
        _: &[f64],
        _: &str,
        _: i64,
        _: &CandidateScope,
    ) -> MemoryResult<Vec<muninn_application::ontology_resolver::Candidate>> {
        Err(MemoryError::storage("blocking unavailable"))
    }
}

/// Declares Person, Organization and Location, and only `WORKS_AT`.
struct WorkOntology;

impl OntologyView for WorkOntology {
    fn label_for(&self, pole_type: &str, _subtype: Option<&str>) -> Option<String> {
        match pole_type.to_uppercase().as_str() {
            "PERSON" => Some("Person".into()),
            "ORGANIZATION" => Some("Organization".into()),
            "LOCATION" => Some("Location".into()),
            _ => None,
        }
    }

    fn entity_types(&self) -> Vec<OntologyEntityType> {
        ["Person", "Organization", "Location"]
            .into_iter()
            .map(|label| OntologyEntityType {
                label: label.into(),
                pole_type: label.to_uppercase(),
                subtype: None,
                aliases: Vec::new(),
                resolution_threshold: None,
                review_threshold: None,
            })
            .collect()
    }

    fn patterns(&self) -> Vec<(String, String, String)> {
        vec![("Person".into(), "WORKS_AT".into(), "Organization".into())]
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn ports(client: &Neo4jClient, embedder: Option<Arc<dyn Embedder>>) -> MemoryPorts {
    MemoryPorts {
        short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
        long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
        reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
        embedder,
        cypher_query: None,
    }
}

fn resolver(client: &Neo4jClient, embedder: Option<Arc<dyn Embedder>>) -> Arc<OntologyResolver> {
    Arc::new(OntologyResolver::new(
        Arc::new(Neo4jResolutionCandidates::new(client.clone())),
        None,
        embedder,
        ResolutionConfig::default(),
    ))
}

fn plain_memory(client: &Neo4jClient) -> MemoryClient {
    MemoryClient::new(ports(client, None), &MemoryOptions::default()).unwrap()
}

fn resolving_memory(client: &Neo4jClient) -> MemoryClient {
    plain_memory(client).with_resolution(resolver(client, None))
}

fn shared() -> CandidateScope {
    CandidateScope::new(OwnerScope::unowned(), None)
}

fn owned(owner: &str) -> CandidateScope {
    CandidateScope::new(OwnerScope::owned(owner).unwrap(), None)
}

async fn mention(
    memory: &MemoryClient,
    owner: Option<&str>,
    session: &str,
    mentions: &[(&str, &str)],
) -> Uuid {
    memory
        .short_term()
        .add_message(
            session,
            MessageRole::User,
            "message",
            AddMessageOptions {
                generate_embedding: false,
                user_identifier: owner.map(str::to_owned),
                extraction_mode: Some(ExtractionMode::Explicit),
                explicit_mentions: mentions
                    .iter()
                    .map(|(name, kind)| EntityRef::NameType {
                        name: (*name).to_owned(),
                        entity_type: (*kind).to_owned(),
                    })
                    .collect(),
                ..AddMessageOptions::default()
            },
        )
        .await
        .unwrap()
        .id
}

async fn add_entity(memory: &LongTermMemory, name: &str, kind: &str) -> Entity {
    memory
        .add_entity(
            name,
            kind,
            AddEntityOptions {
                generate_embedding: false,
                enrich: false,
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap()
        .0
}

/// Entities (id, name) the message mentions, by name.
async fn mentioned(client: &Neo4jClient, message: Uuid) -> Vec<(String, String)> {
    let rows = client
        .execute(
            "MATCH (:Message {id: $id})-[:MENTIONS]->(e:Entity) \
             RETURN e.id AS id, e.name AS name ORDER BY name",
            vec![("id", message.to_string().into())],
        )
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.get::<String>("id").unwrap(),
                row.get::<String>("name").unwrap(),
            )
        })
        .collect()
}

async fn count(client: &Neo4jClient, cypher: &str, name: &str) -> i64 {
    client
        .execute(cypher, vec![("name", name.into())])
        .await
        .unwrap()[0]
        .get::<i64>("count")
        .unwrap()
}

async fn entity_named(client: &Neo4jClient, name: &str) -> Entity {
    let rows = client
        .execute(
            "MATCH (e:Entity {name: $name}) RETURN e",
            vec![("name", name.into())],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "exactly one entity named {name}");
    muninn_neo4j::long_term::entity_from_value(&rows[0].get("e").unwrap()).unwrap()
}

async fn same_as_status(client: &Neo4jClient, source: Uuid, target: Uuid) -> Option<String> {
    let rows = client
        .execute(
            "MATCH (:Entity {id: $source})-[r:SAME_AS]-(:Entity {id: $target}) RETURN r.status AS status",
            vec![
                ("source", source.to_string().into()),
                ("target", target.to_string().into()),
            ],
        )
        .await
        .unwrap();
    rows.first()
        .and_then(|row| row.get::<String>("status").ok())
}

fn names(candidates: &[muninn_application::ontology_resolver::Candidate]) -> Vec<String> {
    let mut names: Vec<String> = candidates.iter().map(|c| c.name.clone()).collect();
    names.sort();
    names
}

// =============================================================================
// Scenarios
// =============================================================================

#[tokio::test]
async fn resolution_on_the_graph() {
    let Some(fixture) = DockerFixture::start("MUNINN_RESOLUTION_0_9_URI") else {
        return;
    };
    let client = fixture.connect_fresh().await;
    SchemaManager::new(&client, DIMENSIONS)
        .setup_all()
        .await
        .unwrap();
    client
        .execute("CALL db.awaitIndexes(60)", vec![])
        .await
        .unwrap();

    backfill_entity_vectors(&client).await;
    blocking_stays_in_the_owner_namespace(&client).await;
    adopted_entities_are_exact_candidates(&client).await;
    ingest_writes_each_resolution_action(&client).await;
    review_flows_settle_pending_pairs(&client).await;
    session_extraction_resolves_and_defers_vectors(&client).await;
    concurrent_session_extraction_resolves_in_message_order(&client).await;
    resolution_off_restores_one_node_per_surface(&client).await;
    resolver_failure_stores_mentions_unresolved(&client).await;
    ontology_enforcement_counts_drops(&client).await;
    add_entity_resolve_sets_canonical_name_and_confidence(&client).await;
    folded_enrichment_keys_are_not_written_back(&client).await;
}

/// Spec "Backfill entity vectors": three entities without embeddings and an
/// embedder that fails for one name.
async fn backfill_entity_vectors(client: &Neo4jClient) {
    let store: Arc<dyn LongTermStore> = Arc::new(Neo4jLongTermStore::new(client.clone()));
    let writer = LongTermMemory::new(store.clone(), None, false).unwrap();
    for name in ["Alpha One", "Broken Two", "Gamma Three"] {
        add_entity(&writer, name, "OBJECT").await;
    }
    let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = progress.clone();
    let memory = LongTermMemory::new(store, Some(Arc::new(OneFails)), false).unwrap();
    let report = memory
        .generate_entity_embeddings_batch(
            128,
            Some(Arc::new(move |done, total| {
                seen.lock().unwrap().push((done, total));
            })),
        )
        .await
        .unwrap();
    assert_eq!(
        (report.embedded, report.failed, report.remaining),
        (2, 1, 1)
    );
    assert_eq!(*progress.lock().unwrap(), vec![(1, 3), (2, 3)]);
    for (name, embedded) in [
        ("Alpha One", true),
        ("Broken Two", false),
        ("Gamma Three", true),
    ] {
        let entity = entity_named(client, name).await;
        assert_eq!(entity.embedding.is_some(), embedded, "{name}");
    }
    // Idempotent: a second run only retries the failing name.
    let again = memory
        .generate_entity_embeddings_batch(128, None)
        .await
        .unwrap();
    assert_eq!((again.embedded, again.failed, again.remaining), (0, 1, 1));
}

/// 6.1: every bucket is type-constrained, skips merged-away nodes and stays
/// inside the owner namespace.
async fn blocking_stays_in_the_owner_namespace(client: &Neo4jClient) {
    let memory = plain_memory(client);
    let candidates = Neo4jResolutionCandidates::new(client.clone());
    mention(
        &memory,
        Some("tenant-a"),
        "blocking-a",
        &[("Acme Widgets", "ORGANIZATION")],
    )
    .await;
    let globex = add_entity(memory.long_term(), "Globex Holdings", "ORGANIZATION").await;
    let keys = ["acme widgets".to_owned(), "globex holdings".to_owned()];

    // Spec "Another owner's entity is never a candidate".
    let a = candidates
        .exact(&keys, "ORGANIZATION", 10, &owned("tenant-a"))
        .await
        .unwrap();
    assert_eq!(names(&a), vec!["Acme Widgets"]);
    let b = candidates
        .exact(&keys, "ORGANIZATION", 10, &owned("tenant-b"))
        .await
        .unwrap();
    assert!(b.is_empty(), "tenant B sees no candidate of tenant A");
    // The unowned namespace sees the shared graph, never an owned mention.
    let unowned = candidates
        .exact(&keys, "ORGANIZATION", 10, &shared())
        .await
        .unwrap();
    assert_eq!(names(&unowned), vec!["Globex Holdings"]);
    assert_eq!(unowned[0].id, Some(globex.id));
    // Type-constrained.
    assert!(candidates
        .exact(&keys, "PERSON", 10, &shared())
        .await
        .unwrap()
        .is_empty());
    // The limit is passed through.
    mention(
        &memory,
        Some("tenant-a"),
        "blocking-a",
        &[("Acme Widgets Two", "ORGANIZATION")],
    )
    .await;
    let limited = candidates
        .exact(
            &["acme widgets".to_owned(), "acme widgets two".to_owned()],
            "ORGANIZATION",
            1,
            &owned("tenant-a"),
        )
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);

    // User scope: only the user's own conversations.
    let user = CandidateScope::new(
        OwnerScope::owned("tenant-a").unwrap(),
        Some("tenant-a".to_owned()),
    );
    assert_eq!(
        names(
            &candidates
                .exact(&keys, "ORGANIZATION", 10, &user)
                .await
                .unwrap()
        ),
        vec!["Acme Widgets"]
    );
    let stranger = CandidateScope::new(
        OwnerScope::owned("tenant-a").unwrap(),
        Some("someone-else".to_owned()),
    );
    assert!(candidates
        .exact(&keys, "ORGANIZATION", 10, &stranger)
        .await
        .unwrap()
        .is_empty());

    // Token prefix: head or tail token, at most the cap plus one row.
    add_entity(memory.long_term(), "Northwind Logistics", "ORGANIZATION").await;
    let prefix = candidates
        .token_prefix(Some("northwind"), None, "ORGANIZATION", &shared())
        .await
        .unwrap();
    assert_eq!(names(&prefix), vec!["Northwind Logistics"]);
    let tail = candidates
        .token_prefix(None, Some("logistics"), "ORGANIZATION", &shared())
        .await
        .unwrap();
    assert_eq!(names(&tail), vec!["Northwind Logistics"]);
    assert!(candidates
        .token_prefix(Some("northwind"), None, "ORGANIZATION", &owned("tenant-a"))
        .await
        .unwrap()
        .is_empty());
    for index in 0..(PREFIX_BUCKET_LIMIT + 5) {
        add_entity(memory.long_term(), &format!("Zeta {index}"), "EVENT").await;
    }
    let bucket = candidates
        .token_prefix(Some("zeta"), None, "EVENT", &shared())
        .await
        .unwrap();
    assert_eq!(bucket.len(), PREFIX_BUCKET_LIMIT + 1);

    // Vector bucket, with the index score.
    let store = Neo4jLongTermStore::new(client.clone());
    let mut vectored = new_entity("Vector Probe", "LOCATION");
    vectored.embedding = Some(vec![0.0, 1.0, 0.0]);
    let vectored = store.upsert_entity(&vectored).await.unwrap();
    client
        .execute("CALL db.awaitIndexes(60)", vec![])
        .await
        .unwrap();
    let near = candidates
        .vector(&[0.0, 1.0, 0.0], "LOCATION", 5, &shared())
        .await
        .unwrap();
    assert_eq!(near.len(), 1);
    assert_eq!(near[0].id, Some(vectored.id));
    assert!(near[0].vector_score.unwrap() > 0.99);
    assert!(candidates
        .vector(&[0.0, 1.0, 0.0], "LOCATION", 5, &owned("tenant-b"))
        .await
        .unwrap()
        .is_empty());

    // Merged-away nodes are never candidates.
    let duplicate = add_entity(memory.long_term(), "Globex", "ORGANIZATION").await;
    memory
        .long_term()
        .merge_duplicate_entities(duplicate.id, globex.id, None)
        .await
        .unwrap()
        .unwrap();
    let after = candidates
        .exact(&["globex".to_owned()], "ORGANIZATION", 10, &shared())
        .await
        .unwrap();
    // The surviving node carries the merged name as an alias.
    assert_eq!(names(&after), vec!["Globex Holdings"]);
}

/// 6.3 spec "Adopted entity is found by exact blocking".
async fn adopted_entities_are_exact_candidates(client: &Neo4jClient) {
    client
        .execute(
            "CREATE (:ImportedVendor {name: 'Initrode Supplies'})",
            vec![],
        )
        .await
        .unwrap();
    let schema = SchemaManager::new(client, DIMENSIONS);
    schema
        .adopt_existing_graph(&AdoptGraphOptions {
            label_to_type: BTreeMap::from([("ImportedVendor".into(), "ORGANIZATION".into())]),
            dry_run: false,
            ..AdoptGraphOptions::default()
        })
        .await
        .unwrap();
    let keys = client
        .execute(
            "MATCH (e:Entity {name: 'Initrode Supplies'}) RETURN e.surface_keys AS keys",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        keys[0].get::<String>("keys").unwrap(),
        "|initrode supplies|"
    );
    let found = Neo4jResolutionCandidates::new(client.clone())
        .exact(
            &["initrode supplies".to_owned()],
            "ORGANIZATION",
            10,
            &shared(),
        )
        .await
        .unwrap();
    assert_eq!(names(&found), vec!["Initrode Supplies"]);
}

/// 6.4: `merged`, `review` and `created` on the atomic `add_message` path.
async fn ingest_writes_each_resolution_action(client: &Neo4jClient) {
    let memory = resolving_memory(client);
    let ada = add_entity(memory.long_term(), "Ada Lovelace", "PERSON").await;

    // Spec "Alias added on merge".
    let message = mention(&memory, None, "ingest", &[("Dr. Ada Lovelace", "PERSON")]).await;
    assert_eq!(
        mentioned(client, message).await,
        vec![(ada.id.to_string(), "Ada Lovelace".to_owned())]
    );
    assert_eq!(
        count(
            client,
            "MATCH (e:Entity {name: $name}) RETURN count(e) AS count",
            "Dr. Ada Lovelace"
        )
        .await,
        0
    );
    let ada = entity_named(client, "Ada Lovelace").await;
    assert_eq!(ada.aliases, vec!["Dr. Ada Lovelace".to_owned()]);

    // Review: a bare token prefix is a pending SAME_AS, never a merge.
    let message = mention(&memory, None, "ingest", &[("Northwind", "ORGANIZATION")]).await;
    let northwind = entity_named(client, "Northwind").await;
    let logistics = entity_named(client, "Northwind Logistics").await;
    assert_eq!(
        mentioned(client, message).await,
        vec![(northwind.id.to_string(), "Northwind".to_owned())]
    );
    assert_eq!(
        same_as_status(client, northwind.id, logistics.id)
            .await
            .as_deref(),
        Some("pending")
    );
    let resolution = &northwind.metadata["resolution"];
    assert_eq!(resolution["action"], json!("review"));
    assert!(resolution["score"].as_f64().unwrap() >= 0.85);
    assert!(resolution["match_type"].is_string());

    // In-episode anchor: the second mention resolves onto the first one's
    // fresh node, with no matched id.
    let message = mention(
        &memory,
        None,
        "ingest",
        &[
            ("Initech Systems", "ORGANIZATION"),
            ("Initech", "ORGANIZATION"),
        ],
    )
    .await;
    let systems = entity_named(client, "Initech Systems").await;
    assert_eq!(systems.metadata["resolution"]["action"], json!("created"));
    let linked = mentioned(client, message).await;
    let initech = count(
        client,
        "MATCH (e:Entity {name: $name}) RETURN count(e) AS count",
        "Initech",
    )
    .await;
    if initech == 0 {
        assert_eq!(
            linked,
            vec![(systems.id.to_string(), "Initech Systems".to_owned())]
        );
        assert!(entity_named(client, "Initech Systems")
            .await
            .aliases
            .contains(&"Initech".to_owned()));
    } else {
        let alias = entity_named(client, "Initech").await;
        assert_eq!(linked.len(), 2);
        assert_eq!(
            same_as_status(client, alias.id, systems.id)
                .await
                .as_deref(),
            Some("pending")
        );
    }

    // Another owner never resolves onto the shared or another owner's node.
    let message = mention(
        &memory,
        Some("tenant-b"),
        "ingest-b",
        &[("Dr. Ada Lovelace", "PERSON")],
    )
    .await;
    let linked = mentioned(client, message).await;
    assert_eq!(linked.len(), 1);
    assert_ne!(linked[0].0, ada.id.to_string());
    let created = entity_named(client, "Dr. Ada Lovelace").await;
    assert_eq!(created.metadata["resolution"]["action"], json!("created"));
}

/// 6.2 spec "Rejecting a duplicate keeps both entities", the cluster and a
/// confirmed review.
async fn review_flows_settle_pending_pairs(client: &Neo4jClient) {
    let memory = plain_memory(client);
    let long_term = memory.long_term();
    let northwind = entity_named(client, "Northwind").await;
    let logistics = entity_named(client, "Northwind Logistics").await;

    let pending = long_term.find_potential_duplicates(100).await.unwrap();
    let pair = pending
        .iter()
        .find(|pair| pair.source.id == northwind.id)
        .expect("the flagged pair is listed");
    assert_eq!(pair.target.id, logistics.id);
    assert!(pair.confidence >= 0.85);
    assert_eq!(
        names_of(&long_term.get_same_as_cluster(northwind.id).await.unwrap()),
        vec!["Northwind", "Northwind Logistics"]
    );

    assert!(long_term
        .review_duplicate(northwind.id, logistics.id, false)
        .await
        .unwrap());
    assert_eq!(
        same_as_status(client, northwind.id, logistics.id)
            .await
            .as_deref(),
        Some("rejected")
    );
    assert!(long_term.get_entity(northwind.id).await.unwrap().is_some());
    assert!(long_term.get_entity(logistics.id).await.unwrap().is_some());
    assert!(long_term
        .find_potential_duplicates(100)
        .await
        .unwrap()
        .iter()
        .all(|pair| pair.source.id != northwind.id));
    assert_eq!(
        names_of(&long_term.get_same_as_cluster(northwind.id).await.unwrap()),
        vec!["Northwind"]
    );

    // Confirmation merges and confirms.
    let source = add_entity(long_term, "Hooli Inc", "ORGANIZATION").await;
    let target = add_entity(long_term, "Hooli", "ORGANIZATION").await;
    let store = Neo4jLongTermStore::new(client.clone());
    store
        .link_same_as(source.id, target.id, 0.88, "prefix", "pending")
        .await
        .unwrap();
    assert!(long_term
        .review_duplicate(source.id, target.id, true)
        .await
        .unwrap());
    assert_eq!(
        same_as_status(client, source.id, target.id)
            .await
            .as_deref(),
        Some("confirmed")
    );
    let merged = client
        .execute(
            "MATCH (e:Entity {id: $id}) RETURN e.merged_into AS merged",
            vec![("id", source.id.to_string().into())],
        )
        .await
        .unwrap();
    assert_eq!(
        merged[0].get::<String>("merged").unwrap(),
        target.id.to_string()
    );
    assert!(!long_term
        .review_duplicate(Uuid::new_v4(), target.id, true)
        .await
        .unwrap());
}

fn new_entity(name: &str, kind: &str) -> Entity {
    Entity {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        canonical_name: Some(name.to_owned()),
        entity_type: kind.to_owned(),
        subtype: None,
        description: None,
        confidence: 1.0,
        aliases: Vec::new(),
        embedding: None,
        created_at: chrono::Utc::now(),
        updated_at: None,
        metadata: Metadata::new(),
    }
}

fn names_of(entities: &[Entity]) -> Vec<String> {
    entities.iter().map(|entity| entity.name.clone()).collect()
}

/// 6.4 on the split path plus 6.5 `generate_embeddings = false`.
async fn session_extraction_resolves_and_defers_vectors(client: &Neo4jClient) {
    let counting = Arc::new(Counting::default());
    let memory = MemoryClient::new(
        ports(client, Some(counting.clone() as Arc<dyn Embedder>)),
        &MemoryOptions::default(),
    )
    .unwrap();
    let grace = add_entity(memory.long_term(), "Grace Hopper", "PERSON").await;
    let extraction = ExtractionResult {
        entities: vec![
            ExtractedEntity {
                name: "Dr. Grace Hopper".into(),
                entity_type: "PERSON".into(),
                ..ExtractedEntity::default()
            },
            ExtractedEntity {
                name: "Harvard Mark Computer".into(),
                entity_type: "OBJECT".into(),
                ..ExtractedEntity::default()
            },
        ],
        ..ExtractionResult::default()
    };
    let memory = memory
        .with_extractor(Arc::new(Fixed(extraction)))
        .with_resolution(resolver(client, Some(counting.clone())));
    let short_term = memory.short_term();
    let stored = short_term
        .add_message(
            "session-extract",
            MessageRole::User,
            "Dr. Grace Hopper built the Harvard Mark Computer",
            AddMessageOptions {
                generate_embedding: false,
                extraction_mode: Some(ExtractionMode::Skip),
                ..AddMessageOptions::default()
            },
        )
        .await
        .unwrap();
    let before = counting.0.load(Ordering::SeqCst);
    let stats = short_term
        .extract_entities_from_session(
            "session-extract",
            ExtractSessionOptions {
                generate_embeddings: false,
                ..ExtractSessionOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(counting.0.load(Ordering::SeqCst), before, "no embedding");
    assert_eq!(
        (
            stats.entities_extracted,
            stats.entities_created,
            stats.entities_merged
        ),
        (2, 1, 1)
    );
    let linked = mentioned(client, stored.id).await;
    assert!(linked.contains(&(grace.id.to_string(), "Grace Hopper".to_owned())));
    assert!(entity_named(client, "Grace Hopper")
        .await
        .aliases
        .contains(&"Dr. Grace Hopper".to_owned()));
    let computer = entity_named(client, "Harvard Mark Computer").await;
    assert!(computer.embedding.is_none());
    assert_eq!(computer.metadata["resolution"]["action"], json!("created"));
}

/// One mention per message text, so a window of messages extracts different
/// surface forms of one entity.
struct ByText(Vec<(&'static str, &'static str)>);

#[async_trait]
impl EntityExtractor for ByText {
    async fn extract(&self, text: &str, _: &ExtractOptions) -> MemoryResult<ExtractionResult> {
        let entities = self
            .0
            .iter()
            .filter(|(fragment, _)| text.contains(fragment))
            .map(|(_, name)| ExtractedEntity {
                name: (*name).to_owned(),
                entity_type: "PERSON".into(),
                ..ExtractedEntity::default()
            })
            .collect();
        Ok(ExtractionResult {
            entities,
            ..ExtractionResult::default()
        })
    }
}

/// Upstream extracts a window concurrently but resolves and stores each
/// message in order, so a later message resolves onto the entity an earlier
/// message of the same window created.
async fn concurrent_session_extraction_resolves_in_message_order(client: &Neo4jClient) {
    let memory = plain_memory(client)
        .with_extractor(Arc::new(ByText(vec![
            ("first", "Katherine Johnson"),
            ("second", "Dr. Katherine Johnson"),
        ])))
        .with_resolution(resolver(client, None));
    let short_term = memory.short_term();
    for text in [
        "first: Katherine Johnson computed",
        "second: Dr. Katherine Johnson flew",
    ] {
        short_term
            .add_message(
                "session-window",
                MessageRole::User,
                text,
                AddMessageOptions {
                    generate_embedding: false,
                    extraction_mode: Some(ExtractionMode::Skip),
                    ..AddMessageOptions::default()
                },
            )
            .await
            .unwrap();
    }
    let stats = short_term
        .extract_entities_from_session(
            "session-window",
            ExtractSessionOptions {
                generate_embeddings: false,
                max_concurrency: 4,
                ..ExtractSessionOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((stats.entities_created, stats.entities_merged), (1, 1));
    assert_eq!(
        count(
            client,
            "MATCH (e:Entity) WHERE e.name CONTAINS $name RETURN count(e) AS count",
            "Katherine Johnson"
        )
        .await,
        1
    );
    let katherine = entity_named(client, "Katherine Johnson").await;
    assert!(katherine
        .aliases
        .contains(&"Dr. Katherine Johnson".to_owned()));
    let score = katherine.metadata["resolution"]["score"].as_f64().unwrap();
    assert_eq!(
        score,
        (score * 10_000.0).round() / 10_000.0,
        "score rounded to 4 places"
    );
}

/// Without a resolver (strategy `none`, the frozen evidence configuration)
/// ingest creates one node per surface form, with no resolution metadata.
async fn resolution_off_restores_one_node_per_surface(client: &Neo4jClient) {
    let none = Arc::new(OntologyResolver::new(
        Arc::new(Neo4jResolutionCandidates::new(client.clone())),
        None,
        None,
        ResolutionConfig {
            strategy: ResolverStrategy::None,
            ..ResolutionConfig::default()
        },
    ));
    let off = Arc::new(OntologyResolver::new(
        Arc::new(Neo4jResolutionCandidates::new(client.clone())),
        None,
        None,
        ResolutionConfig {
            resolve_on_ingest: false,
            ..ResolutionConfig::default()
        },
    ));
    for (memory, name) in [
        (plain_memory(client), "Prof. Ada Lovelace"),
        (
            plain_memory(client).with_resolution(none),
            "Mx. Ada Lovelace",
        ),
        (
            plain_memory(client).with_resolution(off),
            "Ms. Ada Lovelace",
        ),
    ] {
        let message = mention(&memory, None, "resolution-off", &[(name, "PERSON")]).await;
        let created = entity_named(client, name).await;
        assert_eq!(
            mentioned(client, message).await,
            vec![(created.id.to_string(), name.to_owned())]
        );
        assert!(created.metadata.get("resolution").is_none(), "{name}");
    }
}

/// A resolver failure never blocks storage: the mentions are stored
/// unresolved.
async fn resolver_failure_stores_mentions_unresolved(client: &Neo4jClient) {
    let failing = Arc::new(OntologyResolver::new(
        Arc::new(Unavailable),
        None,
        None,
        ResolutionConfig::default(),
    ));
    let memory = plain_memory(client).with_resolution(failing);
    let message = mention(&memory, None, "failing", &[("Ada Lovelace", "PERSON")]).await;
    let ada = entity_named(client, "Ada Lovelace").await;
    assert_eq!(
        mentioned(client, message).await,
        vec![(ada.id.to_string(), "Ada Lovelace".to_owned())]
    );
    let message = mention(
        &memory,
        None,
        "failing",
        &[("Failing Corp", "ORGANIZATION")],
    )
    .await;
    let created = entity_named(client, "Failing Corp").await;
    assert_eq!(mentioned(client, message).await.len(), 1);
    assert!(created.metadata.get("resolution").is_none());
}

/// Spec "Dropped relation is counted", plus a strict-mode entity drop.
async fn ontology_enforcement_counts_drops(client: &Neo4jClient) {
    let text = "Ada Lovelace lives in London and attended the Expo Gala";
    let extraction = ExtractionResult {
        entities: vec![
            ExtractedEntity {
                name: "Ada Lovelace".into(),
                entity_type: "PERSON".into(),
                ..ExtractedEntity::default()
            },
            ExtractedEntity {
                name: "London".into(),
                entity_type: "LOCATION".into(),
                ..ExtractedEntity::default()
            },
            ExtractedEntity {
                name: "Expo Gala".into(),
                entity_type: "EVENT".into(),
                ..ExtractedEntity::default()
            },
        ],
        relations: vec![ExtractedRelation {
            source: "Ada Lovelace".into(),
            target: "London".into(),
            relation_type: "LIVES_IN".into(),
            ..ExtractedRelation::default()
        }],
        ..ExtractionResult::default()
    };
    let memory = plain_memory(client)
        .with_extractor(Arc::new(Fixed(extraction)))
        .with_ingest_ontology(Arc::new(WorkOntology), ValidationMode::Strict);
    let message = memory
        .short_term()
        .add_message(
            "ontology",
            MessageRole::User,
            text,
            AddMessageOptions {
                generate_embedding: false,
                ..AddMessageOptions::default()
            },
        )
        .await
        .unwrap();
    let drops = memory.short_term().extraction_drops();
    assert_eq!(drops.entities, 1);
    assert_eq!(drops.relations, 1);
    assert_eq!(
        drops.relation_patterns,
        vec![("Person -[LIVES_IN]-> Location".to_owned(), 1)]
    );
    let linked: Vec<String> = mentioned(client, message.id)
        .await
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    assert_eq!(linked, vec!["Ada Lovelace", "London"]);
    assert_eq!(
        count(
            client,
            "MATCH ()-[r:RELATED_TO {type: $name}]->() RETURN count(r) AS count",
            "LIVES_IN"
        )
        .await,
        0
    );
}

/// 6.2 `add_entity(resolve = true)`: canonical name and confidence come from
/// the resolver; `resolve = false` keeps the stored name.
async fn add_entity_resolve_sets_canonical_name_and_confidence(client: &Neo4jClient) {
    let memory = resolving_memory(client);
    let long_term = memory.long_term();
    add_entity(long_term, "Umbrella Corporation", "ORGANIZATION").await;
    let (resolved, _) = long_term
        .add_entity(
            "UMBRELLA CORP",
            "ORGANIZATION",
            AddEntityOptions {
                generate_embedding: false,
                enrich: false,
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        resolved.canonical_name.as_deref(),
        Some("Umbrella Corporation")
    );
    assert!(resolved.confidence >= 0.9 && resolved.confidence <= 1.0);
    let (unresolved, _) = long_term
        .add_entity(
            "UMBRELLA CO",
            "ORGANIZATION",
            AddEntityOptions {
                generate_embedding: false,
                enrich: false,
                resolve: false,
                ..AddEntityOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(unresolved.canonical_name.as_deref(), Some("UMBRELLA CO"));
    assert!((unresolved.confidence - 1.0).abs() < f64::EPSILON);
}

/// Enrichment unit follow-up: folded enrichment keys of an entity read back
/// are never copied into another node's metadata JSON.
async fn folded_enrichment_keys_are_not_written_back(client: &Neo4jClient) {
    let store = Neo4jLongTermStore::new(client.clone());
    let mut original = new_entity("Folded Source", "PERSON");
    original
        .metadata
        .insert("origin".into(), Value::String("test".into()));
    let original = store.upsert_entity(&original).await.unwrap();
    let mut result = EnrichmentResult::success("Folded Source", "PERSON", "wikimedia");
    result.description = Some("Described".into());
    result.wikipedia_url = Some("https://example.invalid/wiki".into());
    result.source_url = Some("https://example.invalid/source".into());
    assert!(store
        .write_enrichment(original.id, &result.attributes())
        .await
        .unwrap());
    let read = store.get_entity(original.id).await.unwrap().unwrap();
    assert!(read.metadata.contains_key("enriched_description"));

    let mut copy = read.clone();
    copy.id = Uuid::new_v4();
    copy.name = "Folded Copy".into();
    let copy = store.upsert_entity(&copy).await.unwrap();
    let raw = client
        .execute(
            "MATCH (e:Entity {id: $id}) RETURN e.metadata AS metadata",
            vec![("id", copy.id.to_string().into())],
        )
        .await
        .unwrap();
    let stored: Metadata =
        serde_json::from_str(&raw[0].get::<String>("metadata").unwrap()).unwrap();
    assert_eq!(stored.get("origin"), Some(&json!("test")));
    for key in [
        "enriched_description",
        "enrichment_provider",
        "enriched_at",
        "wikipedia_url",
        "source_url",
        "enrichment_confidence",
        "enrichment_metadata",
    ] {
        assert!(!stored.contains_key(key), "{key} copied into metadata");
    }
    let reread = store.get_entity(copy.id).await.unwrap().unwrap();
    assert!(!reread.metadata.contains_key("enriched_description"));
}
