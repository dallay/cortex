//! Muninn application services: the Rust counterpart of upstream
//! `MemoryClient` and its `short_term`, `long_term` and `reasoning` tiers.

pub mod background;
pub mod buffered;
pub mod client;
pub mod consolidation;
pub mod enrichment;
pub mod eval;
pub mod extraction;
pub mod fuzzy;
pub mod local_operator;
#[cfg(test)]
mod local_operator_tests;
pub mod long_term;
pub mod ontology_resolver;
pub mod pipeline;
pub mod reasoning;
pub mod reasoning_observer;
pub mod recorder;
pub mod resolution;
pub mod resolvers;
pub mod short_term;
pub mod streaming;
pub mod users;

pub use buffered::{
    BufferedWriter, BufferedWriterConfig, ErrorCallback, DEFAULT_CALLBACK_TIMEOUT,
    DEFAULT_MAX_PENDING, DEFAULT_MAX_RETAINED_ERRORS,
};
pub use client::{MemoryClient, MemoryOptions, MemoryPorts};
pub use consolidation::{
    ConsolidationMemory, ConsolidationOptions, DEFAULT_CONSOLIDATION_LIMIT,
    DEFAULT_CONVERSATION_TTL_DAYS, DEFAULT_DEDUPE_LIMIT, DEFAULT_DEDUPE_THRESHOLD,
    DEFAULT_MIN_TRACE_STEPS, DEFAULT_SUPERSEDE_THRESHOLD, DEFAULT_TRACE_LIMIT,
};
pub use eval::{
    bcubed_f1, recall_at_k, set_f1, DimensionScore, EvalMemory, EvalReport, EvalRequest,
    ExpectedEntity, ExpectedRelation, ExtractionCase, PreferenceCase, ResolutionCase,
    RetrievalCase,
};
pub use extraction::ExtractionDrops;
pub use long_term::{
    AddEntityOptions, AddFactOptions, AddPreferenceOptions, AddRelationshipOptions,
    EntityEmbeddingBackfill, LongTermMemory, SearchEntitiesOptions, SearchPreferencesOptions,
};
pub use pipeline::{
    extract_batch, merge_extraction_results, BatchExtractionResult, BatchItemResult, BatchOptions,
    ConditionalPipeline, ExtractionPipeline, ExtractorStage, NoOpExtractor, PipelineResult,
    StageCondition, StageResult,
};
pub use reasoning::{
    ReasoningMemory, SimilarityOptions, StartTraceOptions, StepInput, ToolCallOptions,
};
pub use reasoning_observer::{HookContext, ToolCallObserver};
pub use recorder::{RecorderOptions, RecorderStep, StreamingTraceRecorder};
pub use short_term::{
    AddMessageOptions, AddMessagesBatchOptions, AddOptions, ExtractSessionOptions, ProgressFn,
    SearchMessagesOptions, SessionExtractionStats, ShortTermMemory,
};
pub use streaming::{
    create_streaming_extractor, ChunkInfo, StreamingChunkResult, StreamingExtractionResult,
    StreamingExtractionStats, StreamingExtractor, StreamingOptions,
};
pub use users::UserMemory;
