//! OpenAI-compatible gateway adapter (upstream `llm/adapters/litellm.py`).
//!
//! Muninn has no LiteLLM library: the gateway is any OpenAI-compatible
//! endpoint at an explicit `api_base` (LiteLLM proxy, Rook, Ollama), so the
//! route needs `api_base` and extra keyword arguments are not forwarded
//! (documented divergence D-7). The model id is sent verbatim, temperature is
//! always sent, failures follow LiteLLM's table (statuses other than 401,
//! 429, 400 and 503 stay unclassified) and usage is not recorded.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::llm::{
    ChatMessage, Completion, CompletionOptions, LlmProvider, StructuredExtractor, StructuredRequest,
};
use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};
use serde_json::{json, Map, Value};

use crate::embeddings::OpenAiEmbedder;
use crate::factory::ProviderOptions;
use crate::llm::{extend_common, ChatReply};
use crate::provider_http::{ErrorTable, JsonEndpoint, RetryPolicy};

const PROVIDER: &str = "gateway";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Chat through an OpenAI-compatible gateway (upstream `LiteLLMProvider`).
#[derive(Clone)]
pub struct GatewayChat {
    endpoint: JsonEndpoint,
    model: String,
    return_raw: bool,
}

impl std::fmt::Debug for GatewayChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayChat")
            .field("base_url", &self.endpoint.base_url())
            .field("model", &self.model)
            .field("timeout", &self.endpoint.timeout)
            .finish_non_exhaustive()
    }
}

impl GatewayChat {
    fn from_options(model: &str, api_base: &str, options: &ProviderOptions) -> MemoryResult<Self> {
        let mut endpoint = JsonEndpoint::new(
            api_base,
            ErrorTable::Gateway,
            PROVIDER,
            options.timeout.unwrap_or(DEFAULT_TIMEOUT),
        )?;
        if let Some(key) = &options.api_key {
            endpoint.set_header("authorization", &format!("Bearer {}", key.expose()), true)?;
        }
        if let Some(max_retries) = options.max_retries {
            endpoint.retry = RetryPolicy::with_max_retries(max_retries);
        }
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            return_raw: options.return_raw,
        })
    }
}

#[async_trait]
impl LlmProvider for GatewayChat {
    fn model(&self) -> &str {
        &self.model
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        let mut body = Map::new();
        body.insert("model".to_owned(), json!(self.model));
        body.insert("messages".to_owned(), json!(messages));
        body.insert("temperature".to_owned(), json!(options.temperature));
        if let Some(max_tokens) = options.max_tokens {
            body.insert("max_tokens".to_owned(), json!(max_tokens));
        }
        extend_common(&mut body, options);
        let reply = self
            .endpoint
            .post("/chat/completions", &Value::Object(body), options.timeout)
            .await?;
        let mut completion =
            ChatReply::parse(PROVIDER, reply, &self.model, self.return_raw)?.completion;
        // LiteLLM's usage translation carries no cached tokens.
        if let Some(usage) = completion.usage.as_mut() {
            usage.cached_tokens = 0;
        }
        Ok(completion)
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

#[async_trait]
impl StructuredExtractor for GatewayChat {
    /// Always schema-aligned extraction, as upstream.
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        crate::structured::schema_aligned_extract(self, messages, request).await
    }
}

fn api_base(options: &ProviderOptions) -> MemoryResult<&str> {
    options
        .api_base
        .as_deref()
        .ok_or_else(|| MemoryError::invalid("the gateway adapter needs api_base"))
}

/// Factory constructor for the gateway chat route.
pub(crate) fn chat_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    Ok(Arc::new(GatewayChat::from_options(
        model,
        api_base(options)?,
        options,
    )?))
}

/// Factory constructor for the gateway embedding route (upstream
/// `LiteLLMEmbeddingProvider`): dimensions from the explicit value, else the
/// table, else upstream's error; `dimensions` is never sent; batches of 100
/// sorted by `index`; no usage recording.
pub(crate) fn embedder_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    let dimensions = match options.dimensions {
        Some(dimensions) => dimensions,
        None => crate::defaults::lookup_embedding_dimensions(model)
            .ok_or_else(|| crate::defaults::unknown_dimensions_error(model))?,
    };
    let key = options.api_key.as_ref().map(|key| key.expose());
    let unrecorded = ProviderOptions {
        usage: None,
        ..options.clone()
    };
    let embedder = OpenAiEmbedder::gateway(api_base(options)?, key, model, dimensions)?
        .apply_options(&unrecorded);
    Ok(Arc::new(embedder))
}
