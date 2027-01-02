//! Legacy OpenAI embedder (upstream `embeddings/openai.py`): character
//! truncation, the 1,536 fallback and `dimensions` only when not 1536.
//!
//! Upstream truncates with `tiktoken` when it is installed and otherwise by
//! a 32,000-character estimate (8,000 tokens of 4 characters). Muninn has no
//! tokenizer dependency, so it always uses the character budget (documented
//! divergence D-9). The base URL stays configurable (Rook, Ollama; D-18).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::usage::UsageLedger;
use muninn_core::{MemoryError, MemoryResult};

use crate::embeddings::OpenAiEmbedder;
use crate::factory::ProviderOptions;
use crate::provider_http::RetryPolicy;

/// Upstream's default legacy model.
pub const LEGACY_DEFAULT_MODEL: &str = "text-embedding-3-small";
/// Characters kept per input: upstream's `(8192 - 192) * 4` fallback budget.
pub const CHAR_BUDGET: usize = 32_000;
/// Inputs per request (upstream `batch_size`).
pub const LEGACY_BATCH_SIZE: usize = 100;
/// The size upstream's client never sends as `dimensions`.
const NATIVE_DIMENSIONS: usize = 1536;
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// OpenAI embedder on the legacy settings path. It wraps [`OpenAiEmbedder`]
/// for the request, batching, ordering, length check and usage recording.
#[derive(Clone)]
pub struct LegacyOpenAiEmbedder {
    inner: OpenAiEmbedder,
    model: String,
}

impl fmt::Debug for LegacyOpenAiEmbedder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacyOpenAiEmbedder")
            .field("model", &self.model)
            .field("inner", &self.inner)
            .finish()
    }
}

impl LegacyOpenAiEmbedder {
    /// Build the legacy embedder: `model` defaults to
    /// `text-embedding-3-small`; dimensions come from the explicit value,
    /// else the legacy table, else 1536. `dimensions` is sent only when the
    /// configured value is not 1536.
    ///
    /// # Errors
    ///
    /// A provider error when the HTTP client cannot be built.
    pub fn new(
        base_url: Option<String>,
        api_key: Option<String>,
        model: Option<&str>,
        dimensions: Option<usize>,
    ) -> MemoryResult<Self> {
        let model = model.unwrap_or(LEGACY_DEFAULT_MODEL).to_owned();
        let dimensions =
            dimensions.unwrap_or_else(|| crate::defaults::legacy_openai_dimensions(&model));
        let inner = OpenAiEmbedder::new(
            base_url.unwrap_or_else(|| OPENAI_BASE_URL.to_owned()),
            api_key,
            model.clone(),
            dimensions,
        )?
        .with_batch_size(LEGACY_BATCH_SIZE)
        .with_request_dimensions(dimensions != NATIVE_DIMENSIONS);
        Ok(Self { inner, model })
    }

    /// Pin the embedding space (see [`OpenAiEmbedder::with_identity`]).
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the identity's dimensions differ.
    pub fn with_identity(mut self, identity: EmbeddingIdentity) -> MemoryResult<Self> {
        self.inner = self.inner.with_identity(identity)?;
        Ok(self)
    }

    /// Record each response's usage in `ledger`.
    #[must_use]
    pub fn with_usage(mut self, ledger: Arc<UsageLedger>) -> Self {
        self.inner = self.inner.with_usage(ledger);
        self
    }

    /// Inputs per request (default 100, at least 1; upstream `batch_size`).
    #[must_use]
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.inner = self.inner.with_batch_size(batch_size);
        self
    }

    /// Replace the HTTP retry policy (default: 3 retries).
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.inner = self.inner.with_retry_policy(policy);
        self
    }

    /// The first [`CHAR_BUDGET`] characters of `text`, with one warning that
    /// carries counts and the model only.
    fn truncate(&self, text: &str) -> String {
        match text.char_indices().nth(CHAR_BUDGET) {
            None => text.to_owned(),
            Some((cut, _)) => {
                tracing::warn!(
                    chars = text.chars().count(),
                    budget = CHAR_BUDGET,
                    model = %self.model,
                    "embedding input exceeds the character budget; truncating"
                );
                text[..cut].to_owned()
            }
        }
    }
}

/// Upstream's `EmbeddingError("Failed to generate …: {e}")` without the
/// provider text: the phrase and the failure kind only. Dimension
/// mismatches keep their category (Muninn integrity rule, D-4).
fn rewrap(error: MemoryError, phrase: &str) -> MemoryError {
    match error {
        MemoryError::DimensionMismatch(_) | MemoryError::EmbeddingDimensionMismatch(_) => error,
        other => {
            let kind = other
                .provider_kind()
                .map_or_else(|| other.category().to_owned(), ToString::to_string);
            MemoryError::provider(format!("{phrase}: {kind}"))
        }
    }
}

#[async_trait]
impl Embedder for LegacyOpenAiEmbedder {
    fn dimensions(&self) -> usize {
        self.inner.dimensions()
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        self.inner.identity()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let text = self.truncate(text);
        self.inner
            .embed(&text)
            .await
            .map_err(|error| rewrap(error, "failed to generate embedding"))
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let texts: Vec<String> = texts.iter().map(|text| self.truncate(text)).collect();
        self.inner
            .embed_batch(&texts)
            .await
            .map_err(|error| rewrap(error, "failed to generate embeddings"))
    }
}

/// Build the legacy OpenAI embedder for the settings path: `api_base`, the
/// key, explicit `dimensions`, `batch_size`, `max_retries` and the client's
/// usage ledger.
///
/// # Errors
///
/// A provider error when the HTTP client cannot be built.
pub fn from_options(model: &str, options: &ProviderOptions) -> MemoryResult<Arc<dyn Embedder>> {
    let model = model.strip_prefix("openai/").unwrap_or(model);
    let model = (!model.is_empty()).then_some(model);
    let mut embedder = LegacyOpenAiEmbedder::new(
        options.api_base.clone(),
        options.api_key.as_ref().map(|key| key.expose().to_owned()),
        model,
        options.dimensions,
    )?;
    if let Some(batch_size) = options.batch_size {
        embedder = embedder.with_batch_size(batch_size);
    }
    if let Some(max_retries) = options.max_retries {
        embedder = embedder.with_retry_policy(RetryPolicy::with_max_retries(max_retries));
    }
    if let Some(ledger) = &options.usage {
        embedder = embedder.with_usage(Arc::clone(ledger));
    }
    Ok(Arc::new(embedder))
}
