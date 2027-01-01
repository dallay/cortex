//! OpenAI-compatible gateway adapter (upstream `llm/adapters/litellm.py`).
//!
//! Muninn has no LiteLLM library: the gateway is any OpenAI-compatible
//! endpoint at an explicit `api_base` (LiteLLM proxy, Rook, Ollama).

use std::sync::Arc;

use muninn_core::llm::LlmProvider;
use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

use crate::factory::ProviderOptions;

/// Factory constructor for the gateway chat route.
pub(crate) fn chat_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Err(MemoryError::NotSupported(
        "the gateway chat adapter is not implemented yet".to_owned(),
    ))
}

/// Factory constructor for the gateway embedding route.
pub(crate) fn embedder_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    Err(MemoryError::NotSupported(
        "the gateway embedding adapter is not implemented yet".to_owned(),
    ))
}
