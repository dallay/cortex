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

use std::path::PathBuf;
use std::time::Duration;

use muninn_core::config::{ExtractionConfig, ResolutionConfig, ResolverStrategy};
use muninn_core::enrichment::{
    ApiKey, EnrichmentConfig, EnrichmentProviderKind, GeocodingConfig, GeocodingProviderKind,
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
    /// Existing local MiniLM bundle; never downloaded implicitly.
    pub bundle_path: Option<PathBuf>,
    pub bundle_id: Option<String>,
}

impl Default for EmbeddingSettings {
    fn default() -> Self {
        Self {
            provider: EmbeddingProvider::OpenAi,
            model: "text-embedding-3-small".to_owned(),
            dimensions: 1536,
            api_key: None,
            base_url: "https://api.openai.com/v1".to_owned(),
            identity: None,
            bundle_path: None,
            bundle_id: None,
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
            spacy_endpoint: None,
            spacy_timeout: DEFAULT_SPACY_TIMEOUT,
            gliner_endpoint: None,
            gliner_timeout: DEFAULT_GLINER_TIMEOUT,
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
    ("llm", "E4"),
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
        "embedding",
        &[
            "batch_size",
            "device",
            "project_id",
            "location",
            "task_type",
            "output_dimensionality",
            "aws_region",
            "aws_profile",
        ],
        "E4",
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
    ("extraction", &["llm_model"], "E4"),
];

/// Top-level scalars upstream accepts as provider shorthands.
const DEFERRED_TOP_LEVEL: &[(&str, &str)] = &[("embedding", "E4"), ("llm", "E4"), ("judge", "E6")];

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
}

impl Reader {
    /// Cross-field checks, once every field is read (upstream model
    /// validators).
    fn finish(self) -> SdkResult<MemorySettings> {
        self.settings.resolution.resolver_config()?;
        Ok(self.settings)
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
            ("memory", "multi_tenant") => self.settings.memory.multi_tenant = boolean(value, name)?,
            ("extraction", _) => return self.extraction(field, value, name),
            ("enrichment", _) => return self.enrichment(field, value, name),
            ("geocoding", _) => return self.geocoding(field, value, name),
            ("resolution", _) => return self.resolution(field, value, name),
            _ => return Err(unknown(name)),
        }
        Ok(())
    }

    fn extraction(&mut self, field: &str, value: &str, name: &str) -> SdkResult<()> {
        let extraction = &mut self.settings.extraction;
        let config = &mut extraction.config;
        match field {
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
        _ => Err(SdkError::Configuration(format!(
            "{name} must be one of openai, hash, minilm, none"
        ))),
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
