//! Google Vertex AI adapters (upstream `llm/adapters/vertex_ai.py`,
//! `embeddings/vertex_ai.py`, `embeddings/vertex_models.py`), behind the
//! `vertex` feature.
//!
//! Embeddings call the Vertex `:predict` REST endpoint; chat goes through
//! Vertex's OpenAI-compatible endpoint with the OpenAI chat adapter
//! (upstream routes Vertex LLMs through LiteLLM, documented divergence D-11).
//! Both authenticate with a bearer token from an [`AccessTokenSource`];
//! [`AdcTokenSource`] reads Google Application Default Credentials with the
//! `cloud-platform` scope. No credentials object is accepted and the project
//! id must be explicit (D-6). Tokens, credential file paths and response
//! bodies never reach an error, a log line or `Debug` output.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use google_cloud_auth::credentials::{AccessTokenCredentials, Builder as CredentialsBuilder};
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    ChatMessage, Completion, CompletionOptions, LlmProvider, StructuredExtractor, StructuredRequest,
};
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::secret::Secret;
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::OnceCell;

use crate::defaults::lookup_embedding_dimensions;
use crate::factory::ProviderOptions;
use crate::llm::OpenAiChat;
use crate::provider_http::RetryPolicy;
use crate::structured::schema_aligned_extract;

const PROVIDER: &str = "Vertex AI";
const PREFIX: &str = "vertex_ai/";
/// OAuth scope requested from Application Default Credentials.
pub const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Location used when none is configured.
pub const DEFAULT_LOCATION: &str = "us-central1";
/// Task type used when none is configured, for documents and queries alike.
pub const DEFAULT_TASK_TYPE: &str = "RETRIEVAL_DOCUMENT";
/// Default model of the legacy settings path (`VERTEX_DEFAULT_EMBEDDING_MODEL`).
pub const DEFAULT_EMBEDDING_MODEL: &str = crate::defaults::VERTEX_DEFAULT_EMBEDDING_MODEL;
/// Default model of the factory path (retired upstream hazard, kept).
pub const FACTORY_DEFAULT_EMBEDDING_MODEL: &str = "text-embedding-004";
/// Default truncation target of the legacy path.
pub const DEFAULT_OUTPUT_DIMENSIONALITY: usize =
    crate::defaults::VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY;
/// Texts per request unless the model caps it lower.
pub const MAX_BATCH_SIZE: usize = 250;
/// Supported models and their native dimensions (`VERTEX_EMBEDDING_MODELS`).
pub const EMBEDDING_MODELS: [(&str, usize); 3] = crate::defaults::VERTEX_EMBEDDING_MODELS;
/// Retired models and the date Google stopped serving them.
pub const RETIRED_EMBEDDING_MODELS: [(&str, &str); 6] =
    crate::defaults::VERTEX_RETIRED_EMBEDDING_MODELS;
/// Per-model request caps (`VERTEX_MODEL_MAX_BATCH`).
pub const MODEL_MAX_BATCH: [(&str, usize); 1] = [("gemini-embedding-001", 1)];
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

fn bare_model(model: &str) -> &str {
    model.strip_prefix(PREFIX).unwrap_or(model)
}

fn native_dimensions(model: &str) -> Option<usize> {
    crate::defaults::vertex_native_dimensions(model)
}

fn model_batch_cap(model: &str) -> usize {
    MODEL_MAX_BATCH
        .iter()
        .find(|(name, _)| *name == model)
        .map_or(MAX_BATCH_SIZE, |(_, cap)| *cap)
}

/// Upstream's retired-model message, if `model` is retired.
fn retired_message(model: &str) -> Option<String> {
    crate::defaults::vertex_retired_message(model)
}

/// The regional REST host (`aiplatform.googleapis.com` for `global`).
fn default_endpoint(location: &str) -> String {
    if location == "global" {
        "https://aiplatform.googleapis.com".to_owned()
    } else {
        format!("https://{location}-aiplatform.googleapis.com")
    }
}

// The project, location and model become part of the URL, so they are
// restricted to the characters Google allows in them.
fn validate_project(project_id: &str) -> MemoryResult<()> {
    let valid = !project_id.is_empty()
        && project_id.len() <= 100
        && project_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':'));
    if valid {
        Ok(())
    } else if project_id.is_empty() {
        Err(MemoryError::invalid(
            "Vertex AI needs an explicit project_id",
        ))
    } else {
        Err(MemoryError::invalid("Vertex AI project_id is not valid"))
    }
}

fn validate_location(location: &str) -> MemoryResult<()> {
    let valid = !location.is_empty()
        && location
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(())
    } else {
        Err(MemoryError::invalid("Vertex AI location is not valid"))
    }
}

fn validate_model(model: &str) -> MemoryResult<()> {
    let valid = !model.is_empty()
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '@'));
    if valid {
        Ok(())
    } else {
        Err(MemoryError::invalid("Vertex AI model name is not valid"))
    }
}

fn required_project(options: &ProviderOptions) -> MemoryResult<&str> {
    options
        .project_id
        .as_deref()
        .ok_or_else(|| MemoryError::invalid("Vertex AI needs an explicit project_id"))
}

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

/// Supplies the bearer token of each Vertex request.
#[async_trait]
pub trait AccessTokenSource: Send + Sync {
    /// A current access token. A credential failure is an `auth` error.
    async fn bearer(&self) -> MemoryResult<Secret>;
}

/// Google Application Default Credentials with the `cloud-platform` scope.
///
/// The credentials are loaded at the first token request, not at
/// construction, and the underlying library caches and refreshes tokens.
#[derive(Default)]
pub struct AdcTokenSource {
    credentials: OnceCell<AccessTokenCredentials>,
}

impl AdcTokenSource {
    pub fn new() -> Self {
        Self::default()
    }

    async fn credentials(&self) -> MemoryResult<&AccessTokenCredentials> {
        self.credentials
            .get_or_try_init(|| async {
                // Reading the ADC file is blocking I/O.
                let built = tokio::task::spawn_blocking(|| {
                    CredentialsBuilder::default()
                        .with_scopes([CLOUD_PLATFORM_SCOPE])
                        .build_access_token_credentials()
                })
                .await;
                match built {
                    Ok(Ok(credentials)) => Ok(credentials),
                    // The library's error names the credentials file path.
                    _ => Err(MemoryError::provider_failure(
                        ProviderErrorKind::Auth,
                        "Vertex AI could not load Google Application Default Credentials",
                    )),
                }
            })
            .await
    }
}

impl fmt::Debug for AdcTokenSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdcTokenSource")
            .field("loaded", &self.credentials.initialized())
            .finish()
    }
}

#[async_trait]
impl AccessTokenSource for AdcTokenSource {
    async fn bearer(&self) -> MemoryResult<Secret> {
        let token = self
            .credentials()
            .await?
            .access_token()
            .await
            .map_err(|_| {
                MemoryError::provider_failure(
                    ProviderErrorKind::Auth,
                    "Vertex AI could not obtain an access token from Google Application Default \
                 Credentials",
                )
            })?;
        Ok(Secret::new(token.token))
    }
}

// ---------------------------------------------------------------------------
// Embeddings
// ---------------------------------------------------------------------------

/// Vertex AI embeddings through `:predict` (`VertexAIEmbedder` and
/// `VertexAIEmbeddingProvider`).
///
/// Chunks of at most [`batch_size`](Self::batch_size) texts run in order,
/// one request each; an empty input makes no request. Failures are
/// unclassified provider errors, except token failures (`auth`). Every
/// returned vector must have the declared length (D-4).
pub struct VertexEmbedder {
    http: reqwest::Client,
    tokens: Arc<dyn AccessTokenSource>,
    endpoint: String,
    project_id: String,
    location: String,
    model_id: String,
    model: String,
    task_type: String,
    output_dimensionality: Option<usize>,
    dimensions: usize,
    batch_size: usize,
    /// Factory path only: a retired model fails at the first embed.
    retired: Option<String>,
    identity: Option<EmbeddingIdentity>,
}

impl fmt::Debug for VertexEmbedder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VertexEmbedder")
            .field("endpoint", &self.endpoint)
            .field("project_id", &self.project_id)
            .field("location", &self.location)
            .field("model", &self.model)
            .field("task_type", &self.task_type)
            .field("output_dimensionality", &self.output_dimensionality)
            .field("dimensions", &self.dimensions)
            .field("batch_size", &self.batch_size)
            .finish_non_exhaustive()
    }
}

/// Builder of the legacy settings path (`VertexAIEmbedder.__init__`).
pub struct VertexEmbedderBuilder {
    tokens: Arc<dyn AccessTokenSource>,
    project_id: String,
    model: String,
    location: String,
    task_type: String,
    batch_size: usize,
    output_dimensionality: Option<usize>,
    endpoint: Option<String>,
}

impl fmt::Debug for VertexEmbedderBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VertexEmbedderBuilder")
            .field("project_id", &self.project_id)
            .field("model", &self.model)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

impl VertexEmbedderBuilder {
    /// Model id, with or without `vertex_ai/` (default `gemini-embedding-001`).
    #[must_use]
    pub fn model(mut self, model: impl AsRef<str>) -> Self {
        self.model = bare_model(model.as_ref()).to_owned();
        self
    }

    /// Default `us-central1`.
    #[must_use]
    pub fn location(mut self, location: impl Into<String>) -> Self {
        self.location = location.into();
        self
    }

    /// Default `RETRIEVAL_DOCUMENT`.
    #[must_use]
    pub fn task_type(mut self, task_type: impl Into<String>) -> Self {
        self.task_type = task_type.into();
        self
    }

    /// Texts per request (default 250), capped by the model table and at
    /// least 1.
    #[must_use]
    pub fn batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Truncation target (default 768); `None` keeps the native size.
    #[must_use]
    pub fn output_dimensionality(mut self, output_dimensionality: Option<usize>) -> Self {
        self.output_dimensionality = output_dimensionality;
        self
    }

    /// Override the REST endpoint (trusted configuration, for tests and
    /// private endpoints).
    #[must_use]
    pub fn endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// # Errors
    ///
    /// `InvalidInput` for a retired model (upstream's message), an
    /// `output_dimensionality` below 1, or an invalid project, location or
    /// model name.
    pub fn build(self) -> MemoryResult<VertexEmbedder> {
        if let Some(message) = retired_message(&self.model) {
            return Err(MemoryError::invalid(message));
        }
        if self.output_dimensionality == Some(0) {
            return Err(MemoryError::invalid(
                "output_dimensionality must be a positive int or None, got 0.",
            ));
        }
        let dimensions = self.output_dimensionality.unwrap_or_else(|| {
            native_dimensions(&self.model).unwrap_or(DEFAULT_OUTPUT_DIMENSIONALITY)
        });
        VertexEmbedder::assemble(Assembly {
            tokens: self.tokens,
            project_id: self.project_id,
            location: self.location,
            model: self.model,
            task_type: self.task_type,
            output_dimensionality: self.output_dimensionality,
            dimensions,
            batch_size: self.batch_size,
            retired: None,
            endpoint: self.endpoint,
        })
    }
}

struct Assembly {
    tokens: Arc<dyn AccessTokenSource>,
    project_id: String,
    location: String,
    model: String,
    task_type: String,
    output_dimensionality: Option<usize>,
    dimensions: usize,
    batch_size: usize,
    retired: Option<String>,
    endpoint: Option<String>,
}

#[derive(Deserialize)]
struct PredictResponse {
    #[serde(default)]
    predictions: Vec<Prediction>,
}

#[derive(Deserialize)]
struct Prediction {
    embeddings: PredictionEmbeddings,
}

#[derive(Deserialize)]
struct PredictionEmbeddings {
    values: Vec<f64>,
}

impl VertexEmbedder {
    /// Start the legacy settings path for `project_id`.
    pub fn builder(
        tokens: Arc<dyn AccessTokenSource>,
        project_id: impl Into<String>,
    ) -> VertexEmbedderBuilder {
        VertexEmbedderBuilder {
            tokens,
            project_id: project_id.into(),
            model: DEFAULT_EMBEDDING_MODEL.to_owned(),
            location: DEFAULT_LOCATION.to_owned(),
            task_type: DEFAULT_TASK_TYPE.to_owned(),
            batch_size: MAX_BATCH_SIZE,
            output_dimensionality: Some(DEFAULT_OUTPUT_DIMENSIONALITY),
            endpoint: None,
        }
    }

    /// The factory path (`VertexAIEmbeddingProvider`): an empty model means
    /// `text-embedding-004`; dimensions come from `options.dimensions`, else
    /// the defaults table, else 768 with a warning. Explicit dimensions are
    /// not forwarded: requests ask for 768, as upstream's wrapped embedder
    /// does. A retired model builds and fails at the first embed.
    ///
    /// # Errors
    ///
    /// `InvalidInput` without `options.project_id`, or for an invalid
    /// project, location or model name.
    pub fn from_options(
        tokens: Arc<dyn AccessTokenSource>,
        model: &str,
        options: &ProviderOptions,
    ) -> MemoryResult<Self> {
        let project_id = required_project(options)?.to_owned();
        let model = match bare_model(model) {
            "" => FACTORY_DEFAULT_EMBEDDING_MODEL,
            bare => bare,
        }
        .to_owned();
        let canonical = format!("{PREFIX}{model}");
        let output_dimensionality = options
            .output_dimensionality
            .unwrap_or(DEFAULT_OUTPUT_DIMENSIONALITY);
        let dimensions = options
            .output_dimensionality
            .or(options.dimensions)
            .or_else(|| lookup_embedding_dimensions(&canonical))
            .unwrap_or_else(|| {
                tracing::warn!(
                    "VertexAIEmbeddingProvider: dimensions for '{canonical}' not in defaults \
                     table; assuming 768."
                );
                DEFAULT_OUTPUT_DIMENSIONALITY
            });
        Self::assemble(Assembly {
            tokens,
            project_id,
            location: options
                .location
                .clone()
                .unwrap_or_else(|| DEFAULT_LOCATION.to_owned()),
            retired: retired_message(&model),
            model,
            task_type: options
                .task_type
                .clone()
                .unwrap_or_else(|| DEFAULT_TASK_TYPE.to_owned()),
            output_dimensionality: Some(output_dimensionality),
            dimensions,
            batch_size: options.batch_size.unwrap_or(MAX_BATCH_SIZE),
            endpoint: None,
        })
    }

    fn assemble(parts: Assembly) -> MemoryResult<Self> {
        validate_project(&parts.project_id)?;
        validate_location(&parts.location)?;
        validate_model(&parts.model)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| MemoryError::provider(format!("{PROVIDER} client setup failed")))?;
        let endpoint = parts
            .endpoint
            .unwrap_or_else(|| default_endpoint(&parts.location));
        Ok(Self {
            http,
            tokens: parts.tokens,
            endpoint: endpoint.trim_end_matches('/').to_owned(),
            batch_size: parts.batch_size.clamp(1, model_batch_cap(&parts.model)),
            model: format!("{PREFIX}{}", parts.model),
            project_id: parts.project_id,
            location: parts.location,
            model_id: parts.model,
            task_type: parts.task_type,
            output_dimensionality: parts.output_dimensionality,
            dimensions: parts.dimensions,
            retired: parts.retired,
            identity: None,
        })
    }

    /// Override the REST endpoint (trusted configuration).
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl AsRef<str>) -> Self {
        self.endpoint = endpoint.as_ref().trim_end_matches('/').to_owned();
        self
    }

    /// The persistent identity of the vector space.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the identity's dimensions differ.
    pub fn with_identity(mut self, identity: EmbeddingIdentity) -> MemoryResult<Self> {
        if identity.dimensions() != self.dimensions {
            return Err(MemoryError::invalid(
                "embedding identity dimensions mismatch",
            ));
        }
        self.identity = Some(identity);
        Ok(self)
    }

    /// The bare Vertex model id (upstream `VertexAIEmbedder.model`).
    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn task_type(&self) -> &str {
        &self.task_type
    }

    /// The truncation target sent as `outputDimensionality`, if any.
    pub const fn output_dimensionality(&self) -> Option<usize> {
        self.output_dimensionality
    }

    pub const fn batch_size(&self) -> usize {
        self.batch_size
    }

    pub fn location(&self) -> &str {
        &self.location
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    fn failure(detail: &str) -> MemoryError {
        MemoryError::provider(format!(
            "Failed to generate embeddings: {PROVIDER} {detail}"
        ))
    }

    async fn predict(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        let token = self.tokens.bearer().await?;
        let instances: Vec<Value> = texts
            .iter()
            .map(|text| json!({ "content": text, "task_type": self.task_type }))
            .collect();
        let mut body = json!({ "instances": instances });
        if let Some(output) = self.output_dimensionality {
            body["parameters"] = json!({ "outputDimensionality": output });
        }
        let url = format!(
            "{}/v1/projects/{}/locations/{}/publishers/google/models/{}:predict",
            self.endpoint, self.project_id, self.location, self.model_id
        );
        let response = self
            .http
            .post(url)
            .bearer_auth(token.expose())
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                Self::failure(if error.is_timeout() {
                    "request timed out"
                } else {
                    "request failed"
                })
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(Self::failure(&format!("returned HTTP {}", status.as_u16())));
        }
        let parsed: PredictResponse = response
            .json()
            .await
            .map_err(|_| Self::failure("returned an invalid response"))?;
        if parsed.predictions.len() != texts.len() {
            return Err(Self::failure("returned an invalid response"));
        }
        parsed
            .predictions
            .into_iter()
            .map(|prediction| {
                let vector = prediction.embeddings.values;
                if vector.len() == self.dimensions {
                    Ok(vector)
                } else {
                    Err(MemoryError::DimensionMismatch(format!(
                        "model '{}' returned {} dimensions, configured {}",
                        self.model,
                        vector.len(),
                        self.dimensions
                    )))
                }
            })
            .collect()
    }
}

#[async_trait]
impl Embedder for VertexEmbedder {
    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        self.identity
            .clone()
            .ok_or_else(|| MemoryError::invalid("remote embedding identity is required"))
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        self.embed_batch(&[text.to_owned()])
            .await?
            .pop()
            .ok_or_else(|| Self::failure("returned an invalid response"))
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(message) = &self.retired {
            return Err(MemoryError::provider(message.clone()));
        }
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(self.batch_size) {
            vectors.extend(self.predict(chunk).await?);
        }
        Ok(vectors)
    }
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

/// Vertex AI chat through the OpenAI-compatible endpoint (D-11).
///
/// Requests go to
/// `{endpoint}/v1/projects/{p}/locations/{l}/endpoints/openapi/chat/completions`
/// with model `google/<m>` and the current ADC token, through the OpenAI chat
/// adapter, so request, response and error behavior are that adapter's.
/// Structured output uses schema-aligned extraction; usage is not recorded.
pub struct VertexChat {
    tokens: Arc<dyn AccessTokenSource>,
    model: String,
    wire_model: String,
    project_id: String,
    location: String,
    endpoint: String,
    /// Applied to the OpenAI-compatible client (`max_retries`).
    retry: RetryPolicy,
    /// The OpenAI client for the last token, rebuilt when the token changes.
    client: Mutex<Option<(Secret, OpenAiChat)>>,
}

impl fmt::Debug for VertexChat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VertexChat")
            .field("model", &self.model)
            .field("project_id", &self.project_id)
            .field("location", &self.location)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl VertexChat {
    /// A chat adapter for `model` (with or without `vertex_ai/`).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for an invalid project, location or model name.
    pub fn new(
        tokens: Arc<dyn AccessTokenSource>,
        model: &str,
        project_id: &str,
        location: Option<&str>,
    ) -> MemoryResult<Self> {
        let bare = bare_model(model);
        let location = location.unwrap_or(DEFAULT_LOCATION);
        validate_project(project_id)?;
        validate_location(location)?;
        validate_model(bare)?;
        Ok(Self {
            tokens,
            model: format!("{PREFIX}{bare}"),
            wire_model: format!("google/{bare}"),
            project_id: project_id.to_owned(),
            location: location.to_owned(),
            endpoint: default_endpoint(location),
            retry: RetryPolicy::default(),
            client: Mutex::new(None),
        })
    }

    /// The factory's construction from `project_id`, `location` and `max_retries`.
    ///
    /// # Errors
    ///
    /// `InvalidInput` without `options.project_id`, or for invalid names.
    pub fn from_options(
        tokens: Arc<dyn AccessTokenSource>,
        model: &str,
        options: &ProviderOptions,
    ) -> MemoryResult<Self> {
        let chat = Self::new(
            tokens,
            model,
            required_project(options)?,
            options.location.as_deref(),
        )?;
        Ok(match options.max_retries {
            Some(max_retries) => chat.with_retry_policy(RetryPolicy::with_max_retries(max_retries)),
            None => chat,
        })
    }

    /// Replace the retry policy of the OpenAI-compatible client.
    #[must_use]
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        *self
            .client
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self
    }

    /// Override the REST endpoint (trusted configuration).
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl AsRef<str>) -> Self {
        self.endpoint = endpoint.as_ref().trim_end_matches('/').to_owned();
        *self
            .client
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self
    }

    async fn openai(&self) -> MemoryResult<OpenAiChat> {
        let token = self.tokens.bearer().await?;
        let mut cached = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((current, client)) = cached.as_ref() {
            if *current == token {
                return Ok(client.clone());
            }
        }
        let base_url = format!(
            "{}/v1/projects/{}/locations/{}/endpoints/openapi",
            self.endpoint, self.project_id, self.location
        );
        let client = OpenAiChat::new(
            base_url,
            Some(token.expose().to_owned()),
            self.wire_model.clone(),
        )?
        .with_retry_policy(self.retry);
        *cached = Some((token, client.clone()));
        Ok(client)
    }
}

#[async_trait]
impl LlmProvider for VertexChat {
    fn model(&self) -> &str {
        &self.model
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        self.openai().await?.chat(messages, options).await
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

#[async_trait]
impl StructuredExtractor for VertexChat {
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        schema_aligned_extract(self, messages, request).await
    }
}

// ---------------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------------

/// Factory constructor for the `vertex_ai/` LLM route.
pub(crate) fn chat_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    let tokens = Arc::new(AdcTokenSource::new());
    Ok(Arc::new(VertexChat::from_options(tokens, model, options)?))
}

/// Factory constructor for the `vertex_ai/` embedding route.
pub(crate) fn embedder_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    let tokens = Arc::new(AdcTokenSource::new());
    Ok(Arc::new(VertexEmbedder::from_options(
        tokens, model, options,
    )?))
}
