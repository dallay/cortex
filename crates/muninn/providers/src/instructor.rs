//! Structured-only wrapper (upstream `llm/adapters/instructor.py`):
//! `instructor/<model>` delegates structured output to the wrapped
//! provider's native structured path.
//!
//! Upstream drives the Instructor library, which retries on its own and does
//! not translate errors; Muninn delegates to the wrapped adapter, whose errors
//! are already typed (documented divergence D-8). The Python packaging checks
//! (the `instructor` import and the `async_client` rejection) do not apply.

use std::sync::Arc;

use async_trait::async_trait;
use muninn_core::llm::{ChatMessage, LlmProvider, StructuredExtractor, StructuredRequest};
use muninn_core::MemoryResult;
use serde_json::Value;

/// A structured extractor over another provider. It exposes no chat.
pub struct InstructorProvider {
    inner: Arc<dyn LlmProvider>,
}

impl std::fmt::Debug for InstructorProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstructorProvider")
            .field("inner", &self.inner.model())
            .finish()
    }
}

#[async_trait]
impl StructuredExtractor for InstructorProvider {
    /// The wrapped provider's native structured path, or schema-aligned
    /// extraction over its chat when it has none.
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        match self.inner.as_structured() {
            Some(native) => native.complete_structured_value(messages, request).await,
            None => {
                crate::structured::schema_aligned_extract(self.inner.as_ref(), messages, request)
                    .await
            }
        }
    }
}

/// Factory constructor for the `instructor/` prefix.
pub(crate) fn from_options(
    inner: Arc<dyn LlmProvider>,
) -> MemoryResult<Arc<dyn StructuredExtractor>> {
    Ok(Arc::new(InstructorProvider { inner }))
}
