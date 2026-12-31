//! The single place that turns embedding settings into an embedder.

use std::sync::Arc;

use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_providers::{HashEmbedder, OpenAiEmbedder};

use crate::settings::{EmbeddingProvider, EmbeddingSettings};
use crate::{SdkError, SdkResult};

/// Build the configured embedder. `None` when embeddings are disabled.
///
/// Remote providers need an explicit immutable `identity`: a mutable model
/// alias alone does not identify a stable vector space. MiniLM loads only an
/// existing local bundle and needs the `minilm-cpu` feature on Linux or macOS,
/// the targets `muninn-providers` compiles MiniLM for.
pub fn build_embedder(settings: &EmbeddingSettings) -> SdkResult<Option<Arc<dyn Embedder>>> {
    match settings.provider {
        EmbeddingProvider::None => Ok(None),
        EmbeddingProvider::Hash => Ok(Some(Arc::new(HashEmbedder::new(settings.dimensions)))),
        EmbeddingProvider::OpenAi => openai(settings).map(Some),
        EmbeddingProvider::MiniLm => minilm(settings).map(Some),
    }
}

fn openai(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    let identity = settings.identity.as_deref().ok_or_else(|| {
        SdkError::Configuration(
            "remote embeddings require an identity pinning model revision and preprocessing \
             (NAM_EMBEDDING__IDENTITY)"
                .to_owned(),
        )
    })?;
    let api_key = settings.api_key.as_ref().map(|key| key.expose().to_owned());
    let embedder = OpenAiEmbedder::new(
        &settings.base_url,
        api_key,
        &settings.model,
        settings.dimensions,
    )?
    .with_identity(EmbeddingIdentity::new(identity, settings.dimensions)?)?;
    Ok(Arc::new(embedder))
}

fn minilm(settings: &EmbeddingSettings) -> SdkResult<Arc<dyn Embedder>> {
    let path = settings.bundle_path.as_ref().ok_or_else(|| {
        SdkError::Configuration(
            "MiniLM requires a local bundle path (NAM_EMBEDDING__BUNDLE_PATH)".to_owned(),
        )
    })?;
    let bundle = settings.bundle_id.as_deref().ok_or_else(|| {
        SdkError::Configuration(
            "MiniLM requires an explicit bundle id (NAM_EMBEDDING__BUNDLE_ID)".to_owned(),
        )
    })?;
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

    use super::build_embedder;
    use crate::settings::{EmbeddingProvider, EmbeddingSettings};
    use crate::SdkError;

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
