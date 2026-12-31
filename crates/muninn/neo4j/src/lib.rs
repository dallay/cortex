//! Neo4j adapter for Muninn.
//!
//! Cypher statements are ported from upstream `graph/queries.py`
//! (neo4j-labs/agent-memory @ `9d45af55`, Apache-2.0) so the persisted graph
//! keeps the reference labels, properties, relationship types and indexes.

pub mod bolt;
pub mod client;
pub mod consolidation;
pub mod long_term;
pub mod maintenance;
mod migrations;
mod preference_worker;
pub mod queries;
pub mod query;
pub mod reasoning;
pub mod resolution;
pub mod schema;
pub mod short_term;
pub mod spatial;
pub mod stats;
pub mod users;

pub use client::{Neo4jClient, Neo4jConfig};
pub use consolidation::Neo4jConsolidationStore;
pub use long_term::Neo4jLongTermStore;
pub use maintenance::Neo4jMaintenance;
pub use query::Neo4jCypherQuery;
pub use reasoning::Neo4jReasoningStore;
pub use resolution::Neo4jResolutionCandidates;
pub use schema::{SchemaManager, DEFAULT_VECTOR_DIMENSIONS};
pub use short_term::Neo4jShortTermStore;
pub use spatial::Neo4jSpatialStore;
pub use users::Neo4jUserStore;
