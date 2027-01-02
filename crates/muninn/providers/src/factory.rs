//! Provider factory (`llm/factory.py:from_provider`).
//!
//! [`resolve_route`] applies upstream's routing rules without I/O;
//! [`from_provider`] builds the adapter. Options are a typed struct, so an
//! unknown option is a compile error and an invalid kind is not
//! representable (upstream `TypeError` and `ValueError`). A native provider
//! compiled out names its cargo feature instead of upstream's `pip install`
//! hint; the gateway route needs an explicit `api_base` because Muninn has
//! no LiteLLM library.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use muninn_core::llm::{LlmProvider, StructuredExtractor};
use muninn_core::ports::Embedder;
use muninn_core::secret::Secret;
use muninn_core::usage::UsageLedger;
use muninn_core::{MemoryError, MemoryResult};

/// What the caller asks the factory for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Llm,
    Embedding,
}

impl ProviderKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Embedding => "embedding",
        }
    }
}

/// Adapter options (upstream's `**kwargs`). Fields an adapter does not use
/// are ignored. Keys are [`Secret`]s; AWS keys are deliberately absent
/// (credentials come only from the AWS default chain).
#[derive(Debug, Clone, Default)]
pub struct ProviderOptions {
    pub api_key: Option<Secret>,
    /// OpenAI-compatible base URL; required by the gateway route.
    pub api_base: Option<String>,
    pub organization: Option<String>,
    pub timeout: Option<Duration>,
    /// HTTP retries of the OpenAI, Anthropic and gateway adapters (default
    /// 3; 0 disables).
    pub max_retries: Option<u32>,
    pub return_raw: bool,
    pub cache_system: bool,
    pub default_max_tokens: Option<u32>,
    pub dimensions: Option<usize>,
    pub output_dimensionality: Option<usize>,
    pub batch_size: Option<usize>,
    pub aws_region: Option<String>,
    pub aws_profile: Option<String>,
    pub project_id: Option<String>,
    pub location: Option<String>,
    pub task_type: Option<String>,
    pub bundle_path: Option<PathBuf>,
    pub bundle_id: Option<String>,
    pub device: Option<String>,
    /// The client's usage ledger; only OpenAI adapters record.
    pub usage: Option<Arc<UsageLedger>>,
}

/// A native adapter family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeProvider {
    OpenAi,
    Anthropic,
    Bedrock,
    VertexAi,
    SentenceTransformers,
}

impl NativeProvider {
    /// The cargo feature that compiles the adapter in, if it is optional.
    const fn feature(self) -> Option<&'static str> {
        match self {
            Self::OpenAi | Self::Anthropic => None,
            Self::Bedrock => Some("bedrock"),
            Self::VertexAi => Some("vertex"),
            Self::SentenceTransformers => Some("local-bert"),
        }
    }

    const fn compiled_in(self) -> bool {
        match self {
            Self::OpenAi | Self::Anthropic => true,
            Self::Bedrock => cfg!(feature = "bedrock"),
            Self::VertexAi => cfg!(feature = "vertex"),
            Self::SentenceTransformers => cfg!(feature = "local-bert"),
        }
    }
}

/// Where a model id goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteTarget {
    Native(NativeProvider),
    /// The OpenAI-compatible gateway adapter (upstream LiteLLM).
    Gateway,
}

/// A resolved model id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Provider prefix after defaulting (`openai`, `sentence-transformers`…).
    pub prefix: String,
    /// The model id the adapter receives (bare names gain `openai/`).
    pub model: String,
    pub target: RouteTarget,
    /// `instructor/`: only a structured extractor is built.
    pub structured_only: bool,
}

/// The adapter [`from_provider`] built.
#[derive(Clone)]
pub enum Resolved {
    Llm(Arc<dyn LlmProvider>),
    Structured(Arc<dyn StructuredExtractor>),
    Embedding(Arc<dyn Embedder>),
}

impl fmt::Debug for Resolved {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Llm(provider) => formatter
                .debug_tuple("Llm")
                .field(&provider.model())
                .finish(),
            Self::Structured(_) => formatter.write_str("Structured"),
            Self::Embedding(embedder) => formatter
                .debug_tuple("Embedding")
                .field(&embedder.model())
                .finish(),
        }
    }
}

const INSTRUCTOR_PREFIX: &str = "instructor/";

/// Prefixes that are providers, never Hugging Face organizations.
const KNOWN_PROVIDER_PREFIXES: [&str; 19] = [
    "openai",
    "anthropic",
    "bedrock",
    "vertex_ai",
    "gemini",
    "azure",
    "cohere",
    "mistral",
    "groq",
    "together_ai",
    "ollama",
    "openrouter",
    "voyage",
    "deepseek",
    "fireworks_ai",
    "perplexity",
    "replicate",
    "anyscale",
    "palm",
];

fn looks_like_huggingface_id(model: &str) -> bool {
    model
        .split_once('/')
        .is_some_and(|(prefix, _)| !KNOWN_PROVIDER_PREFIXES.contains(&prefix))
}

fn native_for(prefix: &str, kind: ProviderKind) -> Option<NativeProvider> {
    match (kind, prefix) {
        (_, "openai") => Some(NativeProvider::OpenAi),
        (_, "bedrock") => Some(NativeProvider::Bedrock),
        (_, "vertex_ai") => Some(NativeProvider::VertexAi),
        (ProviderKind::Llm, "anthropic") => Some(NativeProvider::Anthropic),
        (ProviderKind::Embedding, "sentence-transformers") => {
            Some(NativeProvider::SentenceTransformers)
        }
        _ => None,
    }
}

/// Resolve a model id without I/O (upstream §8 steps 1-4 plus
/// `instructor/`).
pub fn resolve_route(model: &str, kind: ProviderKind, prefer_litellm: bool) -> Route {
    if kind == ProviderKind::Llm {
        if let Some(rest) = model.strip_prefix(INSTRUCTOR_PREFIX) {
            return Route {
                structured_only: true,
                ..resolve_route(rest, kind, prefer_litellm)
            };
        }
    }
    let (prefix, model) = match model.split_once('/') {
        None => match kind {
            ProviderKind::Llm => ("openai".to_owned(), format!("openai/{model}")),
            ProviderKind::Embedding
                if model.starts_with("text-embedding-") || model.starts_with("embedding-") =>
            {
                ("openai".to_owned(), format!("openai/{model}"))
            }
            ProviderKind::Embedding => ("sentence-transformers".to_owned(), model.to_owned()),
        },
        Some(_) if kind == ProviderKind::Embedding && looks_like_huggingface_id(model) => {
            ("sentence-transformers".to_owned(), model.to_owned())
        }
        Some((prefix, _)) => (prefix.to_owned(), model.to_owned()),
    };
    let target = native_for(&prefix, kind)
        .filter(|_| !prefer_litellm)
        .map_or(RouteTarget::Gateway, RouteTarget::Native);
    Route {
        prefix,
        model,
        target,
        structured_only: false,
    }
}

/// Build the adapter for `model` (`from_provider`).
///
/// A native adapter is used when its route applies and it is compiled in;
/// otherwise the gateway adapter is used when `options.api_base` is set.
///
/// # Errors
///
/// `InvalidInput` when no route is available (the message names the cargo
/// feature of a compiled-out native adapter and `api_base`), or the
/// adapter's own construction error.
pub async fn from_provider(
    model: &str,
    kind: ProviderKind,
    prefer_litellm: bool,
    options: ProviderOptions,
) -> MemoryResult<Resolved> {
    let route = resolve_route(model, kind, prefer_litellm);
    if route.structured_only {
        let inner = build(&route, ProviderKind::Llm, &options).await?;
        let Resolved::Llm(inner) = inner else {
            return Err(MemoryError::invalid(
                "instructor/ needs an LLM provider to wrap",
            ));
        };
        tracing::debug!(model = %route.model, "from_provider: routing to InstructorProvider");
        return crate::instructor::from_options(inner).map(Resolved::Structured);
    }
    build(&route, kind, &options).await
}

async fn build(
    route: &Route,
    kind: ProviderKind,
    options: &ProviderOptions,
) -> MemoryResult<Resolved> {
    let model = route.model.as_str();
    if let RouteTarget::Native(native) = route.target {
        if native.compiled_in() {
            tracing::debug!(model, adapter = ?native, "from_provider: routing to native adapter");
            return build_native(native, kind, model, options).await;
        }
    }
    if options.api_base.is_some() {
        tracing::debug!(model, "from_provider: routing to the gateway adapter");
        return match kind {
            ProviderKind::Llm => {
                crate::litellm::chat_from_options(model, options).map(Resolved::Llm)
            }
            ProviderKind::Embedding => {
                crate::litellm::embedder_from_options(model, options).map(Resolved::Embedding)
            }
        };
    }
    Err(no_adapter(route, kind))
}

fn no_adapter(route: &Route, kind: ProviderKind) -> MemoryError {
    let mut lines = vec![
        format!(
            "No {} adapter available for provider '{}'.",
            kind.name(),
            route.prefix
        ),
        String::new(),
        "Use one of the following:".to_owned(),
    ];
    if let RouteTarget::Native(native) = route.target {
        if let Some(feature) = native.feature() {
            lines.push(format!(
                "  enable the `{feature}` cargo feature of muninn-providers, muninn-sdk or the \
                 muninn binary  # native adapter"
            ));
        }
    }
    let base_url = match kind {
        ProviderKind::Llm => "NAM_LLM__BASE_URL",
        ProviderKind::Embedding => "NAM_EMBEDDING__BASE_URL or --embedding-base-url",
    };
    lines.push(format!(
        "  set api_base ({base_url}) to an OpenAI-compatible gateway (LiteLLM proxy, Rook, \
         Ollama)  # universal adapter"
    ));
    MemoryError::invalid(lines.join("\n"))
}

async fn build_native(
    native: NativeProvider,
    kind: ProviderKind,
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Resolved> {
    match (native, kind) {
        (NativeProvider::OpenAi, ProviderKind::Llm) => {
            crate::llm::from_options(model, options).map(Resolved::Llm)
        }
        (NativeProvider::OpenAi, ProviderKind::Embedding) => {
            crate::embeddings::OpenAiEmbedder::from_options(model, options)
                .map(|embedder| Resolved::Embedding(Arc::new(embedder)))
        }
        (NativeProvider::Anthropic, ProviderKind::Llm) => {
            crate::anthropic::from_options(model, options).map(Resolved::Llm)
        }
        #[cfg(feature = "bedrock")]
        (NativeProvider::Bedrock, ProviderKind::Llm) => {
            crate::bedrock::chat_from_options(model, options)
                .await
                .map(Resolved::Llm)
        }
        #[cfg(feature = "bedrock")]
        (NativeProvider::Bedrock, ProviderKind::Embedding) => {
            crate::bedrock::embedder_from_options(model, options)
                .await
                .map(Resolved::Embedding)
        }
        #[cfg(feature = "vertex")]
        (NativeProvider::VertexAi, ProviderKind::Llm) => {
            crate::vertex::chat_from_options(model, options).map(Resolved::Llm)
        }
        #[cfg(feature = "vertex")]
        (NativeProvider::VertexAi, ProviderKind::Embedding) => {
            crate::vertex::embedder_from_options(model, options).map(Resolved::Embedding)
        }
        #[cfg(feature = "local-bert")]
        (NativeProvider::SentenceTransformers, ProviderKind::Embedding) => {
            crate::local_bert::embedder_from_options(model, options).map(Resolved::Embedding)
        }
        _ => Err(MemoryError::invalid(format!(
            "no native {} adapter for '{model}'",
            kind.name()
        ))),
    }
}
