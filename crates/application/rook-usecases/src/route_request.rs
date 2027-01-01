// RouteRequest — orchestrates the full request lifecycle
//
// Flow:
//   1. Check cache
//   2. Select provider via RouterPort
//   3. Execute completion
//   4. Cache response (if eligible)
//   5. Record audit entry
//   6. On failure: notify router (circuit breaker), audit failure

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use futures::StreamExt;
use observability::{ObservationStatus, TelemetryTracker};
use rook_core::{
    evaluate_connection_quota, AuditEntry, AuditPort, CachePort, ComboAliasRepositoryPort,
    ComboRepositoryPort, ComboStep, CompletionRequest, CompletionResponse, CortexError,
    ModelAliasRepositoryPort, PolicyKind, ProviderConnectionRoutingState, ProviderRepositoryPort,
    QuotaEligibilityPolicy, QuotaObservationQuery, QuotaObservationRecorderPort, QuotaState,
    RequestStatus, RouterPort, StreamChunk, TokenUsage, UsageEntry, UsageRecorderPort,
};
use shared_kernel::{ComboId, ConnectionId, ModelId, ProviderId, RequestId, RestrictionViolation};

use crate::eligibility::{
    evaluate_candidates, AuthState, CandidateFacts, EligibilityResult, RejectionReason, TargetRef,
};
use crate::policy::{select_policy, PolicySelectionContext};
use crate::route_selection::is_virtual_model;
use crate::scoring::{
    build_score_components, build_selection_reason_from_policy, build_signals_snapshot,
    SelectionReason,
};
use crate::PricingConfig;

fn input_token_bound(req: &CompletionRequest) -> Option<u64> {
    if req.tools.is_some()
        || req
            .messages
            .iter()
            .any(|message| !message.tool_calls.is_empty())
    {
        return None;
    }

    req.messages
        .iter()
        .try_fold(0_u64, |total, message| match &message.content {
            rook_core::MessageContent::Text(text) => Some(total.saturating_add(text.len() as u64)),
            rook_core::MessageContent::ToolUse { .. }
            | rook_core::MessageContent::ToolResult { .. } => None,
        })
}

#[path = "route_request/combo_stream.rs"]
mod combo_stream;
#[path = "route_request/outcome.rs"]
mod outcome;
use outcome::{classify_attempt_result, AttemptOutcome, AttemptResult};

fn record_combo_skip(
    errors: &mut Vec<(ProviderId, String)>,
    provider_id: &ProviderId,
    step_index: usize,
    reason: &str,
) {
    tracing::warn!(
        step_index = step_index + 1,
        provider_id = %provider_id,
        skip_reason = reason,
        "skipping combo step"
    );
    errors.push((provider_id.clone(), reason.to_string()));
}

/// Build the skip reason of an exhausted connection.
///
/// The reason carries quota provenance only: provider, metric, counters, and
/// timing. Credentials and account identifiers never reach this string.
fn quota_skip_reason(state: &QuotaState) -> String {
    match state.evidence() {
        Some(evidence) => format!("quota_exhausted: {}", evidence.describe()),
        None => "quota_exhausted".to_string(),
    }
}

/// Decision taken for a resolved connection-bound adapter before any upstream call.
///
/// The preflight authorization and the execution loop share this evaluation so
/// both paths classify a step identically.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectionAdapterDecision {
    /// The adapter cannot serve the step; the step is skipped with the reason.
    Unusable(&'static str),
    /// The adapter is usable but the key is not allowed to use it.
    Disallowed(ProviderId),
    /// The adapter is usable and authorized.
    Authorized,
}

/// Classify a resolved connection-bound adapter.
///
/// Usability is evaluated before the provider restriction, so an adapter that
/// cannot serve the step is a deterministic skip in every path, while a usable
/// but unauthorized adapter is always rejected with 403.
fn classify_connection_adapter(
    provider: &dyn rook_core::ProviderPort,
    adapter_id: &ProviderId,
    model: &ModelId,
    restrictions: &rook_core::ApiKeyRestrictions,
) -> ConnectionAdapterDecision {
    if !provider.is_available() {
        return ConnectionAdapterDecision::Unusable("provider_unavailable");
    }
    if !provider.supports_model(model) {
        return ConnectionAdapterDecision::Unusable("model_unsupported");
    }
    if !restrictions.permits_provider(adapter_id) {
        return ConnectionAdapterDecision::Disallowed(adapter_id.clone());
    }
    ConnectionAdapterDecision::Authorized
}

async fn notify_provider_failure(
    router: &dyn RouterPort,
    provider: &ProviderId,
    error: &CortexError,
) {
    if !error.is_local_backpressure() {
        router.on_failure(provider, error).await;
    }
}

async fn notify_provider_success(router: &dyn RouterPort, provider: &ProviderId) {
    router.on_success(provider).await;
}

/// Telemetry classification of a failed provider attempt.
fn observation_status(error: &CortexError) -> ObservationStatus {
    if error.is_rate_limited() {
        ObservationStatus::RateLimited
    } else {
        ObservationStatus::Failure
    }
}

/// Maximum number of retry attempts when a provider fails
const MAX_RETRY_ATTEMPTS: usize = 4;
const MAX_ELIGIBILITY_SNAPSHOT_RETRIES: usize = 1;
const MAX_POLICY_RESELECTION_RETRIES: usize = 2;
const MAX_PENDING_SPENDING_RELEASES: usize = 32;
const QUOTA_READ_CONCURRENCY: usize = 8;
const QUOTA_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
const ELIGIBILITY_STATE_READ_TIMEOUT: Duration = Duration::from_millis(250);

/// Grouped parameters for success handling to avoid excessive parameter count
struct SuccessContext {
    req: CompletionRequest,
    provider_resp: CompletionResponse,
    provider_id: ProviderId,
    connection_id: Option<ConnectionId>,
    cache_key: rook_core::CacheKey,
    latency_ms: u64,
}

/// The provider chosen to serve a streamed request.
struct StreamSelection {
    provider_id: ProviderId,
    connection_id: Option<ConnectionId>,
    upstream: futures::stream::BoxStream<'static, Result<StreamChunk, CortexError>>,
    trial_permit: rook_core::RouterTrialPermit,
    /// Explanation of why this provider was selected.
    /// Stored for future telemetry emission (DALLAY-779).
    #[expect(dead_code, reason = "consumed by DALLAY-779 telemetry emission")]
    selection_reason: Option<SelectionReason>,
}

impl StreamSelection {
    /// Access the selection reason for telemetry (DALLAY-779).
    #[expect(dead_code, reason = "consumed by DALLAY-779 telemetry emission")]
    pub fn take_selection_reason(&mut self) -> Option<SelectionReason> {
        self.selection_reason.take()
    }
}

/// Mutable state carried across the steps of one combo execution.
#[derive(Default)]
struct ComboCursor {
    steps_attempted: usize,
    local_backpressure: Option<CortexError>,
    provider_attempt_failed: bool,
}

/// A combo step that passed every preflight gate and is ready for upstream I/O.
struct ComboPreparedStep {
    provider: Arc<dyn rook_core::ProviderPort>,
    provider_id: ProviderId,
    audit_provider_id: ProviderId,
    provider_req: CompletionRequest,
    step_req: CompletionRequest,
    step_context: ComboStepContext,
    trial_permit: rook_core::RouterTrialPermit,
}

/// What the combo loop must do after one step.
enum ComboStepOutcome {
    Completed(Box<CompletionResponse>),
    Retry,
    Failed(CortexError),
}

/// Mutable state carried across the attempts of one failover loop.
struct AttemptCursor {
    excluded: Vec<ProviderId>,
    local_backpressure: Option<CortexError>,
    last_provider_failure: Option<(ProviderId, Option<ConnectionId>, u64, CortexError)>,
    provider_attempt_failed: bool,
    /// At least one upstream attempt failed, so its spend cannot be verified.
    upstream_spend_unknown: bool,
    provider_attempts: usize,
    policy_reselections: usize,
    /// The spending budget admission retained across retryable provider failovers.
    /// Set on the first successful admit; reused for subsequent attempts without
    /// re-admitting. None means no budget or no admission yet.
    spending_admission: Option<SpendingAdmissionCarrier>,
    spending_reservation_request_id: Option<RequestId>,
}

/// Lifecycle state of a spending admission carrier.
///
/// `Pending` — reservation exists but no upstream I/O has started; Drop may
/// safely release the reservation.
/// `UpstreamStarted` — upstream I/O has begun; the reservation may represent
/// incurred spend. Drop must NOT release; the reservation stays charged.
/// `Terminal` — the reservation has been explicitly settled or released;
/// Drop is a no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdmissionState {
    Pending,
    UpstreamStarted,
    Terminal,
}

impl AdmissionState {
    fn as_u8(self) -> u8 {
        match self {
            AdmissionState::Pending => 0,
            AdmissionState::UpstreamStarted => 1,
            AdmissionState::Terminal => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            0 => AdmissionState::Pending,
            1 => AdmissionState::UpstreamStarted,
            _ => AdmissionState::Terminal,
        }
    }
}

/// Carries a spending admission and its guard across retryable failovers.
///
/// State machine:
///   Pending ──upstream_started()──> UpstreamStarted ──settle()/release()──> Terminal
///   Pending ──settle()/release()──> Terminal
///
/// Drop behavior:
///   Pending     → spawns async release (no I/O occurred)
///   UpstreamStarted → no-op (reservation stays charged)
///   Terminal    → no-op (already settled or released)
#[derive(Clone)]
struct SpendingAdmissionCarrier {
    guard: Arc<crate::spending_budget::SpendingBudgetGuard>,
    admission: crate::spending_budget::SpendingAdmission,
    /// Lifecycle state, shared across clones via Arc.
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
}

impl SpendingAdmissionCarrier {
    fn new(
        guard: Arc<crate::spending_budget::SpendingBudgetGuard>,
        admission: crate::spending_budget::SpendingAdmission,
    ) -> Self {
        Self {
            guard,
            admission,
            state: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                AdmissionState::Pending.as_u8(),
            )),
        }
    }

    /// Mark that upstream I/O has begun. After this, Drop will NOT release.
    fn upstream_started(&self) {
        let current = self.state.load(std::sync::atomic::Ordering::SeqCst);
        let state = AdmissionState::from_u8(current);
        // Only transition from Pending → UpstreamStarted.
        // If already Terminal or UpstreamStarted, this is a no-op.
        if state == AdmissionState::Pending {
            self.state
                .compare_exchange(
                    AdmissionState::Pending.as_u8(),
                    AdmissionState::UpstreamStarted.as_u8(),
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .ok();
        }
    }

    /// Settle the reservation with the final cost.
    /// Transitions to Terminal so Drop is a no-op.
    async fn settle(&self, cost_micros_usd: Option<u64>) {
        self.guard.settle(&self.admission, cost_micros_usd).await;
        // Transition any state → Terminal (CAS loop for correctness).
        loop {
            let current = self.state.load(std::sync::atomic::Ordering::SeqCst);
            let result = self.state.compare_exchange(
                current,
                AdmissionState::Terminal.as_u8(),
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            );
            if result.is_ok() {
                break;
            }
            // If another thread already moved to Terminal, we're done.
            if AdmissionState::from_u8(current) == AdmissionState::Terminal {
                break;
            }
        }
    }

    /// Release the reservation. This is an explicit deliberate action and
    /// always succeeds regardless of state. Transitions to Terminal so Drop
    /// is a no-op.
    ///
    /// The ledger release work is owned by a bounded spawned task so that
    /// cancellation of the caller cannot cancel the release. The caller
    /// awaits a notification that the release completed, but if the caller
    /// is cancelled during that wait, the spawned task continues.
    /// On semaphore saturation the reservation stays charged and we log.
    async fn release(&self) {
        // Transition to Terminal first so Drop is a no-op. If another path
        // already moved to Terminal, we skip entirely.
        let current = self.state.load(std::sync::atomic::Ordering::SeqCst);
        if AdmissionState::from_u8(current) == AdmissionState::Terminal {
            return;
        }
        let result = self.state.compare_exchange(
            current,
            AdmissionState::Terminal.as_u8(),
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        );
        if result.is_err() {
            // Another path won the race to Terminal.
            return;
        }
        // Spawn the actual ledger release as a bounded task so caller
        // cancellation cannot cancel it. We use a oneshot channel so the
        // caller can await completion; if the caller is cancelled, the
        // spawned task still runs to completion.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let guard = self.guard.clone();
        let admission = self.admission.clone();
        let permit = match pending_spending_release_slots().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                tracing::error!(
                    "spending reservation release is saturated; reservation remains charged"
                );
                let _ = tx.send(());
                return;
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _permit = permit;
                    guard.release(&admission).await;
                    let _ = tx.send(());
                });
            }
            Err(error) => {
                tracing::error!(%error, "cannot release a spending reservation outside a Tokio runtime");
                let _ = tx.send(());
            }
        }
        // Await the spawned task's completion. If the caller is cancelled
        // here, the spawned task continues independently.
        let _ = rx.await;
    }

    /// Check the current state (for Drop).
    fn state(&self) -> AdmissionState {
        let current = self.state.load(std::sync::atomic::Ordering::SeqCst);
        AdmissionState::from_u8(current)
    }
}

impl Drop for SpendingAdmissionCarrier {
    fn drop(&mut self) {
        // Only release if still in Pending state (no upstream I/O occurred).
        // UpstreamStarted → no-op (reservation stays charged).
        // Terminal → no-op (already settled or released).
        if self.state() != AdmissionState::Pending {
            return;
        }
        // Try to claim the release. If another path (e.g. explicit release)
        // already moved to Terminal, skip.
        let result = self.state.compare_exchange(
            AdmissionState::Pending.as_u8(),
            AdmissionState::Terminal.as_u8(),
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        );
        if result.is_err() {
            return;
        }
        let guard = self.guard.clone();
        let admission = self.admission.clone();
        let permit = match pending_spending_release_slots().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                tracing::error!(
                    "spending reservation cleanup is saturated; reservation remains charged"
                );
                return;
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _permit = permit;
                    guard.release(&admission).await;
                });
            }
            Err(error) => {
                tracing::error!(%error, "cannot release a spending reservation outside a Tokio runtime");
            }
        }
    }
}

struct RoutingEligibility {
    quota_observations: std::collections::HashMap<ProviderId, rook_core::QuotaObservation>,
    result: EligibilityResult,
    connections_by_target: std::collections::HashMap<ProviderId, ProviderConnectionRoutingState>,
    providers_by_target: std::collections::HashMap<ProviderId, Arc<dyn rook_core::ProviderPort>>,
}

#[derive(Clone)]
struct ResolvedConnection {
    id: ConnectionId,
    runtime_id: Option<ProviderId>,
    adapter_revision: i64,
    snapshot_changed: bool,
}

/// Immutable inputs shared by every attempt of one failover loop.
struct AttemptContext<'a> {
    req: &'a CompletionRequest,
    cache_key: &'a rook_core::CacheKey,
    start: Instant,
    max_attempts: usize,
    total_providers: usize,
}

/// One candidate that passed every preflight gate and is ready for upstream I/O.
struct EligibleAttempt {
    provider: Arc<dyn rook_core::ProviderPort>,
    provider_id: ProviderId,
    connection_id: Option<ConnectionId>,
    provider_req: CompletionRequest,
    trial_permit: rook_core::RouterTrialPermit,
    /// Explanation of why this provider was selected.
    /// Stored for future telemetry emission (DALLAY-779).
    #[expect(dead_code, reason = "consumed by DALLAY-779 telemetry emission")]
    selection_reason: Option<SelectionReason>,
}

impl EligibleAttempt {
    /// Access the selection reason for telemetry (DALLAY-779).
    #[expect(dead_code, reason = "consumed by DALLAY-779 telemetry emission")]
    pub fn take_selection_reason(&mut self) -> Option<SelectionReason> {
        self.selection_reason.take()
    }
}

/// A durable budget reservation that must be released unless upstream I/O starts.
struct PendingSpendingAdmission {
    guard: Option<Arc<crate::spending_budget::SpendingBudgetGuard>>,
    admission: Option<crate::spending_budget::SpendingAdmission>,
}

fn pending_spending_release_slots() -> Arc<tokio::sync::Semaphore> {
    static SLOTS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SLOTS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_PENDING_SPENDING_RELEASES)))
        .clone()
}

impl PendingSpendingAdmission {
    fn new(
        guard: Option<Arc<crate::spending_budget::SpendingBudgetGuard>>,
        admission: Option<crate::spending_budget::SpendingAdmission>,
    ) -> Self {
        Self { guard, admission }
    }

    fn activate(&mut self) -> Option<crate::spending_budget::SpendingAdmission> {
        self.guard.take();
        self.admission.take()
    }

    async fn release(&mut self) {
        if let (Some(guard), Some(admission)) = (&self.guard, &self.admission) {
            guard.release(admission).await;
        }
        self.guard.take();
        self.admission.take();
    }
}

impl Drop for PendingSpendingAdmission {
    fn drop(&mut self) {
        let (Some(guard), Some(admission)) = (&self.guard, &self.admission) else {
            return;
        };
        let permit = match pending_spending_release_slots().try_acquire_owned() {
            Ok(permit) => permit,
            Err(error) => {
                tracing::error!(
                    %error,
                    "spending reservation cleanup is saturated; reservation remains charged"
                );
                return;
            }
        };
        let guard = guard.clone();
        let admission = admission.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _permit = permit;
                    guard.release(&admission).await;
                });
            }
            Err(error) => {
                tracing::error!(%error, "cannot release a pending spending reservation outside a Tokio runtime");
            }
        }
    }
}

/// Outcome of selecting and preparing the next candidate.
enum AttemptPreparation {
    /// Candidate is ready; the caller performs the attempt.
    Ready(Box<EligibleAttempt>),
    /// Candidate must be excluded and the loop must try again.
    Retry(ProviderId),
    /// Router or connection state changed after the eligibility snapshot; refresh once without
    /// permanently excluding the stable provider ID.
    Reevaluate,
    /// No attempt is possible; the request ends with this error.
    Stop(CortexError),
}

/// What the failover loop must do after one attempt.
enum AttemptStep {
    Retry,
    Done(Box<Result<CompletionResponse, CortexError>>),
}

/// The failing attempt the loop must settle before it can try another provider.
struct AttemptFailure<'a> {
    req: &'a CompletionRequest,
    provider_id: ProviderId,
    connection_id: Option<ConnectionId>,
    latency_ms: u64,
    error: CortexError,
    max_attempts: usize,
    total_providers: usize,
    cursor: &'a mut AttemptCursor,
}

/// Grouped metrics for usage recording to avoid excessive parameter count
struct UsageMetrics<'a> {
    status: RequestStatus,
    usage: Option<&'a TokenUsage>,
    ttft_ms: Option<u64>,
    latency_ms: u64,
}

/// Grouped identity of a combo step for audit and usage recording
struct ComboStepContext {
    combo_id: ComboId,
    step_index: usize,
    /// Effective adapter identity that served the step
    provider_id: ProviderId,
    /// Connection the step resolved to, when the step is connection-bound
    connection_id: Option<ConnectionId>,
    /// Logical provider runtime that owns the connection
    runtime_id: Option<ProviderId>,
}

/// Default TTL for cached responses (5 minutes)
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(300);

/// Optional local output contract. Rejections do not describe provider health.
pub trait OutputValidation: Send + Sync {
    fn response(&self, response: &CompletionResponse) -> Result<(), CortexError>;
    /// Each invocation must create independent state for one stream.
    fn stream(&self) -> Box<dyn StreamOutputValidation>;
}

/// Per-stream local validation, after usage observation and before delivery.
pub trait StreamOutputValidation: Send {
    fn chunk(&mut self, chunk: &StreamChunk) -> Result<(), CortexError>;
    /// Called at upstream EOF, before a successful outcome is persisted.
    fn finish(&mut self) -> Result<(), CortexError>;
}

#[derive(Clone)]
pub struct RouteRequest {
    router: Arc<dyn RouterPort>,
    cache: Arc<dyn CachePort>,
    cache_ttl: Duration,
    audit: Arc<dyn AuditPort>,
    usage_recorder: Option<Arc<dyn UsageRecorderPort>>,
    provider_repository: Option<Arc<dyn ProviderRepositoryPort>>,
    combo_repository: Option<Arc<dyn ComboRepositoryPort>>,
    pricing: Arc<PricingConfig>,
    alias_repository: Arc<dyn ModelAliasRepositoryPort>,
    alias_config: ModelAliasesConfig,
    telemetry: Option<Arc<TelemetryTracker>>,
    combo_alias_repository: Option<Arc<dyn ComboAliasRepositoryPort>>,
    default_combo: Option<ComboId>,
    /// Reader for upstream quota observations used by the eligibility preflight.
    quota_reader: Option<Arc<dyn QuotaObservationRecorderPort>>,
    /// Policy that decides when quota evidence is trustworthy.
    quota_policy: QuotaEligibilityPolicy,
    output_validation: Option<Arc<dyn OutputValidation>>,
    /// Strict per-key spending budget enforcement. Absent means a budgeted
    /// request cannot be admitted and is rejected before any upstream I/O.
    spending_guard: Option<Arc<crate::spending_budget::SpendingBudgetGuard>>,
}

/// Configuration for model alias resolution
#[derive(Debug, Clone)]
pub struct ModelAliasesConfig {
    pub enabled: bool,
    pub auto_seed: bool,
}

impl RouteRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        router: Arc<dyn RouterPort>,
        cache: Arc<dyn CachePort>,
        audit: Arc<dyn AuditPort>,
        usage_recorder: Option<Arc<dyn UsageRecorderPort>>,
        provider_repository: Option<Arc<dyn ProviderRepositoryPort>>,
        combo_repository: Option<Arc<dyn ComboRepositoryPort>>,
        pricing: Arc<PricingConfig>,
        alias_repository: Arc<dyn ModelAliasRepositoryPort>,
        alias_config: ModelAliasesConfig,
        telemetry: Option<Arc<TelemetryTracker>>,
    ) -> Self {
        Self {
            router,
            cache,
            cache_ttl: DEFAULT_CACHE_TTL,
            audit,
            usage_recorder,
            provider_repository,
            combo_repository,
            pricing,
            alias_repository,
            alias_config,
            telemetry,
            combo_alias_repository: None,
            default_combo: None,
            quota_reader: None,
            quota_policy: QuotaEligibilityPolicy::default(),
            output_validation: None,
            spending_guard: None,
        }
    }

    /// Set the lifetime used for eligible cached responses.
    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl = ttl;
        self
    }

    /// Wire the durable ledger used to enforce strict per-key spending budgets.
    ///
    /// Without a ledger, budgeted requests are rejected before any upstream
    /// I/O: Rook never spends money it cannot bound and account for.
    pub fn with_spending_budget_ledger(
        mut self,
        ledger: Arc<dyn rook_core::SpendingBudgetLedgerPort>,
    ) -> Self {
        self.spending_guard = Some(Arc::new(crate::spending_budget::SpendingBudgetGuard::new(
            ledger,
        )));
        self
    }

    /// Opt in to local output validation; the default execution paths are unchanged.
    pub fn with_output_validation(mut self, validation: Arc<dyn OutputValidation>) -> Self {
        self.output_validation = Some(validation);
        self
    }

    /// Wire the reader for upstream quota observations.
    ///
    /// With no reader the preflight stays disabled and every connection keeps
    /// its eligibility.
    pub fn with_quota_observation_reader(
        mut self,
        reader: Arc<dyn QuotaObservationRecorderPort>,
    ) -> Self {
        self.quota_reader = Some(reader);
        self
    }

    /// Override the policy that decides when quota evidence is trustworthy.
    pub fn with_quota_policy(mut self, policy: QuotaEligibilityPolicy) -> Self {
        self.quota_policy = policy;
        self
    }

    /// Builder-style wiring for virtual combo (`rook/*`) resolution.
    /// `None` (default) means virtual aliases are unconfigured: `rook/*`
    /// models resolve to `404 model_not_found` via the shared lookup helper.
    pub fn with_combo_alias_repository(mut self, repo: Arc<dyn ComboAliasRepositoryPort>) -> Self {
        self.combo_alias_repository = Some(repo);
        self
    }

    /// Select this combo only when neither a header combo nor a virtual alias is selected.
    pub fn with_default_combo(mut self, combo_id: Option<ComboId>) -> Self {
        self.default_combo = combo_id;
        self
    }

    fn apply_default_combo(&self, req: &mut CompletionRequest) {
        if req.metadata.combo_id.is_none() && !is_virtual_model(&req.model) {
            req.metadata.combo_id = self.default_combo;
        }
    }

    /// Get combo-alias repository reference (for HTTP layer wiring).
    pub fn combo_alias_repository(&self) -> Option<Arc<dyn ComboAliasRepositoryPort>> {
        self.combo_alias_repository.clone()
    }

    /// Get combo repository reference (for HTTP layer wiring)
    pub fn combo_repository(&self) -> Option<Arc<dyn ComboRepositoryPort>> {
        self.combo_repository.clone()
    }

    /// Get cache reference (for HTTP management API)
    pub fn cache(&self) -> Arc<dyn CachePort> {
        self.cache.clone()
    }

    /// Get alias repository reference (for HTTP layer wiring)
    pub fn alias_repository(&self) -> Arc<dyn ModelAliasRepositoryPort> {
        self.alias_repository.clone()
    }

    /// Get telemetry tracker reference (for HTTP layer wiring)
    pub fn telemetry(&self) -> Option<Arc<TelemetryTracker>> {
        self.telemetry.clone()
    }

    pub async fn execute(&self, req: CompletionRequest) -> Result<CompletionResponse, CortexError> {
        self.ensure_budget_enforcement_is_configured(&req)?;
        let (req, combo_response) = self.resolve_alias_and_dispatch_combo(req).await?;
        if let Some(response) = combo_response {
            return Ok(response);
        }
        self.execute_standard_request(req).await
    }

    /// Fail closed when a budgeted request cannot be admitted.
    ///
    /// A budgeted request needs the durable ledger to account for its spend.
    /// Without it, Rook cannot prove or enforce the configured limit, so the
    /// request is rejected before any upstream I/O.
    fn ensure_budget_enforcement_is_configured(
        &self,
        req: &CompletionRequest,
    ) -> Result<(), CortexError> {
        if req.restrictions.spending_budget.is_some() && self.spending_guard.is_none() {
            return Err(CortexError::cost_unavailable(
                "spending budget enforcement is not configured",
            ));
        }
        Ok(())
    }

    /// Reject budgeted combo requests.
    ///
    /// A combo fans out to several upstream steps, so Rook cannot demonstrate a
    /// single strict cost bound for the whole request. It refuses the request
    /// instead of spending an unbounded amount.
    fn ensure_combo_has_no_budget(&self, req: &CompletionRequest) -> Result<(), CortexError> {
        let is_combo = is_virtual_model(&req.model) || req.metadata.combo_id.is_some();
        if is_combo && req.restrictions.spending_budget.is_some() {
            return Err(CortexError::cost_unavailable(
                "strict spending budgets do not support combo requests",
            ));
        }
        Ok(())
    }

    /// Admit a request to the provider under its strict spending budget.
    ///
    /// Returns `Ok(None)` when the request has no budget. A budgeted request is
    /// admitted only when the adapter demonstrates a verifiable cost bound and
    /// the durable ledger accepts the reservation.
    async fn admit_spending_budget(
        &self,
        provider: &dyn rook_core::ProviderPort,
        provider_req: &CompletionRequest,
        req: &CompletionRequest,
    ) -> Result<Option<crate::spending_budget::SpendingAdmission>, CortexError> {
        let Some(budget) = req.restrictions.spending_budget.as_ref() else {
            return Ok(None);
        };
        let Some(guard) = self.spending_guard.as_ref() else {
            return Err(CortexError::cost_unavailable(
                "spending budget enforcement is not configured",
            ));
        };
        let admission = guard
            .admit(provider, provider_req, budget, Utc::now())
            .await?;
        Ok(Some(admission))
    }

    async fn resolve_alias_and_dispatch_combo(
        &self,
        mut req: CompletionRequest,
    ) -> Result<(CompletionRequest, Option<CompletionResponse>), CortexError> {
        self.apply_default_combo(&mut req);
        // Resolve aliases before combo dispatch and restrictions checks so combo
        // execution also uses the canonical model. Virtual models are combo aliases.
        if !is_virtual_model(&req.model) {
            self.resolve_model_alias(&mut req).await;
        }
        self.ensure_combo_has_no_budget(&req)?;

        let combo_response = if is_virtual_model(&req.model) {
            Some(self.execute_virtual_combo(req.clone()).await?)
        } else if let Some(combo_id) = req.metadata.combo_id {
            Some(self.execute_legacy_combo(&combo_id, req.clone()).await?)
        } else {
            None
        };
        Ok((req, combo_response))
    }

    async fn execute_standard_request(
        &self,
        req: CompletionRequest,
    ) -> Result<CompletionResponse, CortexError> {
        let cache_key = req.cache_key();
        let start = Instant::now();

        // 0b. Model restriction check (AFTER alias resolution)
        self.check_model_restriction(&req)?;
        self.exclusive_pin_preflight(&req)?;

        // 1. Cache hit?
        if let Some(mut cached) = self.try_get_cached(&req, &cache_key).await? {
            cached.id = req.id.clone();
            if let Some(validation) = &self.output_validation {
                validation.response(&cached)?;
            }
            return Ok(cached);
        }

        // 2. Retry loop: select provider, execute, failover on recoverable errors
        let excluded: Vec<ProviderId> = Vec::new();
        let local_backpressure = None;
        let provider_attempt_failed = false;
        let total_providers = self.router.providers().len();
        let selection_budget = total_providers
            .max(1)
            .saturating_add(MAX_ELIGIBILITY_SNAPSHOT_RETRIES);
        let max_attempts = MAX_RETRY_ATTEMPTS.min(total_providers.max(1));
        let provider_attempts = 0;

        self.execute_provider_attempts(
            req,
            cache_key,
            start,
            selection_budget,
            max_attempts,
            total_providers,
            excluded,
            local_backpressure,
            provider_attempt_failed,
            provider_attempts,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_provider_attempts(
        &self,
        req: CompletionRequest,
        cache_key: rook_core::CacheKey,
        start: Instant,
        selection_budget: usize,
        max_attempts: usize,
        total_providers: usize,
        excluded: Vec<ProviderId>,
        local_backpressure: Option<CortexError>,
        provider_attempt_failed: bool,
        provider_attempts: usize,
    ) -> Result<CompletionResponse, CortexError> {
        let mut cursor = AttemptCursor {
            excluded,
            local_backpressure,
            last_provider_failure: None,
            provider_attempt_failed,
            upstream_spend_unknown: false,
            provider_attempts,
            policy_reselections: 0,
            spending_admission: None,
            spending_reservation_request_id: None,
        };
        let context = AttemptContext {
            req: &req,
            cache_key: &cache_key,
            start,
            max_attempts,
            total_providers,
        };

        for _ in 0..selection_budget {
            if cursor.provider_attempts >= max_attempts {
                break;
            }
            if let AttemptStep::Done(result) = self.attempt_once(&context, &mut cursor).await {
                return *result;
            }
        }

        self.finish_provider_attempts(&req, &mut cursor).await
    }

    /// Runs one select → preflight → upstream → outcome cycle of the failover loop.
    async fn attempt_once(
        &self,
        context: &AttemptContext<'_>,
        cursor: &mut AttemptCursor,
    ) -> AttemptStep {
        let attempt = match self.prepare_attempt(context, cursor).await {
            AttemptPreparation::Ready(attempt) => attempt,
            AttemptPreparation::Retry(provider_id) => {
                cursor.excluded.push(provider_id);
                return AttemptStep::Retry;
            }
            AttemptPreparation::Reevaluate => {
                if cursor.policy_reselections >= MAX_POLICY_RESELECTION_RETRIES {
                    self.record_saved_provider_failure(context.req, cursor)
                        .await;
                    // Settle any outstanding admission before stopping.
                    self.settle_outstanding_admission(cursor).await;
                    return AttemptStep::Done(Box::new(Err(CortexError::routing_snapshot_churn())));
                }
                cursor.policy_reselections += 1;
                return AttemptStep::Retry;
            }
            AttemptPreparation::Stop(error) => {
                self.record_saved_provider_failure(context.req, cursor)
                    .await;
                // Settle any outstanding admission before stopping.
                self.settle_outstanding_admission(cursor).await;
                return AttemptStep::Done(Box::new(Err(error)));
            }
        };

        cursor.provider_attempts += 1;
        // Mark upstream I/O as started so Drop does not release the reservation
        // if the task is cancelled mid-call.
        if let Some(carrier) = &cursor.spending_admission {
            carrier.upstream_started();
        }
        let result = attempt.provider.complete(&attempt.provider_req).await;
        let latency_ms = context.start.elapsed().as_millis() as u64;

        let error = match classify_attempt_result(AttemptResult::Provider(result)) {
            AttemptOutcome::Success(provider_resp) => {
                // Settle the reservation once with the realized cost.
                self.settle_spending_from_cursor(
                    cursor,
                    attempt.provider.as_ref(),
                    &attempt.provider_req,
                    &provider_resp,
                )
                .await;
                cursor.spending_admission.take();
                notify_provider_success(self.router.as_ref(), &attempt.provider_id).await;
                attempt.trial_permit.complete();
                // If this is a retry (excluded list is not empty), record successful failover
                if !cursor.excluded.is_empty() {
                    tracing::info!(
                        provider = %attempt.provider_id,
                        attempt = cursor.provider_attempts,
                        excluded_providers = ?cursor.excluded,
                        "failover successful"
                    );
                }
                let response = self
                    .handle_success(SuccessContext {
                        req: context.req.clone(),
                        provider_resp,
                        provider_id: attempt.provider_id,
                        connection_id: attempt.connection_id,
                        cache_key: context.cache_key.clone(),
                        latency_ms,
                    })
                    .await;
                return AttemptStep::Done(Box::new(response));
            }
            AttemptOutcome::LocalBackpressure(_error) => {
                // Local admission pressure does not consume an upstream attempt.
                cursor.provider_attempts -= 1;
                if !cursor.provider_attempt_failed {
                    if let Some(carrier) = cursor.spending_admission.take() {
                        carrier.release().await;
                        // Released ledger rows retain their identity. A later admission
                        // needs a fresh reservation identity, while the request keeps its ID.
                        cursor.spending_reservation_request_id = Some(RequestId::new());
                    }
                }
                drop(attempt.trial_permit);
                cursor.local_backpressure = Some(CortexError::local_backpressure());
                cursor.excluded.push(attempt.provider_id.clone());
                // If all providers are now excluded, finish immediately rather
                // than going through another prepare_attempt that would fail to
                // select a candidate.
                if cursor.excluded.len() >= context.total_providers {
                    return self.finish_exhausted_attempts(context.req, cursor).await;
                }
                return AttemptStep::Retry;
            }
            AttemptOutcome::UpstreamFailure(error) => {
                cursor.upstream_spend_unknown = true;
                // Record failure for circuit breaker before checking retryability.
                notify_provider_failure(self.router.as_ref(), &attempt.provider_id, &error).await;
                attempt.trial_permit.complete();
                cursor.provider_attempt_failed = true;
                // Do NOT settle between retryable upstream failures.
                // The admission is retained in the cursor for the next attempt.
                // Settlement happens at the end of the retry chain.
                error
            }
            AttemptOutcome::TimedOut => {
                unreachable!("completion attempts have no timeout wrapper")
            }
        };

        let failure = AttemptFailure {
            req: context.req,
            provider_id: attempt.provider_id,
            connection_id: attempt.connection_id,
            // Measured after the attempt, so the audit entry carries end-to-end latency.
            latency_ms: context.start.elapsed().as_millis() as u64,
            error,
            max_attempts: context.max_attempts,
            total_providers: context.total_providers,
            cursor,
        };
        self.handle_attempt_failure(failure).await
    }

    /// Settle the spending reservation from the cursor with the realized cost,
    /// or as unresolved when the cost is unknown.
    async fn settle_spending_from_cursor(
        &self,
        cursor: &mut AttemptCursor,
        provider: &dyn rook_core::ProviderPort,
        provider_req: &CompletionRequest,
        provider_resp: &CompletionResponse,
    ) {
        let Some(carrier) = cursor.spending_admission.as_ref() else {
            return;
        };
        // Provider errors expose no verified realized cost. A successful fallback
        // cannot resolve spend from an earlier upstream failure.
        let cost = if cursor.upstream_spend_unknown {
            None
        } else {
            provider.strict_realized_cost_micros_usd(provider_req, provider_resp)
        };
        carrier.settle(cost).await;
    }

    /// If there is an outstanding spending admission in the cursor, settle it
    /// as unresolved (None). This is called when the retry chain terminates
    /// without a successful upstream response.
    async fn settle_outstanding_admission(&self, cursor: &mut AttemptCursor) {
        if let Some(carrier) = cursor.spending_admission.take() {
            carrier.settle(None).await;
        }
    }

    /// Selects the next candidate and runs every preflight gate before any upstream I/O.
    async fn prepare_attempt(
        &self,
        context: &AttemptContext<'_>,
        cursor: &mut AttemptCursor,
    ) -> AttemptPreparation {
        // Create span for this retry attempt
        let _attempt_span = tracing::info_span!(
            "router.retry.attempt",
            attempt = cursor.provider_attempts + 1,
            max_attempts = context.max_attempts,
            excluded_count = cursor.excluded.len()
        );

        // Select next available provider (excluding failed ones)
        let _select_span = tracing::debug_span!("router.select_excluding");
        let eligibility = match self.eligibility_result(context.req).await {
            Ok(eligibility) => eligibility,
            Err(error) => {
                if !cursor.provider_attempt_failed {
                    if let Some(backpressure) = cursor.local_backpressure.take() {
                        return AttemptPreparation::Stop(backpressure);
                    }
                }
                return AttemptPreparation::Stop(error);
            }
        };
        if eligibility
            .as_ref()
            .is_some_and(|snapshot| !self.eligibility_snapshot_matches_registry(snapshot))
        {
            return AttemptPreparation::Reevaluate;
        }
        if let Some(error) = self.eligibility_error(
            context.req,
            eligibility.as_ref().map(|snapshot| &snapshot.result),
        ) {
            if !cursor.provider_attempt_failed {
                if let Some(backpressure) = cursor.local_backpressure.take() {
                    return AttemptPreparation::Stop(backpressure);
                }
            }
            return AttemptPreparation::Stop(error);
        }
        let selection_excluded = self.selection_exclusions(
            context.req,
            &cursor.excluded,
            eligibility.as_ref().map(|snapshot| &snapshot.result),
        );

        // Build scoring snapshot from eligible candidates before selection.
        // The snapshot is immutable for this invocation; discarded on Reevaluate.
        let scoring_snapshot = self.build_scoring_snapshot(
            context.req,
            eligibility.as_ref().map(|snapshot| &snapshot.result),
            &selection_excluded,
            &eligibility
                .as_ref()
                .map(|snapshot| snapshot.quota_observations.clone())
                .unwrap_or_default(),
            eligibility
                .as_ref()
                .map(|snapshot| &snapshot.connections_by_target),
        );

        let (provider, selection_reason) = match self
            .select_with_policy(context.req, scoring_snapshot.as_ref(), &selection_excluded)
            .await
        {
            Ok(Some(selection)) => selection,
            Ok(None) => return AttemptPreparation::Reevaluate,
            Err(error) => {
                if !cursor.provider_attempt_failed {
                    if let Some(backpressure) = cursor.local_backpressure.take() {
                        return AttemptPreparation::Stop(backpressure);
                    }
                }
                return AttemptPreparation::Stop(error);
            }
        };

        let provider_id = provider.id().clone();

        if let Some(reason) = &selection_reason {
            tracing::info!(
                provider = %provider_id,
                requested_policy = ?reason.requested_policy,
                effective_policy = ?reason.effective_policy,
                fallback_reason = ?reason.fallback,
                resolution_reason = ?reason.resolution,
                "routing policy selected provider"
            );
            if reason.fallback.is_some() {
                let (requested_policy, effective_policy) = reason.policy_metric_labels();
                let fallback_reason = reason.fallback_metric_label();
                metrics::counter!(
                    "rook_routing_policy_degradations_total",
                    "requested_policy" => requested_policy,
                    "effective_policy" => effective_policy,
                    "fallback_reason" => fallback_reason
                )
                .increment(1);
            }
        }
        // Check key authorization before any connection-state lookup so an unavailable
        // repository does not replace the established 403 classification.
        if let Err(error) = self.check_provider_restriction(context.req, &provider_id) {
            if cursor.local_backpressure.is_some() {
                return AttemptPreparation::Retry(provider_id);
            }
            return AttemptPreparation::Stop(error);
        }
        // Adapter request contract: reject before budget admission and upstream I/O.
        if let Err(error) = provider.check_request(context.req) {
            return AttemptPreparation::Stop(error);
        }
        let connection = if eligibility.is_none() {
            match self
                .resolve_connection(provider.as_ref(), &provider_id, eligibility.as_ref())
                .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    if !cursor.provider_attempt_failed {
                        if let Some(backpressure) = cursor.local_backpressure.take() {
                            return AttemptPreparation::Stop(backpressure);
                        }
                    }
                    return AttemptPreparation::Stop(error);
                }
            }
        } else {
            None
        };
        if eligibility.is_none() && provider.connection_id().is_some() && connection.is_none() {
            // Without an eligibility snapshot there is nothing to refresh: the connection
            // bound provider has no active connection, so it must be excluded and the
            // remaining candidates must be considered. This mirrors the late recheck
            // that returns `Retry` for the same state.
            return AttemptPreparation::Retry(provider_id);
        }

        if !self.selected_provider_was_assessed(&provider, &provider_id, eligibility.as_ref()) {
            return AttemptPreparation::Reevaluate;
        }

        if eligibility.is_none()
            && self
                .candidate_must_be_skipped(
                    context.req,
                    provider.as_ref(),
                    &provider_id,
                    connection.as_ref(),
                )
                .await
        {
            return AttemptPreparation::Retry(provider_id);
        }

        let provider_req = context.req.clone();

        // A retained reservation authorizes this provider only when its strict
        // maximum cost fits within the original reserved amount. Check before
        // acquiring a trial permit or performing any provider I/O.
        if let Some(carrier) = &cursor.spending_admission {
            let reserved = carrier.admission.reserved_micros_usd();
            match provider.strict_max_cost_micros_usd(&provider_req) {
                Some(bound) if bound > 0 && bound <= reserved => {}
                Some(bound) if bound > reserved => {
                    return AttemptPreparation::Stop(CortexError::cost_unavailable(
                        format!("fallback provider cost bound of {bound} micro-USD exceeds the initial reservation of {reserved} micro-USD"),
                    ));
                }
                _ => {
                    return AttemptPreparation::Stop(CortexError::cost_unavailable(
                        "fallback provider does not expose a verifiable, enforceable request cost bound",
                    ));
                }
            }
        }

        // Acquire the half-open trial only after preflight checks and just before upstream I/O.
        // Keep the half-open permit until the outcome updates circuit state.
        let Some(trial_permit) = self.router.try_acquire_trial(&provider_id).await else {
            return AttemptPreparation::Retry(provider_id);
        };

        // Strict spending budget admission. Reserve exactly once before the first
        // upstream attempt. Retryable failover retains the original admission without
        // re-admitting against each provider.
        let spending_pending_release = if cursor.spending_admission.is_some() {
            // Already admitted on a previous attempt; reuse the original admission.
            false
        } else {
            let mut reservation_req = provider_req.clone();
            if let Some(id) = &cursor.spending_reservation_request_id {
                reservation_req.id = id.clone();
            }
            match self
                .admit_spending_budget(provider.as_ref(), &reservation_req, context.req)
                .await
            {
                Ok(Some(admission)) => {
                    cursor.spending_admission = Some(SpendingAdmissionCarrier::new(
                        self.spending_guard
                            .clone()
                            .expect("admission implies a configured guard"),
                        admission,
                    ));
                    true
                }
                Ok(None) => {
                    // No budget on this request.
                    false
                }
                Err(error) => {
                    // No upstream I/O happened for this attempt.
                    drop(trial_permit);
                    return AttemptPreparation::Stop(error);
                }
            }
        };

        // Recheck connection state after budget admission. If the connection is
        // unavailable and we just created a reservation, release it before stopping.
        let current_connection = match self
            .resolve_connection(provider.as_ref(), &provider_id, eligibility.as_ref())
            .await
        {
            Ok(connection) => connection,
            Err(error) => {
                if spending_pending_release {
                    if let Some(carrier) = &cursor.spending_admission {
                        carrier.release().await;
                    }
                    cursor.spending_admission.take();
                }
                drop(trial_permit);
                if !cursor.provider_attempt_failed {
                    if let Some(backpressure) = cursor.local_backpressure.take() {
                        return AttemptPreparation::Stop(backpressure);
                    }
                }
                return AttemptPreparation::Stop(error);
            }
        };
        let selected_snapshot_changed = current_connection
            .as_ref()
            .is_some_and(|connection| connection.snapshot_changed);
        let runtime_mapping_changed = eligibility.is_none()
            && self.connection_mapping_changed(connection.as_ref(), current_connection.as_ref());
        if selected_snapshot_changed
            || (self.connection_is_expected(
                provider.as_ref(),
                &provider_id,
                eligibility.as_ref(),
                connection.as_ref(),
            ) && current_connection.is_none())
            || runtime_mapping_changed
        {
            if spending_pending_release {
                if let Some(carrier) = &cursor.spending_admission {
                    carrier.release().await;
                }
                cursor.spending_admission.take();
            }
            drop(trial_permit);
            return if eligibility.is_some() {
                AttemptPreparation::Reevaluate
            } else {
                AttemptPreparation::Retry(provider_id)
            };
        }
        let connection_id = current_connection.as_ref().map(|connection| connection.id);

        AttemptPreparation::Ready(Box::new(EligibleAttempt {
            provider,
            provider_id,
            connection_id,
            provider_req,
            trial_permit,
            selection_reason,
        }))
    }

    /// Evaluate every provider and disabled connection before the selector runs.
    /// Routers that do not expose a complete candidate snapshot keep the legacy path.
    async fn eligibility_result(
        &self,
        req: &CompletionRequest,
    ) -> Result<Option<RoutingEligibility>, CortexError> {
        let Some(router_candidates) = self.router.eligibility_candidates() else {
            return Ok(None);
        };
        let mut target_set = std::collections::HashSet::new();
        for candidate in &router_candidates {
            target_set.insert(candidate.provider.id().clone());
            if let Some(connection_id) = candidate.provider.connection_id() {
                target_set.insert(ProviderId::new(connection_id.to_string()));
            }
            if target_set.len() > rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS {
                tracing::error!(
                    target_count = target_set.len(),
                    max_targets = rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS,
                    "routing-state target limit exceeded; refusing selection"
                );
                if let Some(error) = self.provider_allowlist_denial(req, &router_candidates) {
                    return Err(error);
                }
                return Err(CortexError::all_providers_exhausted());
            }
        }
        let target_ids: Vec<_> = target_set.into_iter().collect();
        let connections = match self.provider_repository.as_ref() {
            Some(repository) => match tokio::time::timeout(
                ELIGIBILITY_STATE_READ_TIMEOUT,
                repository.list_routing_state_for_candidates(&target_ids),
            )
            .await
            {
                Ok(Ok(connections)) => connections,
                Ok(Err(error)) => {
                    tracing::error!(%error, "provider routing state unavailable; refusing selection");
                    if let Some(error) = self.provider_allowlist_denial(req, &router_candidates) {
                        return Err(error);
                    }
                    return Err(CortexError::all_providers_exhausted());
                }
                Err(_) => {
                    tracing::error!(
                        timeout_ms = ELIGIBILITY_STATE_READ_TIMEOUT.as_millis(),
                        "provider routing state read timed out; refusing selection"
                    );
                    if let Some(error) = self.provider_allowlist_denial(req, &router_candidates) {
                        return Err(error);
                    }
                    return Err(CortexError::all_providers_exhausted());
                }
            },
            None => Vec::new(),
        };
        let mut connections = connections;
        connections.sort_by(|left, right| {
            left.priority
                .cmp(&right.priority)
                .then_with(|| left.id.0.cmp(&right.id.0))
        });
        let connections_by_id: std::collections::HashMap<_, _> = connections
            .iter()
            .map(|connection| (connection.id, connection.clone()))
            .collect();
        let mut connections_by_runtime = std::collections::HashMap::new();
        for connection in connections.iter().filter(|connection| connection.is_active) {
            connections_by_runtime
                .entry(connection.provider_runtime_id.clone())
                .or_insert_with(|| connection.clone());
        }
        let required = rook_core::RequiredCapabilities::from_request(req);
        let mut seen_targets = std::collections::HashSet::new();
        let mut facts = Vec::with_capacity(router_candidates.len());
        let mut connection_states_by_target = std::collections::HashMap::new();
        let mut providers_by_target = std::collections::HashMap::new();

        for candidate in router_candidates {
            let provider = candidate.provider;
            let target = provider.id().clone();
            if !seen_targets.insert(target.clone()) {
                continue;
            }
            let connection_id = provider.connection_id().copied();
            let connection = match connection_id {
                Some(connection_id) => connections_by_id.get(&connection_id),
                None if ConnectionId::parse_str(target.as_str()).is_ok() => None,
                None => connections_by_runtime.get(&target),
            }
            .cloned();
            let connection_enabled = match (connection_id, connection.as_ref()) {
                (Some(_), None) => false,
                (Some(_), Some(connection)) => {
                    connection.is_active
                        && provider.connection_revision() == Some(connection.adapter_revision)
                }
                (None, Some(connection)) => connection.is_active,
                (None, None) => true,
            };
            let auth = if provider.is_available() {
                AuthState::Valid
            } else if connection
                .as_ref()
                .is_some_and(|connection| connection.auth_expired)
            {
                AuthState::Expired
            } else {
                AuthState::Missing
            };
            providers_by_target.insert(target.clone(), provider.clone());
            connection_states_by_target.insert(target.clone(), connection);
            facts.push(CandidateFacts {
                target: TargetRef(target.clone()),
                enabled: connection_enabled,
                auth,
                model_supported: provider.supports_model(&req.model),
                capabilities_supported: required
                    .check(&provider.model_capabilities(&req.model))
                    .is_ok(),
                circuit_open: candidate.circuit_open,
                quota_exhausted: false,
                key_model_allowed: req.restrictions.allowed_models.is_empty()
                    || req.restrictions.allowed_models.contains(&req.model),
                key_provider_allowed: req.restrictions.permits_provider(&target),
            });
        }

        let candidate_connections: Vec<_> = facts
            .iter()
            .filter(|candidate| candidate.requires_quota_check())
            .filter_map(|candidate| {
                connection_states_by_target
                    .get(&candidate.target.0)
                    .and_then(Option::as_ref)
            })
            .filter(|connection| connection.is_active)
            .collect();
        let (exhausted_connections, quota_by_connection) =
            self.exhausted_connection_ids(&candidate_connections).await;
        for candidate in &mut facts {
            if !candidate.requires_quota_check() {
                continue;
            }
            if let Some(connection) = connection_states_by_target
                .get(&candidate.target.0)
                .and_then(Option::as_ref)
            {
                candidate.quota_exhausted = exhausted_connections.contains(&connection.id);
            }
        }

        // Connection and quota reads can cross a circuit cooldown boundary. Use a fresh circuit
        // snapshot before rejecting candidates; trial acquisition still rechecks just before I/O.
        if let Some(current_candidates) = self.router.eligibility_candidates() {
            let current_circuits: std::collections::HashMap<_, _> = current_candidates
                .into_iter()
                .map(|candidate| (candidate.provider.id().clone(), candidate.circuit_open))
                .collect();
            for candidate in &mut facts {
                if let Some(circuit_open) = current_circuits.get(&candidate.target.0) {
                    candidate.circuit_open = *circuit_open;
                }
            }
        }

        let quota_observations = connection_states_by_target
            .iter()
            .filter_map(|(target, connection)| {
                let observation = quota_by_connection.get(&connection.as_ref()?.id)?;
                Some((target.clone(), observation.clone()))
            })
            .collect();
        let connections_by_target = connection_states_by_target
            .into_iter()
            .filter_map(|(target, connection)| connection.map(|connection| (target, connection)))
            .collect();
        Ok(Some(RoutingEligibility {
            quota_observations,
            result: evaluate_candidates(facts),
            connections_by_target,
            providers_by_target,
        }))
    }

    /// Build an immutable scoring snapshot from eligible candidates.
    ///
    /// Returns None when eligibility is not available (legacy path).
    /// The snapshot is built once per selection invocation and discarded on Reevaluate.
    ///
    /// Apply the configured policy to the current eligible snapshot. Completion and
    /// streaming use the same policy resolution and preserve the selected target identity.
    async fn select_with_policy(
        &self,
        req: &CompletionRequest,
        snapshot: Option<&crate::scoring::SignalsSnapshot>,
        excluded: &[ProviderId],
    ) -> Result<Option<(Arc<dyn rook_core::ProviderPort>, Option<SelectionReason>)>, CortexError>
    {
        let Some(snapshot) = snapshot else {
            return self
                .router
                .select_excluding(req, excluded)
                .await
                .map(|provider| Some((provider, None)));
        };
        let score_components = build_score_components(snapshot);
        let eligible_targets: Vec<TargetRef> = self
            .router
            .providers()
            .into_iter()
            .map(TargetRef)
            .filter(|target| snapshot.candidates.contains_key(target))
            .collect();
        if eligible_targets.is_empty() {
            // If the router still has registered providers, snapshot invalidation (due to
            // concurrent registry updates) caused the intersection to become empty.
            // Return Ok(None) to signal a snapshot reevaluation cycle.
            if !self.router.providers().is_empty() {
                return Ok(None);
            }
            return Err(CortexError::all_providers_exhausted());
        }

        let policy = self.router.policy_kind();
        let weights = self.router.weights_snapshot();
        let rr_index = if policy == PolicyKind::RoundRobin {
            self.router.advance_rr_index(eligible_targets.len())
        } else {
            0
        };
        let input_token_bound = input_token_bound(req);
        let context = PolicySelectionContext {
            policy,
            is_streaming: req.stream,
            has_spending_budget: req.restrictions.spending_budget.is_some(),
            eligible_targets: &eligible_targets,
            snapshot,
            score_components: &score_components,
            weights: &weights,
            rr_index,
            input_token_bound,
            output_token_bound: req.max_tokens.map(u64::from).unwrap_or(0),
            rng: None,
        };
        let decision = select_policy(&context)?;
        let selected_target = decision.selected_target.clone();
        let provider = match self.router.resolve_provider(&selected_target.0) {
            Some(provider) => provider,
            // A policy decision is tied to the candidate snapshot and the
            // configured policy. If registry churn invalidates its target,
            // re-evaluate from a fresh snapshot for every policy rather than
            // silently invoking the legacy selector (which can advance RR twice).
            None => return Ok(None),
        };
        let reason = (provider.id() == &selected_target.0)
            .then(|| {
                build_selection_reason_from_policy(
                    snapshot,
                    &selected_target,
                    &decision,
                    &score_components,
                )
            })
            .flatten();
        Ok(Some((provider, reason)))
    }

    fn build_scoring_snapshot(
        &self,
        req: &CompletionRequest,
        eligibility: Option<&EligibilityResult>,
        excluded: &[ProviderId],
        quota_observations: &std::collections::HashMap<ProviderId, rook_core::QuotaObservation>,
        connections: Option<&std::collections::HashMap<ProviderId, ProviderConnectionRoutingState>>,
    ) -> Option<crate::scoring::SignalsSnapshot> {
        let result = eligibility?;
        let eligible = &result.eligible;
        if eligible.is_empty() {
            return None;
        }

        // Filter out excluded providers from the scoring snapshot.
        // Only candidates actually considered for this selection should affect normalization.
        let considered: Vec<_> = eligible
            .iter()
            .filter(|t| !excluded.contains(&t.0))
            .collect();
        if considered.is_empty() {
            return None;
        }

        // Gather circuit states from the router for considered candidates.
        // Use HashSet for O(1) lookup instead of O(n²) linear scan.
        let considered_ids: std::collections::HashSet<_> =
            considered.iter().map(|t| &t.0).collect();
        let circuit_states: std::collections::HashMap<ProviderId, rook_core::CircuitStateSnapshot> =
            self.router
                .circuit_states()
                .into_iter()
                .filter(|(id, _)| considered_ids.contains(id))
                .collect();

        // Build snapshot with real priority from connection routing state.
        let snapshot = build_signals_snapshot(
            &considered,
            &req.model,
            &self.telemetry.clone(),
            &self.pricing,
            &circuit_states,
            quota_observations,
        );

        // Inject real priority from connection routing state into the snapshot.
        Some(self.inject_priorities(snapshot, connections))
    }

    /// Look up each candidate's priority from connection routing state and inject it into the snapshot.
    /// Candidates without a resolved connection keep priority as Unknown(Missing).
    fn inject_priorities(
        &self,
        mut snapshot: crate::scoring::SignalsSnapshot,
        connections: Option<&std::collections::HashMap<ProviderId, ProviderConnectionRoutingState>>,
    ) -> crate::scoring::SignalsSnapshot {
        if let Some(conns) = connections {
            for (target, signals) in snapshot.candidates.iter_mut() {
                if let Some(conn) = conns.get(&target.0) {
                    signals.priority = crate::scoring::RawEvidence::Known(conn.priority);
                }
                // If no connection resolved, priority stays Unknown(Missing) from build_signals_snapshot.
            }
        }
        snapshot
    }

    /// Read quota series per connection under one deadline; unavailable or capped evidence stays eligible.
    async fn exhausted_connection_ids(
        &self,
        connections: &[&ProviderConnectionRoutingState],
    ) -> (
        std::collections::HashSet<ConnectionId>,
        std::collections::HashMap<ConnectionId, rook_core::QuotaObservation>,
    ) {
        let mut exhausted = std::collections::HashSet::new();
        let mut retained = std::collections::HashMap::new();
        let Some(reader) = self.quota_reader.as_ref() else {
            return (exhausted, retained);
        };
        if connections.is_empty() {
            return (exhausted, retained);
        }

        let mut queried_connections = std::collections::HashSet::new();
        let unique_connections = connections
            .iter()
            .copied()
            .filter(|connection| queried_connections.insert(connection.id))
            .cloned()
            .collect::<Vec<_>>();
        let mut reads = futures::stream::iter(unique_connections)
            .map(|connection| async move {
                let query = QuotaObservationQuery {
                    connection_ids: vec![connection.id],
                    provider: Some(connection.provider_runtime_id.clone()),
                    limit: QuotaObservationQuery::MAX_LIMIT,
                    ..QuotaObservationQuery::default()
                };
                (connection, reader.latest_observations(&query).await)
            })
            .buffer_unordered(QUOTA_READ_CONCURRENCY);
        let read_connections = async {
            while let Some((connection, result)) = reads.next().await {
                let observations = match result {
                    Ok(observations) => observations,
                    Err(error) => {
                        tracing::warn!(
                            %connection.id,
                            %error,
                            "failed to read quota observations; keeping connection eligible"
                        );
                        continue;
                    }
                };
                let now = Utc::now();
                if observations.len() >= QuotaObservationQuery::MAX_LIMIT {
                    tracing::warn!(
                        %connection.id,
                        series_limit = QuotaObservationQuery::MAX_LIMIT,
                        "quota series limit reached; keeping connection eligible with unknown quota"
                    );
                    continue;
                }
                let quota = evaluate_connection_quota(
                    &observations,
                    &connection.id,
                    Some(&connection.provider_runtime_id),
                    now,
                    &self.quota_policy,
                );
                if let rook_core::QuotaState::Available(evidence)
                | rook_core::QuotaState::Exhausted(evidence) = &quota
                {
                    if let Some(observation) = observations.iter().find(|observation| {
                        observation.connection_id == evidence.connection_id
                            && observation.provider == evidence.provider
                            && observation.metric == evidence.metric
                            && observation.source == evidence.source
                            && observation.scope == evidence.scope
                            && observation.window == evidence.window
                            && observation.observed_at == evidence.observed_at
                    }) {
                        retained.insert(connection.id, observation.clone());
                    }
                }
                if quota.is_exhausted() {
                    exhausted.insert(connection.id);
                }
            }
        };
        if tokio::time::timeout(QUOTA_READ_TIMEOUT, read_connections)
            .await
            .is_err()
        {
            tracing::warn!(
                timeout_ms = QUOTA_READ_TIMEOUT.as_millis(),
                exhausted_count = exhausted.len(),
                "quota eligibility deadline reached; unread connections remain eligible"
            );
        }
        (exhausted, retained)
    }

    /// Exclude key-disallowed targets when at least one registered target is allowed.
    /// If no target is allowed, leave selection unchanged so the existing 403 check reports the
    /// same authorization error as before.
    fn selection_exclusions(
        &self,
        req: &CompletionRequest,
        excluded: &[ProviderId],
        eligibility: Option<&EligibilityResult>,
    ) -> Vec<ProviderId> {
        let already_excluded: std::collections::HashSet<_> = excluded.iter().cloned().collect();
        let mut selection_excluded = excluded.to_vec();
        let rejected_targets: Vec<ProviderId> = match eligibility {
            Some(result) => {
                let eligible_targets: std::collections::HashSet<_> = result
                    .eligible
                    .iter()
                    .map(|target| target.0.clone())
                    .collect();
                let mut rejected_targets: std::collections::HashSet<_> = result
                    .rejected
                    .iter()
                    .map(|rejection| rejection.target.0.clone())
                    .collect();
                rejected_targets.extend(
                    self.router
                        .providers()
                        .into_iter()
                        .filter(|target| !eligible_targets.contains(target)),
                );
                rejected_targets.into_iter().collect()
            }
            None => {
                let restrictions = &req.restrictions;
                let candidates = self.router.providers();
                // When nothing is permitted, keep selection unchanged so the
                // restriction check reports the established 403 before any I/O.
                if !candidates
                    .iter()
                    .any(|candidate| restrictions.permits_provider(candidate))
                {
                    return selection_excluded;
                }
                candidates
                    .into_iter()
                    .filter(|candidate| !restrictions.permits_provider(candidate))
                    .collect()
            }
        };
        for target in rejected_targets {
            if !already_excluded.contains(&target) {
                selection_excluded.push(target);
            }
        }
        selection_excluded
    }

    fn eligibility_error(
        &self,
        req: &CompletionRequest,
        eligibility: Option<&EligibilityResult>,
    ) -> Option<CortexError> {
        let eligibility = eligibility?;
        if !eligibility.eligible.is_empty() || eligibility.rejected.is_empty() {
            return None;
        }

        if eligibility
            .rejected
            .iter()
            .all(|rejection| rejection.reason == RejectionReason::KeyModelNotAllowed)
        {
            return Some(RestrictionViolation::ModelNotAllowed(req.model.clone()).into());
        }
        if eligibility
            .rejected
            .iter()
            .all(|rejection| rejection.reason == RejectionReason::KeyProviderNotAllowed)
        {
            return Some(
                RestrictionViolation::ProviderNotAllowed(eligibility.rejected[0].target.0.clone())
                    .into(),
            );
        }
        Some(CortexError::all_providers_exhausted())
    }

    fn provider_allowlist_denial(
        &self,
        req: &CompletionRequest,
        candidates: &[rook_core::RouterCandidateSnapshot],
    ) -> Option<CortexError> {
        let restrictions = &req.restrictions;
        let first = candidates.first()?;
        if restrictions.allowed_providers.is_empty()
            || candidates
                .iter()
                .any(|candidate| restrictions.permits_provider(candidate.provider.id()))
        {
            return None;
        }
        Some(RestrictionViolation::ProviderNotAllowed(first.provider.id().clone()).into())
    }

    /// Capability and upstream-quota preflight; true when this candidate must be skipped.
    async fn candidate_must_be_skipped(
        &self,
        req: &CompletionRequest,
        provider: &dyn rook_core::ProviderPort,
        provider_id: &ProviderId,
        connection: Option<&ResolvedConnection>,
    ) -> bool {
        // Skip providers that cannot satisfy the capabilities the request requires.
        // The check runs after authorization and before any upstream I/O.
        if rook_core::RequiredCapabilities::from_request(req)
            .check(&provider.model_capabilities(&req.model))
            .is_err()
        {
            return true;
        }

        // Skip connections with fresh, authoritative exhaustion evidence.
        let Some(connection) = connection else {
            return false;
        };
        if self.quota_reader.is_none() {
            return false;
        }
        let state = self
            .connection_quota_state(&connection.id, connection.runtime_id.as_ref())
            .await;
        if !state.is_exhausted() {
            return false;
        }
        tracing::info!(
            provider = %provider_id,
            connection_id = %connection.id,
            skip_reason = %quota_skip_reason(&state),
            "skipping connection with exhausted upstream quota"
        );
        true
    }

    fn record_failure_observation(
        &self,
        provider_id: ProviderId,
        latency_ms: u64,
        status: ObservationStatus,
    ) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.record_observation(provider_id, latency_ms, None, status);
        }
    }

    /// Records the failed attempt and decides whether to retry on another provider.
    async fn handle_attempt_failure(&self, failure: AttemptFailure<'_>) -> AttemptStep {
        let AttemptFailure {
            req,
            provider_id,
            connection_id,
            latency_ms,
            error,
            max_attempts,
            total_providers,
            cursor,
        } = failure;

        // Local backpressure is an admission result, not an upstream failure. Keep
        // searching even when a spending budget limits upstream calls to one.
        if error.is_local_backpressure() {
            cursor.local_backpressure = Some(CortexError::local_backpressure());
            cursor.excluded.push(provider_id.clone());
            if cursor.excluded.len() < total_providers {
                return AttemptStep::Retry;
            }
            if cursor.provider_attempt_failed {
                return self.finish_exhausted_attempts(req, cursor).await;
            }
            self.settle_outstanding_admission(cursor).await;
            return AttemptStep::Done(Box::new(Err(error)));
        }

        // Non-retryable errors end the request. Settle any outstanding admission
        // as unresolved before returning. Exclusive-pin providers (SIWC) are
        // always terminal: no failover, no resend, and the original error stays
        // distinguishable instead of collapsing into "all providers exhausted".
        if !error.is_retryable() || rook_core::siwc::requires_exclusive_pin(provider_id.as_str()) {
            self.record_saved_provider_failure(req, cursor).await;
            self.settle_outstanding_admission(cursor).await;
            self.record_failure_audit_usage(req, &provider_id, connection_id, latency_ms, &error)
                .await;
            self.record_failure_observation(provider_id, latency_ms, observation_status(&error));
            return AttemptStep::Done(Box::new(Err(error)));
        }

        tracing::warn!(
            provider = %provider_id,
            attempt = cursor.provider_attempts,
            max_attempts = max_attempts,
            error = %error,
            "provider failed, trying next"
        );

        // Record retry attempt metric (via tracing for now)
        tracing::debug!(
            provider = %provider_id,
            attempt = cursor.provider_attempts,
            "retry attempt"
        );

        // Retain the last real upstream failure so later local admission pressure
        // cannot be misattributed to that provider.
        cursor.last_provider_failure =
            Some((provider_id.clone(), connection_id, latency_ms, error));

        // Exclude this provider and retry
        cursor.excluded.push(provider_id.clone());

        if cursor.excluded.len() < total_providers {
            return AttemptStep::Retry;
        }
        self.finish_exhausted_attempts(req, cursor).await
    }

    /// Ends the request once every provider has been excluded.
    async fn finish_exhausted_attempts(
        &self,
        req: &CompletionRequest,
        cursor: &mut AttemptCursor,
    ) -> AttemptStep {
        // Settle any outstanding spending admission as unresolved.
        self.settle_outstanding_admission(cursor).await;
        if !cursor.provider_attempt_failed {
            if let Some(backpressure) = cursor.local_backpressure.take() {
                self.record_saved_provider_failure(req, cursor).await;
                return AttemptStep::Done(Box::new(Err(backpressure)));
            }
        }
        tracing::error!(
            providers = ?self.router.providers(),
            excluded = ?cursor.excluded,
            "all providers exhausted"
        );
        self.record_saved_provider_failure(req, cursor).await;
        AttemptStep::Done(Box::new(Err(CortexError::all_providers_exhausted())))
    }

    async fn record_saved_provider_failure(
        &self,
        req: &CompletionRequest,
        cursor: &mut AttemptCursor,
    ) {
        if let Some((provider_id, connection_id, latency_ms, error)) =
            cursor.last_provider_failure.take()
        {
            self.record_failure_audit_usage(req, &provider_id, connection_id, latency_ms, &error)
                .await;
            self.record_failure_observation(provider_id, latency_ms, observation_status(&error));
        }
    }

    async fn finish_provider_attempts(
        &self,
        req: &CompletionRequest,
        cursor: &mut AttemptCursor,
    ) -> Result<CompletionResponse, CortexError> {
        self.record_saved_provider_failure(req, cursor).await;
        // Settle any outstanding spending admission as unresolved before returning.
        self.settle_outstanding_admission(cursor).await;
        // This should not be reached, but safety fallback
        if !cursor.provider_attempt_failed {
            if let Some(error) = cursor.local_backpressure.take() {
                return Err(error);
            }
        }
        Err(CortexError::all_providers_exhausted())
    }

    /// Resolve `req.model` through the globally unique alias table.
    ///
    /// The request is resolved before provider selection. `provider_id` is
    /// retained as alias metadata, but it does not limit request-time lookup.
    /// Unknown models pass through unchanged.
    async fn resolve_model_alias(&self, req: &mut CompletionRequest) {
        if !self.alias_config.enabled {
            return;
        }

        match self.alias_repository.find_by_alias(&req.model, None).await {
            Ok(Some(alias_entry)) => {
                tracing::debug!(
                    alias = %req.model,
                    canonical = %alias_entry.canonical,
                    "Resolved model alias"
                );
                req.model = alias_entry.canonical;
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    error = ?e,
                    model = %req.model,
                    "Alias resolution failed, using original model"
                );
            }
        }
    }

    fn check_model_restriction(&self, req: &CompletionRequest) -> Result<(), CortexError> {
        if !req.restrictions.allowed_models.is_empty()
            && !req.restrictions.allowed_models.contains(&req.model)
        {
            return Err(RestrictionViolation::ModelNotAllowed(req.model.clone()).into());
        }
        Ok(())
    }

    fn check_provider_restriction(
        &self,
        req: &CompletionRequest,
        provider_id: &ProviderId,
    ) -> Result<(), CortexError> {
        if !req.restrictions.permits_provider(provider_id) {
            return Err(RestrictionViolation::ProviderNotAllowed(provider_id.clone()).into());
        }
        Ok(())
    }

    /// Exclusive-pin requests (SIWC) run their adapter request contract before
    /// the cache and eligibility filters, so unsupported features fail with an
    /// explicit `invalid_request` instead of a generic capability exhaustion.
    fn exclusive_pin_preflight(&self, req: &CompletionRequest) -> Result<(), CortexError> {
        if let Some(pinned) = req.restrictions.exclusive_pin() {
            if let Some(provider) = self.router.resolve_provider(pinned) {
                provider.check_request(req)?;
            }
        }
        Ok(())
    }

    /// Exclusive-pin responses are account-specific plan usage; never cache them.
    fn response_cacheable(req: &CompletionRequest) -> bool {
        req.metadata.cacheable
            && req.restrictions.exclusive_pin().is_none()
            && !rook_core::RequiredCapabilities::from_request(req).tools
    }

    async fn try_get_cached(
        &self,
        req: &CompletionRequest,
        cache_key: &rook_core::CacheKey,
    ) -> Result<Option<CompletionResponse>, CortexError> {
        if !Self::response_cacheable(req) {
            return Ok(None);
        }

        if let Some(cached) = self.cache.get(cache_key).await? {
            tracing::debug!(request_id = %req.id, "cache hit");
            return Ok(Some(cached));
        }

        Ok(None)
    }

    async fn handle_success(&self, ctx: SuccessContext) -> Result<CompletionResponse, CortexError> {
        let resp = ctx.provider_resp;

        if let Some(validation) = &self.output_validation {
            if let Err(error) = validation.response(&resp) {
                self.record_standard_outcome(
                    &ctx.req,
                    &ctx.provider_id,
                    ctx.connection_id,
                    UsageMetrics {
                        status: RequestStatus::Failure,
                        usage: Some(&resp.usage),
                        ttft_ms: Some(ctx.latency_ms),
                        latency_ms: ctx.latency_ms,
                    },
                )
                .await;
                return Err(error);
            }
        }

        // Cache if eligible
        if Self::response_cacheable(&ctx.req) {
            if let Err(e) = self.cache.set(&ctx.cache_key, &resp, self.cache_ttl).await {
                tracing::warn!(error = %e, "failed to cache response");
            }
        }

        // Audit success
        let mut entry = AuditEntry::success(
            &ctx.req.id,
            &ctx.provider_id,
            &ctx.req.model,
            Some(resp.usage.clone()),
            ctx.latency_ms,
        );
        entry.connection_id = ctx.connection_id;
        if let Err(e) = self.audit.record(entry).await {
            tracing::warn!(error = %e, "failed to record audit entry");
        }

        self.record_usage(
            &ctx.req,
            &ctx.provider_id,
            ctx.connection_id,
            UsageMetrics {
                status: RequestStatus::Success,
                usage: Some(&resp.usage),
                ttft_ms: Some(ctx.latency_ms),
                latency_ms: ctx.latency_ms,
            },
        )
        .await;

        // Record telemetry
        if let Some(telemetry) = &self.telemetry {
            telemetry.record_observation(
                ctx.provider_id,
                ctx.latency_ms,
                None,
                ObservationStatus::Success,
            );
        }

        Ok(resp)
    }

    /// Selects the provider whose stream is forwarded to the caller.
    ///
    /// Local saturation happens before any SSE byte is exposed, so this is the
    /// only place a stream request may switch providers.
    async fn select_stream_provider(
        &self,
        req: &CompletionRequest,
        selection_budget: usize,
        max_attempts: usize,
    ) -> Result<StreamSelection, CortexError> {
        let mut provider_attempts = 0;
        let mut excluded = Vec::new();
        let mut local_backpressure = None;
        let mut reservation_request_id: Option<RequestId> = None;
        let mut snapshot_rechecks = 0;
        let mut policy_reselections = 0;
        for _ in 0..selection_budget {
            if provider_attempts >= max_attempts {
                break;
            }
            let eligibility = match self.eligibility_result(req).await {
                Ok(eligibility) => eligibility,
                Err(error) => return Err(local_backpressure.unwrap_or(error)),
            };
            if eligibility
                .as_ref()
                .is_some_and(|snapshot| !self.eligibility_snapshot_matches_registry(snapshot))
            {
                if snapshot_rechecks >= MAX_ELIGIBILITY_SNAPSHOT_RETRIES {
                    return Err(
                        local_backpressure.unwrap_or_else(CortexError::routing_snapshot_churn)
                    );
                }
                snapshot_rechecks += 1;
                continue;
            }
            if let Some(error) =
                self.eligibility_error(req, eligibility.as_ref().map(|snapshot| &snapshot.result))
            {
                return Err(local_backpressure.unwrap_or(error));
            }
            let selection_excluded = self.selection_exclusions(
                req,
                &excluded,
                eligibility.as_ref().map(|snapshot| &snapshot.result),
            );

            // Build scoring snapshot from eligible candidates before selection.
            let scoring_snapshot = self.build_scoring_snapshot(
                req,
                eligibility.as_ref().map(|snapshot| &snapshot.result),
                &selection_excluded,
                &eligibility
                    .as_ref()
                    .map(|snapshot| snapshot.quota_observations.clone())
                    .unwrap_or_default(),
                eligibility
                    .as_ref()
                    .map(|snapshot| &snapshot.connections_by_target),
            );

            let (provider, selection_reason) = match self
                .select_with_policy(req, scoring_snapshot.as_ref(), &selection_excluded)
                .await
            {
                Ok(Some(selection)) => selection,
                Ok(None) => {
                    if policy_reselections >= MAX_POLICY_RESELECTION_RETRIES {
                        return Err(
                            local_backpressure.unwrap_or_else(CortexError::routing_snapshot_churn)
                        );
                    }
                    policy_reselections += 1;
                    continue;
                }
                Err(error) => return Err(local_backpressure.unwrap_or(error)),
            };
            let provider_id = provider.id().clone();
            if let Some(reason) = &selection_reason {
                tracing::info!(
                    provider = %provider_id,
                    requested_policy = ?reason.requested_policy,
                    effective_policy = ?reason.effective_policy,
                    fallback_reason = ?reason.fallback,
                    resolution_reason = ?reason.resolution,
                    "stream routing policy selected provider"
                );
                if reason.fallback.is_some() {
                    let (requested_policy, effective_policy) = reason.policy_metric_labels();
                    let fallback_reason = reason.fallback_metric_label();
                    metrics::counter!(
                        "rook_routing_policy_degradations_total",
                        "requested_policy" => requested_policy,
                        "effective_policy" => effective_policy,
                        "fallback_reason" => fallback_reason
                    )
                    .increment(1);
                }
            }
            if !req.restrictions.permits_provider(&provider_id) {
                if local_backpressure.is_some() {
                    excluded.push(provider_id);
                    continue;
                }
                return Err(RestrictionViolation::ProviderNotAllowed(provider_id.clone()).into());
            }
            // Adapter request contract: reject before budget admission and upstream I/O.
            provider.check_request(req)?;
            if !self.selected_provider_was_assessed(&provider, &provider_id, eligibility.as_ref()) {
                if snapshot_rechecks >= MAX_ELIGIBILITY_SNAPSHOT_RETRIES {
                    return Err(
                        local_backpressure.unwrap_or_else(CortexError::all_providers_exhausted)
                    );
                }
                snapshot_rechecks += 1;
                continue;
            }
            // Skip connections with fresh, authoritative exhaustion
            // evidence before the stream starts and exposes SSE bytes.
            let connection = if eligibility.is_none() {
                match self
                    .resolve_connection(provider.as_ref(), &provider_id, eligibility.as_ref())
                    .await
                {
                    Ok(connection) => connection,
                    Err(error) => return Err(local_backpressure.unwrap_or(error)),
                }
            } else {
                None
            };
            if eligibility.is_none()
                && self.connection_is_expected(
                    provider.as_ref(),
                    &provider_id,
                    None,
                    connection.as_ref(),
                )
                && connection.is_none()
            {
                excluded.push(provider_id);
                continue;
            }
            if eligibility.is_none()
                && rook_core::RequiredCapabilities::from_request(req)
                    .check(&provider.model_capabilities(&req.model))
                    .is_err()
            {
                excluded.push(provider_id);
                continue;
            }
            if eligibility.is_none() && self.quota_reader.is_some() {
                if let Some(connection) = connection.as_ref() {
                    let state = self
                        .connection_quota_state(&connection.id, connection.runtime_id.as_ref())
                        .await;
                    if state.is_exhausted() {
                        let reason = quota_skip_reason(&state);
                        tracing::info!(
                            provider = %provider_id,
                            connection_id = %connection.id,
                            skip_reason = %reason,
                            "skipping connection with exhausted upstream quota"
                        );
                        excluded.push(provider_id);
                        continue;
                    }
                }
            }
            let provider_req = req.clone();
            let Some(trial_permit) = self.router.try_acquire_trial(&provider_id).await else {
                excluded.push(provider_id);
                continue;
            };
            let mut reservation_req = provider_req.clone();
            if let Some(id) = &reservation_request_id {
                reservation_req.id = id.clone();
            }
            let budget_admission = match self
                .admit_spending_budget(provider.as_ref(), &reservation_req, req)
                .await
            {
                Ok(admission) => admission,
                Err(error) => {
                    drop(trial_permit);
                    return Err(error);
                }
            };
            let mut spending_reservation =
                PendingSpendingAdmission::new(self.spending_guard.clone(), budget_admission);
            let current_connection = match self
                .resolve_connection(provider.as_ref(), &provider_id, eligibility.as_ref())
                .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    spending_reservation.release().await;
                    drop(trial_permit);
                    return Err(local_backpressure.unwrap_or(error));
                }
            };
            let selected_snapshot_changed = current_connection
                .as_ref()
                .is_some_and(|connection| connection.snapshot_changed);
            let runtime_mapping_changed = eligibility.is_none()
                && self
                    .connection_mapping_changed(connection.as_ref(), current_connection.as_ref());
            if selected_snapshot_changed
                || (self.connection_is_expected(
                    provider.as_ref(),
                    &provider_id,
                    eligibility.as_ref(),
                    connection.as_ref(),
                ) && current_connection.is_none())
                || runtime_mapping_changed
            {
                spending_reservation.release().await;
                drop(trial_permit);
                if eligibility.is_none() {
                    excluded.push(provider_id);
                } else if snapshot_rechecks >= MAX_ELIGIBILITY_SNAPSHOT_RETRIES {
                    return Err(
                        local_backpressure.unwrap_or_else(CortexError::all_providers_exhausted)
                    );
                } else {
                    snapshot_rechecks += 1;
                }
                continue;
            }
            let connection_id = current_connection.as_ref().map(|connection| connection.id);
            let admission = spending_reservation.activate();
            provider_attempts += 1;
            match classify_attempt_result(AttemptResult::Provider(
                provider.stream(&provider_req).await,
            )) {
                AttemptOutcome::Success(upstream) => {
                    // Streaming cannot currently report an adapter-verified
                    // exact final cost. Mark the reservation unresolved
                    // before exposing the stream so EOF, errors, validation
                    // wrappers, and client cancellation retain the charge.
                    if let (Some(guard), Some(admission)) = (&self.spending_guard, &admission) {
                        guard.settle(admission, None).await;
                    }
                    // The reservation stays charged as unresolved for the
                    // whole lifetime of the stream.
                    return Ok(StreamSelection {
                        provider_id,
                        connection_id,
                        upstream,
                        trial_permit,
                        selection_reason,
                    });
                }
                AttemptOutcome::LocalBackpressure(error) => {
                    // The provider reports local backpressure before an
                    // upstream request can start, so release the budget.
                    if let (Some(guard), Some(admission)) = (&self.spending_guard, &admission) {
                        guard.release(admission).await;
                        reservation_request_id = Some(RequestId::new());
                    }
                    drop(trial_permit);
                    excluded.push(provider_id);
                    local_backpressure = Some(error);
                }
                AttemptOutcome::UpstreamFailure(error) => {
                    if let (Some(guard), Some(admission)) = (&self.spending_guard, &admission) {
                        guard.settle(admission, None).await;
                    }
                    notify_provider_failure(self.router.as_ref(), &provider_id, &error).await;
                    trial_permit.complete();
                    return Err(error);
                }
                AttemptOutcome::TimedOut => {
                    unreachable!("provider stream has no timeout wrapper")
                }
            }
        }
        Err(local_backpressure.unwrap_or_else(CortexError::all_providers_exhausted))
    }

    /// Rejects a streamed request for a model the API key may not use.
    fn ensure_stream_model_allowed(&self, req: &CompletionRequest) -> Result<(), CortexError> {
        if req.restrictions.allowed_models.is_empty()
            || req.restrictions.allowed_models.contains(&req.model)
        {
            return Ok(());
        }
        Err(RestrictionViolation::ModelNotAllowed(req.model.clone()).into())
    }

    /// Executes a streamed request, on either of two paths.
    ///
    /// A virtual combo (`model: "rook/*"`) or a request that already carries a combo id is
    /// forwarded to the combo path unchanged. Every other request checks the model allowlist
    /// and then selects the provider whose stream is forwarded to the caller.
    pub async fn execute_stream(
        &self,
        mut req: CompletionRequest,
    ) -> Result<futures::stream::BoxStream<'static, Result<StreamChunk, CortexError>>, CortexError>
    {
        self.ensure_budget_enforcement_is_configured(&req)?;
        let start = Instant::now();

        // 0. Resolve model alias if enabled (BEFORE restrictions check).
        self.apply_default_combo(&mut req);
        // NOTE: `rook/*` virtual models never enter ModelAlias resolution;
        // they are combo aliases handled below. Shared helper with the
        // non-streaming path so both enforce the same invariant.
        if !is_virtual_model(&req.model) {
            self.resolve_model_alias(&mut req).await;
        }
        self.ensure_combo_has_no_budget(&req)?;

        // 0a. Select a combo step before the first event, then forward its
        // native deltas. No transparent provider switch is allowed afterward.
        // Unknown alias -> 404, unauthorized step -> 403, same as non-stream.
        if is_virtual_model(&req.model) || req.metadata.combo_id.is_some() {
            return self.execute_combo_stream(req).await;
        }

        // 0b. Model restriction check (AFTER alias resolution)
        self.ensure_stream_model_allowed(&req)?;
        self.exclusive_pin_preflight(&req)?;

        // Local connection saturation happens before the provider starts a
        // stream, so it is safe to try another provider before any SSE bytes
        // are exposed to the caller. Bound attempts by registered providers.
        let total_providers = self.router.providers().len();
        let provider_attempt_budget = total_providers.max(1);
        let selection_budget =
            provider_attempt_budget.saturating_add(MAX_ELIGIBILITY_SNAPSHOT_RETRIES);
        // Stream upstream errors are terminal. The candidate count bounds
        // pre-SSE local admission retries, including for budgeted requests.
        let max_attempts = provider_attempt_budget;
        let selection = self
            .select_stream_provider(&req, selection_budget, max_attempts)
            .await?;
        let provider_id = selection.provider_id;
        let connection_id = selection.connection_id;
        let mut upstream = selection.upstream;
        let trial_permit = selection.trial_permit;

        if let Some(policy) = &self.output_validation {
            return Ok(self.forward_validated_stream(
                upstream,
                req,
                provider_id,
                connection_id,
                trial_permit,
                start,
                policy.stream(),
            ));
        }
        let audit = self.audit.clone();
        let router = self.router.clone();
        let usage_recorder = self.usage_recorder.clone();
        let telemetry = self.telemetry.clone();
        let pricing = self.pricing.clone();
        let request_id = req.id.clone();
        let model = req.model.clone();
        let api_key_id = req.metadata.api_key_id.clone();
        let requested_tier = req.metadata.requested_tier.clone();

        let router_for_stream = router.clone();
        let stream = async_stream::try_stream! {
            let mut trial_permit = Some(trial_permit);
            let mut final_usage: Option<TokenUsage> = None;
            let mut ttft_ms: Option<u64> = None;

            while let Some(chunk) = upstream.next().await {
                match chunk {
                    Ok(chunk) => {
                        if ttft_ms.is_none() {
                            ttft_ms = Some(start.elapsed().as_millis() as u64);
                        }
                        if chunk.usage.is_some() {
                            final_usage = chunk.usage.clone();
                        }
                        yield chunk;
                    }
                    Err(error) => {
                        notify_provider_failure(router.as_ref(), &provider_id, &error).await;
                        if let Some(permit) = trial_permit.take() {
                            permit.complete();
                        }
                        let status = if error.is_rate_limited() {
                            RequestStatus::RateLimited
                        } else {
                            RequestStatus::Failure
                        };
                        let latency_ms = start.elapsed().as_millis() as u64;

                        let entry = AuditEntry::failure(
                            &request_id,
                            &provider_id,
                            &model,
                            status,
                            latency_ms,
                        );
                        if let Err(audit_err) = audit.record(entry).await {
                            tracing::warn!(error = %audit_err, "failed to record audit entry");
                        }

                        // Record usage failure
                        if let Some(recorder) = usage_recorder.as_ref() {
                            let usage_entry = UsageEntry {
                                request_id: request_id.clone(),
                                provider: provider_id.clone(),
                                model: model.clone(),
                                status,
                                requested_tier: requested_tier.clone(),
                                api_key_id: api_key_id.clone(),
                                connection_id,
                                tokens_prompt: None,
                                tokens_completion: None,
                                tokens_cache_read: None,
                                tokens_cache_creation: None,
                                tokens_reasoning: None,
                                ttft_ms,
                                latency_ms,
                                cost_usd: None,
                                timestamp: Utc::now(),
                            };
                            if let Err(usage_err) = recorder.record(usage_entry).await {
                                tracing::warn!(
                                    usage_record_failed = true,
                                    request_id = %request_id,
                                    provider = %provider_id,
                                    error = %usage_err,
                                    "failed to record usage entry"
                                );
                                metrics::counter!("usage_record_failed_total").increment(1);
                            }
                        }

                        // The reservation was marked unresolved before this stream
                        // was returned to the client. Keep it unresolved on error.

                        // Record telemetry failure
                        if let Some(tracker) = telemetry.as_ref() {
                            let obs_status = if status == RequestStatus::RateLimited {
                                ObservationStatus::RateLimited
                            } else {
                                ObservationStatus::Failure
                            };
                            tracker.record_observation(
                                provider_id.clone(),
                                latency_ms,
                                ttft_ms,
                                obs_status,
                            );
                        }

                        Err(error)?;
                    }
                }
            }

            // The reservation was marked unresolved before this stream was
            // returned to the client and remains charged at EOF.
            notify_provider_success(router_for_stream.as_ref(), &provider_id).await;
            if let Some(permit) = trial_permit.take() {
                permit.complete();
            }

            let latency_ms = start.elapsed().as_millis() as u64;

            let entry = AuditEntry::success(
                &request_id,
                &provider_id,
                &model,
                final_usage.clone(),
                latency_ms,
            );
            if let Err(audit_err) = audit.record(entry).await {
                tracing::warn!(error = %audit_err, "failed to record audit entry");
            }

            // Record usage success
            if let Some(recorder) = usage_recorder.as_ref() {
                let usage_entry = UsageEntry {
                    request_id: request_id.clone(),
                    provider: provider_id.clone(),
                    model: model.clone(),
                    status: RequestStatus::Success,
                    requested_tier: requested_tier.clone(),
                    api_key_id: api_key_id.clone(),
                    connection_id,
                    tokens_prompt: final_usage.as_ref().map(|u| u.prompt_tokens as u64),
                    tokens_completion: final_usage.as_ref().map(|u| u.completion_tokens as u64),
                    tokens_cache_read: final_usage.as_ref().and_then(|u| u.cache_read_tokens),
                    tokens_cache_creation: final_usage.as_ref().and_then(|u| u.cache_creation_tokens),
                    tokens_reasoning: final_usage.as_ref().and_then(|u| u.reasoning_tokens),
                    ttft_ms,
                    latency_ms,
                    cost_usd: crate::estimate_cost_usd(&pricing, &provider_id, &model, final_usage.as_ref()),
                    timestamp: Utc::now(),
                };
                if let Err(usage_err) = recorder.record(usage_entry).await {
                    tracing::warn!(
                        usage_record_failed = true,
                        request_id = %request_id,
                        provider = %provider_id,
                        error = %usage_err,
                        "failed to record usage entry"
                    );
                    metrics::counter!("usage_record_failed_total").increment(1);
                }
            }

            // Record telemetry success
            if let Some(tracker) = telemetry.as_ref() {
                tracker.record_observation(
                    provider_id.clone(),
                    latency_ms,
                    ttft_ms,
                    ObservationStatus::Success,
                );
            }
        };

        Ok(Box::pin(stream))
    }

    // -------------------------------------------------------------------------
    // Combo execution
    // -------------------------------------------------------------------------

    /// Per-step timeout: 10 seconds
    const COMBO_STEP_TIMEOUT: Duration = Duration::from_secs(10);

    /// Overall combo timeout: 60 seconds
    const COMBO_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);

    /// Execute a virtual combo request (`model: "rook/*"`).
    ///
    /// Single policy: lookup alias -> verify combo exists -> fail-closed
    /// authorization -> execute with `requested_model` preserved for the client
    /// and physical step models sent upstream. Unknown alias maps to HTTP 404
    /// (`CortexError::not_found`); any unauthorized step rejects the whole
    /// combo with 403 — steps are never silently pruned.
    pub async fn execute_virtual_combo(
        &self,
        req: CompletionRequest,
    ) -> Result<CompletionResponse, CortexError> {
        let requested = req.model.clone();
        let combo_id = self.resolve_virtual_alias(&requested).await?;
        let combo = self.load_combo(&combo_id).await?;
        self.check_combo_authorization(&req.restrictions, &combo, Some(&requested))?;
        let mut resp = self.execute_combo(&combo, req).await?;
        // External contract uses the requested virtual model; audit keeps
        // provider/step details via record_combo_success.
        resp.model = requested;
        Ok(resp)
    }

    /// Execute a legacy header combo (`X-Rook-Combo` + physical model).
    /// Preserves the existing model check on the requested model and adds the
    /// fail-closed physical-step authorization (R2).
    async fn execute_legacy_combo(
        &self,
        combo_id: &ComboId,
        req: CompletionRequest,
    ) -> Result<CompletionResponse, CortexError> {
        self.check_model_restriction(&req)?;
        let combo = self.load_combo(combo_id).await?;
        self.check_combo_authorization(&req.restrictions, &combo, None)?;
        let requested = req.model.clone();
        let mut resp = self.execute_combo(&combo, req).await?;
        resp.model = requested;
        Ok(resp)
    }

    /// Catalog visibility uses the same physical model/provider authorization as execution.
    /// Missing repositories, dangling aliases and unresolved connections remain hidden.
    pub async fn visible_combo_aliases(
        &self,
        restrictions: &rook_core::ApiKeyRestrictions,
    ) -> Vec<ModelId> {
        let Some(alias_repository) = self.combo_alias_repository.as_ref() else {
            return Vec::new();
        };
        let Some(combo_repository) = self.combo_repository.as_ref() else {
            return Vec::new();
        };
        let Ok(aliases) = alias_repository.list().await else {
            return Vec::new();
        };
        if aliases.is_empty() {
            return Vec::new();
        }

        let mut seen_combo_ids = std::collections::HashSet::with_capacity(aliases.len());
        let combo_ids: Vec<ComboId> = aliases
            .iter()
            .map(|alias| alias.combo_id)
            .filter(|id| seen_combo_ids.insert(*id))
            .collect();
        let Ok(combos) = combo_repository.find_many(&combo_ids).await else {
            return Vec::new();
        };
        let combos_by_id: std::collections::HashMap<ComboId, rook_core::Combo> =
            combos.into_iter().map(|combo| (combo.id, combo)).collect();

        let mut candidates: Vec<(ModelId, &rook_core::Combo)> = Vec::with_capacity(aliases.len());
        let mut seen_connection_ids = std::collections::HashSet::new();
        let mut pinned_targets: Vec<ProviderId> = Vec::new();

        for alias in aliases {
            let Some(combo) = combos_by_id.get(&alias.combo_id) else {
                continue;
            };
            if combo.steps.is_empty()
                || self
                    .check_combo_authorization(restrictions, combo, Some(&alias.alias))
                    .is_err()
            {
                continue;
            }
            let mut permitted = true;
            for step in &combo.steps {
                if let Some(id) = step.connection_id.as_ref() {
                    let adapter_id = ProviderId::new(id.to_string());
                    if !restrictions.permits_provider(&adapter_id) {
                        permitted = false;
                        break;
                    }
                }
            }
            if !permitted {
                continue;
            }
            for step in &combo.steps {
                if let Some(id) = step.connection_id {
                    if seen_connection_ids.insert(id) {
                        pinned_targets.push(ProviderId::new(id.to_string()));
                    }
                }
            }
            candidates.push((alias.alias, combo));
        }

        let routing_state_by_id: Option<
            std::collections::HashMap<ConnectionId, ProviderConnectionRoutingState>,
        > = if pinned_targets.is_empty() {
            None
        } else if let Some(provider_repository) = self.provider_repository.as_ref() {
            let mut states_map = std::collections::HashMap::with_capacity(pinned_targets.len());
            let mut read_ok = true;
            for target_chunk in
                pinned_targets.chunks(rook_core::MAX_PROVIDER_ROUTING_STATE_TARGET_IDS)
            {
                match tokio::time::timeout(
                    ELIGIBILITY_STATE_READ_TIMEOUT,
                    provider_repository.list_routing_state_for_candidates(target_chunk),
                )
                .await
                {
                    Ok(Ok(states)) => {
                        for state in states {
                            states_map.insert(state.id, state);
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::error!(
                            %error,
                            "provider routing state unavailable while listing visible combo aliases; hiding connection-pinned aliases"
                        );
                        read_ok = false;
                        break;
                    }
                    Err(_) => {
                        tracing::error!(
                            timeout_ms = ELIGIBILITY_STATE_READ_TIMEOUT.as_millis(),
                            "provider routing state read timed out while listing visible combo aliases; hiding connection-pinned aliases"
                        );
                        read_ok = false;
                        break;
                    }
                }
            }
            read_ok.then_some(states_map)
        } else {
            None
        };

        let mut visible = Vec::with_capacity(candidates.len());
        for (alias_id, combo) in candidates {
            let mut authorized = true;
            for step in &combo.steps {
                if let Some(id) = step.connection_id.as_ref() {
                    let Some(connection) = routing_state_by_id.as_ref().and_then(|map| map.get(id))
                    else {
                        authorized = false;
                        break;
                    };
                    if connection.provider_runtime_id != step.provider_id {
                        authorized = false;
                        break;
                    }
                }
            }
            if authorized {
                visible.push(alias_id);
            }
        }
        visible
    }

    /// Shared alias lookup used by every transport path (and only here).
    /// Returns the combo id or 404; a dangling alias (combo deleted but alias
    /// present — impossible with FK CASCADE) surfaces as an integrity error.
    async fn resolve_virtual_alias(&self, alias: &ModelId) -> Result<ComboId, CortexError> {
        let repo = self
            .combo_alias_repository
            .as_ref()
            .ok_or_else(|| CortexError::not_found(format!("unknown virtual model '{alias}'")))?;
        let entry = repo
            .find_by_alias(alias)
            .await
            .map_err(|e| CortexError::provider(format!("combo alias lookup failed: {e}")))?;
        match entry {
            None => Err(CortexError::not_found(format!(
                "unknown virtual model '{alias}'"
            ))),
            Some(a) => Ok(a.combo_id),
        }
    }

    /// Load a combo or map absence to 404 (unknown/deleted).
    async fn load_combo(&self, combo_id: &ComboId) -> Result<rook_core::Combo, CortexError> {
        let repo = self
            .combo_repository
            .as_ref()
            .ok_or_else(|| CortexError::provider("combo repository not configured".to_string()))?;
        match repo
            .find(combo_id)
            .await
            .map_err(|e| CortexError::provider(format!("combo repository error: {e}")))?
        {
            Some(c) => Ok(c),
            None => Err(CortexError::combo_not_found(*combo_id)),
        }
    }

    /// Fail-closed authorization for combo execution (R2).
    ///
    /// - Virtual: the key must allow the alias itself (exact `rook/*` entry in
    ///   `allowed_models` when restrictive) AND every physical step model and
    ///   provider. `allowed_models` accepts exact `rook/*` ids (no schema change).
    /// - Legacy: the requested physical model was already checked by the caller;
    ///   every step model/provider is checked here.
    /// - Any unauthorized step rejects the whole combo with 403. Empty vecs mean
    ///   unrestricted (existing semantics).
    fn check_combo_authorization(
        &self,
        restrictions: &rook_core::ApiKeyRestrictions,
        combo: &rook_core::Combo,
        virtual_alias: Option<&ModelId>,
    ) -> Result<(), CortexError> {
        if let Some(alias) = virtual_alias {
            if !restrictions.allowed_models.is_empty()
                && !restrictions.allowed_models.contains(alias)
            {
                return Err(RestrictionViolation::ModelNotAllowed(alias.clone()).into());
            }
        }
        for step in &combo.steps {
            // Combos are failover pools; exclusive-pin providers (SIWC) never join one.
            if rook_core::siwc::requires_exclusive_pin(step.provider_id.as_str()) {
                return Err(
                    RestrictionViolation::ProviderNotAllowed(step.provider_id.clone()).into(),
                );
            }
            if !restrictions.allowed_models.is_empty()
                && !restrictions.allowed_models.contains(&step.model)
            {
                return Err(RestrictionViolation::ModelNotAllowed(step.model.clone()).into());
            }
            // Legacy steps persist adapter IDs in provider_id, so preserve their
            // existing preflight check. Connection-bound steps authorize only
            // after repository resolution yields the effective adapter identity.
            if step.connection_id.is_none() && !restrictions.permits_provider(&step.provider_id) {
                return Err(
                    RestrictionViolation::ProviderNotAllowed(step.provider_id.clone()).into(),
                );
            }
        }
        Ok(())
    }

    /// Execute a request using an already-loaded, already-authorized combo.
    ///
    /// Takes the `Combo` snapshot so authorization and execution observe the
    /// same combo state (no reload race between the check and the run).
    ///
    /// ## Streaming Limitation
    ///
    /// ⚠️ **Combos only apply before streaming starts.** Once the first chunk is sent
    /// to the client, no fallback occurs. This is because streaming is a one-way data
    /// transfer that cannot be interrupted and restarted from a different provider.
    ///
    /// For maximum reliability, use combos with non-streaming requests, or ensure the
    /// first provider in your combo chain has high availability.
    ///
    /// ## Error Handling
    ///
    /// Per step:
    /// - Success: record success, return response immediately
    /// - 4xx (except 429): record failure, return error immediately (STOP)
    /// - 429 / 5xx / network: record failure, continue to next step (CONTINUE)
    /// - Timeout (10s): record failure, continue to next step
    /// - Circuit breaker open: skip step, continue to next step
    ///
    /// If all steps fail, returns `AllProvidersExhausted`.
    pub async fn execute_combo(
        &self,
        combo: &rook_core::Combo,
        req: CompletionRequest,
    ) -> Result<CompletionResponse, CortexError> {
        if req.restrictions.spending_budget.is_some() {
            return Err(CortexError::cost_unavailable(
                "strict spending budgets do not support combo requests",
            ));
        }
        let combo_id = &combo.id;

        tracing::info!(
            combo_id = %combo.id,
            combo_name = %combo.name,
            steps = combo.steps.len(),
            "starting combo execution"
        );

        // 2. Sort steps by priority ascending
        let sorted_steps: Vec<_> = combo.sorted_steps().into_iter().collect();
        let total_steps = sorted_steps.len();

        // Authorize every usable connection-bound step before upstream I/O.
        // Invalid or unavailable connections retain their fallback skip behavior.
        self.preflight_connection_authorization(&req, &sorted_steps)
            .await?;

        // Track errors for the final AllProvidersExhausted
        let mut errors: Vec<(ProviderId, String)> = Vec::new();
        let mut cursor = ComboCursor::default();

        // Overall combo timeout
        let combo_start = Instant::now();

        for (step_index, step) in sorted_steps.into_iter().enumerate() {
            // Check overall timeout
            if combo_start.elapsed() >= Self::COMBO_TOTAL_TIMEOUT {
                tracing::warn!(combo_id = %combo_id, "combo execution timed out after 60s");
                break;
            }

            tracing::info!(
                step_index = step_index + 1,
                total = total_steps,
                provider_id = %step.provider_id,
                model = %step.model,
                priority = step.priority,
                "trying combo step"
            );

            let prepared = self
                .prepare_combo_step(step, *combo_id, step_index, &req, &mut errors)
                .await?;
            let Some(prepared) = prepared else {
                continue;
            };
            match self
                .run_combo_step(prepared, step_index, &mut cursor, &mut errors)
                .await?
            {
                ComboStepOutcome::Completed(resp) => return Ok(*resp),
                ComboStepOutcome::Retry => continue,
                ComboStepOutcome::Failed(error) => return Err(error),
            }
        }

        // All steps exhausted
        if !cursor.provider_attempt_failed {
            if let Some(error) = cursor.local_backpressure {
                return Err(error);
            }
        }
        let total_latency_ms = combo_start.elapsed().as_millis() as u64;
        tracing::error!(
            combo_id = %combo_id,
            steps_attempted = cursor.steps_attempted,
            total_latency_ms = total_latency_ms,
            "all combo steps exhausted"
        );

        Err(CortexError::all_providers_exhausted_combo(
            *combo_id,
            cursor.steps_attempted,
            errors,
        ))
    }

    /// Resolves one combo step into a ready-to-call provider, or `None` when it must be skipped.
    async fn prepare_combo_step(
        &self,
        step: &rook_core::ComboStep,
        combo_id: ComboId,
        step_index: usize,
        req: &CompletionRequest,
        errors: &mut Vec<(ProviderId, String)>,
    ) -> Result<Option<ComboPreparedStep>, CortexError> {
        let provider_id = &step.provider_id;
        let model = &step.model;
        let effective_connection_id = step.connection_id.as_ref();

        let mut step_req = req.clone();
        step_req.model = model.clone();
        // Combos call complete and synthesize SSE; native streaming is not required.
        step_req.stream = false;

        // Skip connections with fresh, authoritative exhaustion evidence.
        // The check runs before any upstream I/O and never replaces the
        // authorization preflight.
        if let Some(connection_id) = effective_connection_id {
            let state = self
                .connection_quota_state(connection_id, Some(provider_id))
                .await;
            if state.is_exhausted() {
                let reason = quota_skip_reason(&state);
                record_combo_skip(errors, provider_id, step_index, &reason);
                return Ok(None);
            }
        }

        let resolved = if let Some(connection_id) = effective_connection_id {
            self.resolve_connection_combo_step(
                connection_id,
                provider_id,
                model,
                req,
                step_index,
                errors,
            )
            .await?
        } else {
            self.resolve_legacy_combo_step(provider_id, &step_req, step_index, errors)
                .await
        };
        let Some((provider, audit_provider_id, runtime_id, exact_connection_id)) = resolved else {
            return Ok(None);
        };

        if let Err(reason) = rook_core::RequiredCapabilities::from_request(&step_req)
            .check(&provider.model_capabilities(model))
        {
            record_combo_skip(errors, &audit_provider_id, step_index, reason);
            return Ok(None);
        }
        let managed_connection_id =
            exact_connection_id.or_else(|| provider.connection_id().copied());

        // 3c. Execute with per-step timeout
        let mut provider_req = step_req.clone();
        // The provider must receive the STEP's physical model, never a
        // virtual `rook/*` alias or another step's model.
        provider_req.model = model.clone();

        let Some(trial_permit) = self.router.try_acquire_trial(&audit_provider_id).await else {
            record_combo_skip(
                errors,
                &audit_provider_id,
                step_index,
                "half_open_trial_in_progress",
            );
            return Ok(None);
        };

        let runtime_id = if let Some(connection_id) = managed_connection_id {
            let current_connection = match self
                .resolve_connection(provider.as_ref(), &audit_provider_id, None)
                .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    drop(trial_permit);
                    tracing::warn!(
                        step_index = step_index + 1,
                        provider_id = %audit_provider_id,
                        %error,
                        skip_reason = "connection_state_unavailable",
                        "skipping combo step after routing-state re-read failed"
                    );
                    record_combo_skip(
                        errors,
                        &audit_provider_id,
                        step_index,
                        "connection_state_unavailable",
                    );
                    return Ok(None);
                }
            };
            let current_runtime = current_connection.and_then(|current| {
                (!current.snapshot_changed
                    && current.id == connection_id
                    && (exact_connection_id.is_none()
                        || current.runtime_id.as_ref() == Some(provider_id)))
                .then_some(current.runtime_id)
                .flatten()
            });
            if current_runtime.is_none() {
                drop(trial_permit);
                record_combo_skip(
                    errors,
                    &audit_provider_id,
                    step_index,
                    "adapter_revision_mismatch",
                );
                return Ok(None);
            }
            current_runtime
        } else {
            runtime_id
        };
        let step_context = ComboStepContext {
            combo_id,
            step_index,
            provider_id: audit_provider_id.clone(),
            connection_id: managed_connection_id,
            runtime_id,
        };

        Ok(Some(ComboPreparedStep {
            provider,
            provider_id: provider_id.clone(),
            audit_provider_id,
            provider_req,
            step_req,
            step_context,
            trial_permit,
        }))
    }

    /// Calls one combo step under its timeout and records the outcome.
    async fn run_combo_step(
        &self,
        prepared: ComboPreparedStep,
        step_index: usize,
        cursor: &mut ComboCursor,
        errors: &mut Vec<(ProviderId, String)>,
    ) -> Result<ComboStepOutcome, CortexError> {
        let ComboPreparedStep {
            provider,
            provider_id,
            audit_provider_id,
            provider_req,
            step_req,
            step_context,
            trial_permit,
        } = prepared;

        let step_start = Instant::now();
        let step_result =
            tokio::time::timeout(Self::COMBO_STEP_TIMEOUT, provider.complete(&provider_req)).await;
        let latency_ms = step_start.elapsed().as_millis() as u64;

        match classify_attempt_result(match step_result {
            Ok(result) => AttemptResult::Provider(result),
            Err(_) => AttemptResult::TimedOut,
        }) {
            AttemptOutcome::Success(provider_resp) => {
                // Resolve circuit state before any persistence awaits.
                notify_provider_success(self.router.as_ref(), &audit_provider_id).await;
                trial_permit.complete();
                let resp = provider_resp;

                if let Some(validation) = &self.output_validation {
                    if let Err(error) = validation.response(&resp) {
                        self.record_combo_stream_outcome(
                            &step_context,
                            &step_req,
                            UsageMetrics {
                                status: RequestStatus::Failure,
                                usage: Some(&resp.usage),
                                ttft_ms: Some(latency_ms),
                                latency_ms,
                            },
                        )
                        .await;
                        return Err(error);
                    }
                }

                tracing::info!(
                    step_index = step_index + 1,
                    latency_ms = latency_ms,
                    "combo step succeeded"
                );

                // Record success (fire-and-forget)
                self.record_combo_success(&step_context, latency_ms, &step_req, &resp)
                    .await;

                Ok(ComboStepOutcome::Completed(Box::new(resp)))
            }
            AttemptOutcome::LocalBackpressure(error) => {
                drop(trial_permit);
                cursor.local_backpressure = Some(error);
                Ok(ComboStepOutcome::Retry)
            }
            AttemptOutcome::UpstreamFailure(error) => {
                self.note_combo_step_failure(
                    &error,
                    &audit_provider_id,
                    trial_permit,
                    provider_id,
                    cursor,
                    errors,
                )
                .await;
                self.finish_failed_combo_step(
                    &step_context,
                    &step_req,
                    latency_ms,
                    step_index,
                    error,
                )
                .await
            }
            AttemptOutcome::TimedOut => {
                let timeout_error = CortexError::provider(format!(
                    "step {} timed out after {:?}",
                    step_index + 1,
                    Self::COMBO_STEP_TIMEOUT
                ));
                self.note_combo_step_failure(
                    &timeout_error,
                    &audit_provider_id,
                    trial_permit,
                    provider_id,
                    cursor,
                    errors,
                )
                .await;

                tracing::warn!(
                    step_index = step_index + 1,
                    timeout_secs = 10,
                    "combo step timed out"
                );

                self.finish_failed_combo_step(
                    &step_context,
                    &step_req,
                    latency_ms,
                    step_index,
                    timeout_error,
                )
                .await
            }
        }
    }

    /// Releases the circuit reservation and records the failed attempt.
    async fn note_combo_step_failure(
        &self,
        error: &CortexError,
        audit_provider_id: &ProviderId,
        trial_permit: rook_core::RouterTrialPermit,
        provider_id: ProviderId,
        cursor: &mut ComboCursor,
        errors: &mut Vec<(ProviderId, String)>,
    ) {
        // Update circuit state and release the reservation before audit and usage
        // persistence await.
        notify_provider_failure(self.router.as_ref(), audit_provider_id, error).await;
        trial_permit.complete();
        cursor.steps_attempted += 1;
        cursor.provider_attempt_failed = true;
        errors.push((provider_id, error.to_string()));
    }

    /// Records the failed step and decides whether the chain stops or continues.
    async fn finish_failed_combo_step(
        &self,
        step_context: &ComboStepContext,
        step_req: &CompletionRequest,
        latency_ms: u64,
        step_index: usize,
        error: CortexError,
    ) -> Result<ComboStepOutcome, CortexError> {
        // Determine if we should STOP or CONTINUE
        let should_stop = error.is_4xx();

        tracing::warn!(
            step_index = step_index + 1,
            error = %error,
            retryable = !should_stop,
            "combo step failed"
        );

        // Record failure (fire-and-forget)
        self.record_combo_failure(step_context, latency_ms, step_req, &error)
            .await;

        if should_stop {
            // 4xx (except 429) stops the chain immediately
            return Ok(ComboStepOutcome::Failed(error));
        }
        // 429 / 5xx / network errors: continue to next step
        Ok(ComboStepOutcome::Retry)
    }

    async fn preflight_connection_authorization(
        &self,
        req: &CompletionRequest,
        steps: &[&ComboStep],
    ) -> Result<(), CortexError> {
        let restrictions = &req.restrictions;
        if restrictions.allowed_providers.is_empty() {
            return Ok(());
        }
        let Some(repository) = self.provider_repository.as_ref() else {
            return Ok(());
        };

        for step in steps {
            self.authorize_connection_combo_step(repository.as_ref(), restrictions, step)
                .await?;
        }
        Ok(())
    }

    async fn authorize_connection_combo_step(
        &self,
        repository: &dyn ProviderRepositoryPort,
        restrictions: &rook_core::ApiKeyRestrictions,
        step: &ComboStep,
    ) -> Result<(), CortexError> {
        let Some(connection_id) = step.connection_id.as_ref() else {
            return Ok(());
        };
        let connection = match self
            .read_connection_routing_state(repository, *connection_id)
            .await
        {
            Ok(Some(connection)) => connection,
            Ok(None) => return Ok(()),
            Err(error) => {
                tracing::error!(%connection_id, %error, "combo authorization state unavailable; refusing request");
                return Err(CortexError::all_providers_exhausted());
            }
        };
        if !connection.is_active || connection.provider_runtime_id != step.provider_id {
            return Ok(());
        }

        let adapter_id = ProviderId::new(connection.id.to_string());
        let Some(provider) = self.router.resolve_connection(&connection.id) else {
            return Ok(());
        };
        if provider.id() != &adapter_id {
            return Ok(());
        }
        if provider.connection_id() != Some(connection_id)
            || provider.connection_revision() != Some(connection.adapter_revision)
        {
            return Ok(());
        }
        match classify_connection_adapter(provider.as_ref(), &adapter_id, &step.model, restrictions)
        {
            ConnectionAdapterDecision::Unusable(_) => Ok(()),
            ConnectionAdapterDecision::Disallowed(adapter_id) => {
                Err(RestrictionViolation::ProviderNotAllowed(adapter_id).into())
            }
            ConnectionAdapterDecision::Authorized => Ok(()),
        }
    }

    async fn resolve_connection_combo_step(
        &self,
        connection_id: &ConnectionId,
        runtime_id: &ProviderId,
        model: &ModelId,
        req: &CompletionRequest,
        step_index: usize,
        errors: &mut Vec<(ProviderId, String)>,
    ) -> Result<
        Option<(
            Arc<dyn rook_core::ProviderPort>,
            ProviderId,
            Option<ProviderId>,
            Option<ConnectionId>,
        )>,
        CortexError,
    > {
        let Some(repository) = self.provider_repository.as_ref() else {
            record_combo_skip(
                errors,
                runtime_id,
                step_index,
                "connection_repository_unavailable",
            );
            return Ok(None);
        };
        let connection = match self
            .read_connection_routing_state(repository.as_ref(), *connection_id)
            .await
        {
            Ok(Some(connection)) => connection,
            Ok(None) => {
                record_combo_skip(errors, runtime_id, step_index, "connection_not_found");
                return Ok(None);
            }
            Err(error) => {
                tracing::warn!(step_index = step_index + 1, %connection_id, error = %error, skip_reason = "connection_state_unavailable", "skipping combo step");
                errors.push((
                    runtime_id.clone(),
                    "connection_state_unavailable".to_string(),
                ));
                return Ok(None);
            }
        };
        if !connection.is_active {
            record_combo_skip(errors, runtime_id, step_index, "connection_inactive");
            return Ok(None);
        }
        if connection.provider_runtime_id != *runtime_id {
            record_combo_skip(errors, runtime_id, step_index, "provider_runtime_mismatch");
            return Ok(None);
        }

        let adapter_id = ProviderId::new(connection.id.to_string());
        let Some(provider) = self.router.resolve_connection(&connection.id) else {
            record_combo_skip(errors, &adapter_id, step_index, "adapter_unavailable");
            return Ok(None);
        };
        if provider.id() != &adapter_id {
            record_combo_skip(errors, &adapter_id, step_index, "adapter_identity_mismatch");
            return Ok(None);
        }
        if provider.connection_id() != Some(connection_id) {
            record_combo_skip(
                errors,
                &adapter_id,
                step_index,
                "adapter_connection_mismatch",
            );
            return Ok(None);
        }
        if provider.connection_revision() != Some(connection.adapter_revision) {
            record_combo_skip(errors, &adapter_id, step_index, "adapter_revision_mismatch");
            return Ok(None);
        }
        match classify_connection_adapter(provider.as_ref(), &adapter_id, model, &req.restrictions)
        {
            ConnectionAdapterDecision::Unusable(reason) => {
                record_combo_skip(errors, &adapter_id, step_index, reason);
                return Ok(None);
            }
            ConnectionAdapterDecision::Disallowed(adapter_id) => {
                return Err(RestrictionViolation::ProviderNotAllowed(adapter_id).into());
            }
            ConnectionAdapterDecision::Authorized => {}
        }
        tracing::debug!(
            connection_id = %connection.id,
            runtime_id = %connection.provider_runtime_id,
            "resolved exact combo connection"
        );
        Ok(Some((
            provider,
            adapter_id,
            Some(connection.provider_runtime_id),
            Some(connection.id),
        )))
    }

    async fn resolve_legacy_combo_step(
        &self,
        provider_id: &ProviderId,
        step_req: &CompletionRequest,
        step_index: usize,
        errors: &mut Vec<(ProviderId, String)>,
    ) -> Option<(
        Arc<dyn rook_core::ProviderPort>,
        ProviderId,
        Option<ProviderId>,
        Option<ConnectionId>,
    )> {
        if !self.router.providers().contains(provider_id) {
            tracing::warn!(
                step_index = step_index + 1,
                provider_id = %provider_id,
                "skipping step: provider not in registry"
            );
            return None;
        }
        if let Some(provider) = self.router.resolve_provider(provider_id) {
            if !provider.is_available() || !provider.supports_model(&step_req.model) {
                record_combo_skip(
                    errors,
                    provider_id,
                    step_index,
                    "provider_or_model_unavailable",
                );
                return None;
            }
            return Some((provider, provider_id.clone(), None, None));
        }
        match self.router.select(step_req).await {
            Ok(provider) if provider.id() == provider_id => {
                Some((provider, provider_id.clone(), None, None))
            }
            Ok(provider) => {
                tracing::warn!(
                    step_index = step_index + 1,
                    selected = %provider.id(),
                    expected = %provider_id,
                    "router selected different provider, skipping to maintain combo order"
                );
                None
            }
            Err(error) => {
                tracing::warn!(
                    step_index = step_index + 1,
                    error = %error,
                    "failed to select provider for step"
                );
                errors.push((provider_id.clone(), error.to_string()));
                None
            }
        }
    }

    /// Record combo success — fire-and-forget audit + usage.
    async fn record_combo_success(
        &self,
        step: &ComboStepContext,
        latency_ms: u64,
        req: &CompletionRequest,
        resp: &CompletionResponse,
    ) {
        // Audit entry with combo metadata
        let mut entry = AuditEntry::success_with_combo(
            &req.id,
            &step.provider_id,
            &req.model,
            Some(resp.usage.clone()),
            latency_ms,
            Some(step.combo_id),
            Some(step.step_index),
        );
        entry.connection_id = step.connection_id;
        entry.provider_runtime_id = step.runtime_id.clone();
        if let Err(e) = self.audit.record(entry).await {
            tracing::warn!(error = %e, "failed to record combo audit entry");
        }

        // `connection_id` is derived once when the step context is created.
        let entry = UsageEntry {
            request_id: req.id.clone(),
            provider: step.provider_id.clone(),
            model: req.model.clone(),
            status: RequestStatus::Success,
            requested_tier: req.metadata.requested_tier.clone(),
            api_key_id: req.metadata.api_key_id.clone(),
            connection_id: step.connection_id,
            tokens_prompt: Some(resp.usage.prompt_tokens as u64),
            tokens_completion: Some(resp.usage.completion_tokens as u64),
            tokens_cache_read: resp.usage.cache_read_tokens,
            tokens_cache_creation: resp.usage.cache_creation_tokens,
            tokens_reasoning: resp.usage.reasoning_tokens,
            ttft_ms: Some(latency_ms),
            latency_ms,
            cost_usd: crate::estimate_cost_usd(
                &self.pricing,
                &step.provider_id,
                &req.model,
                Some(&resp.usage),
            ),
            timestamp: Utc::now(),
        };

        if let Some(recorder) = self.usage_recorder.as_ref() {
            if let Err(e) = recorder.record(entry).await {
                tracing::warn!(error = %e, "failed to record combo usage entry");
            }
        }

        if let Some(telemetry) = &self.telemetry {
            telemetry.record_observation(
                step.provider_id.clone(),
                latency_ms,
                None,
                ObservationStatus::Success,
            );
        }
    }

    /// Record combo failure — fire-and-forget audit + usage.
    async fn record_combo_failure(
        &self,
        step: &ComboStepContext,
        latency_ms: u64,
        req: &CompletionRequest,
        error: &CortexError,
    ) {
        let status = if error.is_rate_limited() {
            RequestStatus::RateLimited
        } else {
            RequestStatus::Failure
        };

        // Audit entry with combo metadata
        let mut entry = AuditEntry::failure_with_combo(
            &req.id,
            &step.provider_id,
            &req.model,
            status,
            latency_ms,
            Some(step.combo_id),
            Some(step.step_index),
        );
        entry.connection_id = step.connection_id;
        entry.provider_runtime_id = step.runtime_id.clone();
        if let Err(e) = self.audit.record(entry).await {
            tracing::warn!(error = %e, "failed to record combo failure audit");
        }

        // `connection_id` is derived once when the step context is created.
        let entry = UsageEntry {
            request_id: req.id.clone(),
            provider: step.provider_id.clone(),
            model: req.model.clone(),
            status,
            requested_tier: req.metadata.requested_tier.clone(),
            api_key_id: req.metadata.api_key_id.clone(),
            connection_id: step.connection_id,
            tokens_prompt: None,
            tokens_completion: None,
            tokens_cache_read: None,
            tokens_cache_creation: None,
            tokens_reasoning: None,
            ttft_ms: None,
            latency_ms,
            cost_usd: crate::estimate_cost_usd(&self.pricing, &step.provider_id, &req.model, None),
            timestamp: Utc::now(),
        };

        if let Some(recorder) = self.usage_recorder.as_ref() {
            if let Err(e) = recorder.record(entry).await {
                tracing::warn!(error = %e, "failed to record combo failure usage");
            }
        }

        if let Some(telemetry) = &self.telemetry {
            telemetry.record_observation(
                step.provider_id.clone(),
                latency_ms,
                None,
                if status == RequestStatus::RateLimited {
                    ObservationStatus::RateLimited
                } else {
                    ObservationStatus::Failure
                },
            );
        }
    }

    fn connection_is_expected(
        &self,
        provider: &dyn rook_core::ProviderPort,
        provider_id: &ProviderId,
        eligibility: Option<&RoutingEligibility>,
        previously_resolved: Option<&ResolvedConnection>,
    ) -> bool {
        provider.connection_id().is_some()
            || previously_resolved.is_some()
            || eligibility
                .is_some_and(|snapshot| snapshot.connections_by_target.contains_key(provider_id))
    }

    fn selected_provider_was_assessed(
        &self,
        provider: &Arc<dyn rook_core::ProviderPort>,
        provider_id: &ProviderId,
        eligibility: Option<&RoutingEligibility>,
    ) -> bool {
        let Some(snapshot) = eligibility else {
            return true;
        };
        snapshot
            .result
            .eligible
            .iter()
            .any(|target| target.0 == *provider_id)
            && snapshot
                .providers_by_target
                .get(provider_id)
                .is_some_and(|assessed| Arc::ptr_eq(assessed, provider))
    }

    fn eligibility_snapshot_matches_registry(&self, snapshot: &RoutingEligibility) -> bool {
        let Some(candidates) = self.router.eligibility_candidates() else {
            return false;
        };
        let current: std::collections::HashMap<_, _> = candidates
            .into_iter()
            .map(|candidate| (candidate.provider.id().clone(), candidate.provider))
            .collect();
        current.len() == snapshot.providers_by_target.len()
            && snapshot
                .providers_by_target
                .iter()
                .all(|(provider_id, assessed)| {
                    current
                        .get(provider_id)
                        .is_some_and(|registered| Arc::ptr_eq(assessed, registered))
                })
    }

    fn connection_mapping_changed(
        &self,
        previous: Option<&ResolvedConnection>,
        current: Option<&ResolvedConnection>,
    ) -> bool {
        match (previous, current) {
            (None, None) => false,
            (Some(previous), Some(current)) => {
                previous.id != current.id || previous.adapter_revision != current.adapter_revision
            }
            _ => true,
        }
    }

    async fn read_routing_state_for_candidate(
        &self,
        repository: &dyn ProviderRepositoryPort,
        target: ProviderId,
    ) -> Result<Vec<ProviderConnectionRoutingState>, CortexError> {
        match tokio::time::timeout(
            ELIGIBILITY_STATE_READ_TIMEOUT,
            repository.list_routing_state_for_candidates(std::slice::from_ref(&target)),
        )
        .await
        {
            Ok(Ok(states)) => Ok(states),
            Ok(Err(error)) => {
                tracing::error!(%target, %error, "provider routing state unavailable; refusing selection");
                Err(CortexError::all_providers_exhausted())
            }
            Err(_) => {
                tracing::error!(
                    %target,
                    timeout_ms = ELIGIBILITY_STATE_READ_TIMEOUT.as_millis(),
                    "provider routing state read timed out; refusing selection"
                );
                Err(CortexError::all_providers_exhausted())
            }
        }
    }

    async fn read_connection_routing_state(
        &self,
        repository: &dyn ProviderRepositoryPort,
        connection_id: ConnectionId,
    ) -> Result<Option<ProviderConnectionRoutingState>, CortexError> {
        let target = ProviderId::new(connection_id.to_string());
        let routing_state = self
            .read_routing_state_for_candidate(repository, target)
            .await?;
        Ok(routing_state
            .into_iter()
            .find(|state| state.id == connection_id))
    }

    async fn resolve_connection(
        &self,
        provider: &dyn rook_core::ProviderPort,
        provider_id: &ProviderId,
        eligibility: Option<&RoutingEligibility>,
    ) -> Result<Option<ResolvedConnection>, CortexError> {
        let Some(repository) = self.provider_repository.as_ref() else {
            return if provider.connection_id().is_some() {
                Err(CortexError::all_providers_exhausted())
            } else {
                Ok(None)
            };
        };

        if let Some(connection_id) = provider.connection_id().copied() {
            let state = self
                .read_connection_routing_state(repository.as_ref(), connection_id)
                .await?;
            let expected_revision = provider.connection_revision();
            let snapshot_revision = eligibility
                .and_then(|snapshot| snapshot.connections_by_target.get(provider_id))
                .map(|state| state.adapter_revision);
            let Some(state) = state.filter(|state| state.is_active) else {
                return Ok(None);
            };
            let snapshot_changed = expected_revision != Some(state.adapter_revision)
                || snapshot_revision.is_some_and(|revision| revision != state.adapter_revision);
            return Ok(Some(ResolvedConnection {
                id: connection_id,
                runtime_id: Some(state.provider_runtime_id),
                adapter_revision: state.adapter_revision,
                snapshot_changed,
            }));
        }

        // A UUID-shaped ID is not proof that a static provider belongs to a connection.
        // Runtime IDs remain supported for providers that use the runtime ID directly.
        if ConnectionId::parse_str(provider_id.as_str()).is_ok() {
            return Ok(None);
        }
        let runtime_matches = self
            .read_routing_state_for_candidate(repository.as_ref(), provider_id.clone())
            .await?;
        let current = runtime_matches
            .into_iter()
            .find(|state| state.is_active && state.provider_runtime_id == *provider_id);
        let expected = eligibility
            .and_then(|snapshot| snapshot.connections_by_target.get(provider_id))
            .map(|state| (state.id, state.adapter_revision));
        let current_identity = current
            .as_ref()
            .map(|state| (state.id, state.adapter_revision));
        if eligibility.is_some() && current_identity != expected {
            let expected_state = if let Some((expected_connection_id, _)) = expected {
                let expected_state = self
                    .read_connection_routing_state(repository.as_ref(), expected_connection_id)
                    .await?;
                if expected_state.as_ref().is_none_or(|state| !state.is_active) {
                    tracing::warn!(
                        %provider_id,
                        %expected_connection_id,
                        "previously matched runtime connection is inactive or missing; refusing selection"
                    );
                    return Err(CortexError::all_providers_exhausted());
                }
                expected_state
            } else {
                None
            };
            tracing::warn!(%provider_id, "provider runtime mapping changed after eligibility; requesting a fresh snapshot");
            return Ok(current.or(expected_state).map(|state| ResolvedConnection {
                id: state.id,
                runtime_id: Some(state.provider_runtime_id),
                adapter_revision: state.adapter_revision,
                snapshot_changed: true,
            }));
        }
        Ok(current.map(|state| ResolvedConnection {
            id: state.id,
            runtime_id: Some(state.provider_runtime_id),
            adapter_revision: state.adapter_revision,
            snapshot_changed: false,
        }))
    }

    /// Evaluate the quota state of a connection from upstream evidence.
    ///
    /// The evaluation fails open: an unreadable store leaves the connection
    /// eligible, and only fresh, applicable exhaustion evidence removes it.
    /// Authorization never depends on this result.
    async fn connection_quota_state(
        &self,
        connection_id: &ConnectionId,
        runtime_id: Option<&ProviderId>,
    ) -> QuotaState {
        let Some(reader) = self.quota_reader.as_ref() else {
            return QuotaState::Unknown;
        };

        let query = QuotaObservationQuery {
            connection_ids: vec![*connection_id],
            provider: runtime_id.cloned(),
            limit: QuotaObservationQuery::MAX_LIMIT,
            ..QuotaObservationQuery::default()
        };

        let observations = match tokio::time::timeout(
            QUOTA_READ_TIMEOUT,
            reader.latest_observations(&query),
        )
        .await
        {
            Ok(Ok(observations)) => observations,
            Ok(Err(error)) => {
                tracing::warn!(
                    %connection_id,
                    error = %error,
                    "failed to read quota observations; keeping connection eligible"
                );
                return QuotaState::Unknown;
            }
            Err(_) => {
                tracing::warn!(
                    %connection_id,
                    timeout_ms = QUOTA_READ_TIMEOUT.as_millis(),
                    "quota observation read timed out; keeping connection eligible"
                );
                return QuotaState::Unknown;
            }
        };

        if observations.len() >= QuotaObservationQuery::MAX_LIMIT {
            tracing::warn!(
                %connection_id,
                series_limit = QuotaObservationQuery::MAX_LIMIT,
                "quota series limit reached; keeping connection eligible with unknown quota"
            );
            return QuotaState::Unknown;
        }

        evaluate_connection_quota(
            &observations,
            connection_id,
            runtime_id,
            Utc::now(),
            &self.quota_policy,
        )
    }

    async fn record_failure_audit_usage(
        &self,
        req: &CompletionRequest,
        provider_id: &ProviderId,
        connection_id: Option<ConnectionId>,
        latency_ms: u64,
        error: &CortexError,
    ) {
        let status = if error.is_rate_limited() {
            RequestStatus::RateLimited
        } else {
            RequestStatus::Failure
        };
        let entry = AuditEntry::failure(&req.id, provider_id, &req.model, status, latency_ms);
        if let Err(audit_err) = self.audit.record(entry).await {
            tracing::warn!(error = %audit_err, "failed to record audit entry");
        }

        self.record_usage(
            req,
            provider_id,
            connection_id,
            UsageMetrics {
                status,
                usage: None,
                ttft_ms: None,
                latency_ms,
            },
        )
        .await;
    }

    async fn record_usage(
        &self,
        req: &CompletionRequest,
        provider_id: &ProviderId,
        connection_id: Option<ConnectionId>,
        metrics: UsageMetrics<'_>,
    ) {
        let Some(usage_recorder) = self.usage_recorder.as_ref() else {
            return;
        };

        let entry = UsageEntry {
            request_id: req.id.clone(),
            provider: provider_id.clone(),
            model: req.model.clone(),
            status: metrics.status,
            requested_tier: req.metadata.requested_tier.clone(),
            api_key_id: req.metadata.api_key_id.clone(),
            connection_id,
            tokens_prompt: metrics.usage.map(|usage| usage.prompt_tokens as u64),
            tokens_completion: metrics.usage.map(|usage| usage.completion_tokens as u64),
            tokens_cache_read: metrics.usage.and_then(|usage| usage.cache_read_tokens),
            tokens_cache_creation: metrics.usage.and_then(|usage| usage.cache_creation_tokens),
            tokens_reasoning: metrics.usage.and_then(|usage| usage.reasoning_tokens),
            ttft_ms: metrics.ttft_ms,
            latency_ms: metrics.latency_ms,
            cost_usd: crate::estimate_cost_usd(
                &self.pricing,
                provider_id,
                &req.model,
                metrics.usage,
            ),
            timestamp: Utc::now(),
        };

        if let Err(error) = usage_recorder.record(entry).await {
            tracing::warn!(
                usage_record_failed = true,
                request_id = %req.id,
                provider = %provider_id,
                error = %error,
                "failed to record usage entry"
            );
            metrics::counter!("usage_record_failed_total").increment(1);
        }
    }
}

#[cfg(test)]
#[path = "route_request/tests/mod.rs"]
mod tests;
