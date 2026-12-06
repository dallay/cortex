//! Live geographic queries on an isolated, authenticated fixture.

use muninn_application::{MemoryClient, MemoryOptions, MemoryPorts};
use muninn_core::ports::{BoundingBox, GeoPoint, OwnerScope, SpatialSession};
use muninn_neo4j::{
    Neo4jLongTermStore, Neo4jReasoningStore, Neo4jShortTermStore, Neo4jSpatialStore,
};
use std::sync::Arc;
use uuid::Uuid;

#[path = "common/fixture.rs"]
mod fixture;

#[tokio::test]
#[ignore = "requires a disposable Neo4j fixture"]
async fn spatial_queries_support_session_and_coordinate_filters() {
    let Some(fixture) = fixture::DockerFixture::start("MUNINN_FIXTURE_URI") else {
        return;
    };
    let client = fixture.connect_fresh().await;
    let memory = MemoryClient::read_only(
        MemoryPorts {
            short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
            long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
            reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
            embedder: None,
            cypher_query: None,
        },
        &MemoryOptions::default(),
    )
    .with_spatial_store(Arc::new(Neo4jSpatialStore::new(client.clone())));

    let conversation = Uuid::new_v4();
    let next_conversation = Uuid::new_v4();
    let closest = Uuid::new_v4();
    let farther = Uuid::new_v4();
    let missing = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    client
        .execute(
            "CREATE (a:Conversation {id: $conversation, owner_scope: 'owned:alice', session_id: 'trip'}),
                    (b:Conversation {id: $other, owner_scope: 'owned:bob', session_id: 'trip'}),
                    (a2:Conversation {id: $next_conversation, owner_scope: 'owned:alice', session_id: 'next'}),
                    (u:Conversation {id: $unowned, owner_scope: 'unowned', session_id: 'trip'}),
                    (a)-[:HAS_MESSAGE]->(m:Message), (b)-[:HAS_MESSAGE]->(n:Message),
                    (u)-[:HAS_MESSAGE]->(p:Message), (a2)-[:HAS_MESSAGE]->(m2:Message),
                    (v:Entity {id: $closest, name: 'Valencia', type: 'LOCATION',
                        location: point({latitude: 39.47, longitude: -0.38})}),
                    (s:Entity {id: $farther, name: 'Other Stop', type: 'LOCATION',
                        location: point({latitude: 39.51, longitude: -0.38})}),
                    (x:Entity {id: $missing, name: 'Uncharted', type: 'LOCATION'}),
                    (f:Entity {id: $foreign, name: 'Foreign Stop', type: 'LOCATION',
                        location: point({latitude: 39.47, longitude: -0.38})}),
                    (w:Entity {id: $wrong_type, name: 'Object', type: 'OBJECT',
                        location: point({latitude: 39.47, longitude: -0.38})}),
                    (m)-[:MENTIONS]->(v), (m)-[:MENTIONS]->(x), (m)-[:MENTIONS]->(w),
                    (v)-[:EXTRACTED_FROM]->(m), (v)-[:EXTRACTED_FROM]->(n),
                    (s)-[:EXTRACTED_FROM]->(m), (m2)-[:MENTIONS]->(v), (n)-[:MENTIONS]->(f), (p)-[:MENTIONS]->(f)",
            vec![
                ("conversation", conversation.to_string().into()),
                ("next_conversation", next_conversation.to_string().into()),
                ("other", Uuid::new_v4().to_string().into()),
                ("unowned", Uuid::new_v4().to_string().into()),
                ("closest", closest.to_string().into()),
                ("farther", farther.to_string().into()),
                ("missing", missing.to_string().into()),
                ("foreign", foreign.to_string().into()),
                ("wrong_type", Uuid::new_v4().to_string().into()),
            ],
        )
        .await
        .unwrap();

    let alice = OwnerScope::owned("alice").unwrap();
    let session = SpatialSession {
        owner: &alice,
        session_id: "trip",
    };
    let center = GeoPoint::new(39.47, -0.38).unwrap();
    let near = memory
        .search_locations_near_in_session(center, 20.0, 10, session)
        .await
        .unwrap();
    assert_eq!(
        near.iter().map(|hit| hit.entity.id).collect::<Vec<_>>(),
        [closest, farther]
    );
    assert!(near[0].distance_km < near[1].distance_km);
    assert_eq!(
        memory
            .search_locations_near_in_session(center, 0.0, 1, session)
            .await
            .unwrap()[0]
            .entity
            .id,
        closest
    );
    let bbox = BoundingBox::new(39.40, -0.45, 39.49, -0.30).unwrap();
    let inside = memory
        .search_locations_in_bounding_box_in_session(bbox, 1, session)
        .await
        .unwrap();
    assert_eq!(
        inside.iter().map(|hit| hit.entity.id).collect::<Vec<_>>(),
        [closest]
    );
    let mapped = memory
        .get_locations_for_owner(&alice, Some("trip"), true, 10)
        .await
        .unwrap();
    assert_eq!(
        mapped.iter().map(|loc| loc.entity.id).collect::<Vec<_>>(),
        [farther, closest]
    );
    assert_eq!(mapped[0].conversation_ids, [conversation]);
    let mut scoped = [conversation, next_conversation];
    scoped.sort_unstable();
    assert_eq!(mapped[1].conversation_ids, scoped);
    let all = memory
        .get_locations_for_owner(&alice, Some("trip"), false, 10)
        .await
        .unwrap();
    assert!(all
        .iter()
        .any(|loc| loc.entity.id == missing && loc.coordinates.is_none()));
    assert_eq!(
        memory.get_locations(Some("trip"), 10).await.unwrap()[0]
            .entity
            .id,
        foreign
    );
    assert_eq!(
        memory.get_location_coordinates(closest).await.unwrap(),
        Some(center)
    );

    let empty = SpatialSession {
        owner: &alice,
        session_id: "none",
    };
    assert!(memory
        .search_locations_near_in_session(center, 20.0, 10, empty)
        .await
        .unwrap()
        .is_empty());
}
