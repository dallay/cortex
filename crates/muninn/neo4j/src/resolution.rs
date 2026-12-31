//! Graph blocking for the ontology resolver: the Neo4j
//! [`ResolutionCandidates`] adapter (`resolution/ontology.py`
//! `_fetch_key_candidates`, `_fetch_prefix_candidates`,
//! `_fetch_embedding_candidates`).
//!
//! Every bucket is type-constrained, skips merged-away nodes and stays inside
//! the caller's owner namespace (see the blocking statements in
//! [`crate::queries::long_term`]).

use async_trait::async_trait;
use muninn_application::ontology_resolver::{
    Candidate, CandidateScope, ResolutionCandidates, PREFIX_BUCKET_LIMIT,
};
use muninn_core::MemoryResult;
use neo4rs::{BoltType, Row};
use serde_json::Value;

use crate::bolt::{column, opt_string, Props};
use crate::client::{Neo4jClient, Params};
use crate::long_term::entity_from_value;
use crate::queries::long_term as q;

/// Neo4j implementation of the resolver's blocking port.
#[derive(Clone)]
pub struct Neo4jResolutionCandidates {
    client: Neo4jClient,
}

impl Neo4jResolutionCandidates {
    pub const fn new(client: Neo4jClient) -> Self {
        Self { client }
    }

    async fn candidates(
        &self,
        cypher: &str,
        mut params: Params,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        params.push(("owner_scope", scope.owner_scope.storage_key().into()));
        params.push((
            "user_identifier",
            opt_string(scope.user_identifier.as_deref()),
        ));
        let rows = self.client.execute(cypher, params).await?;
        rows.iter().map(candidate_from_row).collect()
    }
}

/// The unowned namespace without a user reads the shared graph; anything else
/// starts from the caller's own conversations.
fn shared(scope: &CandidateScope) -> bool {
    scope.owner_scope.is_unowned() && scope.user_identifier.is_none()
}

fn candidate_from_row(row: &Row) -> MemoryResult<Candidate> {
    let node = column(row, "e")?;
    let entity = entity_from_value(&node)?;
    let vector_score = row.get::<f64>("score").ok();
    // `_candidate_context`: the stored context window, else the description.
    let context = match entity.metadata.get("context") {
        Some(Value::String(context)) if !context.trim().is_empty() => Some(context.clone()),
        _ => Props::of(&node)?
            .string("description")
            .filter(|description| !description.trim().is_empty()),
    };
    Ok(Candidate {
        id: Some(entity.id),
        name: entity.name,
        canonical_name: entity.canonical_name,
        entity_type: entity.entity_type,
        subtype: entity.subtype,
        aliases: entity.aliases,
        embedding: entity.embedding,
        vector_score,
        context,
    })
}

fn string_list(values: &[String]) -> BoltType {
    BoltType::List(
        values
            .iter()
            .map(|value| BoltType::from(value.as_str()))
            .collect::<Vec<_>>()
            .into(),
    )
}

#[async_trait]
impl ResolutionCandidates for Neo4jResolutionCandidates {
    async fn exact(
        &self,
        keys: &[String],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        // `|` delimits the stored surface keys; the write side folds it to a
        // space, so the lookup does too.
        let mut keys: Vec<String> = keys.iter().map(|key| key.replace('|', " ")).collect();
        keys.sort();
        keys.dedup();
        if keys.is_empty() || limit < 1 {
            return Ok(Vec::new());
        }
        let cypher: &str = if shared(scope) {
            &q::FIND_ENTITIES_BY_NORMALIZED_KEYS_SHARED
        } else {
            q::FIND_ENTITIES_BY_NORMALIZED_KEYS_OWNED
        };
        self.candidates(
            cypher,
            vec![
                ("keys", string_list(&keys)),
                ("type", entity_type.into()),
                ("limit", limit.into()),
            ],
            scope,
        )
        .await
    }

    async fn token_prefix(
        &self,
        head: Option<&str>,
        tail: Option<&str>,
        entity_type: &str,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        if head.is_none() && tail.is_none() {
            return Ok(Vec::new());
        }
        let cypher: &str = if shared(scope) {
            &q::FIND_ENTITIES_BY_TOKEN_PREFIX_SHARED
        } else {
            q::FIND_ENTITIES_BY_TOKEN_PREFIX_OWNED
        };
        // One row more than the cap, so the resolver can detect and discard
        // an oversized bucket.
        let limit = i64::try_from(PREFIX_BUCKET_LIMIT + 1).unwrap_or(i64::MAX);
        self.candidates(
            cypher,
            vec![
                ("head", opt_string(head)),
                ("tail", opt_string(tail)),
                ("type", entity_type.into()),
                ("limit", limit.into()),
            ],
            scope,
        )
        .await
    }

    async fn vector(
        &self,
        embedding: &[f64],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        if embedding.is_empty() || limit < 1 {
            return Ok(Vec::new());
        }
        let cypher: &str = if shared(scope) {
            &q::FIND_SIMILAR_ENTITIES_BY_EMBEDDING_SHARED
        } else {
            &q::FIND_SIMILAR_ENTITIES_BY_EMBEDDING_OWNED
        };
        self.candidates(
            cypher,
            vec![
                ("embedding", embedding.to_vec().into()),
                ("type", entity_type.into()),
                ("limit", limit.into()),
            ],
            scope,
        )
        .await
    }
}
