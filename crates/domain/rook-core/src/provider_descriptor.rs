//! The provider descriptor table — the single declarative source of what a
//! provider is.
//!
//! Provider identity, protocol, auth mechanism, base URL, wire paths,
//! canonical hosts, capability ceiling and model source are declared here and
//! nowhere else. Code that needs provider semantics consults the table; a
//! new provider is a table entry, not a new match arm.

use crate::model_capabilities::CapabilityState;

/// Upper bound of what a provider's protocol can express, declared as data.
/// Absence of evidence stays `CapabilityState::Unknown`; Tier-1 declarations
/// arrive with the unified catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub tools: CapabilityState,
    pub vision: CapabilityState,
    pub reasoning: CapabilityState,
    pub streaming: CapabilityState,
    pub context_tokens: Option<u64>,
}

/// The wire protocol a provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// OpenAI Chat Completions (`POST {base}/chat/completions`).
    OpenAiChat,
    /// Anthropic Messages (`POST {base}/v1/messages`).
    AnthropicMessages,
    /// Gemini GenerateContent (`POST {base}/v1beta/models/{model}:generateContent`).
    GeminiGenerateContent,
    /// Ollama native (`POST {base}/api/chat`).
    OllamaNative,
}

/// Concrete adapter implementation used by the composition root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderAdapter {
    OpenAi,
    OpenAiCompatible,
    AzureOpenAi,
    Anthropic,
    Ollama,
    OllamaCloud,
    Gemini,
}

/// How a connection's model list is established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelListing {
    /// Models come from the model catalog, keyed by descriptor id.
    Catalog,
    /// The connection declares its supported models explicitly.
    SupportedModels,
    /// The connection exposes a single deployment as its default model.
    Deployment,
}

/// How a connection's base URL is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointValidation {
    /// No endpoint of the provider's own; only the cloud-metadata guard applies.
    None,
    /// Generic OpenAI wire endpoint: user-supplied base URL, endpoint policy,
    /// and the protocol's single API format.
    OpenAiEndpointPolicy,
    /// Azure OpenAI resource endpoint (HTTPS, `*.openai.azure.com` or
    /// `*.services.ai.azure.com`, no query, no fragment).
    AzureHost,
}

/// Azure resource host suffixes accepted by the Azure endpoint policy.
pub const AZURE_OPENAI_HOST_SUFFIXES: &[&str] = &[".openai.azure.com", ".services.ai.azure.com"];
/// Path appended to a validated Azure resource endpoint before OpenAI wire paths.
pub const AZURE_OPENAI_API_PREFIX: &str = "/openai/v1";

/// OAuth 2.0 wire configuration, declared as data. `{tenant}` in an endpoint
/// template is substituted with the connection's tenant segment.
#[derive(Debug, Clone, Copy)]
pub struct OAuthConfig {
    pub scopes: &'static str,
    pub authorization_endpoint: &'static str,
    pub token_endpoint: &'static str,
    pub device_code_endpoint: Option<&'static str>,
    pub userinfo_endpoint: &'static str,
    /// Extra query parameters appended to the authorization URL.
    pub extra_authorize_params: &'static [(&'static str, &'static str)],
}

impl OAuthConfig {
    /// Substitute the `{tenant}` placeholder in an endpoint template.
    #[allow(clippy::literal_string_with_formatting_args)]
    pub fn resolve_endpoint(&self, template: &str, tenant: &str) -> String {
        template.replace("{tenant}", tenant)
    }
}

/// The authentication mechanism a provider expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    /// Static API key supplied by the user.
    ApiKey,
    /// OAuth 2.0 flow with refresh tokens.
    OAuth,
    /// A bearer token imported from elsewhere (no refresh flow).
    ImportedToken,
}

/// Functional category for catalog organization in the dashboard.
/// Controls section order and filter chips; `Compatible` appears first,
/// followed by `OAuth`, `IDE`, `ApiKey`, `Free`, `Local`, and `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCategory {
    Compatible,
    OAuth,
    IDE,
    ApiKey,
    Free,
    Local,
    Other,
}

impl ProviderCategory {
    /// Returns the display order for catalog sections.
    pub const fn order(self) -> u8 {
        match self {
            Self::Compatible => 0,
            Self::OAuth => 1,
            Self::IDE => 2,
            Self::ApiKey => 3,
            Self::Free => 4,
            Self::Local => 5,
            Self::Other => 6,
        }
    }

    /// Returns the kebab-case slug used by the frontend catalog.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::OAuth => "oauth",
            Self::IDE => "ide",
            Self::ApiKey => "api-key",
            Self::Free => "free",
            Self::Local => "local",
            Self::Other => "other",
        }
    }
}

/// Provider-specific quota schema used by a protocol adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuotaHeaderPolicy {
    #[default]
    OpenAi,
    Groq,
}

/// Provider-relative request paths, carried as data.
///
/// `{model}` in `chat` is a placeholder substituted by the protocol adapter.
#[derive(Debug, Clone, Copy)]
pub struct WirePaths {
    pub chat: &'static str,
    pub models: &'static str,
    pub health: &'static str,
}

/// Where a descriptor's model list comes from.
#[derive(Debug, Clone, Copy)]
pub enum ModelSource {
    /// Model ids declared inline with the descriptor.
    Static(&'static [&'static str]),
    /// The bundled `models-catalog` JSON, keyed by descriptor id.
    Catalog,
    /// Model discovery against the provider at runtime.
    Dynamic,
}

/// A declared provider.
#[derive(Debug, Clone, Copy)]
pub struct ProviderDescriptor {
    /// Human-readable label used by management clients.
    pub label: &'static str,
    /// Canonical persisted and serialized identity (kebab-case).
    pub id: &'static str,
    /// Legacy spellings accepted on read so pre-migration rows never fail.
    pub aliases: &'static [&'static str],
    /// Functional category for catalog organization (dashboard sections).
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub adapter: ProviderAdapter,
    pub auth: AuthKind,
    /// Explicit authentication kinds accepted by connections to this provider.
    pub accepted_auth_kinds: &'static [AuthKind],
    /// Human-readable name used in provider-facing errors.
    pub display_name: &'static str,
    /// Response quota schema for the protocol adapter.
    pub quota_header_policy: QuotaHeaderPolicy,
    /// Whether managed connections accept imported OAuth credentials.
    pub accepts_oauth_credentials: bool,
    /// Base URL used when the user does not override it.
    /// Empty means the provider has no truthful default: the user must
    /// supply one (`requires_base_url` is true).
    pub default_base_url: &'static str,
    /// True when a connection must supply its own base URL.
    pub requires_base_url: bool,
    /// How the provider's base URL is validated.
    pub endpoint_validation: EndpointValidation,
    /// How a connection's model list is established.
    pub model_listing: ModelListing,
    /// OAuth wire configuration; `None` for non-OAuth providers.
    pub oauth: Option<OAuthConfig>,
    pub paths: WirePaths,
    /// Base URLs the provider officially documents; used by the canonical
    /// URL quota gate.
    pub canonical_base_urls: &'static [&'static str],
    /// Upper bound of capabilities the protocol can express.
    pub capability_ceiling: Capabilities,
    pub models: ModelSource,
}

impl ProviderDescriptor {
    /// Whether `value` names this descriptor canonically or by alias.
    pub fn matches(&self, value: &str) -> bool {
        self.id.eq_ignore_ascii_case(value)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(value))
    }

    /// The identity serialized to clients and persisted to disk.
    pub const fn as_str(&self) -> &'static str {
        self.id
    }
}

/// Every declared provider. The fixed-size enumerations that used to live in
/// `all_provider_kinds`, `format_for` and the dashboard union were fan-out
/// copies of this table; iterate this instead.
pub const PROVIDER_DESCRIPTORS: &[ProviderDescriptor] = &[
    openai_compatible(),
    anthropic_compatible(),
    openai_codex(),
    openai(),
    anthropic(),
    gemini(),
    azure_openai(),
    groq(),
    xai(),
    mistral(),
    deepseek(),
    ollama(),
    ollama_cloud(),
    together(),
    fireworks(),
    cerebras(),
    openrouter(),
    nan(),
];

const fn openai_ceiling() -> Capabilities {
    Capabilities {
        tools: CapabilityState::Supported,
        vision: CapabilityState::Unsupported,
        reasoning: CapabilityState::Unsupported,
        streaming: CapabilityState::Supported,
        context_tokens: None,
    }
}

const fn limited_ceiling() -> Capabilities {
    Capabilities {
        tools: CapabilityState::Unsupported,
        vision: CapabilityState::Unsupported,
        reasoning: CapabilityState::Unsupported,
        streaming: CapabilityState::Supported,
        context_tokens: None,
    }
}

const fn non_streaming_ceiling() -> Capabilities {
    Capabilities {
        tools: CapabilityState::Unsupported,
        vision: CapabilityState::Unsupported,
        reasoning: CapabilityState::Unsupported,
        streaming: CapabilityState::Unsupported,
        context_tokens: None,
    }
}

const fn openai_paths() -> WirePaths {
    WirePaths {
        chat: "/chat/completions",
        models: "/models",
        health: "/models",
    }
}

const fn ollama_paths() -> WirePaths {
    WirePaths {
        chat: "/api/chat",
        models: "/api/tags",
        health: "/api/tags",
    }
}

/// Shorthand for OpenAI-compatible API Key providers that share the same
/// protocol, adapter, auth, quota, paths and capability ceiling.
/// Only id, label, display_name, base URL, canonical URLs, category and
/// models differ per provider.
const fn openai_api_key(
    id: &'static str,
    label: &'static str,
    display_name: &'static str,
    default_base_url: &'static str,
    canonical_base_urls: &'static [&'static str],
    category: ProviderCategory,
    models: ModelSource,
) -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: false,
        id,
        label,
        aliases: &[],
        category,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        display_name,
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        default_base_url,
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: openai_paths(),
        canonical_base_urls,
        capability_ceiling: openai_ceiling(),
        models,
    }
}

const fn openai() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "openai",
        label: "OpenAI",
        aliases: &[],
        category: ProviderCategory::ApiKey,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        display_name: "OpenAI",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        default_base_url: "https://api.openai.com/v1",
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: openai_paths(),
        canonical_base_urls: &["https://api.openai.com/v1", "https://api.openai.com"],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn openai_codex() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: false,
        id: "openai-codex",
        label: "OpenAI Codex",
        aliases: &[],
        category: ProviderCategory::OAuth,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::OpenAi,
        display_name: "OpenAI Codex",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "",
        requires_base_url: true,
        endpoint_validation: EndpointValidation::OpenAiEndpointPolicy,
        model_listing: ModelListing::SupportedModels,
        oauth: None,
        paths: openai_paths(),
        canonical_base_urls: &[],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Dynamic,
    }
}

const fn anthropic_compatible() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: false,
        id: "anthropic-compatible",
        label: "Anthropic Compatible",
        aliases: &[],
        category: ProviderCategory::Compatible,
        protocol: Protocol::AnthropicMessages,
        adapter: ProviderAdapter::OpenAiCompatible,
        display_name: "Anthropic-compatible",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "",
        requires_base_url: true,
        endpoint_validation: EndpointValidation::OpenAiEndpointPolicy,
        model_listing: ModelListing::SupportedModels,
        oauth: None,
        paths: WirePaths {
            chat: "/v1/messages",
            models: "/v1/models",
            health: "/v1/models",
        },
        canonical_base_urls: &[],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Dynamic,
    }
}

const fn openai_compatible() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: false,
        id: "openai-compatible",
        label: "OpenAI Compatible",
        aliases: &[],
        category: ProviderCategory::Compatible,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::OpenAiCompatible,
        display_name: "OpenAI-compatible",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "",
        requires_base_url: true,
        endpoint_validation: EndpointValidation::OpenAiEndpointPolicy,
        model_listing: ModelListing::SupportedModels,
        oauth: None,
        paths: openai_paths(),
        canonical_base_urls: &[],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Dynamic,
    }
}

const fn anthropic() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "anthropic",
        label: "Anthropic",
        aliases: &[],
        category: ProviderCategory::ApiKey,
        protocol: Protocol::AnthropicMessages,
        adapter: ProviderAdapter::Anthropic,
        display_name: "Anthropic",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "https://api.anthropic.com",
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: WirePaths {
            chat: "/v1/messages",
            models: "/v1/models",
            health: "/v1/models",
        },
        canonical_base_urls: &["https://api.anthropic.com"],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn ollama() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "ollama",
        label: "Ollama",
        aliases: &[],
        category: ProviderCategory::Local,
        protocol: Protocol::OllamaNative,
        adapter: ProviderAdapter::Ollama,
        display_name: "Ollama",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "http://localhost:11434",
        requires_base_url: true,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: ollama_paths(),
        // Ollama carries no quota capture; no URL is canonical.
        canonical_base_urls: &[],
        capability_ceiling: limited_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn ollama_cloud() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "ollama-cloud",
        label: "Ollama Cloud",
        // Pre-migration rows and serde output spelled it `ollamacloud`.
        aliases: &["ollamacloud"],
        category: ProviderCategory::ApiKey,
        protocol: Protocol::OllamaNative,
        adapter: ProviderAdapter::OllamaCloud,
        display_name: "Ollama Cloud",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::ImportedToken,
        accepted_auth_kinds: &[AuthKind::ImportedToken],
        default_base_url: "https://ollama.com",
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: ollama_paths(),
        canonical_base_urls: &["https://ollama.com"],
        capability_ceiling: limited_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn gemini() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "gemini",
        label: "Gemini",
        aliases: &[],
        category: ProviderCategory::ApiKey,
        protocol: Protocol::GeminiGenerateContent,
        adapter: ProviderAdapter::Gemini,
        display_name: "Google Gemini",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::OAuth,
        accepted_auth_kinds: &[AuthKind::ApiKey, AuthKind::OAuth],
        default_base_url: "https://generativelanguage.googleapis.com",
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: Some(OAuthConfig {
            scopes: "https://www.googleapis.com/auth/generative-language.retriever openid email",
            authorization_endpoint: "https://accounts.google.com/o/oauth2/v2/auth",
            token_endpoint: "https://oauth2.googleapis.com/token",
            device_code_endpoint: None,
            userinfo_endpoint: "https://openidconnect.googleapis.com/v1/userinfo",
            extra_authorize_params: &[("access_type", "offline"), ("prompt", "consent")],
        }),
        paths: WirePaths {
            chat: "/v1beta/models/{model}:generateContent",
            models: "/v1beta/models",
            health: "/v1beta/models",
        },
        // Gemini carries no quota capture; no URL is canonical.
        canonical_base_urls: &[],
        capability_ceiling: non_streaming_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn azure_openai() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "azure-openai",
        label: "Azure OpenAI",
        // Pre-migration rows and serde output spelled it `azureopenai`.
        aliases: &["azureopenai"],
        category: ProviderCategory::OAuth,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::AzureOpenAi,
        display_name: "Azure OpenAI",
        quota_header_policy: QuotaHeaderPolicy::OpenAi,
        auth: AuthKind::OAuth,
        accepted_auth_kinds: &[AuthKind::ApiKey, AuthKind::OAuth],
        default_base_url: "",
        requires_base_url: true,
        endpoint_validation: EndpointValidation::AzureHost,
        model_listing: ModelListing::Deployment,
        oauth: Some(OAuthConfig {
            scopes:
                "https://cognitiveservices.azure.com/.default offline_access openid profile email",
            authorization_endpoint:
                "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize",
            token_endpoint: "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token",
            device_code_endpoint: Some(
                "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode",
            ),
            userinfo_endpoint: "https://graph.microsoft.com/oidc/userinfo",
            extra_authorize_params: &[],
        }),
        paths: openai_paths(),
        canonical_base_urls: &[],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Dynamic,
    }
}

const fn groq() -> ProviderDescriptor {
    ProviderDescriptor {
        accepts_oauth_credentials: true,
        id: "groq",
        label: "Groq",
        aliases: &[],
        category: ProviderCategory::ApiKey,
        protocol: Protocol::OpenAiChat,
        adapter: ProviderAdapter::OpenAi,
        display_name: "Groq",
        quota_header_policy: QuotaHeaderPolicy::Groq,
        auth: AuthKind::ApiKey,
        accepted_auth_kinds: &[AuthKind::ApiKey],
        default_base_url: "https://api.groq.com/openai/v1",
        requires_base_url: false,
        endpoint_validation: EndpointValidation::None,
        model_listing: ModelListing::Catalog,
        oauth: None,
        paths: openai_paths(),
        canonical_base_urls: &["https://api.groq.com/openai/v1"],
        capability_ceiling: openai_ceiling(),
        models: ModelSource::Catalog,
    }
}

const fn xai() -> ProviderDescriptor {
    openai_api_key(
        "xai",
        "xAI",
        "xAI",
        "https://api.x.ai/v1",
        &["https://api.x.ai/v1"],
        ProviderCategory::ApiKey,
        ModelSource::Static(&["grok-2", "grok-2-mini"]),
    )
}

const fn mistral() -> ProviderDescriptor {
    openai_api_key(
        "mistral",
        "Mistral",
        "Mistral",
        "https://api.mistral.ai/v1",
        &["https://api.mistral.ai/v1"],
        ProviderCategory::ApiKey,
        ModelSource::Static(&[
            "mistral-large-latest",
            "mistral-small-latest",
            "codestral-latest",
        ]),
    )
}

const fn deepseek() -> ProviderDescriptor {
    openai_api_key(
        "deepseek",
        "DeepSeek",
        "DeepSeek",
        "https://api.deepseek.com/v1",
        &["https://api.deepseek.com/v1"],
        ProviderCategory::ApiKey,
        ModelSource::Static(&["deepseek-chat", "deepseek-reasoner"]),
    )
}

const fn together() -> ProviderDescriptor {
    openai_api_key(
        "together",
        "Together AI",
        "Together AI",
        "https://api.together.xyz/v1",
        &["https://api.together.xyz/v1"],
        ProviderCategory::Other,
        ModelSource::Static(&["meta-llama/Llama-3.3-70B-Instruct-Turbo"]),
    )
}

const fn fireworks() -> ProviderDescriptor {
    openai_api_key(
        "fireworks",
        "Fireworks AI",
        "Fireworks",
        "https://api.fireworks.ai/inference/v1",
        &["https://api.fireworks.ai/inference/v1"],
        ProviderCategory::Other,
        ModelSource::Static(&["accounts/fireworks/models/llama-v3p3-70b-instruct"]),
    )
}

const fn cerebras() -> ProviderDescriptor {
    openai_api_key(
        "cerebras",
        "Cerebras",
        "Cerebras",
        "https://api.cerebras.ai/v1",
        &["https://api.cerebras.ai/v1"],
        ProviderCategory::Other,
        ModelSource::Static(&["llama3.1-8b", "llama-3.3-70b"]),
    )
}

const fn openrouter() -> ProviderDescriptor {
    openai_api_key(
        "openrouter",
        "OpenRouter",
        "OpenRouter",
        "https://openrouter.ai/api/v1",
        &["https://openrouter.ai/api/v1"],
        ProviderCategory::Other,
        ModelSource::Static(&["openai/gpt-4o", "anthropic/claude-sonnet-4"]),
    )
}

const fn nan() -> ProviderDescriptor {
    openai_api_key(
        "nan",
        "NAN",
        "Nan",
        "https://api.nan.builders/v1",
        &["https://api.nan.builders/v1"],
        ProviderCategory::Other,
        ModelSource::Static(&[
            "deepseek-v4-flash",
            "glm5.3",
            "glm5.3-flash",
            "qwen3.8-flash",
            "qwen3.6",
            "mimo-v2.6-flash",
            "gemma4",
        ]),
    )
}

/// Resolve a canonical or legacy provider id to its descriptor.
pub fn descriptor_for(value: &str) -> Option<&'static ProviderDescriptor> {
    PROVIDER_DESCRIPTORS.iter().find(|d| d.matches(value))
}

/// Resolve by exact canonical id.
pub fn descriptor_by_id(id: &str) -> Option<&'static ProviderDescriptor> {
    PROVIDER_DESCRIPTORS.iter().find(|d| d.id == id)
}

/// The canonical ids in table order — the single provider set every
/// enumeration site (quota view, `/v1/models`, dashboard catalog) must
/// derive from.
pub fn provider_ids() -> impl Iterator<Item = &'static str> {
    PROVIDER_DESCRIPTORS.iter().map(|d| d.id)
}

fn normalize_url_for_match(raw: &str) -> Option<(String, String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (scheme, rest) = trimmed.split_once("://")?;
    if rest.contains(['@', '?', '#']) {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return None;
    }
    let mut norm_path = path;
    while norm_path.len() > 1 && norm_path.ends_with('/') {
        norm_path = &norm_path[..norm_path.len() - 1];
    }
    if norm_path == "/" {
        norm_path = "";
    }
    Some((
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase(),
        norm_path.to_ascii_lowercase(),
    ))
}

/// Returns `true` when `base_url_override` points to the provider's built-in
/// canonical or default endpoint rather than a user-supplied custom URL.
///
/// Unlike quota-header canonical matching (which intentionally excludes
/// providers with `canonical_base_urls: &[]` such as Gemini), this also
/// recognizes `descriptor.default_base_url` so built-in providers using their
/// vendor default work without operator `EndpointPolicy` grants.
pub fn is_canonical_or_default_base_url(
    descriptor: &ProviderDescriptor,
    base_url_override: Option<&str>,
) -> bool {
    let Some(raw) = base_url_override else {
        return !descriptor.requires_base_url && !descriptor.default_base_url.is_empty();
    };
    let Some(candidate) = normalize_url_for_match(raw) else {
        return false;
    };
    let default_iter = (!descriptor.default_base_url.is_empty())
        .then_some(descriptor.default_base_url)
        .into_iter();
    descriptor
        .canonical_base_urls
        .iter()
        .copied()
        .chain(default_iter)
        .filter_map(normalize_url_for_match)
        .any(|expected| candidate == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_order_and_slugs() {
        let categories = [
            (ProviderCategory::Compatible, 0, "compatible"),
            (ProviderCategory::OAuth, 1, "oauth"),
            (ProviderCategory::IDE, 2, "ide"),
            (ProviderCategory::ApiKey, 3, "api-key"),
            (ProviderCategory::Free, 4, "free"),
            (ProviderCategory::Local, 5, "local"),
            (ProviderCategory::Other, 6, "other"),
        ];
        for (cat, expected_order, expected_slug) in categories {
            assert_eq!(cat.order(), expected_order);
            assert_eq!(cat.as_str(), expected_slug);
        }
    }

    #[test]
    fn oauth_config_resolve_endpoint() {
        let cfg = OAuthConfig {
            scopes: "read",
            authorization_endpoint: "https://auth.example.com/{tenant}/auth",
            token_endpoint: "https://auth.example.com/{tenant}/token",
            device_code_endpoint: None,
            userinfo_endpoint: "https://auth.example.com/{tenant}/userinfo",
            extra_authorize_params: &[],
        };
        assert_eq!(
            cfg.resolve_endpoint(cfg.authorization_endpoint, "my-tenant"),
            "https://auth.example.com/my-tenant/auth"
        );
    }

    #[test]
    fn all_descriptor_constructor_functions() {
        let descriptors = [
            openai(),
            openai_codex(),
            anthropic_compatible(),
            openai_compatible(),
            anthropic(),
            ollama(),
            ollama_cloud(),
            gemini(),
            azure_openai(),
            groq(),
            xai(),
            mistral(),
            deepseek(),
            together(),
            fireworks(),
            cerebras(),
            openrouter(),
            nan(),
        ];
        for desc in descriptors {
            assert!(!desc.as_str().is_empty());
            assert!(desc.matches(desc.id));
            assert!(desc.matches(&desc.id.to_uppercase()));
            assert!(!desc.matches("nonexistent_unknown_provider_id"));
        }
        let limited = limited_ceiling();
        assert_eq!(limited.tools, CapabilityState::Unsupported);
        let non_streaming = non_streaming_ceiling();
        assert_eq!(non_streaming.streaming, CapabilityState::Unsupported);

        let ids: Vec<&str> = provider_ids().collect();
        assert_eq!(ids.len(), 18);
        assert!(ids.contains(&"openai"));
    }

    #[test]
    fn canonical_or_default_base_url_classification() {
        let openai = descriptor_by_id("openai").unwrap();
        let anthropic = descriptor_by_id("anthropic").unwrap();
        let gemini = descriptor_by_id("gemini").unwrap();
        let openai_compat = descriptor_by_id("openai-compatible").unwrap();
        let anthropic_compat = descriptor_by_id("anthropic-compatible").unwrap();

        assert!(is_canonical_or_default_base_url(openai, None));
        assert!(is_canonical_or_default_base_url(
            openai,
            Some("https://api.openai.com/v1")
        ));
        assert!(is_canonical_or_default_base_url(
            openai,
            Some("https://api.openai.com/")
        ));
        assert!(is_canonical_or_default_base_url(
            openai,
            Some("  https://API.OPENAI.COM/V1/  ")
        ));
        assert!(!is_canonical_or_default_base_url(
            openai,
            Some("http://api.openai.com/v1")
        ));
        assert!(!is_canonical_or_default_base_url(
            openai,
            Some("https://api.openai.com:8443/v1")
        ));
        assert!(!is_canonical_or_default_base_url(
            openai,
            Some("http://127.0.0.1:8080")
        ));

        assert!(is_canonical_or_default_base_url(anthropic, None));
        assert!(is_canonical_or_default_base_url(
            anthropic,
            Some("https://api.anthropic.com")
        ));
        assert!(!is_canonical_or_default_base_url(
            anthropic,
            Some("https://api.anthropic.com/v1")
        ));

        assert!(is_canonical_or_default_base_url(gemini, None));
        assert!(is_canonical_or_default_base_url(
            gemini,
            Some("https://generativelanguage.googleapis.com")
        ));
        assert!(is_canonical_or_default_base_url(
            gemini,
            Some("https://generativelanguage.googleapis.com/")
        ));
        assert!(!is_canonical_or_default_base_url(
            gemini,
            Some("http://generativelanguage.googleapis.com")
        ));
        assert!(!is_canonical_or_default_base_url(
            gemini,
            Some("http://127.0.0.1:8080")
        ));

        assert!(!is_canonical_or_default_base_url(openai_compat, None));
        assert!(!is_canonical_or_default_base_url(
            openai_compat,
            Some("https://api.openai.com/v1")
        ));
        assert!(!is_canonical_or_default_base_url(anthropic_compat, None));
        assert!(!is_canonical_or_default_base_url(
            anthropic_compat,
            Some("https://api.anthropic.com")
        ));
    }
}
