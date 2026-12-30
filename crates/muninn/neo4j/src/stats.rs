//! Memory statistics, ported from upstream `GET_MEMORY_STATS`.

use muninn_core::model::MemoryStats;
use muninn_core::{MemoryError, MemoryResult};

use crate::Neo4jClient;

/// Upstream `GET_MEMORY_STATS` (`graph/queries.py`), unchanged.
pub const GET_MEMORY_STATS: &str = "\
OPTIONAL MATCH (c:Conversation) WITH count(c) AS conversations
OPTIONAL MATCH (m:Message) WITH conversations, count(m) AS messages
OPTIONAL MATCH (e:Entity) WITH conversations, messages, count(e) AS entities
OPTIONAL MATCH (p:Preference) WITH conversations, messages, entities, count(p) AS preferences
OPTIONAL MATCH (f:Fact) WITH conversations, messages, entities, preferences, count(f) AS facts
OPTIONAL MATCH (rt:ReasoningTrace) WITH conversations, messages, entities, preferences, facts, count(rt) AS traces
RETURN conversations, messages, entities, preferences, facts, traces";

/// Count the nodes of each memory type in a read-only transaction.
pub async fn memory_stats(client: &Neo4jClient) -> MemoryResult<MemoryStats> {
    let rows = client
        .execute_read_only(GET_MEMORY_STATS, Vec::new())
        .await?;
    let Some(row) = rows.first() else {
        return Ok(MemoryStats::default());
    };
    let count = |key: &str| {
        row.get::<i64>(key)
            .map_err(|_| MemoryError::storage(format!("missing integer column '{key}'")))
    };
    Ok(MemoryStats {
        conversations: count("conversations")?,
        messages: count("messages")?,
        entities: count("entities")?,
        preferences: count("preferences")?,
        facts: count("facts")?,
        traces: count("traces")?,
    })
}
