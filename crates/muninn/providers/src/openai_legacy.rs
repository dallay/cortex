//! Legacy OpenAI embedder (upstream `embeddings/openai.py`): character
//! truncation, the 1,536 fallback and `dimensions` only when not 1536.

use std::sync::Arc;

use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

use crate::factory::ProviderOptions;

/// Build the legacy OpenAI embedder for the settings path.
///
/// # Errors
///
/// Not supported until the legacy embedder lands.
pub fn from_options(_model: &str, _options: &ProviderOptions) -> MemoryResult<Arc<dyn Embedder>> {
    Err(MemoryError::NotSupported(
        "the legacy OpenAI embedder is not implemented yet".to_owned(),
    ))
}
