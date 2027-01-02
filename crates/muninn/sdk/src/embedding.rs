//! The single place that turns embedding settings into an embedder.

use std::sync::Arc;

use async_trait::async_trait;
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::usage::UsageLedger;
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use muninn_providers::openai_legacy::LegacyOpenAiEmbedder;
use muninn_providers::provider_http::RetryPolicy;
use muninn_providers::HashEmbedder;

use crate::settings::{EmbeddingProvider, EmbeddingSettings, DEFAULT_EMBEDDING_MODEL};
use crate::{SdkError, SdkResult};

const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// The OpenAI default size, which upstream's settings path never requests.
const NATIVE_OPENAI_DIMENSIONS: usize = 1536;

/// Build the configured embedder. `None` when embeddings are disabled.
///
/// Remote providers (`openai`, `bedrock`, `vertex_ai` and remote shorthand
/// routes) need an explicit immutable `identity`: a mutable model alias
/// alone does not identify a stable vector space. Local bundles (MiniLM,
/// sentence-transformers) take their identity from the verified bundle and
/// are never downloaded. Bedrock, Vertex AI and sentence-transformers need
/// the `bedrock`, `vertex` and `local-bert` features; MiniLM needs
/// `minilm-cpu` on Linux or macOS. OpenAI embedders record usage in
/// `ledger`.
///
/// A shorthand (`NAM_EMBEDDING`) resolves through `from_provider`; the other
/// fields still apply, except `dimensions` while it keeps its 1536 default,
/// so the factory's table decides.
///
/// # Errors
///
/// [`SdkError::Configuration`] for missing identity, project, bundle or
/// feature, and for a construction failure of the adapter;
/// [`SdkError::DimensionMismatch`] when a bundle's hidden size differs from
/// the declared dimensions.
pub async fn build_embedder(
    settings: &EmbeddingSettings,
    ledger: &Arc<UsageLedger>,
) -> SdkResult<Option<Arc<dyn Embedder>>> {
    if let Some(shorthand) = &settings.shorthand {
        return shorthand_embedder(settings, shorthand, ledger)
            .await
            .map(Some);
    }
    match settings.provider {
        EmbeddingProvider::None => Ok(None),
        EmbeddingProvider::Hash => Ok(Some(Arc::new(HashEmbedder::new(settings.dimensions)))),
        EmbeddingProvider::OpenAi => openai(settings, ledger).map(Some),
        EmbeddingProvider::MiniLm => minilm(settings).map(Some),
        EmbeddingProvider::Bedrock => bedrock(settings).await.map(Some),
        EmbeddingProvider::VertexAi => vertex(settings).map(Some),
        EmbeddingProvider::SentenceTransformers => sentence_transformers(settings).map(Some),
    }
}

fn identity(settings: &EmbeddingSettings) -> SdkResult<&str> {
    settings.identity.as_deref().ok_or_else(|| {
        SdkError::Configuration(
            "remote embeddings require an identity pinning model revision and preprocessing \
             (NAM_EMBEDDING__IDENTITY)"
                .to_owned(),
        )
    })
}

/// A construction failure of an adapter: its message is sanitized.
fn construction(error: MemoryError) -> SdkError {
    match error {
        MemoryError::InvalidInput(message) | MemoryError::Provider(message) => {
            SdkError::Configuration(message)
        }
        other => other.into(),
    }
}

#[cfg(not(all(feature = "bedrock", feature = "vertex", feature = "local-bert")))]
fn feature_missing(provider: &str, feature: &str) -> SdkError {
    SdkError::Configuration(format!(
        "{provider} embeddings require building with the `{feature}` feature"
    ))
}

/// The shared factory options of the settings.
fn options(settings: &EmbeddingSettings, ledger: &Arc<UsageLedger>) -> ProviderOptions {
    ProviderOptions {
        api_key: settings.api_key.clone(),
        api_base: (settings.base_url != OPENAI_BASE_URL).then(|| settings.base_url.clone()),
        dimensions: (settings.dimensions != NATIVE_OPENAI_DIMENSIONS)
            .then_some(settings.dimensions),
        output_dimensionality: settings.output_dimensionality,
        batch_size: settings.batch_size,
        max_retries: settings.max_retries,
        aws_region: settings.aws_region.clone(),
        aws_profile: settings.aws_profile.clone(),
        project_id: settings.project_id.clone(),
        location: settings.location.clone(),
        task_type: settings.task_type.clone(),
        bundle_path: settings.bundle_path.clone(),
        bundle_id: settings.bundle_id.clone(),
        device: settings.device.clone(),
        usage: Some(Arc::clone(ledger)),
        ..ProviderOptions::default()
    }
}

async fn shorthand_embedder(
    settings: &EmbeddingSettings,
    shorthand: &str,
    ledger: &Arc<UsageLedger>,
) -> SdkResult<Arc<dyn Embedder>> {
    let resolved = from_provider(
        shorthand,
        ProviderKind::Embedding,
        false,
        options(settings, ledger),
    )
    .await
    .map_err(construction)?;
    let Resolved::Embedding(embedder) = resolved else {
        return Err(SdkError::Configuration(format!(
            "{shorthand} is not an embedding provider"
        )));
    };
    // A local bundle identifies itself; a remote route needs the setting.
    if embedder.identity().is_ok() {
        return Ok(embedder);
    }
    let identity = EmbeddingIdentity::new(identity(settings)?, embedder.dimensions())?;
    Ok(Arc::new(Pinned {
        inner: embedder,
        identity,
    }))
}

/// A factory-built embedder with the identity of the settings.
struct Pinned {
    inner: Arc<dyn Embedder>,
    identity: EmbeddingIdentity,
}

#[async_trait]
impl Embedder for Pinned {
    fn dimensions(&self) -> usize {
        self.inner.dimensions()
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        Ok(self.identity.clone())
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        self.inner.embed(text).await
    }

    async fn embed_one(&self, text: &str) -> MemoryResult<Vec<f64>> {
        self.inner.embed_one(text).await
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        self.inner.embed_batch(texts).await
    }
}

/// Upstream's settings path: the legacy OpenAI embedder, which requests
/// `dimensions` only when they differ from 1536.
fn openai(settings: &EmbeddingSettings, ledger: &Arc<UsageLedger>) -> SdkResult<Arc<dyn Embedder>> {
    let identity = identity(settings)?;
    let mut embedder = LegacyOpenAiEmbedder::new(
        Some(settings.base_url.clone()),
        settings.api_key.as_ref().map(|key| key.expose().to_owned()),
        Some(&settings.model),
        (settings.dimensions != NATIVE_OPENAI_DIMENSIONS).then_some(settings.dimensions),
    )
    .map_err(construction)?
    .with_usage(Arc::clone(ledger));
    if let Some(batch_size) = settings.batch_size {
        embedder = embedder.with_batch_size(batch_size);
    }
    if let Some(max_retries) = settings.max_retries {
        embedder = embedder.with_retry_policy(RetryPolicy::with_max_retries(max_retries));
    }
    let identity = EmbeddingIdentity::new(identity, embedder.dimensions())?;
    Ok(Arc::new(embedder.with_identity(identity)?))
}

async fn bedrock(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    let identity = identity(settings)?;
    #[cfg(feature = "bedrock")]
    {
        use muninn_providers::bedrock::{BedrockEmbedder, SdkBedrockRuntime};
        let runtime = SdkBedrockRuntime::load(
            settings.aws_region.as_deref(),
            settings.aws_profile.as_deref(),
        )
        .await;
        let mut embedder = BedrockEmbedder::legacy(Arc::new(runtime), &settings.model);
        if let Some(batch_size) = settings.batch_size {
            embedder = embedder.with_batch_size(batch_size);
        }
        let identity = EmbeddingIdentity::new(identity, embedder.dimensions())?;
        Ok(Arc::new(embedder.with_identity(identity)?))
    }
    #[cfg(not(feature = "bedrock"))]
    {
        let _ = identity;
        Err(feature_missing("Bedrock", "bedrock"))
    }
}

/// Upstream's legacy Vertex AI path: model `gemini-embedding-001` and 768
/// output dimensions unless set (the OpenAI default model counts as unset).
fn vertex(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    let identity = identity(settings)?;
    let project = settings.project_id.as_deref().ok_or_else(|| {
        SdkError::Configuration(
            "Vertex AI embeddings require a project id (NAM_EMBEDDING__PROJECT_ID)".to_owned(),
        )
    })?;
    #[cfg(feature = "vertex")]
    {
        use muninn_providers::vertex::{AdcTokenSource, VertexEmbedder};
        let mut builder = VertexEmbedder::builder(Arc::new(AdcTokenSource::new()), project);
        // The OpenAI default model counts as unset: Vertex's default applies.
        if settings.model != DEFAULT_EMBEDDING_MODEL {
            builder = builder.model(&settings.model);
        }
        if let Some(location) = &settings.location {
            builder = builder.location(location.clone());
        }
        if let Some(task_type) = &settings.task_type {
            builder = builder.task_type(task_type.clone());
        }
        if let Some(batch_size) = settings.batch_size {
            builder = builder.batch_size(batch_size);
        }
        if let Some(output_dimensionality) = settings.output_dimensionality {
            builder = builder.output_dimensionality(Some(output_dimensionality));
        }
        let embedder = builder.build().map_err(construction)?;
        let identity = EmbeddingIdentity::new(identity, embedder.dimensions())?;
        Ok(Arc::new(embedder.with_identity(identity)?))
    }
    #[cfg(not(feature = "vertex"))]
    {
        let _ = (identity, project);
        Err(feature_missing("Vertex AI", "vertex"))
    }
}

/// Local bundle paths and id, required by MiniLM and sentence-transformers.
fn bundle<'a>(
    settings: &'a EmbeddingSettings,
    provider: &str,
) -> SdkResult<(&'a std::path::Path, &'a str)> {
    let path = settings.bundle_path.as_deref().ok_or_else(|| {
        SdkError::Configuration(format!(
            "{provider} requires a local bundle path (NAM_EMBEDDING__BUNDLE_PATH)"
        ))
    })?;
    let id = settings.bundle_id.as_deref().ok_or_else(|| {
        SdkError::Configuration(format!(
            "{provider} requires an explicit bundle id (NAM_EMBEDDING__BUNDLE_ID)"
        ))
    })?;
    Ok((path, id))
}

/// A verified local BERT bundle. The OpenAI default model name counts as
/// unset, so the model defaults to `all-MiniLM-L6-v2`; the bundle's manifest
/// must name the model.
fn sentence_transformers(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    if settings.identity.is_some() {
        return Err(SdkError::Configuration(
            "sentence_transformers takes its identity from the bundle; unset \
             NAM_EMBEDDING__IDENTITY"
                .to_owned(),
        ));
    }
    let (path, id) = bundle(settings, "sentence_transformers")?;
    let model = (settings.model != DEFAULT_EMBEDDING_MODEL).then_some(settings.model.as_str());
    #[cfg(feature = "local-bert")]
    {
        let embedder = muninn_providers::local_bert::LocalBertEmbedder::legacy(
            model,
            path,
            id,
            settings.device.as_deref(),
        )
        .map_err(construction)?;
        Ok(Arc::new(embedder))
    }
    #[cfg(not(feature = "local-bert"))]
    {
        let _ = (path, id, model);
        Err(feature_missing("sentence_transformers", "local-bert"))
    }
}

fn minilm(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    let (path, bundle) = bundle(settings, "MiniLM")?;
    #[cfg(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos")))]
    {
        Ok(Arc::new(muninn_providers::MiniLmEmbedder::load(
            path, bundle,
        )?))
    }
    #[cfg(not(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos"))))]
    {
        let _ = (path, bundle);
        Err(SdkError::Configuration(
            "MiniLM bundle support requires building with the minilm-cpu feature on Linux or macOS"
                .to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use muninn_core::ports::Embedder;
    use muninn_core::usage::UsageLedger;

    use crate::settings::{EmbeddingProvider, EmbeddingSettings};
    use crate::{SdkError, SdkResult};

    fn build_embedder(settings: &EmbeddingSettings) -> SdkResult<Option<Arc<dyn Embedder>>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(super::build_embedder(
            settings,
            &Arc::new(UsageLedger::new()),
        ))
    }

    fn settings(provider: EmbeddingProvider) -> EmbeddingSettings {
        EmbeddingSettings {
            provider,
            dimensions: 2,
            ..EmbeddingSettings::default()
        }
    }

    fn configuration_error(settings: &EmbeddingSettings) -> String {
        match build_embedder(settings) {
            Err(SdkError::Configuration(message)) => message,
            Err(other) => panic!("expected Configuration, got {other:?}"),
            Ok(_) => panic!("expected an error"),
        }
    }

    #[test]
    fn none_builds_no_embedder() {
        assert!(build_embedder(&settings(EmbeddingProvider::None))
            .unwrap()
            .is_none());
    }

    #[test]
    fn hash_uses_the_configured_dimensions() {
        let embedder = build_embedder(&settings(EmbeddingProvider::Hash))
            .unwrap()
            .unwrap();
        assert_eq!(embedder.dimensions(), 2);
        assert_eq!(
            embedder.identity().unwrap().key(),
            "muninn:tck:sha256-bytes:v1"
        );
    }

    #[test]
    fn openai_requires_an_identity() {
        let message = configuration_error(&settings(EmbeddingProvider::OpenAi));
        assert!(message.contains("identity"), "{message}");
    }

    #[test]
    fn openai_uses_the_supplied_identity() {
        let embedder = build_embedder(&EmbeddingSettings {
            identity: Some("openai:model-revision-7:preprocess-v1:pool-v1".to_owned()),
            ..settings(EmbeddingProvider::OpenAi)
        })
        .unwrap()
        .unwrap();
        assert_eq!(embedder.dimensions(), 2);
        assert_eq!(
            embedder.identity().unwrap().key(),
            "openai:model-revision-7:preprocess-v1:pool-v1"
        );
    }

    #[cfg(feature = "vertex")]
    #[test]
    fn vertex_shorthand_uses_explicit_output_dimensionality() {
        let embedder = build_embedder(&EmbeddingSettings {
            shorthand: Some("vertex_ai/text-embedding-005".to_owned()),
            project_id: Some("test-project".to_owned()),
            identity: Some("vertex:model@revision".to_owned()),
            output_dimensionality: Some(256),
            ..EmbeddingSettings::default()
        })
        .unwrap()
        .unwrap();
        assert_eq!(embedder.dimensions(), 256);
        assert_eq!(embedder.identity().unwrap().dimensions(), 256);
    }

    #[test]
    fn minilm_requires_a_local_bundle() {
        let message = configuration_error(&settings(EmbeddingProvider::MiniLm));
        assert!(message.contains("bundle"), "{message}");
        let message = configuration_error(&EmbeddingSettings {
            bundle_path: Some(PathBuf::from("/synthetic/cache")),
            ..settings(EmbeddingProvider::MiniLm)
        });
        assert!(message.contains("bundle id"), "{message}");
    }

    #[cfg(not(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos"))))]
    #[test]
    fn minilm_needs_the_feature() {
        let message = configuration_error(&EmbeddingSettings {
            bundle_path: Some(PathBuf::from("/synthetic/cache")),
            bundle_id: Some("synthetic-bundle".to_owned()),
            ..settings(EmbeddingProvider::MiniLm)
        });
        assert!(message.contains("minilm-cpu"), "{message}");
    }
}
