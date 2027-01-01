//! Structured-only wrapper (upstream `llm/adapters/instructor.py`):
//! `instructor/<model>` delegates structured output to the wrapped
//! provider's native structured path.

use std::sync::Arc;

use muninn_core::llm::{LlmProvider, StructuredExtractor};
use muninn_core::{MemoryError, MemoryResult};

/// Factory constructor for the `instructor/` prefix.
pub(crate) fn from_options(
    _inner: Arc<dyn LlmProvider>,
) -> MemoryResult<Arc<dyn StructuredExtractor>> {
    Err(MemoryError::NotSupported(
        "the instructor/ wrapper is not implemented yet".to_owned(),
    ))
}
