//! Embedding providers.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::usage::{ReportedUsage, UsageLedger};
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

/// Deterministic embedder equivalent to the TCK `MockEmbedder`: the SHA-256
/// hex digest of the text, read as bytes scaled to `[0, 1]` and zero padded.
///
/// Used for conformance runs and offline tests; it carries no semantics.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    dimensions: usize,
}

impl HashEmbedder {
    pub const fn new(dimensions: usize) -> Self {
        Self { dimensions }
    }

    pub fn vector(&self, text: &str) -> Vec<f64> {
        let digest = Sha256::digest(text.as_bytes());
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut vector: Vec<f64> = hex
            .as_bytes()
            .chunks(2)
            .take(self.dimensions)
            .map(|pair| {
                let text = std::str::from_utf8(pair).unwrap_or("00");
                f64::from(u8::from_str_radix(text, 16).unwrap_or(0)) / 255.0
            })
            .collect();
        vector.resize(self.dimensions, 0.0);
        vector
    }
}

impl Default for HashEmbedder {
    fn default() -> Self {
        Self::new(1536)
    }
}

#[async_trait]
impl Embedder for HashEmbedder {
    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        EmbeddingIdentity::new("muninn:tck:sha256-bytes:v1", self.dimensions)
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        Ok(self.vector(text))
    }
}

/// OpenAI-compatible `/embeddings` client. Works with OpenAI (upstream
/// default `text-embedding-3-small`), Rook, Ollama and other compatible
/// gateways.
#[derive(Clone)]
pub struct OpenAiEmbedder {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    dimensions: usize,
    identity: Option<EmbeddingIdentity>,
    batch_size: usize,
    send_dimensions: bool,
    usage: Option<Arc<UsageLedger>>,
}

impl std::fmt::Debug for OpenAiEmbedder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiEmbedder")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("dimensions", &self.dimensions)
            .field("batch_size", &self.batch_size)
            .field("send_dimensions", &self.send_dimensions)
            .field("records_usage", &self.usage.is_some())
            .finish_non_exhaustive()
    }
}

impl OpenAiEmbedder {
    /// Return the base URL string (for wrappers that need to display it).
    pub fn base_url_as_str(&self) -> &str {
        &self.base_url
    }

    /// Return the model name (for wrappers that need to display it).
    pub fn model_as_str(&self) -> &str {
        &self.model
    }
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    usage: Option<ReportedUsage>,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    index: usize,
    embedding: Vec<f64>,
}

/// Maximum inputs per request, matching OpenAI's batch limit.
const MAX_BATCH: usize = 2048;
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Upstream `OpenAIEmbeddingProvider` batch size.
const FACTORY_BATCH: usize = 100;

impl OpenAiEmbedder {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        dimensions: usize,
    ) -> MemoryResult<Self> {
        Self::build(
            base_url.into(),
            api_key,
            model.into(),
            dimensions,
            DEFAULT_TIMEOUT,
        )
    }

    fn build(
        base_url: String,
        api_key: Option<String>,
        model: String,
        dimensions: usize,
        timeout: Duration,
    ) -> MemoryResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|err| MemoryError::provider(err.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
            identity: None,
            model,
            dimensions,
            batch_size: MAX_BATCH,
            send_dimensions: false,
            usage: None,
        })
    }

    /// Factory constructor for `openai/<model>` embeddings: the bare model,
    /// `api_base` (default OpenAI), the key, explicit dimensions (then sent
    /// on every request) or the defaults table, batches of 100 and the
    /// client's usage ledger.
    ///
    /// # Errors
    ///
    /// Upstream's dimension message when neither an explicit value nor the
    /// table knows the model.
    pub fn from_options(
        model: &str,
        options: &crate::factory::ProviderOptions,
    ) -> MemoryResult<Self> {
        let bare = model.strip_prefix("openai/").unwrap_or(model);
        let dimensions = match options.dimensions {
            Some(dimensions) => dimensions,
            None => crate::defaults::lookup_embedding_dimensions(model)
                .ok_or_else(|| crate::defaults::unknown_dimensions_error(model))?,
        };
        let mut embedder = Self::build(
            options
                .api_base
                .clone()
                .unwrap_or_else(|| OPENAI_BASE_URL.to_owned()),
            options.api_key.as_ref().map(|key| key.expose().to_owned()),
            bare.to_owned(),
            dimensions,
            options.timeout.unwrap_or(DEFAULT_TIMEOUT),
        )?
        .with_batch_size(options.batch_size.unwrap_or(FACTORY_BATCH))
        .with_request_dimensions(options.dimensions.is_some());
        if let Some(ledger) = &options.usage {
            embedder = embedder.with_usage(Arc::clone(ledger));
        }
        Ok(embedder)
    }

    /// Inputs per request (at least 1).
    #[must_use]
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    /// Send the declared dimensions as `dimensions` on every request.
    #[must_use]
    pub fn with_request_dimensions(mut self, send: bool) -> Self {
        self.send_dimensions = send;
        self
    }

    /// Record each response's usage in `ledger`, keyed by the reported
    /// model (else the configured one).
    #[must_use]
    pub fn with_usage(mut self, ledger: Arc<UsageLedger>) -> Self {
        self.usage = Some(ledger);
        self
    }

    /// Configure a pinned deployment/revision and preprocessing contract. Mutable
    /// remote model aliases alone do not establish a stable vector space.
    pub fn with_identity(mut self, identity: EmbeddingIdentity) -> MemoryResult<Self> {
        if identity.dimensions() != self.dimensions {
            return Err(MemoryError::invalid(
                "embedding identity dimensions mismatch",
            ));
        }
        self.identity = Some(identity);
        Ok(self)
    }

    fn request_body(&self, inputs: &[String]) -> serde_json::Value {
        let mut body = json!({"model": self.model, "input": inputs});
        if self.send_dimensions {
            body["dimensions"] = json!(self.dimensions);
        }
        body
    }

    async fn request(&self, inputs: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        let mut request = self
            .http
            .post(format!("{}/embeddings", self.base_url))
            .json(&self.request_body(inputs));
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|err| MemoryError::provider(format!("embedding request failed: {err}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(MemoryError::provider(format!(
                "embedding provider returned HTTP {status}"
            )));
        }
        let mut body: EmbeddingResponse = response
            .json()
            .await
            .map_err(|err| MemoryError::provider(format!("invalid embedding response: {err}")))?;
        if let Some(ledger) = &self.usage {
            ledger.record_response(
                body.model.as_deref().unwrap_or(&self.model),
                body.usage.as_ref(),
            );
        }
        if body.data.len() != inputs.len() {
            return Err(MemoryError::provider(format!(
                "embedding provider returned {} vectors for {} inputs",
                body.data.len(),
                inputs.len()
            )));
        }
        body.data.sort_by_key(|item| item.index);
        body.data
            .into_iter()
            .map(|item| {
                if item.embedding.len() == self.dimensions {
                    Ok(item.embedding)
                } else {
                    Err(MemoryError::DimensionMismatch(format!(
                        "model '{}' returned {} dimensions, configured {}",
                        self.model,
                        item.embedding.len(),
                        self.dimensions
                    )))
                }
            })
            .collect()
    }
}

#[async_trait]
impl Embedder for OpenAiEmbedder {
    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        self.identity
            .clone()
            .ok_or_else(|| MemoryError::invalid("remote embedding identity is required"))
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let mut vectors = self.request(&[text.to_owned()]).await?;
        vectors
            .pop()
            .ok_or_else(|| MemoryError::provider("empty embedding response"))
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(self.batch_size) {
            vectors.extend(self.request(chunk).await?);
        }
        Ok(vectors)
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[tokio::test]
    async fn hash_embedder_matches_tck_mock_embedder() {
        // Python: hashlib.sha256(b"hello").hexdigest()[:4] == "2cf2"
        let vector = HashEmbedder::default().embed("hello").await.unwrap();
        assert_eq!(vector.len(), 1536);
        assert!((vector[0] - f64::from(0x2c_u8) / 255.0).abs() < f64::EPSILON);
        assert!((vector[1] - f64::from(0xf2_u8) / 255.0).abs() < f64::EPSILON);
        assert_eq!(vector[32], 0.0);
    }

    #[tokio::test]
    async fn openai_embedder_orders_by_index_and_sends_bearer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .and(header("authorization", "Bearer secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"index": 1, "embedding": [0.0, 1.0]},
                    {"index": 0, "embedding": [1.0, 0.0]}
                ]
            })))
            .mount(&server)
            .await;
        let embedder = OpenAiEmbedder::new(
            format!("{}/v1", server.uri()),
            Some("secret".into()),
            "m",
            2,
        )
        .unwrap();
        let vectors = embedder
            .embed_batch(&["a".to_owned(), "b".to_owned()])
            .await
            .unwrap();
        assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    }

    #[tokio::test]
    async fn openai_embedder_rejects_wrong_dimensions() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [1.0]}]
            })))
            .mount(&server)
            .await;
        let embedder = OpenAiEmbedder::new(server.uri(), None, "m", 2).unwrap();
        assert!(matches!(
            embedder.embed("a").await,
            Err(MemoryError::DimensionMismatch(_))
        ));
    }

    #[test]
    fn hash_embedder_reports_configured_dimensions() {
        assert_eq!(HashEmbedder::new(12).dimensions(), 12);
    }

    #[test]
    fn debug_and_accessors_expose_configuration_without_credentials() {
        let embedder = OpenAiEmbedder::new(
            "https://example.invalid/v1/",
            Some("secret".to_owned()),
            "embedding-model",
            3,
        )
        .expect("client configuration should be valid");
        let debug = format!("{embedder:?}");
        assert!(debug.contains("https://example.invalid/v1"));
        assert!(debug.contains("embedding-model"));
        assert!(debug.contains("3"));
        assert!(!debug.contains("secret"));
        assert_eq!(embedder.base_url_as_str(), "https://example.invalid/v1");
        assert_eq!(embedder.model_as_str(), "embedding-model");
    }

    #[test]
    fn with_identity_accepts_matching_dimensions_and_rejects_mismatch() {
        let embedder = OpenAiEmbedder::new("https://example.invalid", None, "m", 3)
            .expect("client configuration should be valid");
        let identity = EmbeddingIdentity::new("model@revision", 3)
            .expect("identity dimensions should be positive");
        let embedder = embedder
            .with_identity(identity)
            .expect("matching dimensions should be accepted");
        assert_eq!(
            embedder.identity().expect("identity should be set").key(),
            "model@revision"
        );

        let embedder = OpenAiEmbedder::new("https://example.invalid", None, "m", 3)
            .expect("client configuration should be valid");
        let identity = EmbeddingIdentity::new("model@revision", 2)
            .expect("identity dimensions should be positive");
        assert!(matches!(
            embedder.with_identity(identity),
            Err(MemoryError::InvalidInput(message)) if message == "embedding identity dimensions mismatch"
        ));
    }

    #[tokio::test]
    async fn invalid_request_url_is_mapped_to_provider_error() {
        let embedder = OpenAiEmbedder::new("not a url", None, "m", 2)
            .expect("client construction does not parse the endpoint URL");
        let result = embedder.embed("text").await;
        assert!(
            matches!(result, Err(MemoryError::Provider(message)) if message.contains("embedding request failed"))
        );
    }

    #[tokio::test]
    async fn http_errors_are_mapped_to_provider_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let embedder =
            OpenAiEmbedder::new(server.uri(), None, "m", 2).expect("mock URL should be valid");
        let result = embedder.embed("text").await;
        assert!(matches!(
            result,
            Err(MemoryError::Provider(message))
                if message.contains("embedding provider returned HTTP 503")
        ));
    }

    #[tokio::test]
    async fn malformed_response_is_mapped_to_provider_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let embedder =
            OpenAiEmbedder::new(server.uri(), None, "m", 2).expect("mock URL should be valid");
        let result = embedder.embed("text").await;
        assert!(
            matches!(result, Err(MemoryError::Provider(message)) if message.contains("invalid embedding response"))
        );
    }

    #[tokio::test]
    async fn vector_count_mismatch_is_a_provider_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [1.0, 0.0]}]
            })))
            .mount(&server)
            .await;
        let embedder =
            OpenAiEmbedder::new(server.uri(), None, "m", 2).expect("mock URL should be valid");
        let result = embedder
            .embed_batch(&["first".to_owned(), "second".to_owned()])
            .await;
        assert!(
            matches!(result, Err(MemoryError::Provider(message)) if message == "embedding provider returned 1 vectors for 2 inputs")
        );
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn hash_space_is_explicit_and_distinct_from_semantic_models() {
        let identity = HashEmbedder::new(384).identity().unwrap();
        assert_eq!(identity.key(), "muninn:tck:sha256-bytes:v1");
        assert_eq!(identity.dimensions(), 384);
    }

    #[test]
    fn remote_models_require_an_explicit_revision_identity() {
        let embedder =
            OpenAiEmbedder::new("https://example.invalid", None, "mutable-alias", 384).unwrap();
        assert!(embedder.identity().is_err());
    }
}
