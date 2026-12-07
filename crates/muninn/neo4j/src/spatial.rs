//! Neo4j implementation of [`SpatialStore`] (`BOLT-08-03`, `BOLT-08-13`, `BOLT-08-14`).

use async_trait::async_trait;
use muninn_core::ports::{
    BoundingBox, GeoPoint, OwnerScope, SessionLocation, SpatialLocationHit, SpatialSession,
    SpatialStore,
};
use muninn_core::{MemoryError, MemoryResult};
use neo4rs::BoltType;
use uuid::Uuid;

use crate::bolt::{column, opt_string};
use crate::client::Neo4jClient;
use crate::long_term::entity_from_value;

#[derive(Clone)]
pub struct Neo4jSpatialStore {
    client: Neo4jClient,
}

impl Neo4jSpatialStore {
    pub const fn new(client: Neo4jClient) -> Self {
        Self { client }
    }
}

fn validate_spatial_limit(limit: i64) -> MemoryResult<()> {
    if limit < 1 {
        return Err(MemoryError::invalid("spatial query limit must be >= 1"));
    }
    Ok(())
}

fn point_from_row(row: &neo4rs::Row) -> MemoryResult<Option<GeoPoint>> {
    let lat_val = row
        .get::<BoltType>("lat")
        .map_err(|err| MemoryError::storage(format!("decode lat: {err}")))?;
    let lon_val = row
        .get::<BoltType>("lon")
        .map_err(|err| MemoryError::storage(format!("decode lon: {err}")))?;

    let extract_coord = |val: &BoltType, name: &str| -> MemoryResult<Option<f64>> {
        match val {
            BoltType::Null(_) => Ok(None),
            BoltType::Float(f) => Ok(Some(f.value)),
            BoltType::Integer(i) => Ok(Some(i.value as f64)),
            _ => Err(MemoryError::storage(format!(
                "malformed coordinate column '{name}': expected float or integer"
            ))),
        }
    };

    match (
        extract_coord(&lat_val, "lat")?,
        extract_coord(&lon_val, "lon")?,
    ) {
        (None, None) => Ok(None),
        (Some(lat), Some(lon)) => GeoPoint::new(lat, lon).map(Some),
        _ => Err(MemoryError::storage(
            "partially missing coordinate: both lat and lon must be present or absent together",
        )),
    }
}

fn validate_session(session_id: &str) -> MemoryResult<()> {
    if session_id.trim().is_empty() {
        return Err(MemoryError::invalid("session_id must not be blank"));
    }
    Ok(())
}

fn session_params(
    session: Option<SpatialSession<'_>>,
) -> MemoryResult<Vec<(&'static str, BoltType)>> {
    if let Some(session) = session {
        validate_session(session.session_id)?;
    }
    let owner = session.map(|selection| selection.owner.storage_key());
    Ok(vec![
        (
            "session_id",
            opt_string(session.map(|selection| selection.session_id)),
        ),
        ("owner_scope", opt_string(owner.as_deref())),
    ])
}

// Project the entity without its native Bolt Point; coordinates are returned
// separately as primitive columns understood by the entity decoder.
impl Neo4jSpatialStore {
    async fn nearby(
        &self,
        center: GeoPoint,
        radius_km: f64,
        limit: i64,
        session: Option<SpatialSession<'_>>,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        let center = GeoPoint::new(center.latitude, center.longitude)?;
        if !radius_km.is_finite() || radius_km < 0.0 {
            return Err(MemoryError::invalid("radius_km must be finite and >= 0.0"));
        }
        validate_spatial_limit(limit)?;
        let mut params = session_params(session)?;
        params.extend([
            ("lat", center.latitude.into()),
            ("lon", center.longitude.into()),
            ("radius_km", radius_km.into()),
            ("limit", limit.into()),
        ]);
        let rows = self
            .client
            .execute(
                "MATCH (e:Entity {type: 'LOCATION'}) \
                 WHERE e.location IS NOT NULL \
                   AND ($session_id IS NULL OR EXISTS { \
                       MATCH (c:Conversation {owner_scope: $owner_scope, session_id: $session_id})-[:HAS_MESSAGE]->(m:Message) \
                       WHERE (m)-[:MENTIONS]->(e) OR (e)-[:EXTRACTED_FROM]->(m) \
                   }) \
                 WITH e, point.distance(e.location, point({latitude: $lat, longitude: $lon})) / 1000.0 AS distance_km \
                 WHERE distance_km <= $radius_km \
                 RETURN e {.*, location: null} AS e, e.location.latitude AS lat, e.location.longitude AS lon, distance_km \
                 ORDER BY distance_km ASC, e.id ASC \
                 LIMIT $limit",
                params,
            )
            .await?;

        let mut hits = Vec::with_capacity(rows.len());
        for row in &rows {
            let entity = entity_from_value(&column(row, "e")?)?;
            let coordinates = point_from_row(row)?
                .ok_or_else(|| MemoryError::storage("spatial entity missing coordinates"))?;
            let distance_km = row.get::<f64>("distance_km").map_err(|error| {
                MemoryError::storage(format!("decode spatial distance: {error}"))
            })?;
            hits.push(SpatialLocationHit {
                entity,
                coordinates,
                distance_km,
            });
        }
        Ok(hits)
    }

    async fn within_box(
        &self,
        bbox: BoundingBox,
        limit: i64,
        session: Option<SpatialSession<'_>>,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        let bbox = BoundingBox::new(bbox.min_lat, bbox.min_lon, bbox.max_lat, bbox.max_lon)?;
        validate_spatial_limit(limit)?;
        let mut params = session_params(session)?;
        params.extend([
            ("min_lat", bbox.min_lat.into()),
            ("min_lon", bbox.min_lon.into()),
            ("max_lat", bbox.max_lat.into()),
            ("max_lon", bbox.max_lon.into()),
            ("limit", limit.into()),
        ]);
        let rows = self
            .client
            .execute(
                "MATCH (e:Entity {type: 'LOCATION'}) \
                 WHERE e.location IS NOT NULL \
                   AND ($session_id IS NULL OR EXISTS { \
                       MATCH (c:Conversation {owner_scope: $owner_scope, session_id: $session_id})-[:HAS_MESSAGE]->(m:Message) \
                       WHERE (m)-[:MENTIONS]->(e) OR (e)-[:EXTRACTED_FROM]->(m) \
                   }) \
                   AND point.withinBBox( \
                       e.location, \
                       point({latitude: $min_lat, longitude: $min_lon}), \
                       point({latitude: $max_lat, longitude: $max_lon}) \
                   ) \
                 RETURN e {.*, location: null} AS e, e.location.latitude AS lat, e.location.longitude AS lon \
                 ORDER BY e.name ASC, e.id ASC \
                 LIMIT $limit",
                params,
            )
            .await?;

        let mut hits = Vec::with_capacity(rows.len());
        for row in &rows {
            let entity = entity_from_value(&column(row, "e")?)?;
            let coordinates = point_from_row(row)?
                .ok_or_else(|| MemoryError::storage("spatial entity missing coordinates"))?;
            hits.push(SpatialLocationHit {
                entity,
                coordinates,
                distance_km: 0.0,
            });
        }
        Ok(hits)
    }
}

#[async_trait]
impl SpatialStore for Neo4jSpatialStore {
    async fn search_locations_near(
        &self,
        center: GeoPoint,
        radius_km: f64,
        limit: i64,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        self.nearby(center, radius_km, limit, None).await
    }

    async fn search_locations_in_bounding_box(
        &self,
        bbox: BoundingBox,
        limit: i64,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        self.within_box(bbox, limit, None).await
    }

    async fn search_locations_near_in_session(
        &self,
        center: GeoPoint,
        radius_km: f64,
        limit: i64,
        session: SpatialSession<'_>,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        self.nearby(center, radius_km, limit, Some(session)).await
    }

    async fn search_locations_in_bounding_box_in_session(
        &self,
        bbox: BoundingBox,
        limit: i64,
        session: SpatialSession<'_>,
    ) -> MemoryResult<Vec<SpatialLocationHit>> {
        self.within_box(bbox, limit, Some(session)).await
    }

    async fn get_location_coordinates(&self, entity_id: Uuid) -> MemoryResult<Option<GeoPoint>> {
        let rows = self
            .client
            .execute(
                "MATCH (e:Entity {id: $id}) \
                 WHERE e.location IS NOT NULL \
                 RETURN e.location.latitude AS lat, e.location.longitude AS lon \
                 LIMIT 1",
                vec![("id", entity_id.to_string().into())],
            )
            .await?;
        match rows.first() {
            Some(row) => point_from_row(row),
            None => Ok(None),
        }
    }

    async fn get_locations(
        &self,
        session_id: Option<&str>,
        limit: i64,
    ) -> MemoryResult<Vec<SessionLocation>> {
        self.get_locations_for_owner(&OwnerScope::unowned(), session_id, false, limit)
            .await
    }

    async fn get_locations_for_owner(
        &self,
        owner: &OwnerScope,
        session_id: Option<&str>,
        has_coordinates: bool,
        limit: i64,
    ) -> MemoryResult<Vec<SessionLocation>> {
        validate_spatial_limit(limit)?;
        if let Some(session) = session_id {
            validate_session(session)?;
        }
        let rows = self
            .client
            .execute(
                "MATCH (e:Entity {type: 'LOCATION'}) \
                 WHERE (NOT $has_coordinates OR e.location IS NOT NULL) \
                   AND ($session_id IS NULL OR EXISTS { \
                       MATCH (selected:Conversation {owner_scope: $owner_scope, session_id: $session_id})-[:HAS_MESSAGE]->(source:Message) \
                       WHERE (source)-[:MENTIONS]->(e) OR (e)-[:EXTRACTED_FROM]->(source) \
                   }) \
                 WITH e ORDER BY e.name ASC, e.id ASC LIMIT $limit \
                 OPTIONAL MATCH (c:Conversation {owner_scope: $owner_scope})-[:HAS_MESSAGE]->(m:Message)-[:MENTIONS|EXTRACTED_FROM]-(e) \
                 WHERE (m)-[:MENTIONS]->(e) OR (e)-[:EXTRACTED_FROM]->(m) \
                 WITH DISTINCT e, c.id AS conv_id ORDER BY conv_id \
                 WITH e, collect(conv_id) AS conv_ids \
                 RETURN e {.*, location: null} AS e, \
                        CASE WHEN e.location IS NOT NULL THEN e.location.latitude ELSE null END AS lat, \
                        CASE WHEN e.location IS NOT NULL THEN e.location.longitude ELSE null END AS lon, \
                        conv_ids \
                 ORDER BY e.name ASC, e.id ASC",
                vec![
                    ("session_id", opt_string(session_id)),
                    ("owner_scope", owner.storage_key().into()),
                    ("has_coordinates", has_coordinates.into()),
                    ("limit", limit.into()),
                ],
            )
            .await?;

        let mut locations = Vec::with_capacity(rows.len());
        for row in &rows {
            let entity = entity_from_value(&column(row, "e")?)?;
            let coordinates = point_from_row(row)?;
            let conversation_ids = match column(row, "conv_ids")? {
                BoltType::List(items) => items
                    .value
                    .into_iter()
                    .map(|v| match v {
                        BoltType::String(s) => Uuid::parse_str(&s.value).map_err(|e| {
                            MemoryError::storage(format!("invalid conversation id: {e}"))
                        }),
                        other => Err(MemoryError::storage(format!(
                            "unexpected conversation id type in list: {other:?}"
                        ))),
                    })
                    .collect::<MemoryResult<Vec<Uuid>>>()?,
                other => {
                    return Err(MemoryError::storage(format!(
                        "unexpected conv_ids column type: {other:?}"
                    )))
                }
            };
            locations.push(SessionLocation {
                entity,
                coordinates,
                conversation_ids,
            });
        }
        Ok(locations)
    }
}
