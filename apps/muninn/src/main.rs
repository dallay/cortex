//! Muninn command-line entry point and composition root.

mod mcp_command;

use muninn::banner;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use muninn_application::enrichment::{EnrichmentService, GeocodingService};
use muninn_application::ontology_resolver::OntologyResolver;
use muninn_application::{MemoryClient, MemoryOptions, MemoryPorts};
use muninn_bridge::{BridgeAdminToken, BridgeHttpConfig, BridgeState, BridgeStaticToken};
use muninn_core::config::{ResolutionConfig, ResolverStrategy};
use muninn_core::enrichment::{
    ApiKey, EnrichmentConfig, EnrichmentProvider, EnrichmentProviderKind, EntityEnrichmentStore,
    Geocoder, GeocodingConfig, GeocodingProviderKind,
};
use muninn_core::extraction::EntityExtractor;
use muninn_core::ports::{Embedder, GraphMaintenance};
use muninn_neo4j::{
    Neo4jClient, Neo4jConfig, Neo4jConsolidationStore, Neo4jCypherQuery, Neo4jLongTermStore,
    Neo4jMaintenance, Neo4jReasoningStore, Neo4jResolutionCandidates, Neo4jShortTermStore,
    Neo4jSpatialStore, SchemaManager,
};
use muninn_providers::{
    DiffbotEnrichment, NominatimGeocoder, SpacyEntityExtractor, WikimediaEnrichment,
};
use muninn_sdk::settings::{
    EmbeddingProvider as SdkEmbeddingProvider, EmbeddingSettings, DEFAULT_EMBEDDING_MODEL,
};
use muninn_sdk::Secret;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "muninn",
    version,
    about = "Persistent graph memory for AI agents"
)]
struct Cli {
    #[command(flatten)]
    neo4j: Neo4jArgs,
    #[command(flatten)]
    embedding: EmbeddingArgs,
    #[command(flatten)]
    extraction: ExtractionArgs,
    #[command(flatten)]
    resolution: ResolutionArgs,
    #[command(flatten)]
    enrichment: EnrichmentArgs,
    #[command(flatten)]
    geocoding: GeocodingArgs,
    #[command(subcommand)]
    command: Command,
}

/// Environment names follow upstream `MemorySettings` (`NAM_` prefix, `__`
/// nesting).
#[derive(Args)]
struct Neo4jArgs {
    #[arg(long, env = "NAM_NEO4J__URI", default_value = "bolt://localhost:7687")]
    neo4j_uri: String,
    #[arg(long, env = "NAM_NEO4J__USERNAME", default_value = "neo4j")]
    neo4j_user: String,
    #[arg(long, env = "NAM_NEO4J__PASSWORD", hide_env_values = true)]
    neo4j_password: String,
    #[arg(long, env = "NAM_NEO4J__DATABASE")]
    neo4j_database: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum EmbeddingProvider {
    /// OpenAI-compatible `/embeddings` endpoint (OpenAI, Rook, Ollama...).
    Openai,
    /// Deterministic hash vectors (TCK `MockEmbedder`); no semantics.
    Hash,
    /// Local verified MiniLM CPU/F32 bundle (requires minilm-cpu feature).
    Minilm,
    /// Disable embeddings; semantic search returns nothing.
    None,
    /// Amazon Bedrock, AWS default credential chain (requires bedrock feature).
    Bedrock,
    /// Google Vertex AI, Application Default Credentials (requires vertex feature).
    #[value(alias = "vertex_ai")]
    VertexAi,
    /// Verified local BERT sentence-transformers bundle (requires local-bert feature).
    #[value(alias = "sentence_transformers")]
    SentenceTransformers,
}

impl EmbeddingProvider {
    const fn name(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Hash => "hash",
            Self::Minilm => "minilm",
            Self::None => "none",
            Self::Bedrock => "bedrock",
            Self::VertexAi => "vertex_ai",
            Self::SentenceTransformers => "sentence_transformers",
        }
    }
}

#[derive(Args)]
struct EmbeddingArgs {
    #[arg(
        long,
        env = "NAM_EMBEDDING__PROVIDER",
        value_enum,
        default_value = "openai"
    )]
    embedding_provider: EmbeddingProvider,
    #[arg(
        long,
        env = "NAM_EMBEDDING__MODEL",
        default_value = "text-embedding-3-small"
    )]
    embedding_model: String,
    /// Immutable remote model/configuration identity; required for semantic persistence.
    #[arg(long, env = "NAM_EMBEDDING__IDENTITY")]
    embedding_identity: Option<String>,
    #[arg(long, env = "NAM_EMBEDDING__DIMENSIONS", default_value_t = 1536)]
    embedding_dimensions: usize,
    #[arg(
        long,
        env = "NAM_EMBEDDING__BASE_URL",
        default_value = "https://api.openai.com/v1"
    )]
    embedding_base_url: String,
    #[arg(long, env = "NAM_EMBEDDING__API_KEY", hide_env_values = true)]
    embedding_api_key: Option<String>,
    /// Existing local artifact cache; never downloaded implicitly.
    #[arg(long, env = "NAM_EMBEDDING__BUNDLE_PATH")]
    embedding_bundle_path: Option<std::path::PathBuf>,
    #[arg(long, env = "NAM_EMBEDDING__BUNDLE_ID")]
    embedding_bundle_id: Option<String>,
    /// Upstream `provider/model` shorthand (`openai/text-embedding-3-large`);
    /// wins over the provider and model flags.
    #[arg(long, env = "NAM_EMBEDDING")]
    embedding: Option<String>,
    /// Bedrock region; the AWS default chain otherwise.
    #[arg(long, env = "NAM_EMBEDDING__AWS_REGION")]
    embedding_aws_region: Option<String>,
    /// AWS shared-config profile for Bedrock.
    #[arg(long, env = "NAM_EMBEDDING__AWS_PROFILE")]
    embedding_aws_profile: Option<String>,
    /// Vertex AI project id.
    #[arg(long, env = "NAM_EMBEDDING__PROJECT_ID")]
    embedding_project_id: Option<String>,
    /// Vertex AI location (default us-central1).
    #[arg(long, env = "NAM_EMBEDDING__LOCATION")]
    embedding_location: Option<String>,
    /// Vertex AI task type (default RETRIEVAL_DOCUMENT).
    #[arg(long, env = "NAM_EMBEDDING__TASK_TYPE")]
    embedding_task_type: Option<String>,
    /// Vertex AI truncation target (default 768).
    #[arg(long, env = "NAM_EMBEDDING__OUTPUT_DIMENSIONALITY", value_parser = clap::value_parser!(u64).range(1..))]
    embedding_output_dimensionality: Option<u64>,
    /// Texts per request; the adapter's default otherwise.
    #[arg(long, env = "NAM_EMBEDDING__BATCH_SIZE", value_parser = clap::value_parser!(u64).range(1..))]
    embedding_batch_size: Option<u64>,
    /// Sentence-transformers device; only cpu is supported.
    #[arg(long, env = "NAM_EMBEDDING__DEVICE")]
    embedding_device: Option<String>,
    /// HTTP retries of the OpenAI embedders (default 3; 0 disables; at most 10).
    #[arg(long, env = "NAM_EMBEDDING__MAX_RETRIES", value_parser = clap::value_parser!(u32).range(0..=10))]
    embedding_max_retries: Option<u32>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ExtractionProvider {
    /// Disabled: `extraction_mode: auto` links no entity and contacts no endpoint.
    None,
    /// Local spaCy `en_core_web_sm` sidecar behind the HTTP adapter.
    Spacy,
}

#[derive(Args)]
struct ExtractionArgs {
    #[arg(
        long,
        env = "NAM_EXTRACTION__PROVIDER",
        value_enum,
        default_value = "none"
    )]
    extraction_provider: ExtractionProvider,
    /// Trusted local sidecar `POST /extract` endpoint; required with provider `spacy`.
    #[arg(long, env = "NAM_EXTRACTION__ENDPOINT")]
    extraction_endpoint: Option<String>,
    /// Per-request extraction deadline in seconds; zero is rejected.
    #[arg(long, env = "NAM_EXTRACTION__TIMEOUT_SECS", default_value_t = 10)]
    extraction_timeout_secs: u64,
}

/// Upstream `ResolutionConfig` surface. Entity resolution is on by default, as
/// in agent-memory 0.9.0: message ingest resolves each message's mentions
/// against the graph and `add_entity` resolves names. Strategy `none` (or
/// `--resolution-resolve-on-ingest false`) restores one node per surface form;
/// the frozen 0.8.0 evidence runners pin `none`.
#[derive(Args)]
struct ResolutionArgs {
    /// `composite` (the ontology resolver) or `none`.
    #[arg(long, env = "NAM_RESOLUTION__STRATEGY", default_value = "composite")]
    resolution_strategy: String,
    /// Resolve extracted mentions while storing a message.
    #[arg(
        long,
        env = "NAM_RESOLUTION__RESOLVE_ON_INGEST",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    resolution_resolve_on_ingest: bool,
}

impl ResolutionArgs {
    /// The resolver configuration, or `None` when resolution is off.
    fn config(&self) -> Result<Option<ResolutionConfig>> {
        let strategy: ResolverStrategy = self
            .resolution_strategy
            .parse()
            .map_err(|_| anyhow::anyhow!("unknown resolution strategy"))?;
        match strategy {
            ResolverStrategy::None => return Ok(None),
            ResolverStrategy::Composite => {}
            // Only the ontology resolver is wired; running it under another
            // strategy's name would misreport what resolves.
            ResolverStrategy::Exact | ResolverStrategy::Fuzzy | ResolverStrategy::Semantic => {
                anyhow::bail!("resolution strategy not supported; use composite or none")
            }
        }
        let config = ResolutionConfig {
            strategy,
            resolve_on_ingest: self.resolution_resolve_on_ingest,
            ..ResolutionConfig::default()
        };
        config
            .validate()
            .context("resolution configuration rejected")?;
        Ok(Some(config))
    }
}

/// Upstream `EnrichmentConfig` surface. Disabled by default: nothing is reachable
/// and no stage is built until `--enrichment-enabled` is set.
#[derive(Args)]
struct EnrichmentArgs {
    /// Opt in to entity enrichment; false contacts no provider.
    #[arg(long, env = "NAM_ENRICHMENT__ENABLED", default_value_t = false)]
    enrichment_enabled: bool,
    /// Provider priority order, comma separated; `none` selects nothing.
    #[arg(long, env = "NAM_ENRICHMENT__PROVIDERS", default_value = "wikimedia")]
    enrichment_providers: String,
    /// Wikimedia REST root override, e.g. `http://127.0.0.1:8765/api/rest_v1`.
    #[arg(long, env = "NAM_ENRICHMENT__WIKIMEDIA_BASE_URL")]
    enrichment_wikimedia_base_url: Option<String>,
    /// Diffbot knowledge-graph root override.
    #[arg(long, env = "NAM_ENRICHMENT__DIFFBOT_BASE_URL")]
    enrichment_diffbot_base_url: Option<String>,
    /// Required only when the `diffbot` provider is selected.
    #[arg(long, env = "NAM_ENRICHMENT__DIFFBOT_API_KEY", hide_env_values = true)]
    enrichment_diffbot_api_key: Option<String>,
    /// Per-request provider deadline in seconds; zero is rejected.
    #[arg(long, env = "NAM_ENRICHMENT__TIMEOUT_SECS", default_value_t = 10)]
    enrichment_timeout_secs: u64,
}

#[derive(Clone, Copy, ValueEnum)]
enum GeocodingProvider {
    /// OpenStreetMap Nominatim `GET /search`; the declared user agent is required.
    Nominatim,
    /// Configuration is validated; no adapter is implemented.
    Google,
}

/// Upstream `GeocodingConfig` surface. Disabled by default, like enrichment.
#[derive(Args)]
struct GeocodingArgs {
    /// Opt in to `LOCATION` geocoding; false contacts no provider.
    #[arg(long, env = "NAM_GEOCODING__ENABLED", default_value_t = false)]
    geocoding_enabled: bool,
    #[arg(
        long,
        env = "NAM_GEOCODING__PROVIDER",
        value_enum,
        default_value = "nominatim"
    )]
    geocoding_provider: GeocodingProvider,
    /// Nominatim root override, e.g. `http://127.0.0.1:8766`.
    #[arg(long, env = "NAM_GEOCODING__BASE_URL")]
    geocoding_base_url: Option<String>,
    /// Required only when the `google` provider is selected.
    #[arg(long, env = "NAM_GEOCODING__API_KEY", hide_env_values = true)]
    geocoding_api_key: Option<String>,
    /// Upstream applies this value as seconds between requests, not per second.
    #[arg(
        long,
        env = "NAM_GEOCODING__RATE_LIMIT_PER_SECOND",
        default_value_t = 1.0
    )]
    geocoding_rate_limit_per_second: f64,
    /// Per-request geocoder deadline in seconds; zero is rejected.
    #[arg(long, env = "NAM_GEOCODING__TIMEOUT_SECS", default_value_t = 10)]
    geocoding_timeout_secs: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum McpProfileArg {
    ScopedRetrieval,
    Core,
}

#[derive(Subcommand)]
enum Command {
    /// Create or verify constraints and indexes.
    Schema,
    /// Serve the agent-memory TCK HTTP bridge with a loopback static bearer token.
    /// Set `MUNINN_BRIDGE_HTTP_BEARER_TOKEN` and provide an owner identifier.
    /// `cypher_query` requires a distinct `MUNINN_BRIDGE_HTTP_ADMIN_BEARER_TOKEN`,
    /// and `clear_all_data` requires both `--allow-destructive-clear` and
    /// `MUNINN_BRIDGE_HTTP_ADMIN_BEARER_TOKEN`.
    Bridge {
        #[arg(long, env = "TCK_BRIDGE_PORT", default_value_t = 3001)]
        port: u16,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Owner scope bound to `MUNINN_BRIDGE_HTTP_BEARER_TOKEN`.
        #[arg(long, env = "MUNINN_BRIDGE_OWNER_IDENTIFIER", hide_env_values = true)]
        owner_identifier: Option<String>,
        /// Allow `clear_all_data` to wipe the whole database when called with
        /// `MUNINN_BRIDGE_HTTP_ADMIN_BEARER_TOKEN`. Only for disposable test
        /// databases.
        #[arg(long, env = "MUNINN_BRIDGE_ALLOW_CLEAR", default_value_t = false)]
        allow_destructive_clear: bool,
    },
    /// Serve fixed-owner MCP tools over stdio (default) or authenticated Streamable HTTP.
    Mcp {
        /// Required host-selected data scope. This is not authentication.
        #[arg(long, env = "MUNINN_MCP_OWNER_SCOPE", hide_env_values = true)]
        owner_scope: String,
        /// MCP tool profile (`scoped-retrieval` default read-only, or `core` 6-tool surface).
        #[arg(long, value_enum, default_value_t = McpProfileArg::ScopedRetrieval)]
        profile: McpProfileArg,
        /// Transport (`stdio`, `http`, `streamable-http`; `sse` normalizes to `http`).
        #[arg(long, default_value = "stdio")]
        transport: String,
        /// Bind host for Streamable HTTP transport (loopback default).
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Bind port for Streamable HTTP transport.
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Loopback-only static bearer token for local HTTP development.
        #[arg(long, env = "MUNINN_MCP_HTTP_BEARER_TOKEN", hide_env_values = true)]
        http_bearer_token: Option<String>,
    },
    /// Show graph statistics and memory metrics.
    Stats {
        /// Output as JSON instead of human-readable table.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Health check and environment diagnostics.
    Doctor,
    /// Ontology management commands.
    Ontology {
        #[command(subcommand)]
        command: OntologyCommand,
    },
}

#[derive(Subcommand)]
enum OntologyCommand {
    /// List available built-in ontologies.
    List,
    /// Show the default POLE+O ontology document as JSON.
    Show,
    /// Validate an ontology document from a file.
    Validate {
        /// Path to the ontology JSON or YAML file.
        path: String,
    },
}

async fn embedder(args: &EmbeddingArgs) -> Result<Option<Arc<dyn Embedder>>> {
    // The binary has no usage reporting; the ledger only satisfies the factory.
    let ledger = Arc::new(muninn_core::usage::UsageLedger::new());
    Ok(muninn_sdk::embedding::build_embedder(&embedding_settings(args)?, &ledger).await?)
}

/// The SDK owns the embedder factory; the CLI only maps its flags onto it.
fn embedding_settings(args: &EmbeddingArgs) -> Result<EmbeddingSettings> {
    let size = |value: Option<u64>| {
        value
            .map(usize::try_from)
            .transpose()
            .context("embedding size flag does not fit this platform")
    };
    Ok(EmbeddingSettings {
        provider: match args.embedding_provider {
            EmbeddingProvider::Openai => SdkEmbeddingProvider::OpenAi,
            EmbeddingProvider::Hash => SdkEmbeddingProvider::Hash,
            EmbeddingProvider::Minilm => SdkEmbeddingProvider::MiniLm,
            EmbeddingProvider::None => SdkEmbeddingProvider::None,
            EmbeddingProvider::Bedrock => SdkEmbeddingProvider::Bedrock,
            EmbeddingProvider::VertexAi => SdkEmbeddingProvider::VertexAi,
            EmbeddingProvider::SentenceTransformers => SdkEmbeddingProvider::SentenceTransformers,
        },
        model: args.embedding_model.clone(),
        dimensions: args.embedding_dimensions,
        api_key: args.embedding_api_key.clone().map(Secret::new),
        base_url: args.embedding_base_url.clone(),
        identity: args.embedding_identity.clone(),
        bundle_path: args.embedding_bundle_path.clone(),
        bundle_id: args.embedding_bundle_id.clone(),
        batch_size: size(args.embedding_batch_size)?,
        device: args.embedding_device.clone(),
        project_id: args.embedding_project_id.clone(),
        location: args.embedding_location.clone(),
        task_type: args.embedding_task_type.clone(),
        output_dimensionality: size(args.embedding_output_dimensionality)?,
        aws_region: args.embedding_aws_region.clone(),
        aws_profile: args.embedding_aws_profile.clone(),
        max_retries: args.embedding_max_retries,
        shorthand: args.embedding.clone(),
    })
}

/// Build the configured extraction stage. The default provider adds nothing,
/// so ingestion keeps today's no-extraction behavior and contacts no endpoint.
fn extractor(args: &ExtractionArgs) -> Result<Option<Arc<dyn EntityExtractor>>> {
    match args.extraction_provider {
        ExtractionProvider::None => Ok(None),
        ExtractionProvider::Spacy => {
            let endpoint = args.extraction_endpoint.as_deref().context(
                "spaCy extraction requires --extraction-endpoint naming the trusted local sidecar",
            )?;
            let stage = SpacyEntityExtractor::new(
                endpoint,
                Duration::from_secs(args.extraction_timeout_secs),
            )
            .context(
                "spaCy extraction configuration rejected: use an http(s) endpoint without \
                 credentials and a nonzero timeout",
            )?;
            Ok(Some(Arc::new(stage)))
        }
    }
}

/// Closed provider vocabulary of `EnrichmentConfig.providers`; an unknown name is
/// rejected instead of adopted, and the message never echoes the input.
fn enrichment_providers(names: &str) -> Result<Vec<EnrichmentProviderKind>> {
    names
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            EnrichmentProviderKind::from_name(name).context(
                "enrichment configuration rejected: --enrichment-providers must name wikimedia, \
                 diffbot or none",
            )
        })
        .collect()
}

/// One adapter per configured provider, in the configured priority order.
/// Building an adapter contacts nothing; the caller supplies the property writer.
fn enrichment_provider(
    kind: EnrichmentProviderKind,
    args: &EnrichmentArgs,
    config: &EnrichmentConfig,
) -> Result<Arc<dyn EnrichmentProvider>> {
    let rate = config.rate_limit(kind).unwrap_or(1.0);
    let timeout = Duration::from_secs(args.enrichment_timeout_secs);
    const REJECT: &str = "enrichment configuration rejected: use an http(s) provider endpoint \
                          without credentials and a nonzero timeout";
    Ok(match kind {
        EnrichmentProviderKind::Wikimedia => {
            let adapter = args
                .enrichment_wikimedia_base_url
                .as_deref()
                .map_or_else(
                    || {
                        WikimediaEnrichment::for_language(
                            &config.language,
                            &config.user_agent,
                            rate,
                            timeout,
                        )
                    },
                    |base| WikimediaEnrichment::new(base, &config.user_agent, rate, timeout),
                )
                .context(REJECT)?;
            Arc::new(adapter)
        }
        EnrichmentProviderKind::Diffbot => {
            let base = args
                .enrichment_diffbot_base_url
                .as_deref()
                .unwrap_or(DiffbotEnrichment::DEFAULT_BASE);
            let key = config.diffbot_api_key.as_deref().context(
                "enrichment configuration rejected: enrichment.diffbot_api_key is \
                          required when the diffbot provider is selected",
            )?;
            Arc::new(DiffbotEnrichment::new(base, key, rate, timeout).context(REJECT)?)
        }
        EnrichmentProviderKind::None => bail!(
            "enrichment configuration rejected: 'none' selects no enrichment provider adapter"
        ),
    })
}

/// Validated enrichment configuration and the adapters it selects. The default
/// path returns `None`: no stage is built and no endpoint is contacted.
type EnrichmentStage = (EnrichmentConfig, Vec<Arc<dyn EnrichmentProvider>>);

fn enrichment(args: &EnrichmentArgs) -> Result<Option<EnrichmentStage>> {
    let mut config = EnrichmentConfig {
        enabled: args.enrichment_enabled,
        providers: enrichment_providers(&args.enrichment_providers)?,
        ..EnrichmentConfig::default()
    };
    if let Some(key) = args.enrichment_diffbot_api_key.as_deref() {
        config.diffbot_api_key = ApiKey::new(key);
    }
    config
        .validate()
        .context("enrichment configuration rejected")?;
    if !config.is_active() {
        return Ok(None);
    }
    let mut adapters: Vec<Arc<dyn EnrichmentProvider>> = Vec::new();
    for kind in config.providers.clone() {
        if kind != EnrichmentProviderKind::None {
            adapters.push(enrichment_provider(kind, args, &config)?);
        }
    }
    Ok(Some((config, adapters)))
}

/// Validated geocoding configuration and the adapter it selects. The default path
/// returns `None` and contacts nothing.
fn geocoding(args: &GeocodingArgs) -> Result<Option<(GeocodingConfig, Arc<dyn Geocoder>)>> {
    let mut config = GeocodingConfig {
        enabled: args.geocoding_enabled,
        provider: match args.geocoding_provider {
            GeocodingProvider::Nominatim => GeocodingProviderKind::Nominatim,
            GeocodingProvider::Google => GeocodingProviderKind::Google,
        },
        rate_limit_per_second: args.geocoding_rate_limit_per_second,
        ..GeocodingConfig::default()
    };
    if let Some(key) = args.geocoding_api_key.as_deref() {
        config.api_key = ApiKey::new(key);
    }
    config
        .validate()
        .context("geocoding configuration rejected")?;
    if !config.is_active() {
        return Ok(None);
    }
    match config.provider {
        GeocodingProviderKind::Nominatim => {
            let base = args
                .geocoding_base_url
                .as_deref()
                .unwrap_or(NominatimGeocoder::DEFAULT_BASE);
            let adapter = NominatimGeocoder::new(
                base,
                &config.user_agent,
                config.rate_limit_per_second,
                Duration::from_secs(args.geocoding_timeout_secs),
            )
            .context(
                "geocoding configuration rejected: use an http(s) endpoint without credentials \
                 and a nonzero timeout",
            )?;
            Ok(Some((config, Arc::new(adapter))))
        }
        GeocodingProviderKind::Google => bail!(
            "geocoding configuration rejected: the google provider is validated but not \
             implemented; configure nominatim"
        ),
    }
}

async fn connect(args: &Neo4jArgs) -> Result<Neo4jClient> {
    let config = Neo4jConfig {
        uri: args.neo4j_uri.clone(),
        username: args.neo4j_user.clone(),
        password: args.neo4j_password.clone(),
        database: args.neo4j_database.clone(),
        ..Neo4jConfig::default()
    };
    Ok(Neo4jClient::connect(&config).await?)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SchemaAction {
    SetupAll,
    ValidateVectorDimensions,
}

const fn schema_actions(command: &Command) -> &'static [SchemaAction] {
    match command {
        Command::Mcp { .. }
        | Command::Stats { .. }
        | Command::Doctor
        | Command::Ontology { .. } => &[SchemaAction::ValidateVectorDimensions],
        Command::Bridge { .. } | Command::Schema => &[
            SchemaAction::SetupAll,
            SchemaAction::ValidateVectorDimensions,
        ],
    }
}

async fn apply_schema_policy(
    client: &Neo4jClient,
    dimensions: usize,
    command: &Command,
) -> Result<()> {
    let schema = SchemaManager::new(client, dimensions);
    for action in schema_actions(command) {
        match action {
            SchemaAction::SetupAll => schema.setup_all().await?,
            SchemaAction::ValidateVectorDimensions => {
                schema.validate_vector_index_dimensions(dimensions).await?
            }
        }
    }
    Ok(())
}

fn bridge_http_config(
    bind_addr: SocketAddr,
    bearer_token: Option<String>,
    admin_bearer_token: Option<String>,
    owner_identifier: Option<String>,
) -> Result<BridgeHttpConfig> {
    let auth = match (bearer_token, owner_identifier.as_deref()) {
        (Some(token), Some(owner_identifier)) => {
            Some(BridgeStaticToken::new(token, owner_identifier)?)
        }
        (Some(_), None) => {
            return Err(muninn_bridge::BridgeConfigError::MissingOwnerIdentifier.into());
        }
        (None, _) => None,
    };
    let admin_auth = match (admin_bearer_token, owner_identifier.as_deref()) {
        (Some(token), Some(owner_identifier)) => {
            Some(BridgeAdminToken::new(token, owner_identifier)?)
        }
        (Some(_), None) => {
            return Err(muninn_bridge::BridgeConfigError::MissingOwnerIdentifier.into());
        }
        (None, _) => None,
    };
    let config = BridgeHttpConfig {
        bind_addr,
        auth,
        admin_auth,
    };
    config
        .validate()
        .context("bridge HTTP configuration rejected")?;
    Ok(config)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    banner::print_banner();
    let mut bridge_config = match &cli.command {
        Command::Bridge {
            port,
            host,
            allow_destructive_clear,
            owner_identifier,
        } => {
            let ip: IpAddr = host.parse().context("invalid bridge host")?;
            let addr = SocketAddr::new(ip, *port);
            if !addr.ip().is_loopback() && *allow_destructive_clear {
                bail!("refusing to expose a destructive bridge on a non-loopback address");
            }
            Some(bridge_http_config(
                addr,
                std::env::var("MUNINN_BRIDGE_HTTP_BEARER_TOKEN").ok(),
                std::env::var("MUNINN_BRIDGE_HTTP_ADMIN_BEARER_TOKEN").ok(),
                owner_identifier.clone(),
            )?)
        }
        _ => None,
    };
    let mcp_scope = match &cli.command {
        Command::Mcp { owner_scope, .. } => Some(
            mcp_command::HostOwnerScope::parse(Some(owner_scope)).map_err(anyhow::Error::msg)?,
        ),
        _ => None,
    };
    let embedder = embedder(&cli.embedding).await?;
    let (extraction, enrichment, geocoding) = optional_stages(&cli)?;
    let resolution = cli.resolution.config()?;
    let dimensions = embedder
        .as_ref()
        .map_or(cli.embedding.embedding_dimensions, |provider| {
            provider.dimensions()
        });
    let client = connect(&cli.neo4j)
        .await
        .context("Neo4j initialisation failed")?;
    apply_schema_policy(&client, dimensions, &cli.command)
        .await
        .context("Neo4j schema validation failed")?;

    match cli.command {
        Command::Schema => {
            tracing::info!("schema is up to date");
            Ok(())
        }
        Command::Bridge {
            allow_destructive_clear,
            ..
        } => {
            let resolver = resolution.map(|config| {
                Arc::new(OntologyResolver::new(
                    Arc::new(Neo4jResolutionCandidates::new(client.clone())),
                    // Upstream's client always resolves an ontology; POLE+O
                    // supplies the alias gazetteer and per-type thresholds.
                    Some(Arc::new(muninn_ontology::builtin::poleo_ontology())),
                    embedder.clone(),
                    config,
                ))
            });
            let mut memory = MemoryClient::new(
                MemoryPorts {
                    short_term: Arc::new(Neo4jShortTermStore::new(client.clone())),
                    long_term: Arc::new(Neo4jLongTermStore::new(client.clone())),
                    reasoning: Arc::new(Neo4jReasoningStore::new(client.clone())),
                    embedder,
                    cypher_query: Some(Arc::new(Neo4jCypherQuery::new(client.clone()))),
                },
                &MemoryOptions::default(),
            )?
            .with_consolidation(Arc::new(Neo4jConsolidationStore::new(client.clone())))
            .with_schema_adoption(Arc::new(client.clone()))?
            .with_spatial_store(Arc::new(Neo4jSpatialStore::new(client.clone())));
            if let Some(extraction) = extraction {
                tracing::info!("entity extraction stage is configured");
                memory = memory.with_extractor(extraction);
            }
            if let Some(resolver) = resolver {
                tracing::info!("entity resolution is configured");
                memory = memory.with_resolution(resolver);
            }
            if let Some((config, providers)) = enrichment {
                tracing::info!("entity enrichment stage is configured");
                let writer: Arc<dyn EntityEnrichmentStore> =
                    Arc::new(Neo4jLongTermStore::new(client.clone()));
                let service = EnrichmentService::new(config, providers, Some(writer))
                    .context("enrichment configuration rejected")?;
                memory = memory.with_enrichment(Arc::new(service));
            }
            if let Some((config, geocoder)) = geocoding {
                tracing::info!("entity geocoding stage is configured");
                let writer: Arc<dyn EntityEnrichmentStore> =
                    Arc::new(Neo4jLongTermStore::new(client.clone()));
                let service = GeocodingService::new(config, geocoder, Some(writer))
                    .context("geocoding configuration rejected")?;
                memory = memory.with_geocoding(Arc::new(service));
            }
            let memory = Arc::new(memory);
            let maintenance: Option<Arc<dyn GraphMaintenance>> = if allow_destructive_clear {
                tracing::warn!("clear_all_data is enabled: this database will be wiped by the TCK");
                Some(Arc::new(Neo4jMaintenance::new(client)))
            } else {
                None
            };
            let config = bridge_config
                .take()
                .context("bridge HTTP configuration was not initialized")?;
            let bridge = config
                .bind(Arc::new(BridgeState {
                    memory,
                    maintenance,
                }))
                .await?;
            let addr = bridge.local_addr()?;
            tracing::info!(%addr, "TCK bridge listening");
            bridge.serve().await?;
            Ok(())
        }
        Command::Mcp {
            profile,
            transport,
            host,
            port,
            http_bearer_token,
            ..
        } => {
            let scope = mcp_scope.expect("MCP command validates scope before composition");
            let (normalized, deprecated_sse) =
                muninn_mcp::normalize_transport(&transport).map_err(anyhow::Error::msg)?;
            if deprecated_sse {
                tracing::warn!(
                    "MCP transport 'sse' is deprecated; serving Streamable HTTP instead"
                );
            }
            let server = match profile {
                McpProfileArg::ScopedRetrieval => mcp_command::server(
                    scope.clone(),
                    Arc::new(Neo4jShortTermStore::new(client.clone())),
                    Arc::new(Neo4jLongTermStore::new(client.clone())),
                    embedder,
                )
                .map_err(anyhow::Error::msg)?,
                McpProfileArg::Core => mcp_command::core_server(
                    scope.clone(),
                    Arc::new(Neo4jShortTermStore::new(client.clone())),
                    Arc::new(Neo4jLongTermStore::new(client.clone())),
                    embedder,
                )
                .map_err(anyhow::Error::msg)?,
            };
            match normalized {
                muninn_mcp::McpTransport::Stdio => {
                    muninn_mcp::serve(
                        tokio::io::BufReader::new(tokio::io::stdin()),
                        tokio::io::stdout(),
                        &server,
                    )
                    .await?;
                }
                muninn_mcp::McpTransport::Http => {
                    let ip: IpAddr = host.parse().context("invalid MCP HTTP host")?;
                    let bind_addr = SocketAddr::new(ip, port);
                    let raw_token = http_bearer_token.ok_or_else(|| {
                        anyhow::anyhow!(
                            "MCP Streamable HTTP requires authentication: supply --http-bearer-token (loopback only) or configure OAuth 2.1"
                        )
                    })?;
                    let token = muninn_mcp::RedactedToken::new(raw_token)
                        .map_err(|err| anyhow::anyhow!(err.public_message()))?;
                    let http_config = muninn_mcp::McpHttpConfig {
                        bind_addr,
                        auth: muninn_mcp::McpHttpAuthMode::LoopbackStaticToken { token },
                    };
                    let app = mcp_command::http_router(server, http_config, scope)
                        .map_err(anyhow::Error::msg)?;
                    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
                    tracing::info!(%bind_addr, "Muninn MCP Streamable HTTP listening");
                    axum::serve(listener, app).await?;
                }
            }
            Ok(())
        }
        Command::Stats { json } => run_stats(json),
        Command::Doctor => run_doctor(&cli),
        Command::Ontology { command } => run_ontology(command),
    }
}

/// Show memory metrics summary (no DB required).
fn run_stats(json: bool) -> Result<()> {
    let metrics = muninn_observability::metrics::get_metrics();
    let snapshot = metrics.snapshot();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot).unwrap_or_default()
        );
    } else {
        println!("=== Muninn Memory Metrics ===\n");
        println!("  Messages added:     {}", snapshot.messages_added);
        println!("  Messages searched:  {}", snapshot.messages_searched);
        println!("  Entities created:   {}", snapshot.entities_created);
        println!("  Entities searched:  {}", snapshot.entities_searched);
        println!("  Relationships:      {}", snapshot.relationships_created);
        println!("  Preferences:        {}", snapshot.preferences_stored);
        println!("  Facts:              {}", snapshot.facts_stored);
        println!("  Enrichment calls:   {}", snapshot.enrichment_calls);
        println!("  Extraction calls:   {}", snapshot.extraction_calls);
        println!("  Resolution calls:   {}", snapshot.resolution_calls);
        println!("  Errors:             {}", snapshot.errors);
        println!("  Traces created:     {}", snapshot.traces_created);
        println!("  Reasoning steps:    {}", snapshot.reasoning_steps);
        println!("  Last updated:       {}", snapshot.last_updated);
        println!();
    }
    Ok(())
}

fn doctor_embedding_details(args: &EmbeddingArgs) -> Result<(String, usize)> {
    let output_dimensionality = args
        .embedding_output_dimensionality
        .map(usize::try_from)
        .transpose()
        .context("embedding output dimensionality does not fit this platform")?;
    if let Some(shorthand) = args.embedding.as_deref() {
        if let Some((provider, model)) = shorthand.split_once('/') {
            if provider == "vertex_ai" {
                return Ok((
                    model.to_owned(),
                    output_dimensionality.unwrap_or(
                        muninn_providers::defaults::VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY,
                    ),
                ));
            }
        }
        return Ok((shorthand.to_owned(), args.embedding_dimensions));
    }
    if matches!(&args.embedding_provider, EmbeddingProvider::VertexAi) {
        let model = if args.embedding_model == DEFAULT_EMBEDDING_MODEL {
            muninn_providers::defaults::VERTEX_DEFAULT_EMBEDDING_MODEL.to_owned()
        } else {
            args.embedding_model.clone()
        };
        return Ok((
            model,
            output_dimensionality
                .unwrap_or(muninn_providers::defaults::VERTEX_DEFAULT_OUTPUT_DIMENSIONALITY),
        ));
    }
    Ok((args.embedding_model.clone(), args.embedding_dimensions))
}

#[cfg(test)]
mod doctor_tests {
    use super::*;

    #[test]
    fn reports_effective_vertex_defaults_and_shorthand_without_network_access() {
        let defaults = Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "vertex-ai",
            "doctor",
        ])
        .unwrap();
        assert_eq!(
            doctor_embedding_details(&defaults.embedding).unwrap(),
            ("gemini-embedding-001".to_owned(), 768)
        );

        let shorthand = Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding",
            "vertex_ai/text-embedding-005",
            "--embedding-output-dimensionality",
            "256",
            "doctor",
        ])
        .unwrap();
        assert_eq!(
            doctor_embedding_details(&shorthand.embedding).unwrap(),
            ("text-embedding-005".to_owned(), 256)
        );
    }
}

/// Health check and environment diagnostics (no DB required).
fn run_doctor(cli: &Cli) -> Result<()> {
    println!("=== Muninn Doctor ===\n");

    println!("Neo4j:");
    println!("  URI: {}", cli.neo4j.neo4j_uri);
    println!("  User: {}", cli.neo4j.neo4j_user);
    println!(
        "  Password: {}",
        if cli.neo4j.neo4j_password.is_empty() {
            "(not set)"
        } else {
            "(set)"
        }
    );
    println!();

    println!("Embeddings:");
    println!(
        "  Provider: {}",
        cli.embedding
            .embedding
            .as_deref()
            .unwrap_or_else(|| cli.embedding.embedding_provider.name())
    );
    let (model, dimensions) = doctor_embedding_details(&cli.embedding)?;
    println!("  Model: {model}");
    println!("  Dimensions: {dimensions}");
    println!();

    println!("Extraction:");
    println!(
        "  Provider: {}",
        match cli.extraction.extraction_provider {
            ExtractionProvider::None => "none",
            ExtractionProvider::Spacy => "spacy",
        }
    );
    println!();

    println!("Version:");
    println!("  Muninn: {}", env!("CARGO_PKG_VERSION"));
    println!();

    Ok(())
}

/// Ontology management commands (no DB required).
fn run_ontology(command: OntologyCommand) -> Result<()> {
    match command {
        OntologyCommand::List => {
            println!("=== Built-in Ontologies ===\n");
            println!(
                "  pole-o  — Default POLE+O ontology (PERSON, ORGANIZATION, LOCATION, EVENT, OBJECT)"
            );
            println!("  general — General-purpose entity types");
            println!();
            Ok(())
        }
        OntologyCommand::Show => {
            let doc = muninn_ontology::builtin::poleo_ontology();
            let json =
                serde_json::to_string_pretty(&doc).context("failed to serialize ontology")?;
            println!("{json}");
            Ok(())
        }
        OntologyCommand::Validate { path } => {
            let doc = muninn_ontology::convert::load_ontology(&path)
                .map_err(anyhow::Error::msg)
                .context("failed to parse ontology document")?;
            let problems = doc.validate_structure();
            if !problems.is_empty() {
                bail!("ontology validation failed:\n  {}", problems.join("\n  "));
            }
            println!("✅ {} is valid", path);
            println!("  Domain: {:?}", doc.domain.name);
            println!("  Entities: {}", doc.entity_types.len());
            println!("  Relationships: {}", doc.relationships.len());
            Ok(())
        }
    }
}

type OptionalStages = (
    Option<Arc<dyn EntityExtractor>>,
    Option<EnrichmentStage>,
    Option<(GeocodingConfig, Arc<dyn Geocoder>)>,
);

fn optional_stages(cli: &Cli) -> Result<OptionalStages> {
    if matches!(cli.command, Command::Bridge { .. }) {
        Ok((
            extractor(&cli.extraction)?,
            enrichment(&cli.enrichment)?,
            geocoding(&cli.geocoding)?,
        ))
    } else {
        Ok((None, None, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse_cli(arguments: &[&str]) -> Cli {
        Cli::try_parse_from(arguments).expect("synthetic CLI arguments must parse")
    }

    #[test]
    fn mcp_command_does_not_initialize_optional_bridge_services() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic",
            "--embedding-provider",
            "hash",
            "--extraction-provider",
            "spacy",
            "--enrichment-enabled",
            "--enrichment-providers",
            "diffbot",
            "--geocoding-enabled",
            "--geocoding-provider",
            "google",
            "mcp",
            "--owner-scope",
            "owner-a",
        ]);
        let stages = optional_stages(&cli).unwrap();
        assert!(stages.0.is_none());
        assert!(stages.1.is_none());
        assert!(stages.2.is_none());
    }

    #[tokio::test]
    async fn mcp_accepts_embedding_none_without_remote_identity_or_credentials() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic",
            "--embedding-provider",
            "none",
            "mcp",
            "--owner-scope",
            "owner-a",
        ]);
        assert!(cli.embedding.embedding_identity.is_none());
        assert!(embedder(&cli.embedding).await.unwrap().is_none());
    }

    #[test]
    fn schema_policy_keeps_mcp_read_only_and_setup_for_existing_commands() {
        let mcp = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic",
            "mcp",
            "--owner-scope",
            "owner-a",
        ]);
        let bridge = parse_cli(&["muninn", "--neo4j-password", "synthetic", "bridge"]);
        let schema = parse_cli(&["muninn", "--neo4j-password", "synthetic", "schema"]);

        assert_eq!(
            schema_actions(&mcp.command),
            &[SchemaAction::ValidateVectorDimensions]
        );
        assert_eq!(
            schema_actions(&bridge.command),
            &[
                SchemaAction::SetupAll,
                SchemaAction::ValidateVectorDimensions
            ]
        );
        assert_eq!(
            schema_actions(&schema.command),
            &[
                SchemaAction::SetupAll,
                SchemaAction::ValidateVectorDimensions
            ]
        );
    }

    #[test]
    fn cli_accepts_the_documented_enrichment_and_geocoding_configuration() {
        Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--enrichment-enabled",
            "--enrichment-providers",
            "wikimedia",
            "--enrichment-wikimedia-base-url",
            "http://127.0.0.1:18765/api/rest_v1",
            "--geocoding-enabled",
            "--geocoding-provider",
            "nominatim",
            "--geocoding-base-url",
            "http://127.0.0.1:18766/search",
            "--geocoding-rate-limit-per-second",
            "0.5",
            "bridge",
        ])
        .expect("the documented enrichment and geocoding configuration must be accepted");
    }

    #[test]
    fn help_documents_the_enrichment_and_geocoding_options() {
        let help = Cli::command().render_help().to_string();
        for text in [
            "--enrichment-enabled",
            "--enrichment-providers",
            "--enrichment-wikimedia-base-url",
            "--enrichment-diffbot-base-url",
            "--enrichment-diffbot-api-key",
            "--enrichment-timeout-secs",
            "--geocoding-enabled",
            "--geocoding-provider",
            "--geocoding-base-url",
            "--geocoding-api-key",
            "--geocoding-rate-limit-per-second",
            "--geocoding-timeout-secs",
        ] {
            assert!(help.contains(text), "{text} missing from help:\n{help}");
        }
        assert!(
            help.contains("wikimedia"),
            "wikimedia value missing:\n{help}"
        );
        assert!(
            help.contains("nominatim"),
            "nominatim value missing:\n{help}"
        );
    }

    #[test]
    fn cli_accepts_the_documented_extraction_configuration() {
        Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--extraction-provider",
            "spacy",
            "--extraction-endpoint",
            "http://127.0.0.1:8765/extract",
            "--extraction-timeout-secs",
            "5",
            "bridge",
        ])
        .expect("the documented extraction configuration must be accepted");
    }

    #[test]
    fn help_documents_the_extraction_options() {
        let help = Cli::command().render_help().to_string();
        for text in [
            "--extraction-provider",
            "--extraction-endpoint",
            "--extraction-timeout-secs",
        ] {
            assert!(help.contains(text), "{text} missing from help:\n{help}");
        }
        assert!(help.contains("spacy"), "spacy value missing:\n{help}");
    }

    /// Minimal loopback HTTP stand-in for the spaCy sidecar: no model, no
    /// egress, one canned response per request.
    struct FakeSidecar {
        endpoint: String,
        received: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeSidecar {
        fn start(body: &'static str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
            let endpoint = format!("http://{}/extract", listener.local_addr().unwrap());
            let received = Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = received.clone();
            std::thread::spawn(move || {
                use std::io::Write;
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let request = read_http_request(&mut stream);
                    recorded.lock().unwrap().push(request);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                    stream.flush().unwrap();
                }
            });
            Self { endpoint, received }
        }

        fn requests(&self) -> Vec<String> {
            self.received.lock().unwrap().clone()
        }
    }

    /// Records enrichment writes so the binary-level test never touches a store.
    #[derive(Default)]
    struct RecordingWriter {
        enrichments: std::sync::Mutex<Vec<uuid::Uuid>>,
    }

    #[async_trait::async_trait]
    impl EntityEnrichmentStore for RecordingWriter {
        async fn write_enrichment(
            &self,
            entity_id: uuid::Uuid,
            _: &muninn_core::enrichment::EnrichmentAttributes,
        ) -> muninn_core::MemoryResult<bool> {
            self.enrichments.lock().unwrap().push(entity_id);
            Ok(true)
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 2048];
        loop {
            let read = stream.read(&mut chunk).unwrap();
            if read == 0 {
                return String::from_utf8_lossy(&buffer).into_owned();
            }
            buffer.extend_from_slice(&chunk[..read]);
            let Some(head_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            while buffer.len() < head_end + 4 + length {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            return String::from_utf8_lossy(&buffer).into_owned();
        }
    }

    fn spacy_args(endpoint: &str) -> Vec<&str> {
        vec![
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--extraction-provider",
            "spacy",
            "--extraction-endpoint",
            endpoint,
            "bridge",
        ]
    }

    #[test]
    fn extraction_is_disabled_by_default_and_contacts_no_endpoint() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let endpoint = format!("http://{}/extract", listener.local_addr().unwrap());
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--extraction-endpoint",
            &endpoint,
            "bridge",
        ]);
        assert!(matches!(
            cli.extraction.extraction_provider,
            ExtractionProvider::None
        ));
        assert_eq!(cli.extraction.extraction_timeout_secs, 10);
        assert!(extractor(&cli.extraction).unwrap().is_none());
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn configured_spacy_extraction_reaches_the_sidecar_contract() {
        let sidecar = FakeSidecar::start(
            r#"{"entities":[{"name":"Alice","type":"PERSON","subtype":null,"start_pos":0,"end_pos":5,"confidence":0.85,"extractor":"spacy"}],"relations":[],"preferences":[],"source_text":null}"#,
        );
        let cli = parse_cli(&spacy_args(&sidecar.endpoint));
        let stage = extractor(&cli.extraction)
            .unwrap()
            .expect("a configured provider must build the extractor");
        let result = stage
            .extract(
                "Alice in Paris",
                &muninn_core::extraction::ExtractOptions {
                    extract_relations: Some(false),
                    extract_preferences: Some(false),
                    ..Default::default()
                },
            )
            .await
            .expect("the fake sidecar returns a valid extraction");
        assert_eq!(result.entities.len(), 1);
        let entity = &result.entities[0];
        assert_eq!(
            (entity.name.as_str(), entity.entity_type.as_str()),
            ("Alice", "PERSON")
        );
        assert_eq!((entity.start_pos, entity.end_pos), (Some(0), Some(5)));
        assert_eq!(entity.confidence, 0.85);
        assert_eq!(entity.extractor.as_deref(), Some("spacy"));
        let requests = sidecar.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(
            requests[0].starts_with("POST /extract HTTP/1.1"),
            "{}",
            requests[0]
        );
        let body = requests[0]
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .expect("request body");
        for expected in ["\"text\":\"Alice in Paris\"", "\"entity_types\":null"] {
            assert!(body.contains(expected), "{body}");
        }
    }

    #[tokio::test]
    async fn configured_wikimedia_enrichment_reaches_the_provider_contract() {
        let body = r#"{"type":"standard","title":"Ada Lovelace","extract":"mathematician","description":null,"wikibase_item":"Q7259","thumbnail":null,"content_urls":null}"#;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let address = listener.local_addr().unwrap();
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = received.clone();
        std::thread::spawn(move || {
            use std::io::Write;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let request = read_http_request(&mut stream);
                recorded.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });
        let base = format!("http://{address}/api/rest_v1");
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--enrichment-enabled",
            "--enrichment-providers",
            "wikimedia",
            "--enrichment-wikimedia-base-url",
            base.as_str(),
            "bridge",
        ]);
        let Some((config, providers)) = enrichment(&cli.enrichment)
            .unwrap()
            .filter(|(config, _)| config.is_active())
        else {
            panic!("a configured provider must build the enrichment stage");
        };
        let service = EnrichmentService::new(
            config,
            providers,
            Some(Arc::new(RecordingWriter::default())),
        )
        .expect("the recorded configuration is valid");
        let entity = muninn_core::model::Entity {
            id: uuid::Uuid::new_v4(),
            name: "Ada Lovelace".to_owned(),
            canonical_name: Some("Ada Lovelace".to_owned()),
            entity_type: "PERSON".to_owned(),
            subtype: None,
            description: None,
            confidence: 1.0,
            aliases: Vec::new(),
            embedding: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
            metadata: muninn_core::model::Metadata::new(),
        };
        let outcome = service.enrich(&entity).await.expect("the provider answers");
        // agent-memory 0.9.0: the extract is the summary, so a body with only
        // an extract and a wikidata id carries data and is written.
        assert_eq!(
            outcome.status,
            muninn_core::enrichment::EnrichmentStatus::Success
        );
        assert_eq!(outcome.provider.as_deref(), Some("wikimedia"));
        let attributes = outcome.attributes.expect("the extract is enrichment data");
        assert_eq!(
            attributes.enriched_summary.as_deref(),
            Some("mathematician")
        );
        assert_eq!(attributes.wikidata_id.as_deref(), Some("Q7259"));
        assert!(outcome.persisted);
        let requests = received.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(
            requests[0].starts_with("GET /api/rest_v1/page/summary/Ada_Lovelace HTTP/1.1"),
            "{}",
            requests[0]
        );
    }

    #[test]
    fn invalid_extraction_endpoint_fails_fast_without_disclosure() {
        for endpoint in [
            "http://synthetic-user:synthetic-secret@127.0.0.1:18765/extract",
            "not-a-url",
            "file:///tmp/extract",
        ] {
            let cli = parse_cli(&spacy_args(endpoint));
            let error = extractor(&cli.extraction)
                .err()
                .expect("invalid extraction configuration must be rejected");
            let message = format!("{error:#}");
            assert!(message.contains("spaCy extraction"), "{message}");
            for secret in ["synthetic-secret", endpoint] {
                assert!(!message.contains(secret), "{message}");
            }
        }
    }

    #[test]
    fn single_resolver_strategies_are_rejected_not_run_as_composite() {
        for strategy in ["exact", "fuzzy", "semantic"] {
            let cli = parse_cli(&[
                "muninn",
                "--neo4j-password",
                "synthetic-test-password",
                "--resolution-strategy",
                strategy,
                "bridge",
            ]);
            let message = format!("{:#}", cli.resolution.config().unwrap_err());
            assert!(message.contains("not supported"), "{message}");
        }
        for (strategy, on) in [("composite", true), ("none", false)] {
            let cli = parse_cli(&[
                "muninn",
                "--neo4j-password",
                "synthetic-test-password",
                "--resolution-strategy",
                strategy,
                "bridge",
            ]);
            assert_eq!(cli.resolution.config().unwrap().is_some(), on);
        }
    }

    #[test]
    fn missing_extraction_endpoint_names_the_option() {
        let arguments = [
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--extraction-provider",
            "spacy",
            "bridge",
        ];
        let cli = parse_cli(&arguments);
        let error = extractor(&cli.extraction)
            .err()
            .expect("invalid extraction configuration must be rejected");
        assert!(format!("{error:#}").contains("--extraction-endpoint"));
    }

    #[test]
    fn zero_extraction_timeout_is_rejected() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--extraction-provider",
            "spacy",
            "--extraction-endpoint",
            "http://127.0.0.1:18765/extract",
            "--extraction-timeout-secs",
            "0",
            "bridge",
        ]);
        let error = extractor(&cli.extraction)
            .err()
            .expect("zero timeout must be rejected");
        assert!(format!("{error:#}").contains("spaCy extraction"));
    }

    #[tokio::test]
    async fn unreachable_extraction_endpoint_fails_the_request() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let endpoint = format!("http://{}/extract", listener.local_addr().unwrap());
        drop(listener);
        let cli = parse_cli(&spacy_args(&endpoint));
        let stage = extractor(&cli.extraction).unwrap().expect("adapter");
        let error = stage
            .extract("Alice in Paris", &Default::default())
            .await
            .unwrap_err();
        assert!(matches!(error, muninn_core::MemoryError::Provider(_)));
        assert_eq!(
            error.to_string(),
            "provider error: spaCy extraction transport failed"
        );
    }

    #[test]
    fn bridge_command_defaults_are_unchanged() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "bridge",
        ]);
        match cli.command {
            Command::Bridge {
                port,
                host,
                allow_destructive_clear,
                ..
            } => {
                assert_eq!(port, 3001);
                assert_eq!(host, "127.0.0.1");
                assert!(!allow_destructive_clear);
            }
            Command::Schema => panic!("bridge invocation must not select schema"),
            Command::Mcp { .. } => panic!("bridge invocation must not select MCP"),
            Command::Stats { .. } => panic!("bridge invocation must not select stats"),
            Command::Doctor => panic!("bridge invocation must not select doctor"),
            Command::Ontology { .. } => panic!("bridge invocation must not select ontology"),
        }
    }

    #[test]
    fn bridge_http_auth_configuration_fails_closed_before_connection() {
        let loopback = "127.0.0.1:0".parse().unwrap();
        assert!(bridge_http_config(loopback, None, None, Some("owner-a".to_owned())).is_err());
        assert!(bridge_http_config(
            loopback,
            Some("synthetic-bridge-token-123".to_owned()),
            None,
            None,
        )
        .is_err());
        assert!(bridge_http_config(
            "0.0.0.0:0".parse().unwrap(),
            Some("synthetic-bridge-token-123".to_owned()),
            None,
            Some("owner-a".to_owned()),
        )
        .is_err());
        let config = bridge_http_config(
            loopback,
            Some("synthetic-bridge-token-123".to_owned()),
            Some("synthetic-bridge-admin-token-456".to_owned()),
            Some("owner-a".to_owned()),
        )
        .unwrap();
        assert!(config.admin_auth.is_some());
        assert!(bridge_http_config(
            loopback,
            Some("synthetic-same-token-123".to_owned()),
            Some("synthetic-same-token-123".to_owned()),
            Some("owner-a".to_owned()),
        )
        .is_err());
    }

    #[tokio::test]
    async fn hash_and_none_provider_selections_are_explicit() {
        let hash = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "hash",
            "--embedding-dimensions",
            "2",
            "bridge",
        ]);
        let provider = embedder(&hash.embedding).await.unwrap().unwrap();
        assert_eq!(provider.dimensions(), 2);
        assert_eq!(
            provider.identity().unwrap().key(),
            "muninn:tck:sha256-bytes:v1"
        );

        let disabled = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "none",
            "bridge",
        ]);
        assert!(embedder(&disabled.embedding).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn remote_provider_uses_the_supplied_immutable_identity() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "openai",
            "--embedding-model",
            "model-revision-7",
            "--embedding-identity",
            "openai:model-revision-7:preprocess-v1:pool-v1",
            "--embedding-dimensions",
            "2",
            "bridge",
        ]);
        let provider = embedder(&cli.embedding).await.unwrap().unwrap();
        assert_eq!(provider.dimensions(), 2);
        assert_eq!(
            provider.identity().unwrap().key(),
            "openai:model-revision-7:preprocess-v1:pool-v1"
        );
    }

    #[tokio::test]
    async fn remote_provider_requires_explicit_revision_identity() {
        let cli = Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "bridge",
        ])
        .unwrap();
        let error = match embedder(&cli.embedding).await {
            Ok(_) => panic!("mutable model alias must not identify persisted vectors"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("identity"));
    }

    #[tokio::test]
    async fn minilm_requires_explicit_local_bundle_before_connecting() {
        let cli = Cli::try_parse_from([
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "minilm",
            "bridge",
        ])
        .expect("MiniLM must be selectable explicitly");
        let error = match embedder(&cli.embedding).await {
            Ok(_) => panic!("missing bundle must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("bundle"));
    }

    #[cfg(not(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos"))))]
    #[tokio::test]
    async fn local_bundle_is_rejected_when_minilm_support_is_not_compiled() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--embedding-provider",
            "minilm",
            "--embedding-bundle-path",
            "/synthetic/cache",
            "--embedding-bundle-id",
            "synthetic-bundle",
            "bridge",
        ]);
        let error = match embedder(&cli.embedding).await {
            Ok(_) => panic!("feature-off build must not load a model"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("minilm-cpu"));
    }

    #[test]
    fn geocoding_is_disabled_by_default_and_builds_no_adapter() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "bridge",
        ]);
        assert!(geocoding(&cli.geocoding)
            .expect("default geocoding configuration is valid")
            .is_none());
    }

    #[test]
    fn geocoding_builds_nominatim_configuration_without_network_access() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--geocoding-enabled",
            "--geocoding-base-url",
            "http://127.0.0.1:8766/custom",
            "bridge",
        ]);
        let (config, _adapter) = geocoding(&cli.geocoding)
            .expect("valid local Nominatim config must build")
            .expect("enabled geocoding must select an adapter");
        assert!(config.enabled);
        assert_eq!(config.provider, GeocodingProviderKind::Nominatim);
        assert_eq!(config.rate_limit_per_second, 1.0);
    }

    #[test]
    fn geocoding_rejects_google_provider_even_with_a_valid_key() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--geocoding-enabled",
            "--geocoding-provider",
            "google",
            "--geocoding-api-key",
            "synthetic-google-key",
            "bridge",
        ]);
        let error = geocoding(&cli.geocoding)
            .err()
            .expect("Google is validated but has no adapter implementation");
        assert!(error.to_string().contains("not implemented"), "{error}");
        assert!(!error.to_string().contains("synthetic-google-key"));
    }

    #[test]
    fn geocoding_rejects_zero_timeout_for_nominatim() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-test-password",
            "--geocoding-enabled",
            "--geocoding-timeout-secs",
            "0",
            "bridge",
        ]);
        let error = geocoding(&cli.geocoding)
            .err()
            .expect("zero timeout must be rejected before network access");
        assert!(
            error.to_string().contains("configuration rejected"),
            "{error}"
        );
    }

    #[test]
    fn doctor_runs_with_synthetic_cli_configuration() {
        let cli = parse_cli(&[
            "muninn",
            "--neo4j-password",
            "synthetic-do-not-log-this-password",
            "--embedding-provider",
            "hash",
            "--extraction-provider",
            "spacy",
            "--extraction-endpoint",
            "http://127.0.0.1:8765/extract",
            "doctor",
        ]);
        run_doctor(&cli).expect("doctor reads configuration and requires no database");
    }

    #[test]
    fn stats_runs_in_both_output_modes_without_a_database() {
        run_stats(false).expect("human-readable stats need no database");
        run_stats(true).expect("JSON stats need no database");
    }

    #[test]
    fn ontology_list_and_show_run_without_a_database() {
        run_ontology(OntologyCommand::List).expect("listing built-in ontologies needs no database");
        run_ontology(OntologyCommand::Show)
            .expect("showing the built-in ontology needs no database");
    }

    #[test]
    fn ontology_validation_reports_a_missing_document() {
        let missing = std::env::temp_dir().join(format!(
            "muninn-missing-ontology-{}-{}.json",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let error = run_ontology(OntologyCommand::Validate {
            path: missing.display().to_string(),
        })
        .expect_err("a missing ontology document must be reported");
        assert!(error
            .to_string()
            .contains("failed to parse ontology document"));
    }
}
