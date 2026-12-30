//! Short-term memory Cypher, ported from upstream `graph/queries.py`
//! (neo4j-labs/agent-memory @ 9d45af55, Apache-2.0).

pub const CREATE_CONVERSATION: &str = "
CREATE (c:Conversation {
    id: $id,
    session_id: $session_id,
    title: $title,
    created_at: datetime(),
    updated_at: datetime()
})
RETURN c
";

pub const GET_CONVERSATION: &str = "
MATCH (c:Conversation {id: $id})
WHERE c.owner_scope = $owner_scope
RETURN c
";

pub const GET_CONVERSATION_BY_SESSION: &str = "
MATCH (c:Conversation {session_id: $session_id})
WHERE c.owner_scope = $owner_scope
RETURN c
ORDER BY c.created_at DESC
LIMIT 1
";

pub const LIST_ALL_CONVERSATIONS: &str = "
MATCH (c:Conversation)
WHERE c.owner_scope = $owner_scope
RETURN c
ORDER BY c.updated_at DESC
LIMIT $limit
";

pub const CREATE_OBSERVATION: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
CREATE (o:Observation {
    id: $id,
    conversation_id: $conversation_id,
    content: $content,
    created_at: datetime($created_at)
})
CREATE (c)-[:HAS_OBSERVATION]->(o)
RETURN o.id AS id
";

pub const GET_OBSERVATION_CONVERSATION: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
RETURN c.id AS id
";

pub const LIST_OBSERVATIONS: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
MATCH (c)-[:HAS_OBSERVATION]->(o:Observation)
RETURN o
ORDER BY o.created_at ASC, o.id ASC
SKIP $offset
LIMIT $limit
";

pub const LINK_USER_TO_CONVERSATION: &str = "
MERGE (u:User {identifier: $user_identifier})
ON CREATE SET u.id = $user_identifier, u.created_at = datetime()
WITH u
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
MERGE (u)-[:HAS_CONVERSATION]->(c)
SET c.user_identifier = $user_identifier
";

pub const CREATE_MESSAGE: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
SET c.updated_at = datetime()
WITH c
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(last:Message)
WHERE NOT (last)-[:NEXT_MESSAGE]->()
WITH c, last ORDER BY last.timestamp DESC LIMIT 1
CREATE (m:Message {
    id: $id,
    role: $role,
    content: $content,
    embedding: $embedding,
    embedding_identity: $embedding_identity,
    embedding_dimensions: $embedding_dimensions,
    // A caller timestamp is when the message was said; otherwise never sort
    // before the tail.
    timestamp: CASE WHEN $timestamp IS NOT NULL THEN datetime($timestamp)
                    WHEN last IS NOT NULL AND last.timestamp >= datetime()
                    THEN last.timestamp + duration({microseconds: 1})
                    ELSE datetime()
               END,
    // Append position from 0, independent of timestamps. A tail written
    // before the index existed continues from the message count.
    index: CASE WHEN last IS NULL THEN 0
                ELSE coalesce(last.index + 1,
                              COUNT { (c)-[:HAS_MESSAGE]->(:Message) })
           END,
    metadata: $metadata
})
CREATE (c)-[:HAS_MESSAGE]->(m)
FOREACH (_ IN CASE WHEN last IS NOT NULL THEN [1] ELSE [] END |
    CREATE (last)-[:NEXT_MESSAGE]->(m)
)
FOREACH (_ IN CASE WHEN last IS NULL THEN [1] ELSE [] END |
    CREATE (c)-[:FIRST_MESSAGE]->(m)
)
RETURN m
";

/// Upstream `CREATE_MESSAGES_BATCH`, returning the created nodes in input
/// order instead of only their count.
pub const CREATE_MESSAGES_BATCH: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
SET c.updated_at = datetime()
WITH c
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(last:Message)
WHERE NOT (last)-[:NEXT_MESSAGE]->()
WITH c, last ORDER BY last.timestamp DESC LIMIT 1
WITH c, last,
     CASE WHEN last IS NOT NULL AND last.timestamp >= datetime()
          THEN last.timestamp + duration({microseconds: 1})
          ELSE datetime()
     END AS base,
     CASE WHEN last IS NULL THEN 0
          ELSE coalesce(last.index + 1, COUNT { (c)-[:HAS_MESSAGE]->(:Message) })
     END AS base_index
UNWIND range(0, size($messages) - 1) AS i
WITH c, last, base, base_index, i, $messages[i] AS msg
CREATE (m:Message {
    id: msg.id,
    role: msg.role,
    content: msg.content,
    embedding: msg.embedding,
    embedding_identity: msg.embedding_identity,
    embedding_dimensions: msg.embedding_dimensions,
    timestamp: CASE WHEN msg.timestamp IS NOT NULL
                    THEN datetime(msg.timestamp)
                    ELSE base + duration({microseconds: i})
               END,
    index: base_index + i,
    metadata: msg.metadata
})
CREATE (c)-[:HAS_MESSAGE]->(m)
WITH c, last, i, m ORDER BY i
WITH c, last, collect(m) AS messages
FOREACH (first IN CASE WHEN last IS NULL THEN [head(messages)] ELSE [] END |
    CREATE (c)-[:FIRST_MESSAGE]->(first)
)
WITH messages, CASE WHEN last IS NULL THEN messages ELSE [last] + messages END AS chain
FOREACH (j IN range(0, size(chain) - 2) |
    FOREACH (prev IN [chain[j]] |
        FOREACH (next IN [chain[j + 1]] |
            CREATE (prev)-[:NEXT_MESSAGE]->(next)
        )
    )
)
WITH messages
UNWIND messages AS m
RETURN m
";

/// The newest `$limit` messages, oldest first (0.9.0). Ordering ascending and
/// then limiting would return the start of the conversation instead.
pub const GET_CONVERSATION_MESSAGES: &str = "
MATCH (c:Conversation {id: $conversation_id})-[:HAS_MESSAGE]->(m:Message)
WITH m
ORDER BY m.timestamp DESC, m.id DESC
LIMIT $limit
RETURN m
ORDER BY m.timestamp ASC, m.id ASC
";

/// ANN global search with post-filtering.
///
/// Neo4j 5.26 does not support scoped predicates inside
/// `db.index.vector.queryNodes`, so the index returns a global top-k and the
/// namespace is applied afterwards in Cypher. The filter runs *after* the ANN
/// call, so the query may return fewer than `$limit` results when many global
/// candidates fall outside the namespace.
///
/// The vector index has fixed dimensions; Neo4j rejects a query vector whose
/// length differs from the index configuration. Identity/dimension predicates
/// run after ANN and cannot protect the procedure from that mismatch.
pub const SEARCH_MESSAGES_BY_EMBEDDING: &str = "
CALL db.index.vector.queryNodes('message_embedding_idx', $limit, $embedding)
YIELD node, score
WHERE score >= $threshold
WITH node AS m, score
MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
RETURN DISTINCT m, score
ORDER BY score DESC
LIMIT $limit
";

/// Session-scoped ANN global search with post-filtering.
///
/// Upstream accepts `session_id` but ignores it (SOURCE-CONFLICT with TCK
/// SPEC-2.3.2); Muninn applies the session scope after the global top-k.
pub const SEARCH_SESSION_MESSAGES_BY_EMBEDDING: &str = "
CALL db.index.vector.queryNodes('message_embedding_idx', $limit, $embedding)
YIELD node, score
WHERE score >= $threshold
WITH node AS m, score
MATCH (c:Conversation {session_id: $session_id})-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
RETURN m, score
ORDER BY score DESC
LIMIT $limit
";

/// ANN global search with metadata and post-filtering.
///
/// The metadata predicate is evaluated inside the same post-ANN stage as the
/// namespace, so both are applied to the global top-k rather than to a
/// pre-filtered candidate set.
pub const SEARCH_MESSAGES_WITH_METADATA_TEMPLATE: &str = "
CALL db.index.vector.queryNodes('message_embedding_idx', $limit, $embedding)
YIELD node, score
WHERE score >= $threshold
WITH node AS m, score
MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.metadata IS NOT NULL AND {metadata_clause}
RETURN DISTINCT m, score
ORDER BY score DESC
LIMIT $limit
";

/// Session-scoped ANN global search with metadata and post-filtering.
pub const SEARCH_SESSION_MESSAGES_WITH_METADATA_TEMPLATE: &str = "
CALL db.index.vector.queryNodes('message_embedding_idx', $limit, $embedding)
YIELD node, score
WHERE score >= $threshold
WITH node AS m, score
MATCH (c:Conversation {session_id: $session_id})-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.metadata IS NOT NULL AND {metadata_clause}
RETURN m, score
ORDER BY score DESC
LIMIT $limit
";

/// Exact scoped fallback used only after a successful, underfilled ANN query.
pub const SEARCH_MESSAGES_EXACT: &str = "
CALL {
MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.embedding IS NOT NULL AND size(m.embedding) = size($embedding)
WITH DISTINCT m LIMIT $candidate_probe_limit
RETURN collect(m) AS candidates
}
CALL {
WITH candidates
WITH candidates WHERE size(candidates) <= $max_candidates
UNWIND candidates AS m
WITH m, vector.similarity.cosine(m.embedding, $embedding) AS score
WHERE score >= $threshold
RETURN m, score, false AS over_limit
ORDER BY score DESC
LIMIT $limit
UNION ALL
WITH candidates
WITH candidates WHERE size(candidates) > $max_candidates
RETURN null AS m, null AS score, true AS over_limit
}
RETURN m, score, over_limit
";

pub const SEARCH_MESSAGES_EXACT_IN_SESSION: &str = "
CALL {
MATCH (c:Conversation {session_id: $session_id})-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.embedding IS NOT NULL AND size(m.embedding) = size($embedding)
WITH DISTINCT m LIMIT $candidate_probe_limit
RETURN collect(m) AS candidates
}
CALL {
WITH candidates
WITH candidates WHERE size(candidates) <= $max_candidates
UNWIND candidates AS m
WITH m, vector.similarity.cosine(m.embedding, $embedding) AS score
WHERE score >= $threshold
RETURN m, score, false AS over_limit
ORDER BY score DESC
LIMIT $limit
UNION ALL
WITH candidates
WITH candidates WHERE size(candidates) > $max_candidates
RETURN null AS m, null AS score, true AS over_limit
}
RETURN m, score, over_limit
";

pub const SEARCH_MESSAGES_EXACT_FILTERED: &str = "
CALL {
MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.embedding IS NOT NULL AND size(m.embedding) = size($embedding)
  AND m.metadata IS NOT NULL AND {metadata_clause}
WITH DISTINCT m LIMIT $candidate_probe_limit
RETURN collect(m) AS candidates
}
CALL {
WITH candidates
WITH candidates WHERE size(candidates) <= $max_candidates
UNWIND candidates AS m
WITH m, vector.similarity.cosine(m.embedding, $embedding) AS score
WHERE score >= $threshold
RETURN m, score, false AS over_limit
ORDER BY score DESC
LIMIT $limit
UNION ALL
WITH candidates
WITH candidates WHERE size(candidates) > $max_candidates
RETURN null AS m, null AS score, true AS over_limit
}
RETURN m, score, over_limit
";

pub const SEARCH_MESSAGES_EXACT_IN_SESSION_FILTERED: &str = "
CALL {
MATCH (c:Conversation {session_id: $session_id})-[:HAS_MESSAGE]->(m:Message)
WHERE c.owner_scope = $owner_scope
  AND m.embedding_identity = $embedding_identity
  AND m.embedding_dimensions = $embedding_dimensions
  AND m.embedding IS NOT NULL AND size(m.embedding) = size($embedding)
  AND m.metadata IS NOT NULL AND {metadata_clause}
WITH DISTINCT m LIMIT $candidate_probe_limit
RETURN collect(m) AS candidates
}
CALL {
WITH candidates
WITH candidates WHERE size(candidates) <= $max_candidates
UNWIND candidates AS m
WITH m, vector.similarity.cosine(m.embedding, $embedding) AS score
WHERE score >= $threshold
RETURN m, score, false AS over_limit
ORDER BY score DESC
LIMIT $limit
UNION ALL
WITH candidates
WITH candidates WHERE size(candidates) > $max_candidates
RETURN null AS m, null AS score, true AS over_limit
}
RETURN m, score, over_limit
";

/// Chain-repairing delete. Upstream `DELETE_MESSAGE` uses plain `DELETE`,
/// which fails while `HAS_MESSAGE`/`NEXT_MESSAGE` edges exist; the pinned TCK
/// reference adapter replaces it with this statement.
pub const DELETE_MESSAGE: &str = "
MATCH (owner:Conversation {owner_scope: $owner_scope})-[:HAS_MESSAGE]->(m:Message {id: $id})
OPTIONAL MATCH (prev)-[:NEXT_MESSAGE]->(m)
OPTIONAL MATCH (m)-[:NEXT_MESSAGE]->(next)
OPTIONAL MATCH (conv)-[:FIRST_MESSAGE]->(m)
FOREACH (_ IN CASE WHEN prev IS NOT NULL AND next IS NOT NULL THEN [1] ELSE [] END |
    CREATE (prev)-[:NEXT_MESSAGE]->(next)
)
FOREACH (_ IN CASE WHEN conv IS NOT NULL AND next IS NOT NULL THEN [1] ELSE [] END |
    CREATE (conv)-[:FIRST_MESSAGE]->(next)
)
DETACH DELETE m
RETURN true AS deleted
";

pub const LIST_SESSIONS: &str = "
MATCH (c:Conversation)
WHERE c.owner_scope = $owner_scope AND ($prefix IS NULL OR c.session_id STARTS WITH $prefix)
WITH c
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(m:Message)
WITH c,
     count(m) AS message_count,
     min(m.timestamp) AS first_msg_time,
     max(m.timestamp) AS last_msg_time,
     collect(m) AS messages
WITH c, message_count, first_msg_time, last_msg_time,
     head([msg IN messages WHERE msg.timestamp = first_msg_time | msg.content]) AS first_content,
     head([msg IN messages WHERE msg.timestamp = last_msg_time | msg.content]) AS last_content
WITH c.session_id AS session_id,
     c.title AS title,
     c.created_at AS created_at,
     c.updated_at AS updated_at,
     message_count,
     substring(first_content, 0, 100) AS first_message_preview,
     substring(last_content, 0, 100) AS last_message_preview
ORDER BY
    CASE WHEN $order_by = 'created_at' AND $order_dir = 'desc' THEN created_at END DESC,
    CASE WHEN $order_by = 'created_at' AND $order_dir = 'asc' THEN created_at END ASC,
    CASE WHEN $order_by = 'updated_at' AND $order_dir = 'desc' THEN updated_at END DESC,
    CASE WHEN $order_by = 'updated_at' AND $order_dir = 'asc' THEN updated_at END ASC,
    CASE WHEN $order_by = 'message_count' AND $order_dir = 'desc' THEN message_count END DESC,
    CASE WHEN $order_by = 'message_count' AND $order_dir = 'asc' THEN message_count END ASC
SKIP $offset LIMIT $limit
RETURN session_id, title, created_at, updated_at, message_count, first_message_preview, last_message_preview
";

pub const DELETE_SESSION_DATA: &str = "
MATCH (c:Conversation {session_id: $session_id})
WHERE c.owner_scope = $owner_scope
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(m:Message)
OPTIONAL MATCH (c)-[:HAS_TRACE]->(rt:ReasoningTrace)
OPTIONAL MATCH (rt)-[:HAS_STEP]->(rs:ReasoningStep)
OPTIONAL MATCH (rs)-[:USES_TOOL]->(tc:ToolCall)
DETACH DELETE c, m, rt, rs, tc
";

pub const DELETE_CONVERSATION: &str = "
MATCH (c:Conversation {id: $id})
WHERE c.owner_scope = $owner_scope
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(m:Message)
DETACH DELETE c, m
";

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits a Cypher statement into its top-level clauses.
    ///
    /// A new clause starts at every newline that appears outside any bracket,
    /// so multi-line `FOREACH` blocks remain a single clause.
    fn top_level_clauses(query: &str) -> Vec<String> {
        let mut clauses = Vec::new();
        let mut current = String::new();
        let mut depth: i32 = 0;
        for ch in query.chars() {
            match ch {
                '(' | '[' | '{' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    current.push(ch);
                }
                '\n' if depth == 0 => clauses.push(std::mem::take(&mut current)),
                _ => current.push(ch),
            }
        }
        clauses.push(current);
        clauses
            .into_iter()
            .map(|clause| clause.trim().to_string())
            .filter(|clause| !clause.is_empty())
            .collect()
    }

    /// Returns the leading keyword of a clause, such as `MATCH` or `UNWIND`.
    fn clause_keyword(clause: &str) -> &str {
        clause
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_matches(|c: char| !c.is_ascii_alphabetic())
    }

    #[test]
    fn create_messages_batch_separates_foreach_from_unwind() {
        let clauses = top_level_clauses(CREATE_MESSAGES_BATCH);
        assert!(
            clauses
                .iter()
                .any(|clause| clause_keyword(clause) == "FOREACH"),
            "expected CREATE_MESSAGES_BATCH to keep its FOREACH blocks"
        );
        for pair in clauses.windows(2) {
            assert!(
                !(clause_keyword(&pair[0]) == "FOREACH" && clause_keyword(&pair[1]) == "UNWIND"),
                "Neo4j requires a WITH clause between FOREACH and UNWIND, but found: {:?}",
                pair
            );
        }
    }

    #[test]
    fn create_messages_batch_returns_created_nodes_in_input_order() {
        assert!(CREATE_MESSAGES_BATCH.contains("UNWIND messages AS m"));
        assert!(CREATE_MESSAGES_BATCH.trim_end().ends_with("RETURN m"));
    }
}

#[cfg(test)]
mod owner_scope_tests {
    use super::*;

    #[test]
    fn all_search_variants_filter_conversation_owner_before_limit() {
        for query in [
            SEARCH_MESSAGES_BY_EMBEDDING,
            SEARCH_SESSION_MESSAGES_BY_EMBEDDING,
            SEARCH_MESSAGES_WITH_METADATA_TEMPLATE,
            SEARCH_SESSION_MESSAGES_WITH_METADATA_TEMPLATE,
        ] {
            let predicate = "c.owner_scope = $owner_scope";
            let owner = query
                .find(predicate)
                .expect("search must filter by conversation owner");
            assert!(owner < query.find("LIMIT $limit").unwrap());
            assert!(query.contains("(c:Conversation"));
            assert!(query.contains("-[:HAS_MESSAGE]->(m:Message)"));
        }
    }
}

/// Resolve identity without adopting legacy rows or transferring ownership.
/// Composite uniqueness and UUID uniqueness are required by schema setup.
pub const ENSURE_SCOPED_CONVERSATION: &str = "
OPTIONAL MATCH (legacy:Conversation {session_id: $session_id})
WHERE legacy.owner_scope IS NULL
WITH count(legacy) AS legacy_count
WHERE legacy_count = 0
OPTIONAL MATCH (by_id:Conversation {id: $id})
WITH by_id
WHERE by_id IS NULL OR
      (by_id.owner_scope = $owner_scope AND by_id.session_id = $session_id)
OPTIONAL MATCH (existing:Conversation {owner_scope: $owner_scope, session_id: $session_id})
WITH existing
WHERE NOT $explicit_id OR existing IS NULL OR existing.id = $id
MERGE (c:Conversation {owner_scope: $owner_scope, session_id: $session_id})
ON CREATE SET c.id = $id, c.user_identifier = $user_identifier,
              c.created_at = datetime(), c.updated_at = datetime()
WITH c
WHERE NOT $explicit_id OR c.id = $id
FOREACH (_ IN CASE WHEN $user_identifier IS NULL THEN [] ELSE [1] END |
    MERGE (u:User {identifier: $user_identifier})
    ON CREATE SET u.id = $user_identifier, u.created_at = datetime()
    MERGE (u)-[:HAS_CONVERSATION]->(c)
)
RETURN c
";

pub const GET_CONVERSATION_BY_ID_AND_SESSION: &str = "
MATCH (c:Conversation {id: $id, session_id: $session_id, owner_scope: $owner_scope})
RETURN c
";

/// Scoped replay pre-check. The write path still repeats this lookup under
/// the conversation lock to make the final insert atomic.
pub const FIND_MESSAGE_BY_OPERATION_KEY: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
MATCH (c)-[:HAS_MESSAGE]->(m:Message {operation_key: $operation_key})
RETURN m
";

/// Serialize keyed lookup and chain append using the conversation write lock.
pub const CREATE_KEYED_MESSAGE: &str = "
MATCH (c:Conversation {id: $conversation_id})
WHERE c.owner_scope = $owner_scope
SET c.updated_at = c.updated_at
WITH c
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(existing:Message {operation_key: $operation_key})
WITH c, existing
WHERE existing IS NULL OR existing.operation_payload = $operation_payload
CALL {
WITH c, existing
WITH existing WHERE existing IS NOT NULL
RETURN existing AS m
UNION
WITH c, existing
WITH c WHERE existing IS NULL
OPTIONAL MATCH (c)-[:HAS_MESSAGE]->(last:Message)
WHERE NOT (last)-[:NEXT_MESSAGE]->()
WITH c, last ORDER BY last.timestamp DESC LIMIT 1
CREATE (m:Message {
    id: $id,
    role: $role,
    content: $content,
    embedding: $embedding,
    embedding_identity: $embedding_identity,
    embedding_dimensions: $embedding_dimensions,
    // A caller timestamp is when the message was said; otherwise never sort
    // before the tail.
    timestamp: CASE WHEN $timestamp IS NOT NULL THEN datetime($timestamp)
                    WHEN last IS NOT NULL AND last.timestamp >= datetime()
                    THEN last.timestamp + duration({microseconds: 1})
                    ELSE datetime()
               END,
    // Append position from 0, independent of timestamps. A tail written
    // before the index existed continues from the message count.
    index: CASE WHEN last IS NULL THEN 0
                ELSE coalesce(last.index + 1,
                              COUNT { (c)-[:HAS_MESSAGE]->(:Message) })
           END,
    metadata: $metadata
})
SET c.updated_at = datetime()
SET m.operation_key = $operation_key, m.operation_payload = $operation_payload,
    m.operation_conversation_id = $conversation_id
CREATE (c)-[:HAS_MESSAGE]->(m)
FOREACH (_ IN CASE WHEN last IS NOT NULL THEN [1] ELSE [] END |
    CREATE (last)-[:NEXT_MESSAGE]->(m)
)
FOREACH (_ IN CASE WHEN last IS NULL THEN [1] ELSE [] END |
    CREATE (c)-[:FIRST_MESSAGE]->(m)
)
RETURN m
}
RETURN m
";

/// Top entities mentioned in a conversation, ordered by mention count
/// (`graph/queries.py: GET_SUMMARY_ENTITIES`).
pub const GET_SUMMARY_ENTITIES: &str = "
MATCH (c:Conversation {session_id: $session_id, owner_scope: $owner_scope})
      -[:HAS_MESSAGE]->(m:Message)-[:MENTIONS]->(e:Entity)
WITH e.name AS name, e.type AS `type`, count(*) AS mention_count
ORDER BY mention_count DESC
LIMIT 10
RETURN name, `type`, mention_count
";

/// The session's messages for `extract_entities_from_session`, in append
/// order, inside one owner namespace. Upstream matches the session alone.
pub const GET_SESSION_MESSAGES_FOR_EXTRACTION: &str = "
MATCH (c:Conversation {session_id: $session_id, owner_scope: $owner_scope})
      -[:HAS_MESSAGE]->(m:Message)
WHERE NOT $skip_existing OR NOT (m)-[:MENTIONS]->(:Entity)
RETURN m.id AS id, m.content AS content
ORDER BY m.index IS NOT NULL ASC, m.index ASC, m.timestamp ASC
";

/// The session's messages without a vector, inside one owner namespace.
pub const GET_SESSION_MESSAGES_WITHOUT_EMBEDDING: &str = "
MATCH (c:Conversation {session_id: $session_id, owner_scope: $owner_scope})
      -[:HAS_MESSAGE]->(m:Message)
WHERE m.embedding IS NULL
RETURN m.id AS id, m.content AS content
ORDER BY m.index IS NOT NULL ASC, m.index ASC, m.timestamp ASC
";

/// Store a backfilled vector with its identity, so identity-filtered
/// searches find it.
pub const SET_MESSAGE_EMBEDDING: &str = "
MATCH (c:Conversation)-[:HAS_MESSAGE]->(m:Message {id: $id})
WHERE c.owner_scope = $owner_scope
SET m.embedding = $embedding,
    m.embedding_identity = $embedding_identity,
    m.embedding_dimensions = $embedding_dimensions
RETURN count(m) AS updated
";

#[cfg(test)]
#[test]
fn session_maintenance_queries_stay_in_the_owner_namespace() {
    for query in [
        GET_SESSION_MESSAGES_FOR_EXTRACTION,
        GET_SESSION_MESSAGES_WITHOUT_EMBEDDING,
    ] {
        assert!(query.contains("{session_id: $session_id, owner_scope: $owner_scope}"));
        assert!(query.contains("ORDER BY m.index IS NOT NULL ASC, m.index ASC, m.timestamp ASC"));
    }
    assert!(SET_MESSAGE_EMBEDDING.contains("WHERE c.owner_scope = $owner_scope"));
    assert!(SET_MESSAGE_EMBEDDING.contains("m.embedding_identity = $embedding_identity"));
}

#[cfg(test)]
#[test]
fn conversation_window_keeps_the_newest_messages_oldest_first() {
    let query = GET_CONVERSATION_MESSAGES;
    let newest = query.find("ORDER BY m.timestamp DESC, m.id DESC").unwrap();
    let limit = query.find("LIMIT $limit").unwrap();
    let oldest_first = query.rfind("ORDER BY m.timestamp ASC, m.id ASC").unwrap();
    assert!(newest < limit && limit < oldest_first);
}

#[cfg(test)]
#[test]
fn message_creates_write_an_append_index() {
    for query in [CREATE_MESSAGE, CREATE_KEYED_MESSAGE] {
        assert!(query.contains("coalesce(last.index + 1,"));
        assert!(query.contains("WHEN $timestamp IS NOT NULL THEN datetime($timestamp)"));
    }
    assert!(CREATE_MESSAGES_BATCH.contains("index: base_index + i"));
}

#[cfg(test)]
#[test]
fn summary_entities_requires_owner_scope_in_conversation_match() {
    assert!(
        GET_SUMMARY_ENTITIES.trim_start().starts_with(
            "MATCH (c:Conversation {session_id: $session_id, owner_scope: $owner_scope})"
        ),
        "summary entities must match the session and owner before traversing mentions"
    );
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    #[test]
    fn exact_probe_filters_before_count_and_never_scores_overflow() {
        for query in [
            SEARCH_MESSAGES_EXACT,
            SEARCH_MESSAGES_EXACT_IN_SESSION,
            SEARCH_MESSAGES_EXACT_FILTERED,
            SEARCH_MESSAGES_EXACT_IN_SESSION_FILTERED,
        ] {
            let probe = query.find("LIMIT $candidate_probe_limit").unwrap();
            for guard in [
                "c.owner_scope = $owner_scope",
                "m.embedding_identity = $embedding_identity",
                "m.embedding_dimensions = $embedding_dimensions",
            ] {
                assert!(query.find(guard).unwrap() < probe);
            }
            assert!(
                query.find("size(candidates) <= $max_candidates").unwrap()
                    < query.find("vector.similarity.cosine").unwrap()
            );
            if query.contains("{metadata_clause}") {
                assert!(query.find("{metadata_clause}").unwrap() < probe);
            }
            if query.contains("$session_id") {
                assert!(query.find("$session_id").unwrap() < probe);
            }
            assert!(query.contains("true AS over_limit"));
        }
    }

    #[test]
    fn ann_search_excludes_legacy_and_other_spaces_before_limit() {
        for query in [
            SEARCH_MESSAGES_BY_EMBEDDING,
            SEARCH_SESSION_MESSAGES_BY_EMBEDDING,
            SEARCH_MESSAGES_WITH_METADATA_TEMPLATE,
            SEARCH_SESSION_MESSAGES_WITH_METADATA_TEMPLATE,
        ] {
            let identity = query
                .find("m.embedding_identity = $embedding_identity")
                .unwrap();
            // The ANN call runs first: Neo4j 5.26 cannot scope the index, so
            // the namespace is applied to the global top-k afterwards.
            let ann = query.find("db.index.vector.queryNodes").unwrap();
            assert!(ann < identity, "ANN must precede the namespace filter");
            assert!(identity < query.find("LIMIT $limit").unwrap());
            assert!(query.contains("m.embedding_dimensions = $embedding_dimensions"));
        }
        assert!(CREATE_MESSAGE.contains("embedding_identity: $embedding_identity"));
        assert!(CREATE_KEYED_MESSAGE.contains("embedding_identity: $embedding_identity"));
        assert!(CREATE_MESSAGES_BATCH.contains("embedding_identity: msg.embedding_identity"));
    }

    /// The scoped search must use the ANN index, not a full scan.
    #[test]
    fn scoped_search_uses_the_vector_index() {
        for query in [
            SEARCH_MESSAGES_BY_EMBEDDING,
            SEARCH_SESSION_MESSAGES_BY_EMBEDDING,
            SEARCH_MESSAGES_WITH_METADATA_TEMPLATE,
            SEARCH_SESSION_MESSAGES_WITH_METADATA_TEMPLATE,
        ] {
            assert!(query.contains("db.index.vector.queryNodes('message_embedding_idx'"));
            assert!(!query.contains("vector.similarity.cosine"));
        }
    }
}
