//! Amazon Bedrock adapters (upstream `llm/adapters/bedrock.py`,
//! `embeddings/bedrock.py`), behind the `bedrock` feature.

use std::sync::Arc;

use muninn_core::llm::LlmProvider;
use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

use crate::factory::ProviderOptions;

/// Factory constructor for the `bedrock/` LLM route.
pub(crate) async fn chat_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Err(MemoryError::NotSupported(
        "the Bedrock chat adapter is not implemented yet".to_owned(),
    ))
}

/// Factory constructor for the `bedrock/` embedding route.
pub(crate) async fn embedder_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    Err(MemoryError::NotSupported(
        "the Bedrock embedding adapter is not implemented yet".to_owned(),
    ))
}
