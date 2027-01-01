// Ports (traits) for rook-core.
//
// Each port is a capability that the domain needs but cannot implement itself.
// Implementations live in `infrastructure/` crates.
//
// Naming convention: `{Capability}Port`

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use shared_kernel::{
    CacheKey, ComboId, ConnectionId, CortexResult, ModelId, ProviderId, RequestId,
};

use super::{
    ApiFormat, AuditEntry, CacheStats, CompletionRequest, CompletionResponse,
    ConnectionQuotaRollup, CostBreakdown, HealthStatus, Pagination, PolicyKind, QuotaObservation,
    QuotaRollup, QuotaTrendPointRollup, QuotaWindowRollup, RequestStatus, SignatureEntry,
    StreamChunk, UsageEntry, UsageFilters, UsageSummary,
};
use super::{
    ApiKeyId, ApiKeyRecord, ApiKeyRepositoryError, ApiKeySubject, CircuitStateSnapshot, Combo,
    ComboValidationError, NewSession, NewUser, PasswordHash, ProviderConnection,
    ProviderConnectionRoutingState, RepositoryError, Session, SessionId, SpendingBudgetReservation,
    SpendingBudgetReservationError, SpendingReservationOutcome, User, UserId,
};

/// ---------------------------------------------------------------------------
/// ProviderPort — the primary port for LLM providers
/// ---------------------------------------------------------------------------
/// Main port for LLM providers (OpenAI, Anthropic, Ollama, etc.).
/// Every provider implementation must implement this.
#[async_trait]
pub trait ProviderPort: Send + Sync + 'static {
    fn id(&self) -> &ProviderId;
    fn supported_models(&self) -> &[ModelId];

    /// Connection identity for adapters registered from a persisted connection.
    /// Static or unmanaged providers return `None`.
    fn connection_id(&self) -> Option<&ConnectionId> {
        None
    }

    /// Revision of the adapter-relevant persisted configuration used to build this provider.
    /// Managed providers return `None` when they cannot prove their configuration revision.
    fn connection_revision(&self) -> Option<i64> {
        None
    }

    /// Effective model evidence, including the adapter's implementation limits.
    fn model_capabilities(&self, _model: &ModelId) -> crate::ModelCapabilities {
        crate::ModelCapabilities::default()
    }

    /// Wire format expected by this provider implementation.
    fn api_format(&self) -> ApiFormat;

    /// Check if this provider can handle the given model
    fn supports_model(&self, model: &ModelId) -> bool {
        self.supported_models().contains(model)
    }

    /// Synchronous health check — fast, no network call
    fn is_available(&self) -> bool;

    /// Full health check with latency measurement
    async fn health_check(&self) -> HealthStatus;

    /// Maximum cost, in integer micro-USD, that this adapter can enforce for
    /// the given request before contacting the provider.
    ///
    /// `None` means the adapter cannot demonstrate a verifiable, enforceable
    /// cost bound. Configured prices, declared context, or cost estimates are
    /// not a substitute: callers must treat a missing bound as a hard stop.
    fn strict_max_cost_micros_usd(&self, _req: &CompletionRequest) -> Option<u64> {
        None
    }

    /// Exact cost, in integer micro-USD, incurred by a completed request.
    ///
    /// `None` means the final cost is unknown. Callers must keep the budget
    /// reservation as unresolved spend instead of treating it as zero.
    fn strict_realized_cost_micros_usd(
        &self,
        _req: &CompletionRequest,
        _resp: &CompletionResponse,
    ) -> Option<u64> {
        None
    }

    /// Adapter request-contract preflight, evaluated after authorization and
    /// before budget admission or any upstream I/O.
    ///
    /// Returning an error stops the request without contacting the provider,
    /// without failover and without recording a provider failure. Adapters
    /// return `CortexError::invalid_request` for client-requested behavior
    /// they cannot honour instead of silently dropping it.
    fn check_request(&self, _req: &CompletionRequest) -> CortexResult<()> {
        Ok(())
    }

    /// Execute a completion request
    async fn complete(&self, req: &CompletionRequest) -> CortexResult<CompletionResponse>;

    /// Stream a completion response
    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> CortexResult<BoxStream<'static, CortexResult<StreamChunk>>>;
}

/// A registered provider and the circuit state observed for one eligibility pass.
#[derive(Clone)]
pub struct RouterCandidateSnapshot {
    pub provider: Arc<dyn ProviderPort>,
    pub circuit_open: bool,
}

/// Supplies an OAuth access token for a provider connection.
/// `force_refresh` is used only after the upstream rejects a request with 401.
#[async_trait]
pub trait OAuthTokenPort: Send + Sync {
    async fn access_token(
        &self,
        connection_id: &ConnectionId,
        force_refresh: bool,
    ) -> CortexResult<String>;
}

// ---------------------------------------------------------------------------
// RouterPort — provider selection and fallback
// ---------------------------------------------------------------------------

/// Holds a half-open trial reservation until the upstream attempt ends.
/// Dropping the permit releases a reservation if the request is cancelled.
pub struct RouterTrialPermit(Option<Box<dyn FnOnce() + Send + 'static>>);

impl RouterTrialPermit {
    /// Creates a permit with no reservation to release.
    pub fn no_op() -> Self {
        Self(None)
    }

    /// Creates a permit that runs `release` when dropped.
    pub fn with_release(release: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(release)))
    }

    /// Marks the upstream attempt as complete; its outcome updates router state.
    pub fn complete(mut self) {
        self.0.take();
    }
}

impl Drop for RouterTrialPermit {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// RouterPort decides which provider to use for a given request.
/// Implementations carry the fallback/routing strategy.
#[async_trait]
pub trait RouterPort: Send + Sync {
    /// Select the best provider for this request.
    /// Returns a provider only when model membership and required capabilities are eligible.
    async fn select(&self, req: &CompletionRequest) -> CortexResult<Arc<dyn ProviderPort>>;

    /// Select the best available provider, excluding those in `excluded`.
    async fn select_excluding(
        &self,
        req: &CompletionRequest,
        excluded: &[ProviderId],
    ) -> CortexResult<Arc<dyn ProviderPort>>;

    /// Called when a provider call fails — allows the router to update
    /// internal state (circuit breaker, weights, etc.)
    async fn on_failure(&self, provider: &ProviderId, error: &shared_kernel::CortexError);

    /// Reserve the single recovery trial after a circuit cooldown.
    /// The default permits attempts to keep existing test doubles compatible.
    async fn try_acquire_trial(&self, _provider: &ProviderId) -> Option<RouterTrialPermit> {
        Some(RouterTrialPermit::no_op())
    }

    /// Called when a provider call succeeds so the router can reset
    /// consecutive failure state. The default keeps existing test doubles compatible.
    async fn on_success(&self, _provider: &ProviderId) {}

    /// Get the list of all registered providers
    fn providers(&self) -> Vec<ProviderId>;

    /// Return all registered candidates with their circuit state for eligibility evaluation.
    ///
    /// Returns `None` when this router implementation does not expose a complete candidate
    /// snapshot, signaling callers to fall back to direct selection without pre-computed
    /// eligibility scoring. When returned, the snapshot represents an atomic view of circuit
    /// states captured at that instant; callers must verify candidate presence via
    /// [`RouterPort::resolve_provider`] before execution to guard against concurrent registry churn.
    fn eligibility_candidates(&self) -> Option<Vec<RouterCandidateSnapshot>> {
        None
    }

    /// Return the configured policy kind.
    fn policy_kind(&self) -> PolicyKind {
        PolicyKind::Priority
    }

    /// Return a snapshot of identity-keyed weights (for the weighted policy).
    fn weights_snapshot(&self) -> std::collections::HashMap<ProviderId, f64> {
        std::collections::HashMap::new()
    }

    /// Atomically advance the round-robin cursor and return the index to use.
    /// Implementations MUST perform the read and increment as one operation.
    fn advance_rr_index(&self, _len: usize) -> usize {
        0
    }

    /// Return circuit breaker state for all registered providers.
    /// Returns an empty list by default for routers that don't expose this.
    fn circuit_states(&self) -> Vec<(ProviderId, CircuitStateSnapshot)> {
        Vec::new()
    }

    /// Resolve an exact adapter without applying request-capability pruning.
    ///
    /// Used by ordered combo steps and by policy-driven selection loops to confirm that a
    /// candidate selected from a prior snapshot is still active in the underlying registry.
    /// Returns `None` if the provider has been unregistered or replaced, signaling callers to
    /// trigger reevaluation rather than proceeding with a stale adapter reference.
    fn resolve_provider(&self, _provider: &ProviderId) -> Option<Arc<dyn ProviderPort>> {
        None
    }

    /// Resolve the provider adapter registered for an exact connection.
    /// Returns `None` when the connection is unavailable or unknown.
    fn resolve_connection(&self, _connection_id: &ConnectionId) -> Option<Arc<dyn ProviderPort>> {
        None
    }
}

// ---------------------------------------------------------------------------
// CachePort — response caching
// ---------------------------------------------------------------------------

#[async_trait]
pub trait CachePort: Send + Sync {
    async fn get(&self, key: &CacheKey) -> CortexResult<Option<CompletionResponse>>;
    async fn set(
        &self,
        key: &CacheKey,
        value: &CompletionResponse,
        ttl: Duration,
    ) -> CortexResult<()>;
    async fn delete(&self, key: &CacheKey) -> CortexResult<()>;
    async fn clear(&self) -> CortexResult<()>;
    async fn stats(&self) -> CortexResult<CacheStats>;
    /// Delete all entries matching the given signature. Returns number of entries deleted.
    async fn delete_by_signature(&self, signature: &str) -> CortexResult<usize>;

    // -------------------------------------------------------------------------
    // Signature inspection (Layer 1)
    // -------------------------------------------------------------------------

    /// List all cached signature entries with metadata.
    async fn list_signatures(&self) -> CortexResult<Vec<SignatureEntry>>;

    /// Retrieve a cached response by its signature.
    /// Returns the cached response if found and not expired.
    async fn get_by_signature(&self, signature: &str) -> CortexResult<Option<CompletionResponse>>;

    // -------------------------------------------------------------------------
    // Token cache metrics (Layer 2)
    // -------------------------------------------------------------------------

    /// Record a provider-level token cache hit.
    async fn increment_token_cache_hit(&self, tokens: u64, cost_usd: f64) -> CortexResult<()>;

    /// Record a provider-level token cache miss.
    async fn increment_token_cache_miss(&self) -> CortexResult<()>;
}

// ---------------------------------------------------------------------------
// AuditPort — audit logging
// ---------------------------------------------------------------------------

#[async_trait]
pub trait AuditPort: Send + Sync {
    async fn record(&self, entry: AuditEntry) -> CortexResult<()>;
}

#[async_trait]
pub trait UsageRecorderPort: Send + Sync {
    async fn record(&self, entry: UsageEntry) -> CortexResult<()>;

    async fn list(
        &self,
        filters: UsageFilters,
        pagination: Pagination,
    ) -> CortexResult<Vec<UsageEntry>>;

    async fn count(&self, filters: UsageFilters) -> CortexResult<u64>;

    async fn summary(&self, filters: UsageFilters) -> CortexResult<UsageSummary>;

    async fn cost_breakdown(&self, filters: UsageFilters) -> CortexResult<CostBreakdown>;

    /// Return batched quota rollups for the given connections relative to `generated_at`.
    ///
    /// Implementations with a persistence backend should override this method with a
    /// single batched query instead of the default per-window fallback.
    async fn quota_rollup(
        &self,
        connection_ids: &[ConnectionId],
        generated_at: DateTime<Utc>,
    ) -> CortexResult<QuotaRollup> {
        if connection_ids.is_empty() {
            return Ok(QuotaRollup::default());
        }

        let last_24h_start = generated_at - chrono::Duration::hours(24);
        let last_7d_start = generated_at - chrono::Duration::days(7);
        let mut by_connection = std::collections::HashMap::with_capacity(connection_ids.len());

        for &connection_id in connection_ids {
            if by_connection.contains_key(&connection_id) {
                continue;
            }
            let all_time = fallback_window_rollup(self, connection_id, None, None).await;
            let last_24h =
                fallback_window_rollup(self, connection_id, Some(last_24h_start), None).await;
            let last_7d =
                fallback_window_rollup(self, connection_id, Some(last_7d_start), None).await;
            let mut trend = Vec::with_capacity(7);
            for days_ago in (0..7).rev() {
                let day = (generated_at - chrono::Duration::days(days_ago)).date_naive();
                let start = day.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
                let end = (day + chrono::Duration::days(1))
                    .and_hms_opt(0, 0, 0)
                    .expect("midnight")
                    .and_utc();
                let window =
                    fallback_window_rollup(self, connection_id, Some(start), Some(end)).await;
                trend.push(QuotaTrendPointRollup {
                    date: day.format("%Y-%m-%d").to_string(),
                    requests: window.requests,
                    rate_limited_requests: window.rate_limited_requests,
                    total_tokens: window.total_tokens(),
                    cost_usd: window.cost_usd,
                    known_cost_entries: window.known_cost_entries,
                    unknown_cost_entries: window.unknown_cost_entries,
                    usage_available: window.usage_available,
                    rate_limit_available: window.rate_limit_available,
                    cost_available: window.cost_available,
                });
            }
            by_connection.insert(
                connection_id,
                ConnectionQuotaRollup {
                    all_time,
                    last_24h,
                    last_7d,
                    trend,
                },
            );
        }

        Ok(QuotaRollup { by_connection })
    }
}

async fn fallback_window_rollup<R: UsageRecorderPort + ?Sized>(
    recorder: &R,
    connection_id: ConnectionId,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
) -> QuotaWindowRollup {
    let filters = UsageFilters {
        connection_id: Some(connection_id),
        start,
        end,
        ..UsageFilters::default()
    };
    let summary = recorder.summary(filters.clone()).await;
    let rate_count = recorder
        .count(UsageFilters {
            status: Some(RequestStatus::RateLimited),
            ..filters.clone()
        })
        .await;
    let request_count = recorder.count(filters.clone()).await;
    let cost = recorder.cost_breakdown(filters).await;

    let mut rollup = QuotaWindowRollup::default();
    match summary {
        Ok(summary) => {
            rollup.requests = summary.total_requests;
            rollup.prompt_tokens = summary.total_prompt_tokens;
            rollup.completion_tokens = summary.total_completion_tokens;
            rollup.cache_read_tokens = summary.total_cache_read_tokens;
            rollup.cache_creation_tokens = summary.total_cache_creation_tokens;
            rollup.reasoning_tokens = summary.total_reasoning_tokens;
        }
        Err(_) => {
            rollup.usage_available = false;
        }
    }

    match (request_count, rate_count) {
        (Ok(requests), Ok(limited)) if limited <= requests => {
            rollup.rate_limited_requests = limited;
        }
        _ => {
            rollup.rate_limit_available = false;
        }
    }

    match cost {
        Ok(cost) => {
            rollup.cost_usd = cost.total_cost_usd;
            rollup.known_cost_entries = cost.known_cost_entries;
            rollup.unknown_cost_entries = cost.unknown_cost_entries;
        }
        Err(_) => {
            rollup.cost_available = false;
        }
    }

    rollup
}

/// Persistence boundary for actual upstream quota observations.
#[async_trait]
pub trait QuotaObservationRecorderPort: Send + Sync {
    async fn record_observation(&self, observation: QuotaObservation) -> CortexResult<()>;

    /// Record observations captured from one provider response as a batch.
    /// Implementations may override this to preserve the response boundary.
    async fn record_observations(&self, observations: Vec<QuotaObservation>) -> CortexResult<()> {
        for observation in observations {
            self.record_observation(observation).await?;
        }
        Ok(())
    }

    async fn list_observations(
        &self,
        provider: Option<ProviderId>,
    ) -> CortexResult<Vec<QuotaObservation>>;

    /// Latest observation of each quota series that matches the query.
    ///
    /// The result keeps only the newest observation per connection, metric,
    /// scope, window, and source. Implementations with a persistence backend
    /// should override this method with a bounded query instead of the default
    /// in-memory reduction.
    async fn latest_observations(
        &self,
        query: &QuotaObservationQuery,
    ) -> CortexResult<Vec<QuotaObservation>> {
        let observations = self.list_observations(query.provider.clone()).await?;
        Ok(crate::quota::reduce_latest_observations(
            observations,
            query,
        ))
    }
}

/// Query for the latest upstream quota observations.
#[derive(Debug, Clone, Default)]
pub struct QuotaObservationQuery {
    /// Connections to read. An empty list matches every connection.
    pub connection_ids: Vec<ConnectionId>,
    /// Provider runtime to read. `None` matches every provider.
    pub provider: Option<ProviderId>,
    /// Metric to read. `None` matches every metric.
    pub metric: Option<String>,
    /// Observation source to read. `None` matches every source.
    pub source: Option<String>,
    /// Maximum number of series to return.
    pub limit: usize,
}

impl QuotaObservationQuery {
    pub const DEFAULT_LIMIT: usize = 200;
    pub const MAX_LIMIT: usize = 1000;

    /// Query scoped to the given connections.
    pub fn for_connections(connection_ids: Vec<ConnectionId>) -> Self {
        Self {
            connection_ids,
            ..Self::default()
        }
    }

    /// Effective limit, always bounded.
    pub fn clamped_limit(&self) -> usize {
        let limit = if self.limit == 0 {
            Self::DEFAULT_LIMIT
        } else {
            self.limit
        };
        limit.min(Self::MAX_LIMIT)
    }
}

// ---------------------------------------------------------------------------
// HealthPort — aggregated health checks
// ---------------------------------------------------------------------------

#[async_trait]
pub trait HealthPort: Send + Sync {
    async fn health(&self) -> Vec<HealthStatus>;
}

// ---------------------------------------------------------------------------
// ProviderRegistryPort — lookup for runtime providers
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum RegistryError {
    #[error("provider build failed for '{provider_id}': {reason}")]
    ProviderBuildFailed {
        provider_id: ProviderId,
        reason: String,
    },
    #[error("registry locked")]
    RegistryLocked,
}

pub trait ProviderRegistryPort: Send + Sync {
    fn providers(&self) -> Vec<ProviderId>;
    fn get(&self, id: &ProviderId) -> Option<Arc<dyn ProviderPort>>;
    fn replace_all(&self, providers: Vec<Arc<dyn ProviderPort>>) -> Result<(), RegistryError>;
    fn upsert(&self, provider: Arc<dyn ProviderPort>) -> Result<(), RegistryError>;
    fn remove(&self, id: &ProviderId) -> Result<(), RegistryError>;
}

/// Supplies additional runtime providers (e.g., local OAuth accounts) to be
/// merged into the routing registry whenever connections are refreshed.
#[async_trait]
pub trait ExtraProvidersPort: Send + Sync {
    async fn list_providers(&self) -> Vec<Arc<dyn ProviderPort>>;
}

// ---------------------------------------------------------------------------
// ProviderRepositoryPort — persistence for provider connections
// ---------------------------------------------------------------------------

/// Maximum number of distinct targets accepted by one candidate routing-state read.
pub const MAX_PROVIDER_ROUTING_STATE_TARGET_IDS: usize = 4_000;

#[async_trait]
pub trait ProviderRepositoryPort: Send + Sync {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError>;

    /// Return credential-free connection facts used during provider eligibility evaluation.
    async fn list_routing_state(
        &self,
    ) -> Result<Vec<ProviderConnectionRoutingState>, RepositoryError> {
        Err(RepositoryError::Database(
            "credential-free provider routing-state projection is not implemented".to_string(),
        ))
    }

    /// Return routing state that matches the requested candidate targets.
    /// The default implementation filters a credential-free routing-state projection. Persistence
    /// adapters should override it with a credential-free, candidate-targeted query.
    async fn list_routing_state_for_candidates(
        &self,
        targets: &[ProviderId],
    ) -> Result<Vec<ProviderConnectionRoutingState>, RepositoryError> {
        let mut target_ids = std::collections::HashSet::new();
        for target in targets {
            target_ids.insert(target.clone());
            if let Ok(connection_id) = ConnectionId::parse_str(target.as_str()) {
                target_ids.insert(ProviderId::new(connection_id.to_string()));
            }
        }
        if target_ids.len() > MAX_PROVIDER_ROUTING_STATE_TARGET_IDS {
            return Err(RepositoryError::Database(format!(
                "routing-state target limit exceeded: {} > {}",
                target_ids.len(),
                MAX_PROVIDER_ROUTING_STATE_TARGET_IDS
            )));
        }
        let runtime_ids: std::collections::HashSet<_> = targets
            .iter()
            .filter(|target| ConnectionId::parse_str(target.as_str()).is_err())
            .cloned()
            .collect();
        let mut states = self.list_routing_state().await?;
        states.sort_by(|left, right| {
            left.priority
                .cmp(&right.priority)
                .then_with(|| left.id.0.cmp(&right.id.0))
        });
        let mut seen_runtime_ids = std::collections::HashSet::new();
        let mut matched = Vec::new();
        for state in states {
            let exact_match = target_ids.contains(&ProviderId::new(state.id.to_string()));
            let runtime_match = state.is_active
                && runtime_ids.contains(&state.provider_runtime_id)
                && seen_runtime_ids.insert(state.provider_runtime_id.clone());
            if exact_match || runtime_match {
                matched.push(state);
            }
        }
        Ok(matched)
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError>;
    async fn find_connection_id_by_runtime(
        &self,
        _provider: &ProviderId,
    ) -> Result<Option<ConnectionId>, RepositoryError> {
        Ok(None)
    }
    async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError>;
    async fn update(
        &self,
        conn: &ProviderConnection,
        expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError>;
    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError>;
}

// ---------------------------------------------------------------------------
// ApiKeyRepositoryPort — persistence for client API key subjects
// ---------------------------------------------------------------------------

#[async_trait]
pub trait SpendingBudgetLedgerPort: Send + Sync {
    /// Atomically admit one reservation, accounting for all non-released reservations
    /// and settled charges in the same key/window against the supplied accepted budget.
    /// A budget change affects new admission only: pending reservations retain their
    /// bounds and may settle under existing rules; unresolved and settled charges
    /// still count against the new budget.
    /// Replays with identical parameters
    /// are idempotent; reuse of the request ID with different parameters is rejected.
    async fn reserve_spending(
        &self,
        reservation: &SpendingBudgetReservation,
    ) -> Result<SpendingReservationOutcome, SpendingBudgetReservationError>;

    /// Settle known cost, or mark cost as unresolved without releasing the reservation.
    async fn settle_spending(
        &self,
        api_key_id: &ApiKeyId,
        request_id: &RequestId,
        cost_micros_usd: Option<u64>,
    ) -> Result<(), SpendingBudgetReservationError>;

    /// Release a reservation only when the caller can prove no upstream I/O occurred.
    async fn release_spending_before_upstream(
        &self,
        api_key_id: &ApiKeyId,
        request_id: &RequestId,
    ) -> Result<(), SpendingBudgetReservationError>;
}

#[async_trait]
pub trait ApiKeyRepositoryPort: Send + Sync {
    async fn find_active_by_hash(
        &self,
        hash: &str,
    ) -> Result<Option<ApiKeySubject>, ApiKeyRepositoryError>;

    async fn record_last_used(
        &self,
        id: &ApiKeyId,
        used_at: DateTime<Utc>,
    ) -> Result<(), ApiKeyRepositoryError>;

    async fn list(&self) -> Result<Vec<ApiKeyRecord>, ApiKeyRepositoryError>;

    async fn find(&self, id: &ApiKeyId) -> Result<Option<ApiKeyRecord>, ApiKeyRepositoryError>;

    async fn create(&self, record: &ApiKeyRecord) -> Result<(), ApiKeyRepositoryError>;

    async fn update(&self, record: &ApiKeyRecord) -> Result<(), ApiKeyRepositoryError>;

    async fn delete(&self, id: &ApiKeyId) -> Result<(), ApiKeyRepositoryError>;

    async fn revoke(
        &self,
        id: &ApiKeyId,
        revoked_at: DateTime<Utc>,
    ) -> Result<(), ApiKeyRepositoryError>;

    /// Atomically replace the `key_hash` and `key_prefix` for the given id.
    /// Used by key rotation: the new hash invalidates the old one because
    /// `find_active_by_hash` looks up rows by `key_hash`. The new prefix
    /// keeps the displayed `rk-XXXXXXX…` snippet in sync with the secret.
    /// Returns `NotFound` if the row does not exist.
    async fn rotate_hash(
        &self,
        id: &ApiKeyId,
        new_hash: &str,
        new_prefix: &str,
    ) -> Result<(), ApiKeyRepositoryError>;

    async fn list_paginated(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<ApiKeyRecord>, ApiKeyRepositoryError>;

    async fn count(&self) -> Result<i64, ApiKeyRepositoryError>;
}

// ---------------------------------------------------------------------------
// KeyManager — encryption boundary for provider credentials
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialEncryptionError {
    Encrypt(String),
    Decrypt(String),
}

impl std::fmt::Display for CredentialEncryptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Encrypt(message) => write!(f, "credential encryption failed: {message}"),
            Self::Decrypt(message) => write!(f, "credential decryption failed: {message}"),
        }
    }
}

impl std::error::Error for CredentialEncryptionError {}

pub trait KeyManager: Send + Sync {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError>;
    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError>;
}

// ---------------------------------------------------------------------------
// UserRepositoryPort — persistence for admin user
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum UserRepositoryError {
    #[error("user not found: {0}")]
    NotFound(UserId),
    #[error("duplicate username")]
    DuplicateUsername,
    #[error("database error: {0}")]
    Database(String),
}

#[async_trait]
pub trait UserRepositoryPort: Send + Sync {
    async fn find_by_username(&self, username: &str) -> Result<Option<User>, UserRepositoryError>;
    async fn find_by_id(&self, user_id: &UserId) -> Result<Option<User>, UserRepositoryError>;
    async fn has_any_user(&self) -> Result<bool, UserRepositoryError>;
    async fn create(&self, user: &NewUser) -> Result<User, UserRepositoryError>;
    async fn update_password_hash(
        &self,
        user_id: &UserId,
        hash: &PasswordHash,
    ) -> Result<(), UserRepositoryError>;
    async fn set_password_hash_if_unset(
        &self,
        _user_id: &UserId,
        _hash: &PasswordHash,
    ) -> Result<bool, UserRepositoryError> {
        Err(UserRepositoryError::Database(
            "atomic password initialization is not supported by this repository".to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// SessionRepositoryPort — session token persistence
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum SessionRepositoryError {
    #[error("session not found: {0}")]
    NotFound(SessionId),
    #[error("database error: {0}")]
    Database(String),
}

#[async_trait]
pub trait SessionRepositoryPort: Send + Sync {
    /// Create a new session. `token_hash` is the SHA-256 of the raw token bytes.
    async fn create(
        &self,
        session: &NewSession,
        token_hash: &str,
    ) -> Result<Session, SessionRepositoryError>;

    /// Find a valid (non-revoked, non-expired) session by token hash.
    async fn find_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Session>, SessionRepositoryError>;

    /// Revoke a session by ID.
    async fn revoke(&self, session_id: &SessionId) -> Result<(), SessionRepositoryError>;

    /// Delete all expired sessions. Returns the count of deleted rows.
    async fn delete_expired(&self) -> Result<u64, SessionRepositoryError>;
}

// ---------------------------------------------------------------------------
// PasswordHasher — Argon2id password hashing
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum PasswordHashError {
    #[error("hash generation failed")]
    HashGeneration,
    #[error("hash verification failed")]
    Verification,
}

#[async_trait]
pub trait PasswordHasher: Send + Sync {
    fn hash_password(&self, password: &str) -> Result<PasswordHash, PasswordHashError>;
    fn verify_password(
        &self,
        password: &str,
        hash: &PasswordHash,
    ) -> Result<bool, PasswordHashError>;
}

// ---------------------------------------------------------------------------
// BoxStream re-export for convenience
// ---------------------------------------------------------------------------

pub type BoxStream<'a, T> = futures::stream::BoxStream<'a, T>;

// ---------------------------------------------------------------------------
// ModelCatalogPort — source of truth for "which models can an API key be
// restricted to?"
// ---------------------------------------------------------------------------
//
// Implementations live in `infrastructure/` crates. The catalog resolves
// declarative model metadata independently from optional runtime discovery.
// The wire format
// and the consuming UI must NOT depend on the implementation details.

/// Model membership for a provider; presence is not capability evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalogEntry {
    pub model_id: String,
    pub provider_id: String,
}

#[async_trait]
pub trait ModelCatalogPort: Send + Sync {
    /// Returns the full list of model catalog entries known to the proxy.
    async fn list(&self) -> Vec<ModelCatalogEntry>;

    /// Include declarations scoped to this connection without publishing them globally.
    async fn list_for_connection(
        &self,
        _provider: &'static crate::provider_descriptor::ProviderDescriptor,
        _connection: &ConnectionId,
    ) -> Vec<ModelCatalogEntry> {
        self.list().await
    }

    /// Resolve metadata for an ID supplied by configuration or verified discovery.
    /// Model presence alone provides no capability guarantees.
    async fn resolve(
        &self,
        _provider: &'static crate::provider_descriptor::ProviderDescriptor,
        _connection: Option<&ConnectionId>,
        _model: &str,
    ) -> crate::ModelCapabilities {
        crate::ModelCapabilities::default()
    }
}

// ---------------------------------------------------------------------------
// ComboRepositoryPort — persistence for combo fallback chains
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ComboRepositoryError {
    #[error("combo not found: {0}")]
    NotFound(ComboId),
    #[error("combo with name '{0}' already exists")]
    DuplicateName(String),
    #[error("validation error: {0}")]
    Validation(ComboValidationError),
    #[error("database error: {0}")]
    Database(String),
}

#[async_trait]
pub trait ComboRepositoryPort: Send + Sync {
    /// List all combos ordered by created_at descending
    async fn list(&self) -> Result<Vec<Combo>, ComboRepositoryError>;

    /// Find a combo by its ID
    async fn find(&self, id: &ComboId) -> Result<Option<Combo>, ComboRepositoryError>;

    /// Find multiple combos by their IDs. Missing IDs are ignored.
    ///
    /// Persistence adapters should override this with a batched query.
    async fn find_many(&self, ids: &[ComboId]) -> Result<Vec<Combo>, ComboRepositoryError> {
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        let mut combos = Vec::with_capacity(ids.len());
        for id in ids {
            if seen.insert(*id) {
                if let Some(combo) = self.find(id).await? {
                    combos.push(combo);
                }
            }
        }
        Ok(combos)
    }

    /// Find a combo by its name (case-insensitive)
    async fn find_by_name(&self, name: &str) -> Result<Option<Combo>, ComboRepositoryError>;

    /// Create a new combo (validates before persisting)
    async fn create(&self, combo: &Combo) -> Result<(), ComboRepositoryError>;

    /// Update an existing combo (validates before persisting, replaces all steps)
    async fn update(&self, combo: &Combo) -> Result<(), ComboRepositoryError>;

    /// Delete a combo by its ID (cascades to steps)
    async fn delete(&self, id: &ComboId) -> Result<(), ComboRepositoryError>;
}

// ---------------------------------------------------------------------------
// ModelAliasRepositoryPort — persistence for model alias mappings
// ---------------------------------------------------------------------------

use crate::ModelAlias;

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ModelAliasRepositoryError {
    #[error("alias not found: {0}")]
    NotFound(ModelId),
    #[error("alias already exists: {0}")]
    AlreadyExists(ModelId),
    #[error("invalid alias: {0}")]
    InvalidAlias(String),
    #[error("database error: {0}")]
    Database(String),
}

#[async_trait]
pub trait ModelAliasRepositoryPort: Send + Sync {
    /// Resolve alias to canonical model. Returns None if not found.
    async fn find_by_alias(
        &self,
        alias: &ModelId,
        provider_id: Option<&ProviderId>,
    ) -> Result<Option<ModelAlias>, ModelAliasRepositoryError>;

    /// List all aliases ordered by alias name
    async fn list(&self) -> Result<Vec<ModelAlias>, ModelAliasRepositoryError>;

    /// Create new alias. Returns AlreadyExists if duplicate.
    async fn create(&self, alias: ModelAlias) -> Result<(), ModelAliasRepositoryError>;

    /// Delete alias by name. Returns true if deleted, false if not found.
    async fn delete(&self, alias: &ModelId) -> Result<bool, ModelAliasRepositoryError>;

    /// Seed aliases idempotently. Returns count of new aliases inserted.
    async fn seed(&self, aliases: Vec<ModelAlias>) -> Result<usize, ModelAliasRepositoryError>;
}

// ---------------------------------------------------------------------------
// ComboAliasRepositoryPort — persistence for virtual combo (rook/*) mappings
// ---------------------------------------------------------------------------

use crate::ComboAlias;

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ComboAliasRepositoryError {
    #[error("combo alias not found: {0}")]
    NotFound(ModelId),
    #[error("combo alias already exists: {0}")]
    AlreadyExists(ModelId),
    #[error("invalid combo alias: {0}")]
    InvalidAlias(String),
    #[error("combo not found for alias: {0}")]
    ComboNotFound(ComboId),
    #[error("database error: {0}")]
    Database(String),
}

#[async_trait]
pub trait ComboAliasRepositoryPort: Send + Sync {
    /// Resolve virtual model to combo alias. Returns None if not found.
    /// Exact match only; `rook/` prefix is required by validation, not by lookup.
    async fn find_by_alias(
        &self,
        alias: &ModelId,
    ) -> Result<Option<ComboAlias>, ComboAliasRepositoryError>;

    /// List all combo aliases ordered by alias name.
    async fn list(&self) -> Result<Vec<ComboAlias>, ComboAliasRepositoryError>;

    /// Create new alias. Validates `rook/*` shape; returns AlreadyExists on
    /// duplicate, ComboNotFound if the combo does not exist.
    async fn create(&self, alias: ComboAlias) -> Result<(), ComboAliasRepositoryError>;

    /// Delete alias by name. Returns true if deleted, false if not found.
    async fn delete(&self, alias: &ModelId) -> Result<bool, ComboAliasRepositoryError>;
}

#[cfg(test)]
mod usage_port_tests {
    use super::*;
    use crate::{CostBreakdown, Pagination, RequestStatus, UsageEntry, UsageFilters, UsageSummary};
    use shared_kernel::RequestId;

    struct FakeUsageRecorder;

    #[async_trait]
    impl UsageRecorderPort for FakeUsageRecorder {
        async fn record(&self, _entry: UsageEntry) -> CortexResult<()> {
            Ok(())
        }

        async fn list(
            &self,
            _filters: UsageFilters,
            pagination: Pagination,
        ) -> CortexResult<Vec<UsageEntry>> {
            assert_eq!(pagination.limit, Pagination::DEFAULT_LIMIT);
            Ok(Vec::new())
        }

        async fn count(&self, _filters: UsageFilters) -> CortexResult<u64> {
            Ok(0)
        }

        async fn summary(&self, _filters: UsageFilters) -> CortexResult<UsageSummary> {
            Ok(UsageSummary::default())
        }

        async fn cost_breakdown(&self, _filters: UsageFilters) -> CortexResult<CostBreakdown> {
            Ok(CostBreakdown::default())
        }
    }

    struct FakeProviderRepository {
        runtime_id: ProviderId,
        connection_id: ConnectionId,
    }

    #[async_trait]
    impl ProviderRepositoryPort for FakeProviderRepository {
        async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
            Ok(Vec::new())
        }

        async fn find(
            &self,
            _id: &ConnectionId,
        ) -> Result<Option<ProviderConnection>, RepositoryError> {
            Ok(None)
        }

        async fn find_connection_id_by_runtime(
            &self,
            provider: &ProviderId,
        ) -> Result<Option<ConnectionId>, RepositoryError> {
            Ok((provider == &self.runtime_id).then_some(self.connection_id))
        }

        async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
            Ok(())
        }

        async fn update(
            &self,
            _conn: &ProviderConnection,
            _expected_updated_at: DateTime<Utc>,
        ) -> Result<(), RepositoryError> {
            Ok(())
        }

        async fn delete(&self, _id: &ConnectionId) -> Result<(), RepositoryError> {
            Ok(())
        }
    }

    struct RoutingStateOnlyRepository {
        states: Vec<ProviderConnectionRoutingState>,
    }

    #[async_trait]
    impl ProviderRepositoryPort for RoutingStateOnlyRepository {
        async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
            Ok(Vec::new())
        }

        async fn list_routing_state(
            &self,
        ) -> Result<Vec<ProviderConnectionRoutingState>, RepositoryError> {
            Ok(self.states.clone())
        }

        async fn find(
            &self,
            _id: &ConnectionId,
        ) -> Result<Option<ProviderConnection>, RepositoryError> {
            Ok(None)
        }

        async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
            Ok(())
        }

        async fn update(
            &self,
            _conn: &ProviderConnection,
            _expected_updated_at: DateTime<Utc>,
        ) -> Result<(), RepositoryError> {
            Ok(())
        }

        async fn delete(&self, _id: &ConnectionId) -> Result<(), RepositoryError> {
            Ok(())
        }
    }

    #[test]
    fn usage_recorder_port_exposes_write_and_read_methods() {
        let port = FakeUsageRecorder;
        let entry = UsageEntry {
            request_id: RequestId::new(),
            provider: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            status: RequestStatus::Success,
            requested_tier: None,
            api_key_id: None,
            connection_id: None,
            tokens_prompt: Some(10),
            tokens_completion: Some(20),
            tokens_cache_read: None,
            tokens_cache_creation: None,
            tokens_reasoning: None,
            ttft_ms: Some(100),
            latency_ms: 200,
            cost_usd: None,
            timestamp: Utc::now(),
        };

        futures::executor::block_on(async {
            port.record(entry).await.expect("record");
            let filters = UsageFilters::default();
            port.list(filters.clone(), Pagination::default())
                .await
                .expect("list");
            assert_eq!(port.count(filters.clone()).await.expect("count"), 0);
            port.summary(filters.clone()).await.expect("summary");
            port.cost_breakdown(filters).await.expect("cost breakdown");
        });
    }

    #[test]
    fn provider_repository_port_resolves_connection_id_by_runtime_provider() {
        let connection_id = ConnectionId::new();
        let repo = FakeProviderRepository {
            runtime_id: ProviderId::new("openai-primary"),
            connection_id,
        };

        let found = futures::executor::block_on(
            repo.find_connection_id_by_runtime(&ProviderId::new("openai-primary")),
        )
        .expect("lookup");
        let missing = futures::executor::block_on(
            repo.find_connection_id_by_runtime(&ProviderId::new("ollama-local")),
        )
        .expect("lookup");

        assert_eq!(found, Some(connection_id));
        assert_eq!(missing, None);
    }

    #[test]
    fn routing_state_default_fails_closed_without_a_credential_free_projection() {
        let repo = FakeProviderRepository {
            runtime_id: ProviderId::new("openai-primary"),
            connection_id: ConnectionId::new(),
        };

        let result = futures::executor::block_on(
            repo.list_routing_state_for_candidates(&[ProviderId::new("openai-primary")]),
        );

        assert!(matches!(
            result,
            Err(RepositoryError::Database(message))
                if message.contains("credential-free")
        ));
    }

    #[test]
    fn default_candidate_projection_returns_only_the_best_runtime_match() {
        let runtime_id = ProviderId::new("shared-runtime");
        let best_id = ConnectionId::new();
        let later_id = ConnectionId::new();
        let now = Utc::now();
        let repo = RoutingStateOnlyRepository {
            states: vec![
                ProviderConnectionRoutingState {
                    id: later_id,
                    provider_runtime_id: runtime_id.clone(),
                    adapter_revision: 1,
                    priority: 8,
                    created_at: now,
                    is_active: true,
                    auth_expired: false,
                },
                ProviderConnectionRoutingState {
                    id: best_id,
                    provider_runtime_id: runtime_id.clone(),
                    adapter_revision: 2,
                    priority: 1,
                    created_at: now,
                    is_active: true,
                    auth_expired: false,
                },
            ],
        };

        let states =
            futures::executor::block_on(repo.list_routing_state_for_candidates(&[runtime_id]))
                .expect("runtime routing state");

        assert_eq!(states.len(), 1);
        assert_eq!(states[0].id, best_id);
    }
}
