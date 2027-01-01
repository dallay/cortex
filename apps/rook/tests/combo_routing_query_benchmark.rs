use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use cache_memory::InMemoryCache;
use chrono::Utc;
use combo_sqlite::ComboSqliteRepository;
use provider_sqlite::SqliteProviderRepository;
use rook_core::ports::{
    AuditPort, ComboAliasRepositoryError, ComboAliasRepositoryPort, ComboRepositoryError,
    ComboRepositoryPort, ModelAliasRepositoryError, ModelAliasRepositoryPort, ProviderPort,
    ProviderRepositoryPort, RouterPort,
};
use rook_core::provider_connection::{
    AuthType, ConnectionConfig, Credentials, EncryptedBlob, ProviderConnection,
    ProviderConnectionRoutingState, RepositoryError, TestStatus,
};
use rook_core::{
    ApiKeyRestrictions, AuditEntry, Combo, ComboAlias, ComboStep, ComboStrategy, CompletionRequest,
    CortexError, ModelAlias,
};
use rook_usecases::route_request::ModelAliasesConfig;
use rook_usecases::{PricingConfig, RouteRequest};
use shared_kernel::{ComboId, ConnectionId, ModelId, ProviderId};
use tempfile::NamedTempFile;

struct NoopRouter;

#[async_trait]
impl RouterPort for NoopRouter {
    async fn select(&self, _req: &CompletionRequest) -> Result<Arc<dyn ProviderPort>, CortexError> {
        Err(CortexError::all_providers_exhausted())
    }

    async fn select_excluding(
        &self,
        _req: &CompletionRequest,
        _excluded: &[ProviderId],
    ) -> Result<Arc<dyn ProviderPort>, CortexError> {
        Err(CortexError::all_providers_exhausted())
    }

    async fn on_failure(&self, _provider_id: &ProviderId, _error: &CortexError) {}

    fn providers(&self) -> Vec<ProviderId> {
        Vec::new()
    }
}

struct NoopAudit;

#[async_trait]
impl AuditPort for NoopAudit {
    async fn record(&self, _entry: AuditEntry) -> Result<(), CortexError> {
        Ok(())
    }
}

struct NoopModelAliasRepo;

#[async_trait]
impl ModelAliasRepositoryPort for NoopModelAliasRepo {
    async fn list(&self) -> Result<Vec<ModelAlias>, ModelAliasRepositoryError> {
        Ok(Vec::new())
    }

    async fn find_by_alias(
        &self,
        _alias: &ModelId,
        _provider_id: Option<&ProviderId>,
    ) -> Result<Option<ModelAlias>, ModelAliasRepositoryError> {
        Ok(None)
    }

    async fn create(&self, _alias: ModelAlias) -> Result<(), ModelAliasRepositoryError> {
        Ok(())
    }

    async fn delete(&self, _alias: &ModelId) -> Result<bool, ModelAliasRepositoryError> {
        Ok(false)
    }

    async fn seed(&self, _aliases: Vec<ModelAlias>) -> Result<usize, ModelAliasRepositoryError> {
        Ok(0)
    }
}

struct CountingComboRepo {
    inner: Arc<ComboSqliteRepository>,
    list_calls: AtomicUsize,
    find_calls: AtomicUsize,
    find_many_calls: AtomicUsize,
    alias_list_calls: AtomicUsize,
}

impl CountingComboRepo {
    fn new(inner: Arc<ComboSqliteRepository>) -> Self {
        Self {
            inner,
            list_calls: AtomicUsize::new(0),
            find_calls: AtomicUsize::new(0),
            find_many_calls: AtomicUsize::new(0),
            alias_list_calls: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        self.list_calls.store(0, Ordering::SeqCst);
        self.find_calls.store(0, Ordering::SeqCst);
        self.find_many_calls.store(0, Ordering::SeqCst);
        self.alias_list_calls.store(0, Ordering::SeqCst);
    }
}

#[async_trait]
impl ComboRepositoryPort for CountingComboRepo {
    async fn list(&self) -> Result<Vec<Combo>, ComboRepositoryError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        ComboRepositoryPort::list(self.inner.as_ref()).await
    }

    async fn find(&self, id: &ComboId) -> Result<Option<Combo>, ComboRepositoryError> {
        self.find_calls.fetch_add(1, Ordering::SeqCst);
        ComboRepositoryPort::find(self.inner.as_ref(), id).await
    }

    async fn find_many(&self, ids: &[ComboId]) -> Result<Vec<Combo>, ComboRepositoryError> {
        self.find_many_calls.fetch_add(1, Ordering::SeqCst);
        ComboRepositoryPort::find_many(self.inner.as_ref(), ids).await
    }

    async fn find_by_name(&self, name: &str) -> Result<Option<Combo>, ComboRepositoryError> {
        ComboRepositoryPort::find_by_name(self.inner.as_ref(), name).await
    }

    async fn create(&self, combo: &Combo) -> Result<(), ComboRepositoryError> {
        ComboRepositoryPort::create(self.inner.as_ref(), combo).await
    }

    async fn update(&self, combo: &Combo) -> Result<(), ComboRepositoryError> {
        ComboRepositoryPort::update(self.inner.as_ref(), combo).await
    }

    async fn delete(&self, id: &ComboId) -> Result<(), ComboRepositoryError> {
        ComboRepositoryPort::delete(self.inner.as_ref(), id).await
    }
}

#[async_trait]
impl ComboAliasRepositoryPort for CountingComboRepo {
    async fn find_by_alias(
        &self,
        alias: &ModelId,
    ) -> Result<Option<ComboAlias>, ComboAliasRepositoryError> {
        ComboAliasRepositoryPort::find_by_alias(self.inner.as_ref(), alias).await
    }

    async fn list(&self) -> Result<Vec<ComboAlias>, ComboAliasRepositoryError> {
        self.alias_list_calls.fetch_add(1, Ordering::SeqCst);
        ComboAliasRepositoryPort::list(self.inner.as_ref()).await
    }

    async fn create(&self, alias: ComboAlias) -> Result<(), ComboAliasRepositoryError> {
        ComboAliasRepositoryPort::create(self.inner.as_ref(), alias).await
    }

    async fn delete(&self, alias: &ModelId) -> Result<bool, ComboAliasRepositoryError> {
        ComboAliasRepositoryPort::delete(self.inner.as_ref(), alias).await
    }
}

struct CountingProviderRepo {
    inner: Arc<SqliteProviderRepository>,
    routing_state_calls: AtomicUsize,
}

impl CountingProviderRepo {
    fn new(inner: Arc<SqliteProviderRepository>) -> Self {
        Self {
            inner,
            routing_state_calls: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        self.routing_state_calls.store(0, Ordering::SeqCst);
    }
}

#[async_trait]
impl ProviderRepositoryPort for CountingProviderRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        self.inner.list().await
    }

    async fn list_routing_state(
        &self,
    ) -> Result<Vec<ProviderConnectionRoutingState>, RepositoryError> {
        self.inner.list_routing_state().await
    }

    async fn list_routing_state_for_candidates(
        &self,
        targets: &[ProviderId],
    ) -> Result<Vec<ProviderConnectionRoutingState>, RepositoryError> {
        self.routing_state_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.list_routing_state_for_candidates(targets).await
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        self.inner.find(id).await
    }

    async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError> {
        self.inner.create(conn).await
    }

    async fn update(
        &self,
        conn: &ProviderConnection,
        expected_updated_at: chrono::DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        self.inner.update(conn, expected_updated_at).await
    }

    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        self.inner.delete(id).await
    }
}

fn make_connection(index: usize) -> ProviderConnection {
    let now = Utc::now();
    ProviderConnection {
        id: ConnectionId::new(),
        provider: rook_core::provider_descriptor::descriptor_by_id("openai")
            .expect("openai descriptor"),
        provider_runtime_id: ProviderId::new(format!("openai-conn-{index:03}")),
        name: format!("OpenAI Connection {index:03}"),
        priority: 1,
        is_active: true,
        auth_type: AuthType::ApiKey,
        credentials: Credentials::ApiKey {
            api_key: EncryptedBlob("synthetic-benchmark-key".to_string()),
        },
        config: ConnectionConfig {
            max_concurrent: 10,
            quota_window_thresholds: rook_core::provider_connection::QuotaWindowThresholds {
                warning: 0.8,
                error: 0.95,
            },
            default_model: Some(ModelId::new("gpt-4o")),
            base_url: Some("https://api.openai.com/v1".to_string()),
            supported_models: vec![ModelId::new("gpt-4o")],
            api_format: None,
        },
        adapter_revision: 1,
        test_status: TestStatus::NeverTested,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn benchmark_combo_list_and_visible_combo_aliases_50x3() {
    const COMBO_COUNT: usize = 50;
    const STEPS_PER_COMBO: usize = 3;
    const ITERATIONS: usize = 20;

    let temp_db = NamedTempFile::new().expect("create temp sqlite file");
    let mut raw_conn = rusqlite::Connection::open(temp_db.path()).expect("open sqlite");
    db_migration::connection::configure_connection(&raw_conn).expect("configure sqlite");
    db_migration::run_on_connection(&mut raw_conn).expect("run migrations");
    drop(raw_conn);

    let sqlite_combo_repo =
        Arc::new(ComboSqliteRepository::new(temp_db.path()).expect("open combo repo"));
    let sqlite_provider_repo =
        Arc::new(SqliteProviderRepository::new(temp_db.path()).expect("open provider repo"));

    let mut conn_idx = 0usize;
    for combo_idx in 0..COMBO_COUNT {
        let mut steps = Vec::with_capacity(STEPS_PER_COMBO);
        for step_idx in 0..STEPS_PER_COMBO {
            let connection = make_connection(conn_idx);
            conn_idx += 1;
            sqlite_provider_repo
                .create(&connection)
                .await
                .expect("seed provider connection");
            steps.push(ComboStep {
                provider_id: connection.provider_runtime_id.clone(),
                model: ModelId::new("gpt-4o"),
                connection_id: Some(connection.id),
                priority: (step_idx + 1) as u8,
            });
        }
        let combo = Combo::new(
            format!("bench-combo-{combo_idx:03}"),
            ComboStrategy::Priority,
            steps,
        );
        let combo_id = combo.id;
        ComboRepositoryPort::create(sqlite_combo_repo.as_ref(), &combo)
            .await
            .expect("seed combo");
        ComboAliasRepositoryPort::create(
            sqlite_combo_repo.as_ref(),
            ComboAlias {
                alias: ModelId::new(format!("rook/bench-combo-{combo_idx:03}")),
                combo_id,
                created_at: Utc::now(),
            },
        )
        .await
        .expect("seed combo alias");
    }

    let counting_combo = Arc::new(CountingComboRepo::new(sqlite_combo_repo.clone()));
    let counting_provider = Arc::new(CountingProviderRepo::new(sqlite_provider_repo.clone()));

    let usecase = RouteRequest::new(
        Arc::new(NoopRouter),
        Arc::new(InMemoryCache::new(
            std::time::Duration::from_secs(60),
            Some(16),
        )),
        Arc::new(NoopAudit),
        None,
        Some(counting_provider.clone()),
        Some(counting_combo.clone()),
        Arc::new(PricingConfig::default()),
        Arc::new(NoopModelAliasRepo),
        ModelAliasesConfig {
            enabled: false,
            auto_seed: false,
        },
        None,
    )
    .with_combo_alias_repository(counting_combo.clone());

    let restrictions = ApiKeyRestrictions::default();

    // Warmup
    let warmup_list = ComboRepositoryPort::list(sqlite_combo_repo.as_ref())
        .await
        .expect("warmup list");
    assert_eq!(warmup_list.len(), COMBO_COUNT);
    let warmup_aliases = usecase.visible_combo_aliases(&restrictions).await;
    assert_eq!(warmup_aliases.len(), COMBO_COUNT);

    // Measure ComboSqliteRepository::list
    let list_start = Instant::now();
    for _ in 0..ITERATIONS {
        let combos = ComboRepositoryPort::list(sqlite_combo_repo.as_ref())
            .await
            .expect("list combos");
        assert_eq!(combos.len(), COMBO_COUNT);
    }
    let list_avg_us = list_start.elapsed().as_micros() as f64 / ITERATIONS as f64;

    // Measure RouteRequest::visible_combo_aliases
    counting_combo.reset();
    counting_provider.reset();
    let visible_start = Instant::now();
    for _ in 0..ITERATIONS {
        let aliases = usecase.visible_combo_aliases(&restrictions).await;
        assert_eq!(aliases.len(), COMBO_COUNT);
    }
    let visible_avg_us = visible_start.elapsed().as_micros() as f64 / ITERATIONS as f64;

    let alias_list_per_call = counting_combo.alias_list_calls.load(Ordering::SeqCst) / ITERATIONS;
    let combo_find_per_call = counting_combo.find_calls.load(Ordering::SeqCst) / ITERATIONS;
    let combo_find_many_per_call =
        counting_combo.find_many_calls.load(Ordering::SeqCst) / ITERATIONS;
    let routing_state_per_call =
        counting_provider.routing_state_calls.load(Ordering::SeqCst) / ITERATIONS;

    println!(
        "BENCHMARK (50 combos, 50 aliases, 3 pinned steps/combo, avg over {ITERATIONS} runs):\n  \
         ComboSqliteRepository::list: avg {list_avg_us:.1} us\n  \
         RouteRequest::visible_combo_aliases: avg {visible_avg_us:.1} us \
         (alias_list={alias_list_per_call}, combo_find={combo_find_per_call}, combo_find_many={combo_find_many_per_call}, routing_state_calls={routing_state_per_call})"
    );

    assert_eq!(alias_list_per_call, 1);
    assert_eq!(combo_find_per_call, 0);
    assert_eq!(combo_find_many_per_call, 1);
    assert_eq!(routing_state_per_call, 1);
}
