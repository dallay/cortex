//! `memory/users.py` on Bolt: `(:User {id, identifier, attributes_json})`.
use async_trait::async_trait;
use muninn_core::codec::python_json_dumps;
use muninn_core::model::{Metadata, User};
use muninn_core::ports::UserStore;
use muninn_core::{MemoryError, MemoryResult};
use neo4rs::{BoltNull, BoltType, Row};
use serde_json::Value;
use uuid::Uuid;

use crate::client::Neo4jClient;

/// Upstream `_UPSERT_USER`. `attributes_json = null` keeps the stored ones.
pub const UPSERT_USER: &str = "
MERGE (u:User {identifier: $identifier})
ON CREATE SET u.id = $id,
              u.attributes_json = $attributes_json,
              u.created_at = datetime()
ON MATCH SET u.attributes_json = coalesce($attributes_json, u.attributes_json)
RETURN u.id AS id, u.identifier AS identifier,
       u.attributes_json AS attributes_json
";

/// Upstream `_GET_USER`.
pub const GET_USER: &str = "
MATCH (u:User {identifier: $identifier})
RETURN u.id AS id, u.identifier AS identifier,
       u.attributes_json AS attributes_json
LIMIT 1
";

/// Upstream `_LIST_USERS`.
pub const LIST_USERS: &str = "
MATCH (u:User)
RETURN u.id AS id, u.identifier AS identifier,
       u.attributes_json AS attributes_json
ORDER BY u.created_at DESC
LIMIT $limit
";

#[derive(Clone)]
pub struct Neo4jUserStore {
    client: Neo4jClient,
}

impl Neo4jUserStore {
    pub const fn new(client: Neo4jClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl UserStore for Neo4jUserStore {
    async fn upsert_user(
        &self,
        identifier: &str,
        attributes: Option<&Metadata>,
    ) -> MemoryResult<User> {
        let attributes_json = attributes
            .filter(|attributes| !attributes.is_empty())
            .map_or(BoltType::Null(BoltNull), |attributes| {
                python_json_dumps(&Value::Object(attributes.clone())).into()
            });
        let rows = self
            .client
            .execute(
                UPSERT_USER,
                vec![
                    ("identifier", identifier.into()),
                    ("id", Uuid::new_v4().to_string().into()),
                    ("attributes_json", attributes_json),
                ],
            )
            .await?;
        rows.first()
            .map(user_from_row)
            .transpose()?
            .ok_or_else(|| MemoryError::storage("user upsert returned no row"))
    }

    async fn get_user(&self, identifier: &str) -> MemoryResult<Option<User>> {
        let rows = self
            .client
            .execute_read_only(GET_USER, vec![("identifier".to_owned(), identifier.into())])
            .await?;
        rows.first().map(user_from_row).transpose()
    }

    async fn list_users(&self, limit: i64) -> MemoryResult<Vec<User>> {
        let rows = self
            .client
            .execute_read_only(LIST_USERS, vec![("limit".to_owned(), limit.into())])
            .await?;
        rows.iter().map(user_from_row).collect()
    }
}

fn user_from_row(row: &Row) -> MemoryResult<User> {
    let identifier: String = row
        .get("identifier")
        .map_err(|_| MemoryError::storage("user row without an identifier"))?;
    // Users linked by a conversation before upsert carry the identifier as id.
    let id = row
        .get::<Option<String>>("id")
        .ok()
        .flatten()
        .unwrap_or_else(|| identifier.clone());
    let attributes = row
        .get::<Option<String>>("attributes_json")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    Ok(User {
        id,
        identifier,
        attributes,
    })
}
