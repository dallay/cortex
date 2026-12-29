// di — dependency injection container
//
// This is the ONLY place where all crates are assembled.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use alias_sqlite::SqliteModelAliasRepository;
use audit_sqlite::{SqliteAudit, SqliteUsageRepository};
use auth_sqlite::{SqliteApiKeyRepository, SqliteSessionRepository, SqliteUserRepository};
use cache_memory::InMemoryCache;
use combo_sqlite::ComboSqliteRepository;
use encryption_inmemory::{AesGcmKeyManager, Argon2idHasher};
use models_catalog::StaticModelCatalog;

#[cfg(test)]
#[path = "di_catalog_tests.rs"]
mod catalog_tests;
use provider_sqlite::SqliteProviderRepository;
#[allow(unused_imports)]
use providers_ollama::OllamaProvider;
use rook_core::{
    ApiKeyRepositoryPort, ApiKeyTier, AuditPort, CachePort, Combo, ComboAliasRepositoryPort,
    ComboRepositoryPort, ComboStep, ComboStrategy, ConnectionId, DecryptedCredentials,
    ModelAliasRepositoryPort, ModelCatalogPort, PasswordHasher, ProviderDescriptor, ProviderId,
    ProviderPort, ProviderRegistryPort, ProviderRepositoryPort, QuotaObservation,
    QuotaObservationRecorderPort, RouterPort, SessionRepositoryPort, UsageRecorderPort,
};
use rook_usecases::{
    AuthenticateClientApi, BootstrapStatus, EnsureAdminUser, FallbackRouter, HealthCheck,
    ManageConnections, ManageConnectionsError, ManageProviders, ProviderBuildInput,
    ProviderBuilderPort, RookUsecases, RouteRequest, SetAdminPassword, ValidateSession,
};
use shared_kernel::{ComboId, ModelId};

use crate::config::RookConfig;

/// Generate a cryptographically random setup token with a recognisable prefix.
pub fn generate_setup_token() -> String {
    use rand::RngExt;
    let mut rng = rand::rng();
    let bytes: Vec<u8> = (0..24).map(|_| rng.random::<u8>()).collect();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("rk-setup-{hex}")
}

/// Run pending database migrations at startup.
///
/// Called BEFORE building the DI container to ensure the schema is up-to-date
/// before any repository uses the database. Fails fast if migrations fail.
pub fn run_startup_migrations(db_path: &str) -> anyhow::Result<usize> {
    db_migration::run_migrations(db_path)
}

pub struct RookContainer {
    pub usecases: Arc<RookUsecases>,
    pub session_validator: Arc<ValidateSession>,
    pub laravel_csrf_guard: Arc<crate::csrf::CsrfGuard>,
    pub laravel_api_key_rate_limiter: Arc<crate::api_key_rate_limiter::ApiKeyRateLimiter>,
    pub(crate) laravel_rate_limit_rules_store: Option<crate::app::rate_limits::RateLimitRuleStore>,
    #[cfg(test)]
    pub authz_config: transport_axum::authz::AuthzConfig,
    #[cfg(test)]
    pub login_rate_limiter: Arc<transport_axum::LoginRateLimiter>,
    pub laravel_login_rate_limiter: Arc<crate::login_rate_limiter::LoginRateLimiter>,
    #[cfg(test)]
    pub ip_rate_limiter: Arc<transport_axum::IpRateLimiter>,
    #[cfg(test)]
    pub api_key_rate_limiter: Arc<transport_axum::ApiKeyRateLimiter>,
    #[cfg(test)]
    pub csrf_guard: Arc<transport_axum::CsrfGuard>,
    #[cfg(test)]
    pub rate_limit_store: Option<transport_axum::handlers::rate_limits::RateLimitRuleStore>,
    /// Concrete usage repository — used for retention sweep task.
    pub usage_repository: Arc<SqliteUsageRepository>,
    /// Upstream quota observation recorder — kept distinct from local usage history.
    pub quota_observation_recorder: Arc<dyn QuotaObservationRecorderPort>,
    /// Usage config — retention_days and sweep_interval_hours for retention sweep.
    pub usage_config: crate::config::UsageConfig,
    /// Sanitized read-only runtime settings snapshot for the settings dashboard.
    pub runtime_settings: crate::config::RuntimeSettingsSnapshot,
}

pub fn build_cache_port(config: &RookConfig) -> Arc<dyn CachePort> {
    if config.cache.enabled {
        Arc::new(InMemoryCache::new(
            config.cache.ttl(),
            config.cache.max_entries,
        ))
    } else {
        Arc::new(NoOpCache)
    }
}

pub fn build_api_key_auth(
    config: &RookConfig,
    api_key_repo: &Arc<dyn ApiKeyRepositoryPort>,
    registry: &Arc<dyn ProviderRegistryPort>,
) -> anyhow::Result<(
    Option<AuthenticateClientApi>,
    Option<rook_usecases::ManageApiKeys>,
)> {
    if !config.auth.api_keys.enabled {
        return Ok((None, None));
    }
    let hash_secret = resolve_api_key_secret(&config.database.db_path)?;
    Ok(build_api_key_auth_with_secret(
        config,
        api_key_repo,
        registry,
        hash_secret,
    ))
}

/// Build the API key use cases from an already resolved hash secret.
///
/// The composition root resolves the persistent secret once and shares it with
/// every consumer, so the file-backed secret is read a single time.
fn build_api_key_auth_with_secret(
    config: &RookConfig,
    api_key_repo: &Arc<dyn ApiKeyRepositoryPort>,
    registry: &Arc<dyn ProviderRegistryPort>,
    hash_secret: String,
) -> (
    Option<AuthenticateClientApi>,
    Option<rook_usecases::ManageApiKeys>,
) {
    if !config.auth.api_keys.enabled {
        return (None, None);
    }
    (
        Some(AuthenticateClientApi::new(
            api_key_repo.clone(),
            hash_secret.clone(),
        )),
        Some(rook_usecases::ManageApiKeys::new(
            api_key_repo.clone(),
            hash_secret,
            registry.clone(),
        )),
    )
}

pub fn build_provider_key_manager(
    config: &RookConfig,
) -> anyhow::Result<Option<Arc<AesGcmKeyManager>>> {
    if !config.provider_crud.enabled {
        return Ok(None);
    }
    let passphrase = required_env("ENCRYPTION_PASSPHRASE", "provider_crud.enabled")?;
    let salt = required_env("ENCRYPTION_SALT", "provider_crud.enabled")?;
    let key_manager = Arc::new(
        AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt)
            .map_err(|e| anyhow::anyhow!("invalid provider CRUD encryption config: {e}"))?,
    );
    Ok(Some(key_manager))
}

pub fn build_manage_connections(
    config: &RookConfig,
    provider_repo: &Arc<dyn ProviderRepositoryPort>,
    registry: &Arc<dyn ProviderRegistryPort>,
    model_catalog: &Arc<dyn ModelCatalogPort>,
    quota_observation_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
) -> anyhow::Result<Option<ManageConnections>> {
    let key_manager = build_provider_key_manager(config)?;
    Ok(build_manage_connections_with_key_manager(
        config,
        provider_repo,
        registry,
        model_catalog,
        quota_observation_recorder,
        key_manager,
    ))
}

fn build_manage_connections_with_key_manager(
    config: &RookConfig,
    provider_repo: &Arc<dyn ProviderRepositoryPort>,
    registry: &Arc<dyn ProviderRegistryPort>,
    model_catalog: &Arc<dyn ModelCatalogPort>,
    quota_observation_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    key_manager: Option<Arc<AesGcmKeyManager>>,
) -> Option<ManageConnections> {
    let key_manager = key_manager?;
    let endpoint_policy = config.provider_endpoint_policy.clone();
    let builder: Arc<dyn ProviderBuilderPort> = Arc::new(DynamicProviderBuilder::new(
        model_catalog.clone(),
        quota_observation_recorder,
        Arc::new(config.pricing.clone()),
    ));
    Some(
        ManageConnections::new(
            provider_repo.clone(),
            registry.clone(),
            key_manager,
            builder,
        )
        .with_endpoint_policy(endpoint_policy),
    )
}

#[cfg(test)]
fn build_rate_limit_store(
    config: &RookConfig,
) -> Option<transport_axum::handlers::rate_limits::RateLimitRuleStore> {
    if config.rate_limiting.enabled {
        Some(transport_axum::handlers::rate_limits::RateLimitRuleStore::new())
    } else {
        None
    }
}

fn resolve_setup_token_value(is_initialized: bool) -> Option<String> {
    if is_initialized {
        return None;
    }
    let token = std::env::var("ROOK_SETUP_TOKEN")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(generate_setup_token);
    Some(token)
}

#[cfg(unix)]
fn optional_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(unix)]
fn resolve_codex_key_manager(
    provider_key_manager: Option<&Arc<AesGcmKeyManager>>,
    explicit_codex_config: bool,
) -> anyhow::Result<Arc<AesGcmKeyManager>> {
    let codex_pass = optional_env("ROOK_CODEX_ENCRYPTION_PASSPHRASE");
    let codex_salt = optional_env("ROOK_CODEX_ENCRYPTION_SALT");

    match (codex_pass, codex_salt) {
        (Some(passphrase), Some(salt)) => Ok(Arc::new(
            AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt)
                .map_err(|_| anyhow::anyhow!("invalid Codex encryption configuration"))?,
        )),
        (Some(_), None) => anyhow::bail!(
            "ROOK_CODEX_ENCRYPTION_SALT must be set when ROOK_CODEX_ENCRYPTION_PASSPHRASE is set"
        ),
        (None, Some(_)) => anyhow::bail!(
            "ROOK_CODEX_ENCRYPTION_PASSPHRASE must be set when ROOK_CODEX_ENCRYPTION_SALT is set"
        ),
        (None, None) => {
            if let Some(km) = provider_key_manager {
                return Ok(km.clone());
            }
            if explicit_codex_config {
                let passphrase = required_env(
                    "ROOK_CODEX_ENCRYPTION_PASSPHRASE",
                    "server.codex_accounts is configured",
                )?;
                let salt = required_env(
                    "ROOK_CODEX_ENCRYPTION_SALT",
                    "server.codex_accounts is configured",
                )?;
                return Ok(Arc::new(
                    AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt)
                        .map_err(|_| anyhow::anyhow!("invalid Codex encryption configuration"))?,
                ));
            }
            anyhow::bail!("Codex encryption key manager unavailable")
        }
    }
}

#[cfg(unix)]
fn default_codex_state_dir(db_path: &str) -> anyhow::Result<Option<std::path::PathBuf>> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    if db_path.is_empty() || db_path == ":memory:" {
        return Ok(None);
    }
    // Operator-configured SQLite db_path at startup; Path::new derives the sibling codex-state dir.
    // Evidence: docs/security/semgrep-path-exceptions.md#rook-db-dir
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let db = Path::new(db_path);
    anyhow::ensure!(
        !db.components()
            .any(|c| matches!(c, std::path::Component::ParentDir)),
        "database.db_path must not contain parent directory traversal ('..')"
    );
    let Some(parent) = db.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(None);
    };
    let abs_parent = if parent.is_absolute() {
        parent.to_path_buf()
    } else {
        std::env::current_dir()?.join(parent)
    };
    if !abs_parent.exists() {
        std::fs::create_dir_all(&abs_parent)?;
    }
    let canonical_parent = std::fs::canonicalize(&abs_parent)?;
    let state_dir = canonical_parent.join("codex-state");
    anyhow::ensure!(
        state_dir.starts_with(&canonical_parent),
        "Codex state directory must stay within the database parent directory"
    );
    match std::fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            anyhow::ensure!(
                !meta.file_type().is_symlink()
                    && meta.is_dir()
                    && meta.permissions().mode() & 0o077 == 0,
                "Codex state directory {} must be a private (0700) directory and not a symlink",
                state_dir.display()
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new().mode(0o700).create(&state_dir)?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(Some(state_dir))
}

#[cfg(unix)]
struct CodexExtraProviders {
    store: Arc<providers_openai::codex::CodexProfileStore>,
}

#[cfg(unix)]
#[async_trait]
impl rook_core::ExtraProvidersPort for CodexExtraProviders {
    async fn list_providers(&self) -> Vec<Arc<dyn ProviderPort>> {
        self.store.build_providers().await
    }
}

/// Several extra provider sources (Codex, SIWC) presented as one port.
struct CompositeExtraProviders(Vec<Arc<dyn rook_core::ExtraProvidersPort>>);

#[async_trait]
impl rook_core::ExtraProvidersPort for CompositeExtraProviders {
    async fn list_providers(&self) -> Vec<Arc<dyn ProviderPort>> {
        let mut providers = Vec::new();
        for source in &self.0 {
            providers.extend(source.list_providers().await);
        }
        providers
    }
}

#[cfg(unix)]
type SiwcEndpointsOverride = Option<providers_openai::siwc::oauth::SiwcEndpoints>;
#[cfg(not(unix))]
type SiwcEndpointsOverride = Option<std::convert::Infallible>;

#[cfg(unix)]
struct SiwcExtraProviders(Arc<providers_openai::siwc::runtime::SiwcRuntime>);

#[cfg(unix)]
#[async_trait]
impl rook_core::ExtraProvidersPort for SiwcExtraProviders {
    async fn list_providers(&self) -> Vec<Arc<dyn ProviderPort>> {
        self.0.providers()
    }
}

/// Sign in with ChatGPT key: its own `ROOK_SIWC_ENCRYPTION_*` pair, else the
/// provider CRUD key. There is no plaintext fallback.
#[cfg(unix)]
pub fn resolve_siwc_key_manager(
    provider_key_manager: Option<&Arc<AesGcmKeyManager>>,
) -> anyhow::Result<Arc<AesGcmKeyManager>> {
    match (
        optional_env("ROOK_SIWC_ENCRYPTION_PASSPHRASE"),
        optional_env("ROOK_SIWC_ENCRYPTION_SALT"),
    ) {
        (Some(passphrase), Some(salt)) => Ok(Arc::new(
            AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt)
                .map_err(|_| anyhow::anyhow!("invalid SIWC encryption configuration"))?,
        )),
        (Some(_), None) => anyhow::bail!(
            "ROOK_SIWC_ENCRYPTION_SALT must be set when ROOK_SIWC_ENCRYPTION_PASSPHRASE is set"
        ),
        (None, Some(_)) => anyhow::bail!(
            "ROOK_SIWC_ENCRYPTION_PASSPHRASE must be set when ROOK_SIWC_ENCRYPTION_SALT is set"
        ),
        (None, None) => provider_key_manager.cloned().ok_or_else(|| {
            anyhow::anyhow!(
                "Sign in with ChatGPT requires ROOK_SIWC_ENCRYPTION_PASSPHRASE and \
                 ROOK_SIWC_ENCRYPTION_SALT (or provider CRUD encryption)"
            )
        }),
    }
}

/// Open the SIWC store for `config.server.siwc` (explicit opt-in).
#[cfg(unix)]
pub fn open_siwc_store(
    config: &RookConfig,
    provider_key_manager: Option<&Arc<AesGcmKeyManager>>,
) -> anyhow::Result<Option<Arc<providers_openai::siwc::store::SiwcStore>>> {
    let Some(siwc) = config.server.siwc.as_ref() else {
        return Ok(None);
    };
    anyhow::ensure!(
        siwc.state_dir.is_absolute(),
        "server.siwc.state_dir must be an absolute path"
    );
    let key_manager: Arc<dyn rook_core::KeyManager> =
        resolve_siwc_key_manager(provider_key_manager)?;
    Ok(Some(Arc::new(
        providers_openai::siwc::store::SiwcStore::open(&siwc.state_dir, key_manager)?,
    )))
}

#[cfg(unix)]
fn build_siwc_runtime(
    config: &RookConfig,
    provider_key_manager: Option<&Arc<AesGcmKeyManager>>,
    endpoints: SiwcEndpointsOverride,
) -> anyhow::Result<Option<Arc<providers_openai::siwc::runtime::SiwcRuntime>>> {
    let Some(store) = open_siwc_store(config, provider_key_manager)? else {
        return Ok(None);
    };
    // The opt-in runtime owns its stable host ID: created once under the
    // store's exclusive lock, never replaced; an invalid one blocks startup.
    store.ensure_host_id().map_err(|error| {
        error.context("could not initialize the SIWC host ID (see docs/rook/deployment.md)")
    })?;
    let endpoints =
        endpoints.unwrap_or_else(providers_openai::siwc::oauth::SiwcEndpoints::official);
    Ok(Some(providers_openai::siwc::runtime::SiwcRuntime::new(
        store, endpoints,
    )?))
}

/// Serialises unmanaged registry rebuilds shared by every account-change source.
type RegistryRefreshLock = Arc<tokio::sync::Mutex<()>>;

/// Publish the extra providers when provider CRUD is disabled. The lock is held
/// from snapshot through publication, so an older snapshot can never replace a
/// newer one.
async fn publish_extra_providers(
    extra: &dyn rook_core::ExtraProvidersPort,
    registry: &dyn ProviderRegistryPort,
    lock: &tokio::sync::Mutex<()>,
) {
    let _serialized = lock.lock().await;
    let providers = extra.list_providers().await;
    let _ = registry.replace_all(providers);
}

/// Rebuild the provider registry after an account change.
fn registry_refresh_callback(
    usecases: &Arc<rook_usecases::RookUsecases>,
    extra: Option<Arc<dyn rook_core::ExtraProvidersPort>>,
    router: Arc<FallbackRouter>,
    lock: RegistryRefreshLock,
    source: &'static str,
) -> CodexChangeCallback {
    let weak_usecases = Arc::downgrade(usecases);
    Arc::new(move || {
        let extra = extra.clone();
        let router = router.clone();
        let lock = lock.clone();
        if let Some(usecases) = weak_usecases.upgrade() {
            tokio::spawn(async move {
                if let Some(mc) = usecases.manage_connections.as_ref() {
                    if let Err(error) = mc.refresh_registry().await {
                        tracing::warn!(%error, source, "failed to refresh registry after account change");
                    }
                } else if let Some(extra) = extra {
                    publish_extra_providers(extra.as_ref(), router.as_ref(), &lock).await;
                }
            });
        }
    })
}

type CodexChangeCallback = Arc<dyn Fn() + Send + Sync>;
type RegisterCodexOnChange = Box<dyn FnOnce(CodexChangeCallback)>;

struct CodexAccountsRuntime {
    port: Arc<dyn rook_core::codex_accounts::CodexAccountsPort>,
    extra_providers: Arc<dyn rook_core::ExtraProvidersPort>,
    register_on_change: RegisterCodexOnChange,
}

fn build_codex_accounts(
    config: &RookConfig,
    provider_key_manager: Option<&Arc<AesGcmKeyManager>>,
) -> anyhow::Result<Option<CodexAccountsRuntime>> {
    let explicit = config.server.codex_accounts.as_ref();
    if explicit.is_some() {
        anyhow::ensure!(
            config.server.host == "127.0.0.1",
            "Codex account linking requires server.host = 127.0.0.1"
        );
    } else if config.server.host != "127.0.0.1" || provider_key_manager.is_none() {
        return Ok(None);
    }

    #[cfg(unix)]
    {
        let client_id = explicit
            .map(|a| a.client_id.clone())
            .unwrap_or_else(crate::config::default_codex_client_id);
        let state_dir = match explicit.and_then(|a| a.state_dir.clone()) {
            Some(dir) => dir,
            None => match default_codex_state_dir(&config.database.db_path)? {
                Some(dir) => dir,
                None => return Ok(None),
            },
        };
        let key_manager = resolve_codex_key_manager(provider_key_manager, explicit.is_some())?;
        let store = Arc::new(providers_openai::codex::CodexProfileStore::open(
            &client_id,
            &state_dir,
            key_manager,
        )?);
        let port: Arc<dyn rook_core::codex_accounts::CodexAccountsPort> = store.clone();
        let extra_providers: Arc<dyn rook_core::ExtraProvidersPort> =
            Arc::new(CodexExtraProviders {
                store: store.clone(),
            });
        let register_on_change: RegisterCodexOnChange = Box::new(move |cb| store.set_on_change(cb));
        Ok(Some(CodexAccountsRuntime {
            port,
            extra_providers,
            register_on_change,
        }))
    }
    #[cfg(not(unix))]
    {
        if explicit.is_some() {
            anyhow::bail!("Codex account linking requires a Unix host");
        }
        Ok(None)
    }
}

impl RookContainer {
    pub async fn shutdown(&self) -> anyhow::Result<()> {
        if let Some(accounts) = &self.usecases.codex_accounts {
            accounts.shutdown().await;
        }
        self.usage_repository.shutdown().await?;
        Ok(())
    }

    pub async fn build(config: &RookConfig) -> anyhow::Result<Self> {
        let provider_key_manager = build_provider_key_manager(config)?;
        Self::build_with_provider_key_manager(config, provider_key_manager).await
    }

    /// Compose Rook with an already resolved key manager. Production uses [Self::build]
    /// to enforce the existing environment-based provider encryption configuration.
    pub async fn build_with_provider_key_manager(
        config: &RookConfig,
        provider_key_manager: Option<Arc<AesGcmKeyManager>>,
    ) -> anyhow::Result<Self> {
        Self::build_inner(config, provider_key_manager, None).await
    }

    /// Test seam: compose with fixture-only SIWC endpoints. The endpoints type
    /// accepts nothing but `http://127.0.0.1:<port>`; production composition
    /// always uses the official endpoints and offers no configuration override.
    #[cfg(unix)]
    #[doc(hidden)]
    pub async fn build_with_siwc_test_endpoints(
        config: &RookConfig,
        provider_key_manager: Option<Arc<AesGcmKeyManager>>,
        endpoints: providers_openai::siwc::oauth::SiwcEndpoints,
    ) -> anyhow::Result<Self> {
        Self::build_inner(config, provider_key_manager, Some(endpoints)).await
    }

    async fn build_inner(
        config: &RookConfig,
        provider_key_manager: Option<Arc<AesGcmKeyManager>>,
        siwc_endpoints: SiwcEndpointsOverride,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            config.provider_crud.enabled == provider_key_manager.is_some(),
            "provider encryption key manager must be present exactly when provider CRUD is enabled"
        );
        let codex_runtime = build_codex_accounts(config, provider_key_manager.as_ref())?;
        let (codex_accounts, codex_only_extra, codex_on_change) = match codex_runtime {
            Some(rt) => (
                Some(rt.port),
                Some(rt.extra_providers),
                Some(rt.register_on_change),
            ),
            None => (None, None, None),
        };

        #[cfg(unix)]
        let siwc_runtime =
            build_siwc_runtime(config, provider_key_manager.as_ref(), siwc_endpoints)?;
        #[cfg(not(unix))]
        {
            let _ = siwc_endpoints;
            anyhow::ensure!(
                config.server.siwc.is_none(),
                "Sign in with ChatGPT requires a Unix host"
            );
        }
        #[cfg(unix)]
        let siwc_accounts: Option<Arc<dyn rook_core::siwc::SiwcAccountsPort>> = siwc_runtime
            .clone()
            .map(|runtime| runtime as Arc<dyn rook_core::siwc::SiwcAccountsPort>);
        #[cfg(not(unix))]
        let siwc_accounts: Option<Arc<dyn rook_core::siwc::SiwcAccountsPort>> = None;

        let mut extra_sources: Vec<Arc<dyn rook_core::ExtraProvidersPort>> =
            codex_only_extra.into_iter().collect();
        #[cfg(unix)]
        if let Some(runtime) = &siwc_runtime {
            extra_sources.push(Arc::new(SiwcExtraProviders(runtime.clone())));
        }
        let codex_extra_providers: Option<Arc<dyn rook_core::ExtraProvidersPort>> =
            match extra_sources.len() {
                0 => None,
                1 => extra_sources.pop(),
                _ => Some(Arc::new(CompositeExtraProviders(extra_sources))),
            };
        let model_catalog: Arc<dyn ModelCatalogPort> = Arc::new(
            StaticModelCatalog::with_declarations(config.model_catalog.clone())
                .map_err(anyhow::Error::msg)?,
        );
        let default_combo = config
            .routing
            .default_combo
            .as_deref()
            .map(ComboId::parse_str)
            .transpose()
            .map_err(|error| {
                anyhow::anyhow!("invalid routing.default_combo: expected a combo UUID: {error}")
            })?;
        // Run startup migrations once before constructing any repositories
        run_startup_migrations(&config.database.db_path)?;

        // 1. Cache
        let cache: Arc<dyn CachePort> = build_cache_port(config);

        // 2. Audit
        let audit: Arc<dyn AuditPort> = Arc::new(SqliteAudit::new(&config.database.db_path)?);

        // 3. Router and provider registry — starts empty, populated via refresh_registry
        let policy: rook_core::PolicyKind = config.routing.strategy.into();
        let fallback_router: Arc<FallbackRouter> = Arc::new(FallbackRouter::new_empty(policy));
        fallback_router.update_weights(config.routing.weights_by_provider());
        let router: Arc<dyn RouterPort> = fallback_router.clone();
        let registry: Arc<dyn ProviderRegistryPort> = fallback_router.clone();

        // 4. Auth — user/session repos and password hasher
        let user_repo: Arc<dyn rook_core::UserRepositoryPort> =
            Arc::new(SqliteUserRepository::new(&config.database.db_path)?);
        let session_repo: Arc<dyn SessionRepositoryPort> =
            Arc::new(SqliteSessionRepository::new(&config.database.db_path)?);
        let hasher: Arc<dyn PasswordHasher> = Arc::new(Argon2idHasher::new());

        // Model catalog — shared across DynamicProviderBuilder and RookUsecases

        // 5. Build ValidateSession for middleware
        let validate_session = Arc::new(ValidateSession::new(
            session_repo.clone(),
            user_repo.clone(),
        ));

        // Resolve persistent signing material once. CSRF uses a domain-separated
        // key derived from this secret, including when API-key auth is disabled.
        let hash_secret = resolve_api_key_secret(&config.database.db_path)?;
        let csrf_signing_key = crate::csrf::derive_csrf_signing_key(hash_secret.as_bytes());

        // 6. Auth use cases
        let bootstrap_status = BootstrapStatus::new(user_repo.clone());
        let ensure_admin_user = EnsureAdminUser::new(user_repo.clone());
        let set_admin_password = SetAdminPassword::new(user_repo.clone(), hasher.clone());
        let login =
            rook_usecases::Login::new(user_repo.clone(), session_repo.clone(), hasher.clone());
        let logout = rook_usecases::Logout::new(session_repo.clone());

        let sqlite_api_key_repo = Arc::new(SqliteApiKeyRepository::new(&config.database.db_path)?);
        let api_key_repo: Arc<dyn ApiKeyRepositoryPort> = sqlite_api_key_repo.clone();
        let spending_budget_ledger: Arc<dyn rook_core::SpendingBudgetLedgerPort> =
            sqlite_api_key_repo.clone();

        let (authenticate_client_api, manage_api_keys) =
            build_api_key_auth_with_secret(config, &api_key_repo, &registry, hash_secret.clone());

        // 7. Build shared provider repository for manage_connections AND usage/connection lookup
        // Single shared instance — NOT duplicated for RouteRequest.
        let provider_repo: Arc<dyn ProviderRepositoryPort> =
            Arc::new(SqliteProviderRepository::new(&config.database.db_path)?);
        let provider_repository_for_usage: Option<Arc<dyn ProviderRepositoryPort>> =
            if config.provider_crud.enabled {
                Some(provider_repo.clone())
            } else {
                None
            };

        // 7a. Usage repository — concrete SqliteUsageRepository stored on container for retention
        let sqlite_usage: Arc<SqliteUsageRepository> = Arc::new(
            // Operator SQLite path; Path::new only converts; constructor opens authorized DB.
            // Evidence: docs/security/semgrep-path-exceptions.md#rook-usage-db
            // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
            SqliteUsageRepository::new(Path::new(&config.database.db_path))
                .map_err(|e| anyhow::anyhow!("failed to create usage repository: {e}"))?,
        );
        let usage_recorder: Option<Arc<dyn UsageRecorderPort>> = Some(sqlite_usage.clone());
        let quota_observation_recorder: Arc<dyn QuotaObservationRecorderPort> =
            sqlite_usage.clone();

        // 7b. ManageConnections (provider CRUD) — shares the recorder with provider adapters.
        let manage_connections = build_manage_connections_with_key_manager(
            config,
            &provider_repo,
            &registry,
            &model_catalog,
            Some(quota_observation_recorder.clone()),
            provider_key_manager,
        )
        .map(|mc| match codex_extra_providers.clone() {
            Some(extra) => mc.with_extra_providers(extra),
            None => mc,
        });

        // 7c. Combo repository — SQLite-backed combo storage.
        // The same SQLite file backs combo aliases (V7 table); a second
        // connection serves the alias port (each repo owns its connection
        // with FK enforcement, same as provider/alias repos above).
        let combo_repo: Arc<dyn ComboRepositoryPort> =
            Arc::new(ComboSqliteRepository::new(&config.database.db_path)?);
        let combo_alias_repo: Arc<dyn ComboAliasRepositoryPort> =
            Arc::new(ComboSqliteRepository::new(&config.database.db_path)?);

        // 7d. Model alias repository — SQLite-backed alias storage
        let alias_repo: Arc<dyn ModelAliasRepositoryPort> =
            Arc::new(SqliteModelAliasRepository::new(&config.database.db_path)?);

        // 7e. Seed built-in aliases if enabled
        if config.model_aliases.auto_seed {
            let builtin_aliases = alias_sqlite::builtin::DEFAULT_ALIASES
                .iter()
                .map(|(alias, canonical, provider_id)| rook_core::ModelAlias {
                    alias: shared_kernel::ModelId::new(*alias),
                    canonical: shared_kernel::ModelId::new(*canonical),
                    provider_id: provider_id.map(shared_kernel::ProviderId::new),
                    created_at: shared_kernel::Utc::now(),
                })
                .collect::<Vec<_>>();

            match alias_repo.seed(builtin_aliases).await {
                Ok(count) => {
                    tracing::info!(count, "Seeded default model aliases");
                }
                Err(e) => {
                    tracing::warn!(error = ?e, "Failed to seed model aliases");
                }
            }
        }

        // 8. Run async initialization tasks concurrently:
        // - registry refresh (if provider_crud enabled)
        // - ensure admin user exists
        //
        // Using tokio::join! to run both on the async runtime without blocking any thread.
        let (refresh_result, admin_result) = tokio::join!(
            async {
                if let Some(ref mc) = manage_connections {
                    mc.refresh_registry().await
                } else if let Some(ref extra) = codex_extra_providers {
                    let providers = extra.list_providers().await;
                    let _ = fallback_router.replace_all(providers);
                    Ok(())
                } else {
                    Ok(())
                }
            },
            ensure_admin_user.execute()
        );

        if let Err(e) = refresh_result {
            tracing::warn!(error = %e, "initial registry refresh failed, starting with empty registry");
        }
        if let Some(ref manage_connections) = manage_connections {
            manage_connections.start_oauth_refresh_task();
        }

        let admin =
            admin_result.map_err(|e| anyhow::anyhow!("failed to ensure admin user: {}", e))?;
        tracing::info!(admin_id = %admin.id, "admin user ready");

        // 8b. Seed combos from config into SQLite
        seed_combos_from_config(&combo_repo, &config.combos, default_combo).await?;
        if let Some(id) = default_combo {
            let combo = combo_repo
                .find(&id)
                .await
                .map_err(|error| anyhow::anyhow!("cannot validate routing.default_combo {id}: {error}"))?
                .ok_or_else(|| anyhow::anyhow!("routing.default_combo {id} does not exist; create the combo or remove routing.default_combo"))?;
            combo
                .validate()
                .map_err(|error| anyhow::anyhow!("invalid routing.default_combo {id}: {error}"))?;
        }

        // 9. Use cases
        // Create telemetry tracker and spawn cleanup task if enabled
        let telemetry_tracker = if config.telemetry.enabled {
            let telemetry_config: observability::TelemetryConfig = config.telemetry.clone().into();
            let tracker = Arc::new(observability::TelemetryTracker::new(telemetry_config));
            // Spawn background cleanup task
            let _cleanup_task = tracker.clone().start_cleanup_task();
            Some(tracker)
        } else {
            None
        };

        // Create HealthCheck and spawn background task
        let health_check = Arc::new(HealthCheck::new(registry));
        let health_check_interval =
            std::time::Duration::from_secs(config.server.health_check_interval_secs);
        let _health_check_task =
            HealthCheck::spawn_background_task(health_check.clone(), health_check_interval);

        let usecases: Arc<rook_usecases::RookUsecases> = Arc::new(
            rook_usecases::RookUsecases::new(
                RouteRequest::new(
                    router.clone(),
                    cache.clone(),
                    audit.clone(),
                    usage_recorder.clone(),
                    provider_repository_for_usage,
                    Some(combo_repo.clone()),
                    Arc::new(config.pricing.clone()),
                    alias_repo.clone(),
                    config.model_aliases.clone().into(),
                    telemetry_tracker,
                )
                .with_cache_ttl(config.cache.ttl())
                .with_combo_alias_repository(combo_alias_repo.clone())
                .with_default_combo(default_combo)
                .with_quota_observation_reader(quota_observation_recorder.clone())
                .with_spending_budget_ledger(spending_budget_ledger),
                ManageProviders::new(router.clone()),
                health_check,
                authenticate_client_api.clone(),
                manage_connections,
                manage_api_keys,
                usage_recorder.clone(),
                bootstrap_status.clone(),
                ensure_admin_user,
                set_admin_password,
                login,
                logout,
                Arc::new(tokio::sync::RwLock::new(None)),
                session_repo.clone(),
                model_catalog.clone(),
                fallback_router.clone(),
            )
            .with_quota_observation_reader(quota_observation_recorder.clone())
            .with_codex_accounts(codex_accounts)
            .with_siwc_accounts(siwc_accounts),
        );

        let registry_refresh_lock: RegistryRefreshLock = Arc::new(tokio::sync::Mutex::new(()));
        if let Some(register_on_change) = codex_on_change {
            register_on_change(registry_refresh_callback(
                &usecases,
                codex_extra_providers.clone(),
                fallback_router.clone(),
                registry_refresh_lock.clone(),
                "codex",
            ));
        }
        #[cfg(unix)]
        if let Some(runtime) = &siwc_runtime {
            runtime.set_on_change(registry_refresh_callback(
                &usecases,
                codex_extra_providers.clone(),
                fallback_router.clone(),
                registry_refresh_lock.clone(),
                "siwc",
            ));
        }

        // Check initialization state to decide on setup token.
        // Run AFTER usecases is built so we can write the token into it.
        let bootstrap_state = bootstrap_status.execute().await?;
        let setup_token_value = resolve_setup_token_value(bootstrap_state.is_initialized);

        // Write token into usecases so HTTP handlers can access it
        {
            let mut guard = usecases.setup_token.write().await;
            *guard = setup_token_value;
        }

        #[cfg(test)]
        let authz_config = transport_axum::authz::AuthzConfig::from_env_with_client_auth(
            authenticate_client_api,
            config.auth.api_keys.allow_env_fallback,
        )
        .with_session_validator(validate_session.clone())
        .with_bootstrap_status(bootstrap_status.clone());

        // Build rate limiter config from TOML
        #[cfg(test)]
        let rate_limiter_config = Arc::new(build_legacy_rate_limiter_config(&config.rate_limiting));

        // Build rate limit rule store if rate limiting is enabled
        #[cfg(test)]
        let rate_limit_store = build_rate_limit_store(config);
        let laravel_rate_limit_rules_store = config
            .rate_limiting
            .enabled
            .then(crate::app::rate_limits::RateLimitRuleStore::default);

        Ok(Self {
            usecases,
            session_validator: validate_session,
            laravel_csrf_guard: Arc::new(crate::csrf::CsrfGuard::with_signing_key(
                csrf_signing_key,
            )),
            #[cfg(test)]
            authz_config,
            #[cfg(test)]
            login_rate_limiter: Arc::new(transport_axum::LoginRateLimiter::new()),
            laravel_login_rate_limiter: Arc::new(crate::login_rate_limiter::LoginRateLimiter::new()),
            laravel_api_key_rate_limiter: Arc::new(
                crate::api_key_rate_limiter::ApiKeyRateLimiter::new(&config.rate_limiting),
            ),
            laravel_rate_limit_rules_store,
            #[cfg(test)]
            ip_rate_limiter: Arc::new(transport_axum::IpRateLimiter::with_capacity(
                config.rate_limiting.ip_limits.requests_per_minute,
            )),
            #[cfg(test)]
            api_key_rate_limiter: Arc::new(transport_axum::ApiKeyRateLimiter::with_config(
                rate_limiter_config,
            )),
            #[cfg(test)]
            csrf_guard: Arc::new(transport_axum::CsrfGuard::with_signing_key(
                csrf_signing_key,
            )),
            #[cfg(test)]
            rate_limit_store,
            usage_repository: sqlite_usage,
            quota_observation_recorder,
            usage_config: config.usage.clone(),
            runtime_settings: crate::config::RuntimeSettingsSnapshot::from(config),
        })
    }
}

fn required_env(name: &str, context: &str) -> anyhow::Result<String> {
    let value =
        std::env::var(name).map_err(|_| anyhow::anyhow!("{name} is required when {context}"))?;
    if value.trim().is_empty() {
        anyhow::bail!("{name} must not be empty when {context}");
    }
    Ok(value)
}

#[derive(Debug, Clone)]
pub struct ApiKeyRateLimiterConfig {
    pub enabled: bool,
    pub default_tier: ApiKeyTier,
    pub tiers: HashMap<ApiKeyTier, crate::config::TierConfig>,
}

/// Copy the application rate-limit settings into the composition contract.
pub fn build_application_rate_limiter_config(
    cfg: &crate::config::RateLimiterConfig,
) -> ApiKeyRateLimiterConfig {
    let mut tiers = HashMap::new();
    for (tier, tier_cfg) in &cfg.tiers {
        tiers.insert(
            *tier,
            crate::config::TierConfig {
                requests_per_minute: tier_cfg.requests_per_minute,
                requests_per_day: tier_cfg.requests_per_day,
            },
        );
    }

    ApiKeyRateLimiterConfig {
        enabled: cfg.enabled,
        default_tier: cfg.default_tier,
        tiers,
    }
}

#[cfg(test)]
fn build_legacy_rate_limiter_config(
    cfg: &crate::config::RateLimiterConfig,
) -> transport_axum::middleware::api_key_rate_limiter::RateLimiterConfig {
    use transport_axum::middleware::api_key_rate_limiter::{RateLimiterConfig, TierConfig};

    let application_config = build_application_rate_limiter_config(cfg);
    let tiers = application_config
        .tiers
        .into_iter()
        .map(|(tier, tier_config)| {
            (
                tier,
                TierConfig {
                    requests_per_minute: tier_config.requests_per_minute,
                    requests_per_day: tier_config.requests_per_day,
                },
            )
        })
        .collect();
    RateLimiterConfig {
        enabled: application_config.enabled,
        default_tier: application_config.default_tier,
        tiers,
    }
}

/// Resolve the API key hash secret.
///
/// Priority:
/// 1. `API_KEY_HASH_SECRET` env var (production / Docker).
/// 2. Persisted secret file next to the database (auto-created on first run).
///
/// The file-based fallback gives a zero-config experience for local usage
/// while keeping the secret stable across restarts.  Production deployments
/// should always set the env var so the secret is not stored on disk.
///
/// # Security note
/// The `db_path` parameter comes from internal configuration, not HTTP input.
/// This function validates the derived secret path to ensure it stays within
/// the database directory, preventing any possibility of path traversal even
/// in the unlikely event that config is manipulated.
//
// nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
// False positive — `db_path` is internal config, not HTTP request data.
// This rule targets Actix route handlers; this function is called at startup
// from DI code with values sourced from config files and environment variables.
fn is_in_memory_sqlite_target(path: &str) -> bool {
    path == ":memory:"
        || path.starts_with("file::memory:")
        || path.contains("mode=memory")
        || path.starts_with("mem:")
}

const MIN_API_KEY_HASH_SECRET_BYTES: usize = 32;
const MAX_API_KEY_SECRET_FILE_BYTES: u64 = 4 * 1024;

fn validate_api_key_secret(secret: String) -> anyhow::Result<String> {
    if secret.len() < MIN_API_KEY_HASH_SECRET_BYTES {
        anyhow::bail!(
            "API_KEY_HASH_SECRET must contain at least {MIN_API_KEY_HASH_SECRET_BYTES} bytes"
        );
    }
    Ok(secret)
}

fn resolve_api_key_secret(db_path: &str) -> anyhow::Result<String> {
    // 1. Explicit env var wins.
    if let Ok(s) = std::env::var("API_KEY_HASH_SECRET") {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return validate_api_key_secret(s);
        }
    }

    // 2. In-memory SQLite targets cannot persist a secret file.
    // Generate a transient secret and return it — no file I/O.
    if is_in_memory_sqlite_target(db_path) {
        tracing::warn!(
            "API_KEY_HASH_SECRET not set and db_path is in-memory — \
             generating transient secret. Set API_KEY_HASH_SECRET env var for persistence."
        );
        return validate_api_key_secret(generate_setup_token());
    }

    // 3. Filesystem path — resolve and validate, then check/create the secret file.
    // Expand `~` so we land next to the real DB file.
    let expanded = if db_path.starts_with('~') {
        let home = std::env::var("HOME").unwrap_or_default();
        std::path::PathBuf::from(db_path.replacen('~', &home, 1)) // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    } else {
        std::path::PathBuf::from(db_path) // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    };

    // Resolve symlinks and normalize to an absolute path.
    let abs_db = expanded.canonicalize().unwrap_or_else(|_| expanded.clone());

    // Validate that the resolved path is a file (not a directory), preventing
    // traversal beyond the intended database file path.
    if abs_db.is_dir() {
        anyhow::bail!("database path must be a file, not a directory: {}", db_path);
    }

    let secret_path = abs_db
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join("api_key_secret.key");

    // Defensive: compare canonicalized parents to handle filesystem aliases such as
    // symlinked temporary directories and Windows 8.3 paths, while still rejecting
    // an existing secret-file symlink that escapes the database directory.
    let db_parent = abs_db.parent().unwrap_or(std::path::Path::new("."));
    let db_parent_abs = db_parent
        .canonicalize()
        .unwrap_or_else(|_| db_parent.to_path_buf());
    let secret_abs = secret_path
        .canonicalize()
        .unwrap_or_else(|_| db_parent_abs.join("api_key_secret.key"));
    let secret_resolved_parent = secret_abs.parent().unwrap_or(std::path::Path::new("."));
    if secret_resolved_parent != db_parent_abs {
        anyhow::bail!(
            "secret path would escape database directory: {}",
            secret_path.display()
        );
    }

    load_or_create_persisted_secret(&secret_path)
}

#[cfg(test)]
mod registry_refresh_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct StubProvider(ProviderId);

    #[async_trait]
    impl ProviderPort for StubProvider {
        fn id(&self) -> &ProviderId {
            &self.0
        }
        fn supported_models(&self) -> &[ModelId] {
            &[]
        }
        fn api_format(&self) -> rook_core::ApiFormat {
            rook_core::ApiFormat::OpenAI
        }
        fn is_available(&self) -> bool {
            true
        }
        async fn health_check(&self) -> rook_core::HealthStatus {
            rook_core::HealthStatus::Healthy {
                provider: self.0.clone(),
                latency_ms: 1,
            }
        }
        async fn complete(
            &self,
            _: &rook_core::CompletionRequest,
        ) -> CortexResult<rook_core::CompletionResponse> {
            unreachable!("registry refresh never dispatches")
        }
        async fn stream(
            &self,
            _: &rook_core::CompletionRequest,
        ) -> CortexResult<rook_core::BoxStream<'static, CortexResult<rook_core::StreamChunk>>>
        {
            unreachable!("registry refresh never dispatches")
        }
    }

    /// The first snapshot is taken before an account change but returned only
    /// after the gate opens; every later snapshot sees the newer account set.
    struct GatedExtraProviders {
        calls: AtomicUsize,
        first_entered: tokio::sync::Notify,
        release_first: tokio::sync::Notify,
    }

    #[async_trait]
    impl rook_core::ExtraProvidersPort for GatedExtraProviders {
        async fn list_providers(&self) -> Vec<Arc<dyn ProviderPort>> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.first_entered.notify_one();
                self.release_first.notified().await;
                vec![Arc::new(StubProvider(ProviderId::new("siwc-old")))]
            } else {
                vec![Arc::new(StubProvider(ProviderId::new("siwc-new")))]
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn concurrent_unmanaged_refreshes_never_publish_a_stale_snapshot() {
        let extra = Arc::new(GatedExtraProviders {
            calls: AtomicUsize::new(0),
            first_entered: tokio::sync::Notify::new(),
            release_first: tokio::sync::Notify::new(),
        });
        let router = Arc::new(FallbackRouter::new_empty(rook_core::PolicyKind::Priority));
        let lock: RegistryRefreshLock = Arc::new(tokio::sync::Mutex::new(()));

        let spawn_refresh = || {
            let (extra, router, lock) = (extra.clone(), router.clone(), lock.clone());
            tokio::spawn(async move {
                publish_extra_providers(extra.as_ref(), router.as_ref(), &lock).await;
            })
        };

        let older = spawn_refresh();
        extra.first_entered.notified().await;
        let newer = spawn_refresh();
        // Current-thread runtime: let the newer refresh run as far as it can.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        extra.release_first.notify_one();
        older.await.unwrap();
        newer.await.unwrap();

        assert_eq!(
            ProviderRegistryPort::providers(router.as_ref()),
            vec![ProviderId::new("siwc-new")],
            "the registry must hold the snapshot taken after the last account change"
        );
    }
}

#[cfg(all(test, unix))]
mod siwc_host_id_tests {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::Arc;

    use encryption_inmemory::AesGcmKeyManager;

    use super::build_siwc_runtime;
    use crate::config::RookConfig;

    fn config(state_dir: &std::path::Path, db: &std::path::Path) -> RookConfig {
        toml::from_str(&format!(
            "[server]\nhost = \"127.0.0.1\"\nport = 0\n[server.siwc]\nstate_dir = {:?}\n\
             [routing]\nstrategy = \"priority\"\n[cache]\nenabled = false\nttl_secs = 60\n\
             [database]\ndb_path = {:?}\n",
            state_dir.display().to_string(),
            db.display().to_string(),
        ))
        .unwrap()
    }

    fn key() -> Arc<AesGcmKeyManager> {
        Arc::new(
            AesGcmKeyManager::from_passphrase_and_salt(
                "synthetic-test-passphrase",
                "AAAAAAAAAAAAAAAAAAAAAA",
            )
            .unwrap(),
        )
    }

    fn state_dir(root: &tempfile::TempDir) -> std::path::PathBuf {
        let dir = root.path().join("siwc");
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    #[test]
    fn starting_the_opt_in_runtime_creates_its_stable_host_id_once() {
        let root = tempfile::tempdir().unwrap();
        let dir = state_dir(&root);
        let config = config(&dir, &root.path().join("rook.db"));
        let key = key();
        let first = {
            let runtime = build_siwc_runtime(&config, Some(&key), None)
                .unwrap()
                .unwrap();
            runtime
                .store()
                .host_id()
                .expect("host ID created at startup")
        };
        let again = build_siwc_runtime(&config, Some(&key), None)
            .unwrap()
            .unwrap();
        assert_eq!(again.store().host_id(), Some(first), "never replaced");
    }

    #[test]
    fn host_id_initialization_preserves_invalid_file_diagnostic() {
        let root = tempfile::tempdir().unwrap();
        let dir = state_dir(&root);
        let config = config(&dir, &root.path().join("rook.db"));
        let key = key();
        drop(build_siwc_runtime(&config, Some(&key), None).unwrap());
        let file = dir.join("rook-siwc-v1").join("host-id");
        std::fs::write(&file, "").unwrap();
        let error = build_siwc_runtime(&config, Some(&key), None).err().unwrap();
        assert!(format!("{error:#}").contains("operator recovery required"));
    }

    #[test]
    fn an_invalid_host_id_blocks_the_runtime_and_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let dir = state_dir(&root);
        let config = config(&dir, &root.path().join("rook.db"));
        let key = key();
        drop(build_siwc_runtime(&config, Some(&key), None).unwrap());
        let file = dir.join("rook-siwc-v1").join("host-id");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(build_siwc_runtime(&config, Some(&key), None).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"");
    }
}

#[cfg(test)]
mod secret_file_tests {
    use super::load_or_create_persisted_secret;

    #[test]
    fn api_key_secret_file_limit_accepts_exact_size_and_trims() {
        const LIMIT: usize = 4096;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api_key_secret.key");
        let secret = "x".repeat(LIMIT - 2);
        std::fs::write(&path, format!("{secret}\r\n")).unwrap();

        assert_eq!(load_or_create_persisted_secret(&path).unwrap(), secret);
    }

    #[test]
    fn api_key_secret_file_limit_rejects_oversize_without_replacing_the_secret() {
        const LIMIT: usize = 4096;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api_key_secret.key");
        let bytes = vec![b'x'; LIMIT + 1];
        std::fs::write(&path, &bytes).unwrap();

        let error = load_or_create_persisted_secret(&path).expect_err("oversized secret must fail");
        assert!(error.to_string().contains("maximum allowed size of 4 KiB"));
        assert!(!format!("{error:#}").contains("xxxxxxxx"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

/// Load the persisted API key secret, generating and publishing it when absent.
///
/// The lookup, the generation, and the publication run under an exclusive lock
/// taken on a sibling file. Every initializer reads the secret only after
/// acquiring that lock, so concurrent initializers — in the same process or in
/// different ones — converge on the value that was actually persisted.
fn load_or_create_persisted_secret(secret_path: &std::path::Path) -> anyhow::Result<String> {
    if let Some(parent) = secret_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            anyhow::anyhow!("failed to create data dir for api_key_secret.key: {e}")
        })?;
    }

    let lock_path = secret_path.with_extension("key.lock");
    let _lock_file = {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&lock_path)
            .map_err(|e| anyhow::anyhow!("failed to open api_key_secret.key lock: {e}"))?;
        let metadata = file
            .metadata()
            .map_err(|e| anyhow::anyhow!("failed to inspect api_key_secret.key lock: {e}"))?;
        if !metadata.is_file() {
            anyhow::bail!("api_key_secret.key lock must be a regular file");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| {
                        anyhow::anyhow!("failed to restrict api_key_secret.key lock: {e}")
                    })?;
            }
        }
        fs2::FileExt::lock_exclusive(&file)
            .map_err(|e| anyhow::anyhow!("failed to lock api_key_secret.key: {e}"))?;
        file
    };

    if secret_path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::metadata(secret_path)
                .map_err(|e| {
                    anyhow::anyhow!("failed to inspect api_key_secret.key permissions: {e}")
                })?
                .permissions();
            if permissions.mode() & 0o077 != 0 {
                std::fs::set_permissions(secret_path, std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| {
                        anyhow::anyhow!("failed to restrict api_key_secret.key permissions: {e}")
                    })?;
            }
        }
        const SIZE_ERROR: &str = "api_key_secret.key exceeds maximum allowed size of 4 KiB";
        let read_error = |error| anyhow::anyhow!("failed to read api_key_secret.key: {error}");
        let file = std::fs::File::open(secret_path).map_err(read_error)?; // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        anyhow::ensure!(
            file.metadata().map_err(read_error)?.len() <= MAX_API_KEY_SECRET_FILE_BYTES,
            SIZE_ERROR
        );
        let mut bytes = Vec::new();
        file.take(MAX_API_KEY_SECRET_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
        anyhow::ensure!(
            bytes.len() as u64 <= MAX_API_KEY_SECRET_FILE_BYTES,
            SIZE_ERROR
        );
        let s = String::from_utf8(bytes).map_err(|error| {
            anyhow::anyhow!("failed to read api_key_secret.key: {}", error.utf8_error())
        })?;
        let s = s.trim().to_string();
        if !s.is_empty() {
            return validate_api_key_secret(s);
        }
    }

    // 3. Generate, persist, and warn.
    let secret = generate_setup_token(); // reuse the same random hex helper
    if let Some(parent) = secret_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            anyhow::anyhow!("failed to create data dir for api_key_secret.key: {e}")
        })?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(secret_path)
            .map_err(|e| anyhow::anyhow!("failed to write api_key_secret.key: {e}"))?;
        file.write_all(secret.as_bytes())
            .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(0o600)))
            .map_err(|e| anyhow::anyhow!("failed to secure api_key_secret.key: {e}"))?;
    }
    #[cfg(not(unix))]
    std::fs::write(secret_path, &secret)
        .map_err(|e| anyhow::anyhow!("failed to write api_key_secret.key: {e}"))?;

    tracing::warn!(
        path = %secret_path.display(),
        "API_KEY_HASH_SECRET not set — generated and stored in file. \
         Set the env var for production deployments."
    );

    validate_api_key_secret(secret)
}

/// Seed combos from config into SQLite on startup.
///
/// For each combo in config:
/// - Parse combo ID from string
/// - Convert config steps to domain ComboStep objects
/// - Try to find existing combo by ID
/// - If exists: update with new config
/// - If not: create new combo
///
/// Errors are logged without blocking startup, except for the configured default.
async fn seed_combos_from_config(
    combo_repo: &Arc<dyn ComboRepositoryPort>,
    combos: &[crate::config::ComboConfig],
    default_combo: Option<ComboId>,
) -> anyhow::Result<()> {
    if combos.is_empty() {
        return Ok(());
    }

    let mut seeded = 0;
    let mut failed = 0;

    for combo_cfg in combos {
        match process_combo_config(combo_repo, combo_cfg).await {
            Ok(()) => seeded += 1,
            Err(error) => {
                if ComboId::parse_str(&combo_cfg.id).ok() == default_combo
                    && default_combo.is_some()
                {
                    return Err(anyhow::anyhow!(
                        "invalid routing.default_combo {}: cannot load configured combo: {error}",
                        combo_cfg.id
                    ));
                }
                failed += 1;
            }
        }
    }

    if seeded > 0 || failed > 0 {
        tracing::info!(seeded, failed, "combo seeding from config completed");
    }
    Ok(())
}

async fn process_combo_config(
    combo_repo: &Arc<dyn ComboRepositoryPort>,
    combo_cfg: &crate::config::ComboConfig,
) -> anyhow::Result<()> {
    let combo_id = parse_combo_id(combo_cfg)?;
    let strategy = parse_combo_strategy(combo_cfg)?;
    let steps = build_combo_steps(combo_cfg);

    let mut combo = Combo::new(combo_cfg.name.clone(), strategy, steps);
    combo.id = combo_id;

    combo.validate().map_err(|e| {
        tracing::warn!(
            combo_name = %combo_cfg.name,
            error = %e,
            "combo validation failed - skipping"
        );
        anyhow::anyhow!("validation failed")
    })?;

    upsert_combo(combo_repo, &combo, combo_cfg).await
}

fn parse_combo_id(combo_cfg: &crate::config::ComboConfig) -> anyhow::Result<ComboId> {
    ComboId::parse_str(&combo_cfg.id).map_err(|e| {
        tracing::warn!(
            combo_name = %combo_cfg.name,
            combo_id = %combo_cfg.id,
            error = %e,
            "invalid combo ID format - skipping"
        );
        anyhow::anyhow!("invalid ID")
    })
}

fn parse_combo_strategy(combo_cfg: &crate::config::ComboConfig) -> anyhow::Result<ComboStrategy> {
    match combo_cfg.strategy.as_str() {
        "priority" => Ok(ComboStrategy::Priority),
        other => {
            tracing::warn!(
                combo_name = %combo_cfg.name,
                strategy = %other,
                "unsupported strategy - skipping"
            );
            Err(anyhow::anyhow!("unsupported strategy"))
        }
    }
}

fn build_combo_steps(combo_cfg: &crate::config::ComboConfig) -> Vec<ComboStep> {
    combo_cfg
        .steps
        .iter()
        .map(|s| ComboStep {
            provider_id: ProviderId::new(s.provider_id.clone()),
            model: ModelId::new(s.model.clone()),
            connection_id: None,
            priority: s.priority,
        })
        .collect()
}

async fn upsert_combo(
    combo_repo: &Arc<dyn ComboRepositoryPort>,
    combo: &Combo,
    combo_cfg: &crate::config::ComboConfig,
) -> anyhow::Result<()> {
    match combo_repo.find(&combo.id).await {
        Ok(Some(existing)) => update_existing_combo(combo_repo, combo, &existing, combo_cfg).await,
        Ok(None) => create_new_combo(combo_repo, combo, combo_cfg).await,
        Err(e) => {
            tracing::warn!(
                combo_name = %combo_cfg.name,
                error = %e,
                "failed to check existing combo - skipping"
            );
            Err(anyhow::anyhow!("find failed"))
        }
    }
}

async fn update_existing_combo(
    combo_repo: &Arc<dyn ComboRepositoryPort>,
    combo: &Combo,
    existing: &Combo,
    combo_cfg: &crate::config::ComboConfig,
) -> anyhow::Result<()> {
    let mut updated = combo.clone();
    updated.created_at = existing.created_at;

    combo_repo.update(&updated).await.map_err(|e| {
        tracing::warn!(
            combo_name = %combo_cfg.name,
            error = %e,
            "failed to update combo - skipping"
        );
        anyhow::anyhow!("update failed")
    })?;

    tracing::debug!(
        combo_id = %combo.id,
        combo_name = %combo_cfg.name,
        "updated combo from config"
    );
    Ok(())
}

async fn create_new_combo(
    combo_repo: &Arc<dyn ComboRepositoryPort>,
    combo: &Combo,
    combo_cfg: &crate::config::ComboConfig,
) -> anyhow::Result<()> {
    combo_repo.create(combo).await.map_err(|e| {
        tracing::warn!(
            combo_name = %combo_cfg.name,
            error = %e,
            "failed to create combo - skipping"
        );
        anyhow::anyhow!("create failed")
    })?;

    tracing::debug!(
        combo_id = %combo.id,
        combo_name = %combo_cfg.name,
        "created combo from config"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// No-op cache (when cache is disabled)
// ---------------------------------------------------------------------------

use async_trait::async_trait;
use rook_core::CacheKey;
use shared_kernel::CortexResult;

#[derive(Clone, Default)]
struct NoOpCache;

#[async_trait]
impl CachePort for NoOpCache {
    async fn get(&self, _: &CacheKey) -> CortexResult<Option<rook_core::CompletionResponse>> {
        Ok(None)
    }
    async fn set(
        &self,
        _: &CacheKey,
        _: &rook_core::CompletionResponse,
        _: Duration,
    ) -> CortexResult<()> {
        Ok(())
    }
    async fn delete(&self, _: &CacheKey) -> CortexResult<()> {
        Ok(())
    }
    async fn clear(&self) -> CortexResult<()> {
        Ok(())
    }
    async fn stats(&self) -> CortexResult<rook_core::CacheStats> {
        Ok(rook_core::CacheStats {
            hits: 0,
            misses: 0,
            evictions: 0,
            entries: 0,
            max_entries: 0,
            token_cache: rook_core::TokenCacheStats::default(),
        })
    }
    async fn delete_by_signature(&self, _: &str) -> CortexResult<usize> {
        Ok(0)
    }
    async fn list_signatures(&self) -> CortexResult<Vec<rook_core::SignatureEntry>> {
        Ok(Vec::new())
    }
    async fn get_by_signature(
        &self,
        _: &str,
    ) -> CortexResult<Option<rook_core::CompletionResponse>> {
        Ok(None)
    }
    async fn increment_token_cache_hit(&self, _: u64, _: f64) -> CortexResult<()> {
        Ok(())
    }
    async fn increment_token_cache_miss(&self) -> CortexResult<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Provider build errors
// ---------------------------------------------------------------------------

/// Errors that can occur when building a provider from connection data.
#[derive(Debug)]
pub enum ProviderBuildError {
    /// Ollama requires a base_url but none was provided.
    OllamaRequiresBaseUrl,
    AzureOpenAIRequiresValidEndpoint,
    /// Legacy error kept for compatibility; the runtime builder no longer emits it.
    AzureOpenAIRequiresOAuth,
    /// Provider construction failed (e.g., invalid credentials, network error).
    ConstructionFailed(String),
}

impl std::fmt::Display for ProviderBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OllamaRequiresBaseUrl => {
                write!(
                    f,
                    "ollama provider requires a base_url but none was provided"
                )
            }
            Self::AzureOpenAIRequiresValidEndpoint => {
                write!(f, "Azure OpenAI requires a valid HTTPS resource endpoint")
            }
            Self::AzureOpenAIRequiresOAuth => {
                write!(
                    f,
                    "Azure OpenAI provider connections require OAuth credentials"
                )
            }
            Self::ConstructionFailed(msg) => write!(f, "provider construction failed: {msg}"),
        }
    }
}

impl std::error::Error for ProviderBuildError {}

// ---------------------------------------------------------------------------
// Dynamic provider builder (for provider CRUD)
// ---------------------------------------------------------------------------

/// Builds a provider from connection data.
///
/// This is the single function that handles all 5 providers (openai, anthropic,
/// ollama, gemini, groq) for both ApiKey and OAuth credentials.
pub fn build_provider_from_connection(
    connection_id: &ConnectionId,
    descriptor: &'static ProviderDescriptor,
    credentials: &DecryptedCredentials,
    base_url_override: Option<String>,
    models: Vec<ModelId>,
) -> Result<Arc<dyn ProviderPort>, ProviderBuildError> {
    build_provider_from_connection_with_recorder(
        connection_id,
        descriptor,
        credentials,
        base_url_override,
        models,
        None,
        None,
    )
}

/// T1 — P1 canonical URLs: decide whether upstream quota capture stays enabled.
///
/// `None` (backend default) always retains the recorder. An explicit override
/// retains it only when it normalizes to the provider's canonical endpoint:
/// - OpenAI: `https://api.openai.com` with or without `/v1`
/// - Anthropic: `https://api.anthropic.com`
/// - Groq: `https://api.groq.com/openai/v1`
///
/// Anything else (custom proxy / mock / non-https) disables capture so
/// third-party rate-limit headers are never attributed to the canonical
/// provider.
///
/// Normalization: trim surrounding whitespace, case-insensitive scheme and
/// host, ignore trailing slashes, tolerate `/v1` for OpenAI.
pub fn is_canonical_base_url(
    descriptor: &'static ProviderDescriptor,
    base_url_override: Option<&str>,
) -> bool {
    let Some(raw) = base_url_override else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    // Canonical URLs never carry userinfo, query, or fragment.
    if rest.contains(['@', '?', '#']) {
        return false;
    }
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if host.is_empty() || host.contains(':') {
        // Empty host or explicit port suffix => custom.
        return false;
    }
    let host = host.to_ascii_lowercase();
    // Strip trailing slashes: "/" -> "", "/v1/" -> "/v1".
    let mut norm_path = path;
    while norm_path.len() > 1 && norm_path.ends_with('/') {
        norm_path = &norm_path[..norm_path.len() - 1];
    }
    if norm_path == "/" {
        norm_path = "";
    }
    let norm_path = norm_path.to_ascii_lowercase();
    // Canonical hosts come from the descriptor table. Only entries declared
    // in the table accept capture; the bare-host OpenAI spelling is declared
    // as its own canonical base so no other provider inherits the tolerance.
    descriptor.canonical_base_urls.iter().any(|canonical| {
        let Some((_, c_rest)) = canonical.split_once("://") else {
            return false;
        };
        let (c_host, c_path) = match c_rest.find('/') {
            Some(idx) => (&c_rest[..idx], &c_rest[idx..]),
            None => (c_rest, ""),
        };
        let path_matches = norm_path == c_path.to_ascii_lowercase();
        host == c_host && path_matches
    })
}

pub struct ProviderConnectionBuildOptions {
    pub quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    pub oauth_token_port: Option<Arc<dyn rook_core::OAuthTokenPort>>,
    pub endpoint_policy: rook_core::EndpointPolicy,
}

pub fn build_provider_from_connection_with_recorder(
    connection_id: &ConnectionId,
    descriptor: &'static ProviderDescriptor,
    credentials: &DecryptedCredentials,
    base_url_override: Option<String>,
    models: Vec<ModelId>,
    quota_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    oauth_token_port: Option<Arc<dyn rook_core::OAuthTokenPort>>,
) -> Result<Arc<dyn ProviderPort>, ProviderBuildError> {
    build_provider_from_connection_with_policy(
        connection_id,
        descriptor,
        credentials,
        base_url_override,
        models,
        ProviderConnectionBuildOptions {
            quota_recorder,
            oauth_token_port,
            endpoint_policy: rook_core::EndpointPolicy::default(),
        },
    )
}

pub fn build_provider_from_connection_with_policy(
    connection_id: &ConnectionId,
    descriptor: &'static ProviderDescriptor,
    credentials: &DecryptedCredentials,
    base_url_override: Option<String>,
    models: Vec<ModelId>,
    options: ProviderConnectionBuildOptions,
) -> Result<Arc<dyn ProviderPort>, ProviderBuildError> {
    let ProviderConnectionBuildOptions {
        quota_recorder,
        oauth_token_port,
        endpoint_policy,
    } = options;
    let quota_recorder = quota_recorder.filter(|_| {
        is_canonical_base_url(
            descriptor,
            Some(
                base_url_override
                    .as_deref()
                    .unwrap_or(descriptor.default_base_url),
            ),
        )
    });
    // Extract credentials — use access_token for OAuth where the provider supports it
    let api_key = match credentials {
        DecryptedCredentials::ApiKey { api_key } => api_key.clone(),
        DecryptedCredentials::OAuth { access_token, .. } if oauth_token_port.is_none() => {
            // OAuth access tokens can be used as API keys for providers that accept them.
            // For providers that don't support OAuth natively, this returns an error below.
            access_token.clone()
        }
        DecryptedCredentials::OAuth { .. } => String::new(),
    };

    let provider = match descriptor.protocol {
        rook_core::Protocol::OpenAiChat => {
            let is_azure =
                descriptor.endpoint_validation == rook_core::EndpointValidation::AzureHost;
            let is_compatible = descriptor.endpoint_validation
                == rook_core::EndpointValidation::OpenAiEndpointPolicy;
            if descriptor.requires_base_url && base_url_override.is_none() {
                return Err(ProviderBuildError::ConstructionFailed(
                    "OpenAI-compatible provider requires base_url".to_string(),
                ));
            }
            let mut base_url =
                base_url_override.unwrap_or_else(|| descriptor.default_base_url.to_string());
            if is_azure {
                base_url = providers_openai::OpenAIProvider::azure_resource_base_url(&base_url)
                    .ok_or(ProviderBuildError::AzureOpenAIRequiresValidEndpoint)?;
            }
            if is_compatible && matches!(credentials, DecryptedCredentials::OAuth { .. }) {
                return Err(ProviderBuildError::ConstructionFailed(
                    "OpenAI-compatible providers require API key authentication".to_string(),
                ));
            }
            let config = providers_openai::OpenAIProviderConfig {
                id: ProviderId::new(connection_id.to_string()),
                provider_id: descriptor.id,
                api_key,
                base_url,
                models,
                timeout_secs: 60,
            };
            let provider_result = match (&oauth_token_port, credentials) {
                (Some(token_port), DecryptedCredentials::OAuth { .. }) => {
                    if is_compatible {
                        Err(anyhow::anyhow!(
                            "compatible endpoints require API key authentication"
                        ))
                    } else {
                        providers_openai::OpenAIProvider::new_with_oauth_and_quota_recorder(
                            config,
                            *connection_id,
                            token_port.clone(),
                            quota_recorder.clone(),
                        )
                    }
                }
                (None, DecryptedCredentials::OAuth { .. }) => {
                    providers_openai::OpenAIProvider::new_with_oauth_access_token(
                        config,
                        quota_recorder.clone(),
                    )
                }
                _ if is_compatible => providers_openai::OpenAIProvider::new_with_endpoint_policy(
                    config,
                    endpoint_policy,
                ),
                _ => providers_openai::OpenAIProvider::new_with_quota_recorder(
                    config,
                    quota_recorder.clone(),
                ),
            };
            let provider = provider_result
                .map_err(|e| ProviderBuildError::ConstructionFailed(e.to_string()))?;
            let provider = provider
                .with_chat_path(descriptor.paths.chat)
                .with_health_path(descriptor.paths.health)
                .with_descriptor_policy(descriptor.display_name, descriptor.quota_header_policy);
            Arc::new(provider) as Arc<dyn ProviderPort>
        }
        rook_core::Protocol::AnthropicMessages => {
            let config = providers_anthropic::AnthropicProviderConfig {
                id: ProviderId::new(connection_id.to_string()),
                provider_id: descriptor.id,
                api_key,
                base_url: base_url_override
                    .unwrap_or_else(|| descriptor.default_base_url.to_string()),
                models,
                timeout_secs: 60,
            };
            providers_anthropic::AnthropicProvider::new_with_quota_recorder(
                config,
                quota_recorder.clone(),
            )
            .map(|provider| provider.with_chat_path(descriptor.paths.chat))
            .map_err(|e| ProviderBuildError::ConstructionFailed(e.to_string()))?
        }
        rook_core::Protocol::OllamaNative => {
            let base_url = match base_url_override {
                Some(base_url) => base_url,
                None if descriptor.requires_base_url => {
                    return Err(ProviderBuildError::OllamaRequiresBaseUrl);
                }
                None => descriptor.default_base_url.to_string(),
            };
            let config = providers_ollama::OllamaProviderConfig {
                id: ProviderId::new(connection_id.to_string()),
                base_url,
                models,
                timeout_secs: 300,
                api_key: (!api_key.is_empty()).then_some(api_key),
            };
            providers_ollama::OllamaProvider::new_with_endpoint_policy(config, endpoint_policy)
                .map(|provider| {
                    provider
                        .with_chat_path(descriptor.paths.chat)
                        .with_health_path(descriptor.paths.health)
                })
                .map_err(|e| ProviderBuildError::ConstructionFailed(e.to_string()))?
        }
        rook_core::Protocol::GeminiGenerateContent => {
            let config = providers_gemini::GeminiProviderConfig {
                id: ProviderId::new(connection_id.to_string()),
                api_key,
                base_url: Some(
                    base_url_override.unwrap_or_else(|| descriptor.default_base_url.to_string()),
                ),
                models,
                timeout_secs: 60,
            };
            match (oauth_token_port, credentials) {
                (Some(token_port), DecryptedCredentials::OAuth { project_id, .. }) => {
                    providers_gemini::GeminiProvider::new_with_oauth(
                        config,
                        *connection_id,
                        project_id.clone(),
                        token_port,
                    )
                }
                _ => providers_gemini::GeminiProvider::new(config),
            }
            .map(|provider| {
                provider
                    .with_generate_content_path(descriptor.paths.chat)
                    .with_health_path(descriptor.paths.health)
            })
            .map_err(|e| ProviderBuildError::ConstructionFailed(e.to_string()))?
        }
    };

    Ok(provider)
}

/// Restores managed identity independently of the connection-scoped registry ID.
struct ConnectionQuotaRecorder {
    recorder: Arc<dyn QuotaObservationRecorderPort>,
    provider_runtime_id: ProviderId,
    connection_id: ConnectionId,
}

/// Test/CRUD seam for the canonical-URL quota gate plus identity wrapping.
///
/// Kept `pub` so integration tests exercise the production canonical-URL
/// decision without reaching into private state.
pub fn quota_recorder_for_connection(
    descriptor: &'static ProviderDescriptor,
    base_url_override: Option<&str>,
    connection_id: ConnectionId,
    provider_runtime_id: ProviderId,
    recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
) -> Option<Arc<dyn QuotaObservationRecorderPort>> {
    if !is_canonical_base_url(descriptor, base_url_override) {
        return None;
    }
    recorder.map(|recorder| {
        Arc::new(ConnectionQuotaRecorder {
            recorder,
            provider_runtime_id,
            connection_id,
        }) as Arc<dyn QuotaObservationRecorderPort>
    })
}

#[async_trait]
impl QuotaObservationRecorderPort for ConnectionQuotaRecorder {
    async fn record_observation(
        &self,
        observation: QuotaObservation,
    ) -> shared_kernel::CortexResult<()> {
        self.record_observations(vec![observation]).await
    }

    async fn record_observations(
        &self,
        mut observations: Vec<QuotaObservation>,
    ) -> shared_kernel::CortexResult<()> {
        for observation in &mut observations {
            observation.provider = self.provider_runtime_id.clone();
            observation.connection_id = Some(self.connection_id);
        }
        self.recorder.record_observations(observations).await
    }

    async fn list_observations(
        &self,
        provider: Option<ProviderId>,
    ) -> shared_kernel::CortexResult<Vec<QuotaObservation>> {
        self.recorder.list_observations(provider).await
    }

    /// Forward bounded reads to the shared store.
    ///
    /// The stored observations already carry the connection identity, so the
    /// read needs no rewriting here.
    async fn latest_observations(
        &self,
        query: &rook_core::QuotaObservationQuery,
    ) -> shared_kernel::CortexResult<Vec<QuotaObservation>> {
        self.recorder.latest_observations(query).await
    }
}

#[derive(Clone)]
struct DynamicProviderBuilder {
    catalog: Arc<dyn ModelCatalogPort>,
    quota_observation_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
    pricing: Arc<rook_usecases::PricingConfig>,
}

impl DynamicProviderBuilder {
    fn new(
        catalog: Arc<dyn ModelCatalogPort>,
        quota_observation_recorder: Option<Arc<dyn QuotaObservationRecorderPort>>,
        pricing: Arc<rook_usecases::PricingConfig>,
    ) -> Self {
        Self {
            catalog,
            quota_observation_recorder,
            pricing,
        }
    }

    fn quota_recorder(
        &self,
        input: &ProviderBuildInput,
    ) -> Option<Arc<dyn QuotaObservationRecorderPort>> {
        // Default endpoints and explicit canonical URLs both qualify; custom
        // endpoints must not have third-party headers attributed to the provider.
        quota_recorder_for_connection(
            input.provider,
            input.base_url.as_deref(),
            input.connection_id,
            input.provider_runtime_id.clone(),
            self.quota_observation_recorder.clone(),
        )
    }
}

#[async_trait]
impl ProviderBuilderPort for DynamicProviderBuilder {
    async fn build(
        &self,
        input: ProviderBuildInput,
    ) -> Result<Arc<dyn ProviderPort>, ManageConnectionsError> {
        // Query model catalog for models matching this provider descriptor
        let catalog_entries = self
            .catalog
            .list_for_connection(input.provider, &input.connection_id)
            .await;
        let catalog_models: Vec<ModelId> = catalog_entries
            .into_iter()
            .filter(|e| e.provider_id == input.provider.id)
            .map(|e| ModelId::new(e.model_id))
            .collect();
        // The listing strategy is descriptor data.
        let models = match input.provider.model_listing {
            rook_core::ModelListing::Deployment => {
                input.default_model.clone().into_iter().collect()
            }
            rook_core::ModelListing::SupportedModels => input.supported_models.clone(),
            rook_core::ModelListing::Catalog => catalog_models,
        };

        let quota_recorder = self.quota_recorder(&input);
        let mut metadata = std::collections::HashMap::new();
        for model in &models {
            metadata.insert(
                model.clone(),
                self.catalog
                    .resolve(input.provider, Some(&input.connection_id), model.as_str())
                    .await,
            );
        }
        let ceiling = adapter_capability_ceiling(input.provider);
        let provider = build_provider_from_connection_with_policy(
            &input.connection_id,
            input.provider,
            &input.decrypted_credentials,
            input.base_url,
            models,
            ProviderConnectionBuildOptions {
                quota_recorder,
                oauth_token_port: Some(input.oauth_token_port),
                endpoint_policy: input.endpoint_policy,
            },
        )
        .map_err(|e| ManageConnectionsError::RegistryUpdateFailed(e.to_string()))?;
        Ok(Arc::new(
            rook_usecases::catalogued_provider::CataloguedProvider::new(
                provider, metadata, ceiling,
            )
            .with_pricing(self.pricing.clone()),
        ))
    }
}

/// Verified implementation limits, not claims about any upstream model.
fn adapter_capability_ceiling(descriptor: &ProviderDescriptor) -> rook_core::ModelCapabilities {
    use rook_core::{CapabilityOverrides, CapabilityState, ModelCapabilities};
    let mut out = ModelCapabilities::default();
    out.apply(
        &CapabilityOverrides {
            tools: (descriptor.capability_ceiling.tools != CapabilityState::Unknown)
                .then_some(descriptor.capability_ceiling.tools),
            vision: (descriptor.capability_ceiling.vision != CapabilityState::Unknown)
                .then_some(descriptor.capability_ceiling.vision),
            reasoning: (descriptor.capability_ceiling.reasoning != CapabilityState::Unknown)
                .then_some(descriptor.capability_ceiling.reasoning),
            streaming: (descriptor.capability_ceiling.streaming != CapabilityState::Unknown)
                .then_some(descriptor.capability_ceiling.streaming),
            context_tokens: descriptor.capability_ceiling.context_tokens,
        },
        "adapter",
    );
    out
}
