//! The SDK client: a connected Muninn memory on a backend.

use std::sync::Arc;

use muninn_application::background::{
    BackgroundEnrichmentConfig, BackgroundEnrichmentService, DEFAULT_STOP_TIMEOUT,
};
use muninn_application::enrichment::GeocodingService;
use muninn_application::ontology_resolver::OntologyResolver;
use muninn_application::{
    LongTermMemory, MemoryOptions, MemoryPorts, ReasoningMemory, ShortTermMemory, UserMemory,
};
use muninn_core::config::ValidationMode;
use muninn_core::enrichment::EnrichmentProvider;
use muninn_core::extraction::{EntityExtractor, LlmProvider};
use muninn_core::model::MemoryStats;
use muninn_core::ontology::OntologyView;
use muninn_core::ports::Embedder;
use muninn_core::usage::UsageLedger;
use muninn_core::MemoryError;
use muninn_neo4j::{
    Neo4jClient, Neo4jConfig, Neo4jConsolidationStore, Neo4jCypherQuery, Neo4jLongTermStore,
    Neo4jReasoningStore, Neo4jResolutionCandidates, Neo4jShortTermStore, Neo4jSpatialStore,
    Neo4jUserStore, SchemaManager,
};

use crate::embedding::build_embedder;
use crate::enrichment::{enrichment_provider_from_settings, geocoder_from_settings};
use crate::extraction::{extractor_from_settings, resolve_ontology, BuiltExtractor};
use crate::llm::extraction_llm;
use crate::settings::{Backend, MemorySettings};
use crate::{SdkError, SdkResult};

/// What `connect` does to the database schema.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SchemaPolicy {
    /// Create missing constraints and indexes, then check vector dimensions.
    #[default]
    SetupAll,
    /// Only check that the vector indexes match the embedder dimensions.
    ValidateOnly,
}

/// Which entity resolver `connect` wires.
enum ResolverChoice {
    /// The one the `resolution` settings describe.
    Settings,
    /// A caller-built resolver.
    Custom(Arc<OntologyResolver>),
    /// None, whatever the settings say.
    Disabled,
}

/// Configures a [`MemoryClient`] before connecting.
pub struct MemoryClientBuilder {
    settings: MemorySettings,
    embedder: Option<Arc<dyn Embedder>>,
    extractor: Option<Arc<dyn EntityExtractor>>,
    llm: Option<Arc<dyn LlmProvider>>,
    usage: Option<Arc<UsageLedger>>,
    enrichment_provider: Option<Arc<dyn EnrichmentProvider>>,
    resolver: ResolverChoice,
    schema: SchemaPolicy,
}

impl MemoryClientBuilder {
    /// Use this LLM for the extraction stage instead of the one the `llm`
    /// settings describe (upstream `MemorySettings(llm=<provider>)`).
    /// `extraction.llm_model` does not apply to it.
    #[must_use]
    pub fn llm(mut self, provider: Arc<dyn LlmProvider>) -> Self {
        self.llm = Some(provider);
        self
    }

    /// Record provider usage in this ledger instead of a new one, so that
    /// adapters the caller builds can share it. Each client otherwise gets
    /// its own ledger.
    #[must_use]
    pub fn usage(mut self, ledger: Arc<UsageLedger>) -> Self {
        self.usage = Some(ledger);
        self
    }

    /// Use this embedder instead of building one from the settings.
    #[must_use]
    pub fn embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    /// Use this entity extractor instead of the one the `extraction`
    /// settings describe, for example an [`ExtractorBuilder`] build with an
    /// LLM stage.
    ///
    /// [`ExtractorBuilder`]: crate::extraction::ExtractorBuilder
    #[must_use]
    pub fn extractor(mut self, extractor: Arc<dyn EntityExtractor>) -> Self {
        self.extractor = Some(extractor);
        self
    }

    /// Use this enrichment provider instead of the one the `enrichment`
    /// settings describe (upstream `MemoryClient(enrichment_provider=...)`).
    /// As upstream, the override does not need `enrichment.enabled`: the
    /// background service starts whenever `background_enabled` is on, with
    /// the queue options of the settings.
    #[must_use]
    pub fn enrichment_provider(mut self, provider: Arc<dyn EnrichmentProvider>) -> Self {
        self.enrichment_provider = Some(provider);
        self
    }

    /// Use this resolver instead of the one the `resolution` settings
    /// describe (upstream `MemoryClient(resolver=...)`). A resolver with
    /// strategy `none` leaves resolution off.
    #[must_use]
    pub fn resolver(mut self, resolver: Arc<OntologyResolver>) -> Self {
        self.resolver = ResolverChoice::Custom(resolver);
        self
    }

    /// Wire no entity resolver, whatever the `resolution` settings say: one
    /// node per surface form, as with strategy `none`.
    #[must_use]
    pub fn without_resolver(mut self) -> Self {
        self.resolver = ResolverChoice::Disabled;
        self
    }

    /// Choose what `connect` does to the schema. Defaults to
    /// [`SchemaPolicy::SetupAll`].
    #[must_use]
    pub const fn schema_policy(mut self, schema: SchemaPolicy) -> Self {
        self.schema = schema;
        self
    }

    /// Connect, apply the schema policy and wire the memory tiers.
    ///
    /// Unless `resolution.strategy` is `none`, it wires the ontology-aware
    /// entity resolver on message ingest and `add_entity`. As upstream, the
    /// session ontology (the `extraction.gliner_schema` template, else
    /// POLE+O) feeds the resolver's alias gazetteer and per-type thresholds
    /// and is enforced on ingest in permissive mode.
    ///
    /// With an enrichment provider and `enrichment.background_enabled`, it
    /// also starts the background enrichment service, which `close` stops.
    pub async fn connect(self) -> SdkResult<MemoryClient> {
        let Self {
            settings,
            embedder,
            extractor,
            llm,
            usage,
            enrichment_provider,
            resolver,
            schema,
        } = self;
        let usage = usage.unwrap_or_else(|| Arc::new(UsageLedger::new()));
        let resolution = match &resolver {
            ResolverChoice::Settings => settings.resolution.resolver_config()?,
            ResolverChoice::Custom(_) | ResolverChoice::Disabled => None,
        };
        // Built before connecting, so a bad sidecar or LLM setting fails fast.
        let extractor = match extractor {
            Some(extractor) => Some(extractor),
            None => {
                let llm = match llm {
                    Some(llm) => Some(llm),
                    None => extraction_llm(&settings, &usage).await?,
                };
                extractor_from_settings(&settings.extraction, llm)?.map(BuiltExtractor::into_arc)
            }
        };
        let enrichment_provider = match enrichment_provider {
            Some(provider) => Some(provider),
            None => enrichment_provider_from_settings(&settings.enrichment)?,
        };
        let geocoding = geocoder_from_settings(&settings.geocoding)?;
        let embedder = match embedder {
            Some(embedder) => Some(embedder),
            None => build_embedder(&settings.embedding, &usage).await?,
        };
        let dimensions = embedder
            .as_ref()
            .map_or(settings.embedding.dimensions, |embedder| {
                embedder.dimensions()
            });
        let neo4j = &settings.neo4j;
        let graph = Neo4jClient::connect(&Neo4jConfig {
            uri: neo4j.uri.clone(),
            username: neo4j.username.clone(),
            password: neo4j.password.expose().to_owned(),
            database: neo4j.database.clone(),
            max_connections: neo4j.max_connection_pool_size,
        })
        .await
        .map_err(connection_error)?;
        apply_schema(&graph, dimensions, schema).await?;
        let mut memory = muninn_application::MemoryClient::new(
            MemoryPorts {
                short_term: Arc::new(Neo4jShortTermStore::new(graph.clone())),
                long_term: Arc::new(Neo4jLongTermStore::new(graph.clone())),
                reasoning: Arc::new(Neo4jReasoningStore::new(graph.clone())),
                embedder: embedder.clone(),
                cypher_query: Some(Arc::new(Neo4jCypherQuery::new(graph.clone()))),
            },
            &MemoryOptions {
                multi_tenant: settings.memory.multi_tenant,
            },
        )?
        .with_consolidation(Arc::new(Neo4jConsolidationStore::new(graph.clone())))
        .with_schema_adoption(Arc::new(graph.clone()))?
        .with_spatial_store(Arc::new(Neo4jSpatialStore::new(graph.clone())));
        if let Some(extractor) = extractor {
            memory = memory.with_extractor(extractor);
        }
        // Upstream resolves one ontology at connect; `schema_config` (E9) is
        // not read yet, so it is the extraction template or POLE+O.
        let ontology: Arc<dyn OntologyView> =
            Arc::new(resolve_ontology(&settings.extraction.config, None));
        memory = memory.with_ingest_ontology(ontology.clone(), ValidationMode::Permissive);
        let resolver = match resolver {
            ResolverChoice::Settings => resolution.map(|config| {
                Arc::new(OntologyResolver::new(
                    Arc::new(Neo4jResolutionCandidates::new(graph.clone())),
                    Some(ontology),
                    embedder.clone(),
                    config,
                ))
            }),
            ResolverChoice::Custom(resolver) => Some(resolver),
            ResolverChoice::Disabled => None,
        };
        if let Some(resolver) = resolver {
            memory = memory.with_resolution(resolver);
        }
        let enrichment_store = Arc::new(Neo4jLongTermStore::new(graph.clone()));
        if let Some((config, geocoder)) = geocoding {
            let service = GeocodingService::new(config, geocoder, Some(enrichment_store.clone()))?;
            memory = memory.with_geocoding(Arc::new(service));
        }
        // Upstream builds the provider either way but starts a service only
        // with `background_enabled`; there is no synchronous path.
        let background = enrichment_provider
            .filter(|_| settings.enrichment.config.background_enabled)
            .map(|provider| {
                Arc::new(BackgroundEnrichmentService::new(
                    enrichment_store,
                    provider,
                    BackgroundEnrichmentConfig::from_enrichment(&settings.enrichment.config),
                    None,
                ))
            });
        if let Some(service) = &background {
            memory = memory.with_background_enrichment(service.clone());
        }
        let users = UserMemory::new(
            Arc::new(Neo4jUserStore::new(graph.clone())),
            settings.memory.multi_tenant,
        );
        // Started last, so a failed connect leaves no worker behind.
        if let Some(service) = &background {
            service.start().await;
        }
        Ok(MemoryClient {
            memory,
            users,
            graph,
            backend: settings.backend,
            background,
            usage,
        })
    }
}

/// A connected Muninn memory.
///
/// Use after [`MemoryClient::close`] does not compile: `close` consumes the
/// client, which is why there is no runtime "not connected" error.
pub struct MemoryClient {
    memory: muninn_application::MemoryClient,
    users: UserMemory,
    graph: Neo4jClient,
    backend: Backend,
    background: Option<Arc<BackgroundEnrichmentService>>,
    usage: Arc<UsageLedger>,
}

impl MemoryClient {
    /// Start configuring a client.
    pub fn builder(settings: MemorySettings) -> MemoryClientBuilder {
        MemoryClientBuilder {
            settings,
            embedder: None,
            extractor: None,
            llm: None,
            usage: None,
            enrichment_provider: None,
            resolver: ResolverChoice::Settings,
            schema: SchemaPolicy::default(),
        }
    }

    /// Connect with the default embedder and schema policy.
    pub async fn connect(settings: MemorySettings) -> SdkResult<Self> {
        Self::builder(settings).connect().await
    }

    /// The backend this client talks to.
    pub const fn backend(&self) -> Backend {
        self.backend
    }

    /// Whether the backend is the hosted NAMS service.
    #[allow(clippy::unused_self)]
    pub const fn is_nams(&self) -> bool {
        // Only Bolt exists until E12 adds the REST backend.
        false
    }

    /// Always true for a live value; see the type documentation.
    #[allow(clippy::unused_self)]
    pub const fn is_connected(&self) -> bool {
        true
    }

    /// Conversation memory.
    pub const fn short_term(&self) -> &ShortTermMemory {
        self.memory.short_term()
    }

    /// Entity, relationship, preference and fact memory.
    pub const fn long_term(&self) -> &LongTermMemory {
        self.memory.long_term()
    }

    /// Trace, step and tool-call memory.
    pub const fn reasoning(&self) -> &ReasoningMemory {
        self.memory.reasoning()
    }

    /// User records for multi-tenant deployments. With `multi_tenant`, each
    /// caller only reaches its own user.
    pub const fn users(&self) -> &UserMemory {
        &self.users
    }

    /// The full application client, for capabilities the facade does not
    /// surface yet (consolidation, spatial, buffered writes...).
    pub const fn memory(&self) -> &muninn_application::MemoryClient {
        &self.memory
    }

    /// The running background enrichment service, when `connect` started
    /// one (enrichment provider and `enrichment.background_enabled`).
    pub fn background_enrichment(&self) -> Option<&BackgroundEnrichmentService> {
        self.background.as_deref()
    }

    /// This client's provider usage (upstream `usage`, per client rather
    /// than process-wide): OpenAI adapters built from the settings record
    /// tokens and requests per model here.
    pub const fn usage(&self) -> &Arc<UsageLedger> {
        &self.usage
    }

    /// Node counts per memory type.
    pub async fn get_stats(&self) -> SdkResult<MemoryStats> {
        Ok(muninn_neo4j::stats::memory_stats(&self.graph).await?)
    }

    /// Stop the background enrichment service, then release the connection
    /// pool.
    ///
    /// As upstream, the enrichment queue is not drained: the current task
    /// may finish within 30 s, then the worker is aborted and the entities
    /// left pending are only counted in the log. Dropping the client without
    /// `close` leaves the worker running until the runtime shuts down.
    pub async fn close(self) -> SdkResult<()> {
        if let Some(service) = &self.background {
            let abandoned = service.stop(DEFAULT_STOP_TIMEOUT).await;
            if abandoned > 0 {
                tracing::warn!(abandoned, "closed with entities left pending enrichment");
            }
        }
        // neo4rs releases its pool on drop.
        drop(self);
        Ok(())
    }
}

async fn apply_schema(
    graph: &Neo4jClient,
    dimensions: usize,
    policy: SchemaPolicy,
) -> SdkResult<()> {
    let schema = SchemaManager::new(graph, dimensions);
    if policy == SchemaPolicy::SetupAll {
        schema.setup_all().await.map_err(schema_error)?;
    }
    schema
        .validate_vector_index_dimensions(dimensions)
        .await
        .map_err(schema_error)
}

fn connection_error(error: MemoryError) -> SdkError {
    match error {
        MemoryError::Storage(message) | MemoryError::Provider(message) => {
            SdkError::Connection(message)
        }
        other => other.into(),
    }
}

fn schema_error(error: MemoryError) -> SdkError {
    match error {
        MemoryError::Storage(message) => SdkError::Schema(message),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use muninn_core::MemoryError;

    use super::{connection_error, schema_error, SchemaPolicy};
    use crate::settings::Backend;
    use crate::SdkError;

    #[test]
    fn defaults_are_bolt_and_setup_all() {
        assert_eq!(Backend::default(), Backend::Bolt);
        assert_eq!(Backend::Bolt.as_str(), "bolt");
        assert_eq!(SchemaPolicy::default(), SchemaPolicy::SetupAll);
    }

    #[test]
    fn connect_and_schema_failures_keep_their_kind() {
        assert!(matches!(
            connection_error(MemoryError::storage("refused")),
            SdkError::Connection(_)
        ));
        assert!(matches!(
            schema_error(MemoryError::storage("index")),
            SdkError::Schema(_)
        ));
        assert!(matches!(
            schema_error(MemoryError::DimensionMismatch("8 != 16".into())),
            SdkError::DimensionMismatch(_)
        ));
        assert!(matches!(
            connection_error(MemoryError::invalid("uri")),
            SdkError::Validation(_)
        ));
    }
}
