//! Public Rust SDK for Muninn memory.
//!
//! Build [`MemorySettings`], connect a
//! [`MemoryClient`] and use its memory tiers. Settings Muninn cannot honor yet
//! fail with [`SdkError::NotImplemented`] instead of being ignored, and errors
//! keep *not supported*, *not implemented* and *operational* apart (ADR 0001).
//!
//! ```no_run
//! use muninn_sdk::model::MessageRole;
//! use muninn_sdk::settings::MemorySettings;
//! use muninn_sdk::{AddMessageOptions, MemoryClient};
//!
//! # async fn run() -> muninn_sdk::SdkResult<()> {
//! // NAM_NEO4J__PASSWORD, NAM_EMBEDDING__PROVIDER, ... as in upstream.
//! let settings = MemorySettings::from_env()?;
//! let client = MemoryClient::connect(settings).await?;
//! client
//!     .short_term()
//!     .add_message("session-1", MessageRole::User, "Hello", AddMessageOptions::default())
//!     .await?;
//! println!("{:?}", client.get_stats().await?);
//! client.close().await
//! # }
//! ```
//!
//! Settings can also be built in code:
//!
//! ```
//! use muninn_sdk::settings::{EmbeddingProvider, MemorySettings};
//!
//! let mut settings = MemorySettings::default();
//! settings.neo4j.uri = "bolt://db:7687".to_owned();
//! settings.embedding.provider = EmbeddingProvider::Hash;
//! settings.embedding.dimensions = 8;
//! settings.neo4j.password = "hunter2".into();
//! assert!(!format!("{settings:?}").contains("hunter2"));
//! ```

pub mod client;
pub mod embedding;
pub mod enrichment;
pub mod error;
pub mod extraction;
pub mod llm;
pub mod secret;
pub mod settings;

pub use client::{MemoryClient, MemoryClientBuilder, SchemaPolicy};
pub use error::{SdkError, SdkResult};
pub use extraction::{create_extractor, BuiltExtractor, ExtractorBuilder};
pub use muninn_application::{
    AddMessageOptions, AddMessagesBatchOptions, AddOptions, AddPreferenceOptions,
    ExtractSessionOptions, LongTermMemory, ProgressFn, ReasoningMemory, SearchMessagesOptions,
    SessionExtractionStats, ShortTermMemory, StartTraceOptions, UserMemory,
};
pub use muninn_core::model;
pub use muninn_core::usage::{UsageLedger, UsageSnapshot};
pub use secret::Secret;
pub use settings::{
    Backend, EnrichmentSettings, ExtractionSettings, GeocodingSettings, LlmSettings, MemorySettings,
};
