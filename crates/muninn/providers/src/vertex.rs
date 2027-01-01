//! Google Vertex AI adapters (upstream `llm/adapters/vertex_ai.py`,
//! `embeddings/vertex_ai.py`), behind the `vertex` feature.

use std::sync::Arc;

use muninn_core::llm::LlmProvider;
use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

use crate::factory::ProviderOptions;

/// Factory constructor for the `vertex_ai/` LLM route.
pub(crate) fn chat_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Err(MemoryError::NotSupported(
        "the Vertex AI chat adapter is not implemented yet".to_owned(),
    ))
}

/// Factory constructor for the `vertex_ai/` embedding route.
pub(crate) fn embedder_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    Err(MemoryError::NotSupported(
        "the Vertex AI embedding adapter is not implemented yet".to_owned(),
    ))
}
