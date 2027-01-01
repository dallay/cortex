//! Generic local BERT sentence-transformers bundles (upstream
//! `llm/adapters/sentence_transformers.py`), behind the `local-bert`
//! feature. Models load only from verified local bundles; Muninn never
//! downloads them.

use std::sync::Arc;

use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

use crate::factory::ProviderOptions;

/// Factory constructor for the sentence-transformers embedding route.
pub(crate) fn embedder_from_options(
    _model: &str,
    _options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    Err(MemoryError::NotSupported(
        "the local BERT bundle embedder is not implemented yet".to_owned(),
    ))
}
