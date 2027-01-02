//! Typed settings, equivalent to upstream `MemorySettings` where Muninn can
//! honor them.
//!
//! Every key upstream 0.9.0 accepts falls into one of three classes:
//!
//! - honored: it is read into a field below;
//! - not implemented: it fails with [`SdkError::NotImplemented`] naming the
//!   epic that will deliver it, so a setting is never silently ignored;
//! - unknown: it fails with [`SdkError::Configuration`], like upstream
//!   `extra="forbid"`.
//!
//! Error messages name the variable or path, never the value, so secrets do
//! not leak through them.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use muninn_core::config::{ExtractionConfig, ResolutionConfig, ResolverStrategy};
use muninn_core::enrichment::{
    ApiKey, EnrichmentConfig, EnrichmentProviderKind, GeocodingConfig, GeocodingProviderKind,
};
use muninn_providers::defaults::{
    vertex_native_dimensions, vertex_retired_message, VERTEX_DEFAULT_EMBEDDING_MODEL,
    VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY,
};
use serde_json::Value;

use crate::{SdkError, SdkResult, Secret};

/// Environment prefix shared with upstream and the `muninn` binary.
pub const ENV_PREFIX: &str = "NAM_";
/// Separator between section and field in variable names.
pub const ENV_NESTED_DELIMITER: &str = "__";

/// Where memory is stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend {
    /// Direct Neo4j over Bolt.
    #[default]
    Bolt,
}

impl Backend {
    /// The upstream name of the backend.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bolt => "bolt",
        }
    }
}

/// Which embedder turns text into vectors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmbeddingProvider {
    /// OpenAI-compatible `/embeddings` endpoint (OpenAI, Rook, Ollama...).
    #[default]
    OpenAi,
    /// Deterministic hash vectors; no semantics. For tests.
    Hash,
    /// Local verified MiniLM bundle; needs the `minilm-cpu` feature.
    MiniLm,
    /// No embeddings; semantic search returns nothing.
    None,
    /// Amazon Bedrock; needs the `bedrock` feature. Credentials come from
    /// the AWS default chain.
    Bedrock,
    /// Google Vertex AI; needs the `vertex` feature. Credentials come from
    /// Application Default Credentials.
    VertexAi,
    /// A verified local BERT sentence-transformers bundle; needs the
    /// `local-bert` feature. Nothing is downloaded.
    SentenceTransformers,
}

/// Which LLM serves extraction (`LLMProvider`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LlmProvider {
    #[default]
    OpenAi,
    Anthropic,
    /// The model id is used verbatim (`provider/model`), or the caller
    /// passes a provider to `MemoryClientBuilder::llm`.
    Custom,
    /// No LLM.
    None,
}

impl LlmProvider {
    /// The upstream name, which is also the `from_provider` prefix.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Custom => "custom",
            Self::None => "none",
        }
    }
}

/// Default LLM model (`LLMConfig.model`).
pub const DEFAULT_LLM_MODEL: &str = "gpt-4o-mini";
/// Default LLM token budget (`LLMConfig.max_tokens`).
pub const DEFAULT_LLM_MAX_TOKENS: u32 = 4096;

/// LLM provider (`llm` section, upstream `LLMConfig`), plus the `llm`
/// shorthand and the Muninn `base_url` and `max_retries`.
///
/// As upstream, `temperature` and `max_tokens` are validated and kept but
/// only the model and key reach the provider factory.
#[derive(Clone, PartialEq)]
pub struct LlmSettings {
    pub provider: LlmProvider,
    pub model: String,
    pub api_key: Option<Secret>,
    /// `[0, 2]`, default 0.
    pub temperature: f64,
    /// At least 1, default 4096.
    pub max_tokens: u32,
    /// OpenAI-compatible base URL (gateway, Rook, Ollama); the gateway route
    /// needs it. Kept out of `Debug` because user-info may contain credentials.
    pub base_url: Option<String>,
    /// HTTP retries of the OpenAI, Anthropic and gateway adapters (default
    /// 3; 0 disables).
    pub max_retries: Option<u32>,
    /// Google Cloud project for Vertex AI.
    pub project_id: Option<String>,
    /// Google Cloud region for Vertex AI.
    pub location: Option<String>,
    /// A `provider/model` string (`NAM_LLM`); wins over `provider` and
    /// `model`.
    pub shorthand: Option<String>,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            provider: LlmProvider::OpenAi,
            model: DEFAULT_LLM_MODEL.to_owned(),
            api_key: None,
            temperature: 0.0,
            max_tokens: DEFAULT_LLM_MAX_TOKENS,
            base_url: None,
            max_retries: None,
            project_id: None,
            location: None,
            shorthand: None,
        }
    }
}

impl std::fmt::Debug for LlmSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LlmSettings")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("api_key", &self.api_key)
            .field("temperature", &self.temperature)
            .field("max_tokens", &self.max_tokens)
            .field("base_url", &self.base_url.as_ref().map(|_| "[REDACTED]"))
            .field("max_retries", &self.max_retries)
            .field("project_id", &self.project_id)
            .field("location", &self.location)
            .field("shorthand", &self.shorthand)
            .finish()
    }
}

impl LlmSettings {
    /// The `from_provider` model id: the shorthand, else `model` when the
    /// provider is `custom` or the model already has a `/`, else
    /// `{provider}/{model}` (upstream `_resolve_llm_provider`).
    pub fn model_id(&self) -> String {
        if let Some(shorthand) = &self.shorthand {
            return shorthand.clone();
        }
        if self.provider == LlmProvider::Custom || self.model.contains('/') {
            self.model.clone()
        } else {
            format!("{}/{}", self.provider.as_str(), self.model)
        }
    }

    /// The same settings with `model` as the model (`extraction.llm_model`).
    /// A bare model keeps the provider prefix of the shorthand.
    #[must_use]
    pub fn with_model(&self, model: &str) -> Self {
        let mut settings = self.clone();
        if let Some(shorthand) = &settings.shorthand {
            let model_id = if model.contains('/') {
                model.to_owned()
            } else if let Some((prefix, _)) = shorthand.split_once('/') {
                format!("{prefix}/{model}")
            } else {
                model.to_owned()
            };
            settings.model = model_id.clone();
            settings.shorthand = Some(model_id);
        } else {
            settings.model = model.to_owned();
        }
        settings
    }
}

/// Neo4j connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Neo4jSettings {
    pub uri: String,
    pub username: String,
    pub password: Secret,
    /// `None` uses the server's default database.
    pub database: Option<String>,
    pub max_connection_pool_size: usize,
}

impl Default for Neo4jSettings {
    fn default() -> Self {
        Self {
            uri: "bolt://localhost:7687".to_owned(),
            username: "neo4j".to_owned(),
            password: Secret::default(),
            database: None,
            max_connection_pool_size: 16,
        }
    }
}

/// Embedding provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddingSettings {
    pub provider: EmbeddingProvider,
    pub model: String,
    pub dimensions: usize,
    pub api_key: Option<Secret>,
    pub base_url: String,
    /// Immutable model and preprocessing identity; required for remote providers.
    pub identity: Option<String>,
    /// Existing local MiniLM or BERT bundle; never downloaded implicitly.
    pub bundle_path: Option<PathBuf>,
    pub bundle_id: Option<String>,
    /// Texts per request; `None` keeps the adapter's default.
    pub batch_size: Option<usize>,
    /// Sentence-transformers device; only `cpu` is supported.
    pub device: Option<String>,
    /// Vertex AI project (required for `vertex_ai`).
    pub project_id: Option<String>,
    /// Vertex AI location (default `us-central1`).
    pub location: Option<String>,
    /// Vertex AI task type (default `RETRIEVAL_DOCUMENT`).
    pub task_type: Option<String>,
    /// Vertex AI truncation target.
    pub output_dimensionality: Option<usize>,
    /// Bedrock region; the AWS default chain otherwise.
    pub aws_region: Option<String>,
    /// AWS shared-config profile for Bedrock.
    pub aws_profile: Option<String>,
    /// HTTP retries of the OpenAI and gateway embedders (default 3).
    pub max_retries: Option<u32>,
    /// A `provider/model` string (`NAM_EMBEDDING`) resolved through
    /// `from_provider`; wins over `provider` and `model`, while the other
    /// fields still apply.
    pub shorthand: Option<String>,
}

/// Default embedding model (`EmbeddingConfig.model`).
pub const DEFAULT_EMBEDDING_MODEL: &str = "text-embedding-3-small";

impl Default for EmbeddingSettings {
    fn default() -> Self {
        Self {
            provider: EmbeddingProvider::OpenAi,
            model: DEFAULT_EMBEDDING_MODEL.to_owned(),
            dimensions: 1536,
            api_key: None,
            base_url: "https://api.openai.com/v1".to_owned(),
            identity: None,
            bundle_path: None,
            bundle_id: None,
            batch_size: None,
            device: None,
            project_id: None,
            location: None,
            task_type: None,
            output_dimensionality: None,
            aws_region: None,
            aws_profile: None,
            max_retries: None,
            shorthand: None,
        }
    }
}

/// Memory behavior.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryConfig {
    /// Require `user_identifier` on writes.
    pub multi_tenant: bool,
}

/// Default deadline of one spaCy sidecar request.
pub const DEFAULT_SPACY_TIMEOUT: Duration = Duration::from_secs(10);
/// Default deadline of one GLiNER2 sidecar request (model inference).
pub const DEFAULT_GLINER_TIMEOUT: Duration = Duration::from_secs(60);

/// Entity extraction (`extraction` section).
///
/// `config` holds the upstream `ExtractionConfig` fields Muninn honors. The
/// spaCy and GLiNER2 models run in loopback sidecars, so the endpoints and
/// timeouts are Muninn additions; a stage without an endpoint is not built,
/// which keeps both off by default.
#[derive(Clone, PartialEq)]
pub struct ExtractionSettings {
    pub config: ExtractionConfig,
    /// Model of the LLM extraction stage (upstream `llm_model`); `None`
    /// keeps the `llm` section's model.
    pub llm_model: Option<String>,
    /// spaCy sidecar `POST /extract` URL (`dev/muninn/spacy_service.py`).
    pub spacy_endpoint: Option<String>,
    pub spacy_timeout: Duration,
    /// GLiNER2 sidecar base URL (`dev/muninn/gliner_service.py`).
    pub gliner_endpoint: Option<String>,
    pub gliner_timeout: Duration,
}

impl Default for ExtractionSettings {
    fn default() -> Self {
        Self {
            config: ExtractionConfig::default(),
            llm_model: None,
            spacy_endpoint: None,
            spacy_timeout: DEFAULT_SPACY_TIMEOUT,
            gliner_endpoint: None,
            gliner_timeout: DEFAULT_GLINER_TIMEOUT,
        }
    }
}

impl ExtractionSettings {
    /// Whether the configured extractor has an LLM stage: the `llm` type, or
    /// a pipeline with the LLM fallback on.
    pub fn needs_llm(&self) -> bool {
        match self.config.extractor_type {
            muninn_core::config::ExtractorType::Llm => true,
            muninn_core::config::ExtractorType::Pipeline => self.config.enable_llm_fallback,
            _ => false,
        }
    }
}

impl std::fmt::Debug for ExtractionSettings {
    /// Endpoints print only whether they are set: a URL can carry
    /// credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |endpoint: &Option<String>| endpoint.as_ref().map(|_| "***");
        f.debug_struct("ExtractionSettings")
            .field("config", &self.config)
            .field("llm_model", &self.llm_model)
            .field("spacy_endpoint", &set(&self.spacy_endpoint))
            .field("spacy_timeout", &self.spacy_timeout)
            .field("gliner_endpoint", &set(&self.gliner_endpoint))
            .field("gliner_timeout", &self.gliner_timeout)
            .finish()
    }
}

/// Entity enrichment (`enrichment` section, upstream `EnrichmentConfig`).
///
/// `config` holds every upstream field except the Diffbot key, which lives in
/// [`Secret`] so it never prints; [`EnrichmentSettings::core_config`] joins
/// them for the provider factories. Disabled by default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnrichmentSettings {
    pub config: EnrichmentConfig,
    pub diffbot_api_key: Option<Secret>,
}

impl EnrichmentSettings {
    /// The upstream configuration with the Diffbot key, if set.
    pub fn core_config(&self) -> EnrichmentConfig {
        let mut config = self.config.clone();
        if let Some(key) = &self.diffbot_api_key {
            config.diffbot_api_key = ApiKey::new(key.expose());
        }
        config
    }
}

/// Geocoding of `LOCATION` entities (`geocoding` section, upstream
/// `GeocodingConfig`). The API key lives in [`Secret`]; disabled by default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeocodingSettings {
    pub config: GeocodingConfig,
    pub api_key: Option<Secret>,
}

impl GeocodingSettings {
    /// The upstream configuration with the API key, if set.
    pub fn core_config(&self) -> GeocodingConfig {
        let mut config = self.config.clone();
        if let Some(key) = &self.api_key {
            config.api_key = ApiKey::new(key.expose());
        }
        config
    }
}

/// Entity resolution (`resolution` section, upstream `ResolutionConfig`).
///
/// On by default, as upstream: `connect` wires the ontology-aware resolver
/// unless `strategy` is `none`. Only `composite` and `none` are honored; the
/// single-strategy resolvers (`exact`, `fuzzy`, `semantic`) fail with
/// [`SdkError::NotImplemented`]. As on upstream's Bolt backend,
/// `exact_threshold`, `fuzzy_threshold`, `semantic_threshold` and
/// `fuzzy_scorer` are read and kept but do not change the composite
/// resolver's scoring.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolutionSettings {
    pub config: ResolutionConfig,
}

impl ResolutionSettings {
    /// The resolver configuration `connect` wires, or `None` with strategy
    /// `none`.
    ///
    /// # Errors
    ///
    /// [`SdkError::NotImplemented`] for a single-strategy resolver and
    /// [`SdkError::Configuration`] when the review band is above the
    /// auto-merge line.
    pub fn resolver_config(&self) -> SdkResult<Option<ResolutionConfig>> {
        supported_strategy(self.config.strategy, "resolution.strategy")?;
        if self.config.review_threshold > self.config.auto_merge_threshold {
            return Err(SdkError::Configuration(
                "resolution.review_threshold must be <= resolution.auto_merge_threshold".to_owned(),
            ));
        }
        Ok((self.config.strategy != ResolverStrategy::None).then(|| self.config.clone()))
    }
}

/// `composite` and `none` are wired; the others fail by name.
fn supported_strategy(strategy: ResolverStrategy, name: &str) -> SdkResult<()> {
    match strategy {
        ResolverStrategy::Composite | ResolverStrategy::None => Ok(()),
        other => Err(SdkError::not_implemented(
            format!(
                "{other} resolution strategy ({name}): only the ontology-aware composite \
                 resolver is wired"
            ),
            "unscheduled",
        )),
    }
}

/// All SDK settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemorySettings {
    pub backend: Backend,
    pub neo4j: Neo4jSettings,
    pub embedding: EmbeddingSettings,
    /// `None` when no `llm` setting is given: no LLM, as upstream.
    pub llm: Option<LlmSettings>,
    pub memory: MemoryConfig,
    pub extraction: ExtractionSettings,
    pub enrichment: EnrichmentSettings,
    pub geocoding: GeocodingSettings,
    pub resolution: ResolutionSettings,
}

/// Sections with at least one honored field.
const HONORED_SECTIONS: &[&str] = &[
    "neo4j",
    "embedding",
    "llm",
    "memory",
    "extraction",
    "enrichment",
    "geocoding",
    "resolution",
];

/// Fields whose value is a list; `from_dict` accepts a JSON array for them.
const LIST_FIELDS: &[(&str, &str)] = &[
    ("extraction", "entity_types"),
    ("enrichment", "providers"),
    ("enrichment", "entity_types"),
];

/// Upstream sections Muninn does not read yet, with the epic that adds them.
const DEFERRED_SECTIONS: &[(&str, &str)] = &[
    ("judge", "E6"),
    ("search", "E8"),
    ("schema_config", "E9"),
    ("nams", "E12"),
];

/// Upstream fields of honored sections that Muninn does not read yet.
const DEFERRED_FIELDS: &[(&str, &[&str], &str)] = &[
    (
        "neo4j",
        &[
            "connection_timeout",
            "max_transaction_retry_time",
            "max_connection_lifetime",
            "liveness_check_timeout",
            "keep_alive",
        ],
        "unscheduled",
    ),
    (
        "memory",
        &[
            "default_conversation_limit",
            "message_embedding_enabled",
            "preference_confidence_threshold",
            "fact_deduplication_enabled",
            "trace_embedding_enabled",
            "tool_stats_enabled",
            "write_mode",
            "max_pending",
            "conversation_ttl_days",
            "audit_read",
        ],
        "E2",
    ),
    (
        "extraction",
        // The sidecar process loads the models (`--model`).
        &[
            "spacy_model",
            "gliner_model",
            "gliner_device",
            "gliner_quantize",
            "gliner_compile",
            "gliner_overlap_policy",
        ],
        "unscheduled",
    ),
];

/// Top-level scalars upstream accepts as provider shorthands.
const DEFERRED_TOP_LEVEL: &[(&str, &str)] = &[("judge", "E6")];

impl MemorySettings {
    /// Read `NAM_*` variables from the process environment.
    pub fn from_env() -> SdkResult<Self> {
        Self::from_vars(std::env::vars())
    }

    /// Read settings from `(name, value)` pairs. Only names starting with
    /// `NAM_` are considered, case-insensitively.
    pub fn from_vars<I>(vars: I) -> SdkResult<Self>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut reader = Reader::default();
        for (name, value) in vars {
            let upper = name.to_ascii_uppercase();
            let Some(key) = upper.strip_prefix(ENV_PREFIX) else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            let (section, field) = match key.split_once(ENV_NESTED_DELIMITER) {
                Some((section, field)) => (Some(section), field),
                None => (None, key.as_str()),
            };
            reader.apply(section, field, &value, &name)?;
        }
        reader.finish()
    }

    /// Read settings from a JSON object of section objects, for example
    /// `{"neo4j": {"uri": "bolt://db:7687"}}`. `null` leaves a field unset.
    pub fn from_dict(value: &Value) -> SdkResult<Self> {
        let Value::Object(sections) = value else {
            return Err(SdkError::Configuration(
                "settings must be a JSON object".to_owned(),
            ));
        };
        let mut reader = Reader::default();
        for (section, content) in sections {
            match content {
                Value::Object(fields) => {
                    reader.check_section(section, section)?;
                    for (field, value) in fields {
                        let path = format!("{section}.{field}");
                        let list = LIST_FIELDS.contains(&(section.as_str(), field.as_str()));
                        let text = match value {
                            Value::Array(_) if list => Some(value.to_string()),
                            _ => scalar(value, &path)?,
                        };
                        if let Some(text) = text {
                            reader.apply(Some(section), field, &text, &path)?;
                        }
                    }
                }
                other => {
                    if let Some(text) = scalar(other, section)? {
                        reader.apply(None, section, &text, section)?;
                    }
                }
            }
        }
        reader.finish()
    }
}

/// A JSON scalar as text; `None` for `null`.
fn scalar(value: &Value, path: &str) -> SdkResult<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        Value::Bool(flag) => Ok(Some(flag.to_string())),
        Value::Number(number) => Ok(Some(number.to_string())),
        Value::Array(_) | Value::Object(_) => Err(SdkError::Configuration(format!(
            "{path} must be a string, number or boolean"
        ))),
    }
}

#[derive(Default)]
struct Reader {
    settings: MemorySettings,
    /// Embedding fields given explicitly (pydantic `model_fields_set`).
    embedding_set: HashSet<String>,
    /// Name of the variable or path that set `embedding.model`.
    embedding_model_name: Option<String>,
}

impl Reader {
    /// Cross-field checks, once every field is read (upstream model
    /// validators).
    fn finish(mut self) -> SdkResult<MemorySettings> {
        self.settings.resolution.resolver_config()?;
        self.vertex_defaults()?;
        Ok(self.settings)
    }

    /// Upstream `EmbeddingConfig._apply_vertex_ai_defaults`: the OpenAI
    /// defaults of `model` and `dimensions` become Vertex AI's, and a
    /// retired model is rejected.
    fn vertex_defaults(&mut self) -> SdkResult<()> {
        let embedding = &mut self.settings.embedding;
        if embedding.shorthand.is_some() || embedding.provider != EmbeddingProvider::VertexAi {
            return Ok(());
        }
        if vertex_retired_message(&embedding.model).is_some() {
            let name = self
                .embedding_model_name
                .as_deref()
                .unwrap_or("embedding.model");
            return Err(SdkError::Configuration(format!(
                "{name} names a Vertex AI model that Google retired"
            )));
        }
        let set = |field: &str| self.embedding_set.contains(field);
        if !set("model") {
            embedding.model = VERTEX_DEFAULT_EMBEDDING_MODEL.to_owned();
        }
        if !set("output_dimensionality") {
            embedding.output_dimensionality = Some(VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY);
        }
        if !set("dimensions") {
            embedding.dimensions = embedding.output_dimensionality.unwrap_or_else(|| {
                vertex_native_dimensions(&embedding.model)
                    .unwrap_or(VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY)
            });
        }
        Ok(())
    }

    fn apply(
        &mut self,
        section: Option<&str>,
        field: &str,
        value: &str,
        name: &str,
    ) -> SdkResult<()> {
        let Some(section) = section else {
            return self.top_level(field, value, name);
        };
        self.check_section(section, name)?;
        if let Some((_, _, epic)) = DEFERRED_FIELDS
            .iter()
            .find(|(known, fields, _)| *known == section && fields.contains(&field))
        {
            return Err(SdkError::not_implemented(
                format!("{section}.{field} setting ({name})"),
                epic,
            ));
        }
        if section == "embedding" {
            self.embedding_set.insert(field.to_owned());
            if field == "model" {
                self.embedding_model_name = Some(name.to_owned());
            }
        }
        let neo4j = &mut self.settings.neo4j;
        let embedding = &mut self.settings.embedding;
        match (section, field) {
            ("neo4j", "uri") => neo4j.uri = value.to_owned(),
            ("neo4j", "username") => neo4j.username = value.to_owned(),
            ("neo4j", "password") => neo4j.password = Secret::new(value),
            ("neo4j", "database") => neo4j.database = Some(value.to_owned()),
            ("neo4j", "max_connection_pool_size") => {
                neo4j.max_connection_pool_size = positive(value, name)?;
            }
            ("embedding", "provider") => embedding.provider = provider(value, name)?,
            ("embedding", "model") => embedding.model = value.to_owned(),
            ("embedding", "dimensions") => embedding.dimensions = positive(value, name)?,
            ("embedding", "api_key") => embedding.api_key = Some(Secret::new(value)),
            ("embedding", "base_url") => embedding.base_url = value.to_owned(),
            ("embedding", "identity") => embedding.identity = Some(value.to_owned()),
            ("embedding", "bundle_path") => embedding.bundle_path = Some(PathBuf::from(value)),
            ("embedding", "bundle_id") => embedding.bundle_id = Some(value.to_owned()),
            ("embedding", "batch_size") => embedding.batch_size = Some(positive(value, name)?),
            ("embedding", "device") => embedding.device = Some(not_blank(value, name)?),
            ("embedding", "project_id") => embedding.project_id = Some(not_blank(value, name)?),
            ("embedding", "location") => embedding.location = Some(not_blank(value, name)?),
            ("embedding", "task_type") => embedding.task_type = Some(not_blank(value, name)?),
            ("embedding", "output_dimensionality") => {
                embedding.output_dimensionality = Some(positive(value, name)?);
            }
            ("embedding", "aws_region") => embedding.aws_region = Some(not_blank(value, name)?),
            ("embedding", "aws_profile") => embedding.aws_profile = Some(not_blank(value, name)?),
            ("embedding", "max_retries") => embedding.max_retries = Some(retries(value, name)?),
            ("llm", _) => return self.llm(field, value, name),
            ("memory", "multi_tenant") => self.settings.memory.multi_tenant = boolean(value, name)?,
            ("extraction", _) => return self.extraction(field, value, name),
            ("enrichment", _) => return self.enrichment(field, value, name),
            ("geocoding", _) => return self.geocoding(field, value, name),
            ("resolution", _) => return self.resolution(field, value, name),
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    /// Bounds are upstream's pydantic constraints.
    fn llm(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let llm = self.settings.llm.get_or_insert_with(LlmSettings::default);
        match field {
            "provider" => llm.provider = llm_provider(value, name)?,
            "model" => llm.model = not_blank(value, name)?,
            "api_key" => llm.api_key = Some(Secret::new(value)),
            "temperature" => llm.temperature = temperature(value, name)?,
            "max_tokens" => {
                llm.max_tokens = value
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|tokens| *tokens >= 1)
                    .ok_or_else(|| {
                        SdkError::Configuration(format!("{name} must be an integer of at least 1"))
                    })?;
            }
            "base_url" => llm.base_url = Some(not_blank(value, name)?),
            "max_retries" => llm.max_retries = Some(retries(value, name)?),
            "project_id" => llm.project_id = Some(not_blank(value, name)?),
            "location" => llm.location = Some(not_blank(value, name)?),
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    fn extraction(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let extraction = &mut self.settings.extraction;
        let config = &mut extraction.config;
        match field {
            "llm_model" => extraction.llm_model = Some(not_blank(value, name)?),
            "extractor_type" => config.extractor_type = parsed(value, name)?,
            "enable_spacy" => config.enable_spacy = boolean(value, name)?,
            "enable_gliner" => config.enable_gliner = boolean(value, name)?,
            "enable_llm_fallback" => config.enable_llm_fallback = boolean(value, name)?,
            "merge_strategy" => config.merge_strategy = parsed(value, name)?,
            "fallback_on_empty" => config.fallback_on_empty = boolean(value, name)?,
            "spacy_confidence" => config.spacy_confidence = unit(value, name)?,
            "gliner_threshold" => config.gliner_threshold = unit(value, name)?,
            "gliner_relation_threshold" => {
                config.gliner_relation_threshold = Some(unit(value, name)?);
            }
            "gliner_schema" => config.gliner_schema = Some(value.to_owned()),
            "gliner_max_words" => config.gliner_max_words = positive(value, name)?,
            "gliner_chunk_overlap" => config.gliner_chunk_overlap = count(value, name)?,
            "gliner_extract_attributes" => {
                config.gliner_extract_attributes = boolean(value, name)?;
            }
            "entity_types" => config.entity_types = string_list(value, name)?,
            "extract_relations" => config.extract_relations = boolean(value, name)?,
            "extract_preferences" => config.extract_preferences = boolean(value, name)?,
            "confidence_threshold" => config.confidence_threshold = unit(value, name)?,
            "spacy_endpoint" => extraction.spacy_endpoint = Some(value.to_owned()),
            "spacy_timeout_secs" => {
                extraction.spacy_timeout = seconds(value, name)?;
            }
            "gliner_endpoint" => extraction.gliner_endpoint = Some(value.to_owned()),
            "gliner_timeout_secs" => {
                extraction.gliner_timeout = seconds(value, name)?;
            }
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    /// Bounds are upstream's pydantic constraints.
    fn enrichment(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let enrichment = &mut self.settings.enrichment;
        let config = &mut enrichment.config;
        match field {
            "enabled" => config.enabled = boolean(value, name)?,
            "providers" => config.providers = enrichment_providers(value, name)?,
            "diffbot_api_key" => enrichment.diffbot_api_key = Some(Secret::new(value)),
            "wikimedia_rate_limit" => config.wikimedia_rate_limit = above_zero(value, name)?,
            "diffbot_rate_limit" => config.diffbot_rate_limit = above_zero(value, name)?,
            "cache_results" => config.cache_results = boolean(value, name)?,
            "cache_ttl_hours" => config.cache_ttl_hours = integer_from(value, 1, name)?,
            "background_enabled" => config.background_enabled = boolean(value, name)?,
            "queue_max_size" => config.queue_max_size = integer_from(value, 1, name)?,
            "max_retries" => config.max_retries = integer_from(value, 0, name)?,
            "retry_delay_seconds" => config.retry_delay_seconds = at_least_one(value, name)?,
            // Unlike `extraction.entity_types`, an empty list is valid: every type.
            "entity_types" => config.entity_types = string_list(value, name)?,
            "min_confidence" => config.min_confidence = unit(value, name)?,
            "language" => config.language = not_blank(value, name)?,
            "user_agent" => config.user_agent = not_blank(value, name)?,
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    fn geocoding(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let geocoding = &mut self.settings.geocoding;
        let config = &mut geocoding.config;
        match field {
            "enabled" => config.enabled = boolean(value, name)?,
            "provider" => config.provider = geocoding_provider(value, name)?,
            "api_key" => geocoding.api_key = Some(Secret::new(value)),
            "cache_results" => config.cache_results = boolean(value, name)?,
            "rate_limit_per_second" => config.rate_limit_per_second = above_zero(value, name)?,
            "user_agent" => config.user_agent = not_blank(value, name)?,
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    /// Bounds are upstream's pydantic constraints.
    fn resolution(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let config = &mut self.settings.resolution.config;
        match field {
            "strategy" => {
                let strategy = parsed(value, name)?;
                supported_strategy(strategy, name)?;
                config.strategy = strategy;
            }
            "exact_threshold" => config.exact_threshold = unit(value, name)?,
            "fuzzy_threshold" => config.fuzzy_threshold = unit(value, name)?,
            "semantic_threshold" => config.semantic_threshold = unit(value, name)?,
            "fuzzy_scorer" => config.fuzzy_scorer = not_blank(value, name)?,
            "resolve_on_ingest" => config.resolve_on_ingest = boolean(value, name)?,
            "auto_merge_threshold" => config.auto_merge_threshold = unit(value, name)?,
            "review_threshold" => config.review_threshold = unit(value, name)?,
            "candidate_limit" => config.candidate_limit = positive(value, name)?,
            "use_alias_gazetteer" => config.use_alias_gazetteer = boolean(value, name)?,
            "use_embedding_blocking" => config.use_embedding_blocking = boolean(value, name)?,
            "context_window_chars" => config.context_window_chars = count(value, name)?,
            "scope" => config.scope = parsed(&value.to_ascii_lowercase(), name)?,
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    /// Fail for a section that is deferred or unknown, before reading fields.
    fn check_section(&self, section: &str, name: &str) -> SdkResult<()> {
        if let Some((_, epic)) = DEFERRED_SECTIONS
            .iter()
            .find(|(known, _)| *known == section)
        {
            return Err(SdkError::not_implemented(
                format!("{section} settings ({name})"),
                epic,
            ));
        }
        if HONORED_SECTIONS.contains(&section) {
            Ok(())
        } else {
            Err(unknown(name))
        }
    }

    fn top_level(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        if field == "backend" {
            return match value.to_ascii_lowercase().as_str() {
                "bolt" => {
                    self.settings.backend = Backend::Bolt;
                    Ok(())
                }
                "nams" => Err(SdkError::not_implemented(
                    format!("nams backend ({name})"),
                    "E12",
                )),
                _ => Err(SdkError::Configuration(format!(
                    "{name} must be `bolt` or `nams`"
                ))),
            };
        }
        match field {
            "embedding" => {
                self.settings.embedding.shorthand = Some(shorthand(value, name)?);
                return Ok(());
            }
            "llm" => {
                self.settings
                    .llm
                    .get_or_insert_with(LlmSettings::default)
                    .shorthand = Some(shorthand(value, name)?);
                return Ok(());
            }
            _ => {}
        }
        if let Some((_, epic)) = DEFERRED_TOP_LEVEL.iter().find(|(known, _)| *known == field) {
            return Err(SdkError::not_implemented(
                format!("{field} provider shorthand ({name})"),
                epic,
            ));
        }
        Err(unknown(name))
    }
}

fn unknown(name: &str) -> SdkError {
    SdkError::Configuration(format!("unknown setting {name}"))
}

fn positive(value: &str, name: &str) -> SdkResult<usize> {
    match value.trim().parse::<usize>() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a positive integer"
        ))),
    }
}

fn count(value: &str, name: &str) -> SdkResult<usize> {
    value
        .trim()
        .parse::<usize>()
        .map_err(|_| SdkError::Configuration(format!("{name} must be a non-negative integer")))
}

/// A number in `[0, 1]`.
fn unit(value: &str, name: &str) -> SdkResult<f64> {
    match value.trim().parse::<f64>() {
        Ok(number) if (0.0..=1.0).contains(&number) => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a number between 0 and 1"
        ))),
    }
}

/// A value of a type with a `FromStr` impl, such as an upstream enum.
fn parsed<T: std::str::FromStr>(value: &str, name: &str) -> SdkResult<T> {
    value
        .trim()
        .parse()
        .map_err(|_| SdkError::Configuration(format!("{name} has an unsupported value")))
}

/// A JSON array of strings, as pydantic-settings reads list fields.
fn string_list(value: &str, name: &str) -> SdkResult<Vec<String>> {
    let items: Vec<String> = serde_json::from_str(value.trim())
        .map_err(|_| SdkError::Configuration(format!("{name} must be a JSON list of strings")))?;
    if items.iter().any(|item| item.trim().is_empty()) {
        return Err(SdkError::Configuration(format!(
            "{name} must be a JSON list of strings"
        )));
    }
    Ok(items)
}

/// A positive whole number of seconds.
fn seconds(value: &str, name: &str) -> SdkResult<Duration> {
    match value.trim().parse::<u64>() {
        Ok(number) if number > 0 => Ok(Duration::from_secs(number)),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a positive number of seconds"
        ))),
    }
}

/// A finite number greater than 0 (pydantic `gt=0`).
fn above_zero(value: &str, name: &str) -> SdkResult<f64> {
    match value.trim().parse::<f64>() {
        Ok(number) if number.is_finite() && number > 0.0 => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a number greater than 0"
        ))),
    }
}

/// A finite number of at least 1 (pydantic `ge=1`).
fn at_least_one(value: &str, name: &str) -> SdkResult<f64> {
    match value.trim().parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 1.0 => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a number of at least 1"
        ))),
    }
}

/// An integer of at least `minimum` (pydantic `ge=`).
fn integer_from(value: &str, minimum: i64, name: &str) -> SdkResult<i64> {
    match value.trim().parse::<i64>() {
        Ok(number) if number >= minimum => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be an integer of at least {minimum}"
        ))),
    }
}

fn not_blank(value: &str, name: &str) -> SdkResult<String> {
    if value.trim().is_empty() {
        return Err(SdkError::Configuration(format!("{name} must not be blank")));
    }
    Ok(value.to_owned())
}

/// A JSON list of `wikimedia`, `diffbot` or `none`, in priority order.
fn enrichment_providers(value: &str, name: &str) -> SdkResult<Vec<EnrichmentProviderKind>> {
    let invalid = || {
        SdkError::Configuration(format!(
            "{name} must be a JSON list of wikimedia, diffbot or none"
        ))
    };
    let names: Vec<String> = serde_json::from_str(value.trim()).map_err(|_| invalid())?;
    names
        .iter()
        .map(|provider| {
            EnrichmentProviderKind::from_name(&provider.trim().to_ascii_lowercase())
                .ok_or_else(invalid)
        })
        .collect()
}

fn geocoding_provider(value: &str, name: &str) -> SdkResult<GeocodingProviderKind> {
    match value.trim().to_ascii_lowercase().as_str() {
        "nominatim" => Ok(GeocodingProviderKind::Nominatim),
        "google" => Ok(GeocodingProviderKind::Google),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be nominatim or google"
        ))),
    }
}

fn boolean(value: &str, name: &str) -> SdkResult<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(SdkError::Configuration(format!("{name} must be a boolean"))),
    }
}

fn provider(value: &str, name: &str) -> SdkResult<EmbeddingProvider> {
    match value.trim().to_ascii_lowercase().as_str() {
        "openai" => Ok(EmbeddingProvider::OpenAi),
        "hash" => Ok(EmbeddingProvider::Hash),
        "minilm" => Ok(EmbeddingProvider::MiniLm),
        "none" => Ok(EmbeddingProvider::None),
        "bedrock" => Ok(EmbeddingProvider::Bedrock),
        "vertex_ai" => Ok(EmbeddingProvider::VertexAi),
        "sentence_transformers" | "sentence-transformers" => {
            Ok(EmbeddingProvider::SentenceTransformers)
        }
        _ => Err(SdkError::Configuration(format!(
            "{name} must be one of openai, hash, minilm, none, bedrock, vertex_ai, \
             sentence_transformers"
        ))),
    }
}

fn llm_provider(value: &str, name: &str) -> SdkResult<LlmProvider> {
    match value.trim().to_ascii_lowercase().as_str() {
        "openai" => Ok(LlmProvider::OpenAi),
        "anthropic" => Ok(LlmProvider::Anthropic),
        "custom" => Ok(LlmProvider::Custom),
        "none" => Ok(LlmProvider::None),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be one of openai, anthropic, custom, none"
        ))),
    }
}

/// A number in `[0, 2]` (pydantic `ge=0.0, le=2.0`).
fn temperature(value: &str, name: &str) -> SdkResult<f64> {
    match value.trim().parse::<f64>() {
        Ok(number) if (0.0..=2.0).contains(&number) => Ok(number),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be a number between 0 and 2"
        ))),
    }
}

/// Upper bound of a configured retry count: with the 8 s backoff cap a
/// failing call still gives up in bounded time.
const MAX_RETRIES_LIMIT: u32 = 10;

/// A retry count from 0 (no retries) to [`MAX_RETRIES_LIMIT`].
fn retries(value: &str, name: &str) -> SdkResult<u32> {
    match value.trim().parse::<u32>() {
        Ok(count) if count <= MAX_RETRIES_LIMIT => Ok(count),
        _ => Err(SdkError::Configuration(format!(
            "{name} must be an integer between 0 and {MAX_RETRIES_LIMIT}"
        ))),
    }
}

/// A non-blank `provider/model` string.
fn shorthand(value: &str, name: &str) -> SdkResult<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(SdkError::Configuration(format!(
            "{name} must be a provider/model string"
        )));
    }
    Ok(value.to_owned())
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
