//! The single place that turns LLM settings into an LLM provider.

use std::sync::Arc;

use muninn_core::extraction::LlmProvider;
use muninn_core::usage::UsageLedger;
use muninn_core::MemoryError;
use muninn_providers::factory::{
    from_provider, resolve_route, NativeProvider, ProviderKind, ProviderOptions, Resolved,
    RouteTarget,
};

use crate::settings::{LlmProvider as LlmProviderName, LlmSettings, MemorySettings};
use crate::{SdkError, SdkResult};

/// Build the LLM the settings describe, or `None` for provider `none`.
///
/// The model id is [`LlmSettings::model_id`] (upstream
/// `_resolve_llm_provider`); it resolves through `from_provider` with the
/// key, `base_url` as `api_base`, `max_retries` and the client's usage
/// `ledger`. Muninn reads no provider environment variable, so an OpenAI or
/// Anthropic model needs a key unless a `base_url` points at a gateway or a
/// local server.
///
/// # Errors
///
/// [`SdkError::Configuration`] without a needed key, when no adapter serves
/// the model (the factory's message, which names a missing cargo feature),
/// or for an `instructor/` model, which has no chat interface.
pub async fn build_llm(
    settings: &LlmSettings,
    ledger: &Arc<UsageLedger>,
) -> SdkResult<Option<Arc<dyn LlmProvider>>> {
    if settings.provider == LlmProviderName::None && settings.shorthand.is_none() {
        return Ok(None);
    }
    let model = settings.model_id();
    if settings.api_key.is_none() && settings.base_url.is_none() {
        let route = resolve_route(&model, ProviderKind::Llm, false);
        if matches!(
            route.target,
            RouteTarget::Native(NativeProvider::OpenAi | NativeProvider::Anthropic)
        ) {
            return Err(SdkError::Configuration(format!(
                "the LLM '{model}' needs an API key (NAM_LLM__API_KEY) or a base URL \
                 (NAM_LLM__BASE_URL)"
            )));
        }
    }
    let options = ProviderOptions {
        api_key: settings.api_key.clone(),
        api_base: settings.base_url.clone(),
        max_retries: settings.max_retries,
        project_id: settings.project_id.clone(),
        location: settings.location.clone(),
        usage: Some(Arc::clone(ledger)),
        ..ProviderOptions::default()
    };
    match from_provider(&model, ProviderKind::Llm, false, options).await {
        Ok(Resolved::Llm(provider)) => Ok(Some(provider)),
        Ok(Resolved::Structured(_)) => Err(SdkError::Configuration(format!(
            "'{model}' builds a structured extractor only; the llm setting needs a chat provider"
        ))),
        Ok(Resolved::Embedding(_)) => {
            Err(SdkError::Configuration(format!("'{model}' is not an LLM")))
        }
        Err(MemoryError::InvalidInput(message) | MemoryError::Provider(message)) => {
            Err(SdkError::Configuration(message))
        }
        Err(other) => Err(other.into()),
    }
}

/// The LLM of the extraction stage: the `llm` section with
/// `extraction.llm_model` as its model when set. Without an `llm` section,
/// `extraction.llm_model` builds a default OpenAI provider, as upstream,
/// but only when the extractor needs an LLM.
///
/// # Errors
///
/// As [`build_llm`].
pub async fn extraction_llm(
    settings: &MemorySettings,
    ledger: &Arc<UsageLedger>,
) -> SdkResult<Option<Arc<dyn LlmProvider>>> {
    let model = settings.extraction.llm_model.as_deref();
    match (&settings.llm, model) {
        (Some(llm), Some(model)) => build_llm(&llm.with_model(model), ledger).await,
        (Some(llm), None) => build_llm(llm, ledger).await,
        (None, Some(model)) if settings.extraction.needs_llm() => {
            build_llm(&LlmSettings::default().with_model(model), ledger).await
        }
        (None, _) => Ok(None),
    }
}

#[cfg(all(test, feature = "vertex"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn extraction_model_override_keeps_vertex_route_and_settings() {
        let settings = MemorySettings::from_vars([
            ("NAM_LLM__PROVIDER".to_owned(), "none".to_owned()),
            (
                "NAM_LLM".to_owned(),
                "vertex_ai/gemini-2.0-flash".to_owned(),
            ),
            (
                "NAM_LLM__PROJECT_ID".to_owned(),
                "vertex-project".to_owned(),
            ),
            ("NAM_LLM__LOCATION".to_owned(), "europe-west4".to_owned()),
            (
                "NAM_EXTRACTION__LLM_MODEL".to_owned(),
                "gemini-2.5-flash".to_owned(),
            ),
        ])
        .unwrap();
        let ledger = Arc::new(UsageLedger::new());

        let provider = extraction_llm(&settings, &ledger)
            .await
            .unwrap()
            .expect("Vertex provider");
        assert_eq!(provider.model(), "vertex_ai/gemini-2.5-flash");
    }
}
