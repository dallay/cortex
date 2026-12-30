// rook-usecases — application layer for rook
//
// Orchestrates domain ports to implement business workflows:
//   - RouteRequest: cache → router → provider → cache/audit
//   - FallbackRouter: priority/round-robin/weighted routing with circuit breaker
//   - ManageProviders: health checks, enable/disable providers

use std::sync::Arc;
use tokio::sync::RwLock;

pub mod auth;
pub mod catalogued_provider;
pub mod cost_estimation;
pub mod eligibility;
pub mod policy;
pub mod provider_quota;
pub mod route_request;
pub mod route_selection;
pub mod router_impl;
pub mod scoring;
pub mod spending_budget;

pub use auth::{
    BootstrapSetupError, BootstrapSetupInput, BootstrapSetupOutput, BootstrapState,
    BootstrapStatus, BootstrapStatusError, EnsureAdminUser, Login, LoginError, LoginInput,
    LoginOutput, Logout, LogoutError, LogoutInput, SetAdminPassword, SetAdminPasswordError,
    SetAdminPasswordInput, ValidateSession, ValidateSessionError, ValidatedSession,
};
pub use authenticate_client_api::{AuthenticateClientApi, AuthenticateClientApiError};
pub use cost_estimation::{estimate_cost_usd, PricingConfig, PricingEntry};
pub use eligibility::{EligibilityResult, Rejection, RejectionReason, TargetRef};
pub use health_check::HealthCheck;
pub use manage_api_keys::{
    CreateApiKeyRequest, ManageApiKeys, ManageApiKeysError, UpdateApiKeyRequest,
};
pub use manage_connections::{
    ManageConnections, ManageConnectionsError, ProviderBuildInput, ProviderBuilderPort,
};
pub use manage_providers::ManageProviders;
pub use policy::{has_comparable_cost, has_comparable_p95, select_policy, PolicySelectionContext};
pub use rook_core::{
    ModelCatalogPort, QuotaObservationRecorderPort, RegistryError, SessionRepositoryPort,
    UsageRecorderPort,
};
pub use route_request::RouteRequest;
pub use route_selection::{classify_route, is_virtual_model, RouteError, RouteSelection};
pub use router_impl::FallbackRouter;
pub use scoring::{
    all_components_unknown, build_score_components, build_selection_reason,
    build_selection_reason_from_policy, build_signals_snapshot, compare_candidates,
    CandidatePricing, CandidateScoreComponents, CandidateSignals, RawEvidence, ScoreComponent,
    SelectionFallback, SelectionMethod, SelectionReason, SelectionResult, SignalsSnapshot,
    UnknownReason,
};

pub mod authenticate_client_api;
pub mod health_check;
pub mod manage_api_keys;
pub mod manage_connections;
pub mod manage_providers;
pub mod oauth_tokens;
mod provider_concurrency;

/// All use cases assembled into one struct for easy passing to transports.
pub struct RookUsecases {
    pub codex_accounts: Option<Arc<dyn rook_core::codex_accounts::CodexAccountsPort>>,
    /// Sign in with ChatGPT registrations (private self-hosted runtimes).
    pub siwc_accounts: Option<Arc<dyn rook_core::siwc::SiwcAccountsPort>>,
    pub route_request: RouteRequest,
    pub manage_providers: ManageProviders,
    pub health_check: Arc<HealthCheck>,
    pub authenticate_client_api: Option<AuthenticateClientApi>,
    pub manage_connections: Option<ManageConnections>,
    pub manage_api_keys: Option<ManageApiKeys>,
    pub usage_recorder: Option<Arc<dyn UsageRecorderPort>>,
    pub quota_observation_reader: Option<Arc<dyn QuotaObservationRecorderPort>>,
    pub bootstrap_status: BootstrapStatus,
    pub ensure_admin_user: EnsureAdminUser,
    pub set_admin_password: SetAdminPassword,
    pub login: Login,
    pub logout: Logout,
    pub setup_token: Arc<RwLock<Option<String>>>,
    pub(crate) session_repo: Arc<dyn SessionRepositoryPort>,
    /// Source of truth for "which models can an API key be restricted to".
    /// Always present; implementations may be static or dynamic.
    pub model_catalog: Arc<dyn ModelCatalogPort>,
    /// Direct reference to FallbackRouter for circuit state exposure.
    /// Used by /health and /api/resilience endpoints to read circuit breaker state.
    pub fallback_router: Arc<FallbackRouter>,
}

impl RookUsecases {
    pub fn with_codex_accounts(
        mut self,
        accounts: Option<Arc<dyn rook_core::codex_accounts::CodexAccountsPort>>,
    ) -> Self {
        self.codex_accounts = accounts;
        self
    }

    pub fn with_siwc_accounts(
        mut self,
        accounts: Option<Arc<dyn rook_core::siwc::SiwcAccountsPort>>,
    ) -> Self {
        self.siwc_accounts = accounts;
        self
    }

    /// Builder-style constructor that accepts all required fields.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        route_request: RouteRequest,
        manage_providers: ManageProviders,
        health_check: Arc<HealthCheck>,
        authenticate_client_api: Option<AuthenticateClientApi>,
        manage_connections: Option<ManageConnections>,
        manage_api_keys: Option<ManageApiKeys>,
        usage_recorder: Option<Arc<dyn UsageRecorderPort>>,
        bootstrap_status: BootstrapStatus,
        ensure_admin_user: EnsureAdminUser,
        set_admin_password: SetAdminPassword,
        login: Login,
        logout: Logout,
        setup_token: Arc<RwLock<Option<String>>>,
        session_repo: Arc<dyn SessionRepositoryPort>,
        model_catalog: Arc<dyn ModelCatalogPort>,
        fallback_router: Arc<FallbackRouter>,
    ) -> Self {
        Self {
            codex_accounts: None,
            siwc_accounts: None,
            route_request,
            manage_providers,
            health_check,
            authenticate_client_api,
            manage_connections,
            manage_api_keys,
            usage_recorder,
            quota_observation_reader: None,
            bootstrap_status,
            ensure_admin_user,
            set_admin_password,
            login,
            logout,
            setup_token,
            session_repo,
            model_catalog,
            fallback_router,
        }
    }

    /// Wire the reader for upstream quota observations into transport handlers.
    pub fn with_quota_observation_reader(
        mut self,
        reader: Arc<dyn QuotaObservationRecorderPort>,
    ) -> Self {
        self.quota_observation_reader = Some(reader);
        self
    }

    /// Revoke a session given its token_hash (from the raw cookie value).
    /// Used by the logout HTTP handler.
    pub async fn revoke_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<(), auth::LogoutError> {
        // Find the session by token_hash, then revoke it.
        let session = self
            .session_repo
            .find_by_token_hash(token_hash)
            .await
            .map_err(|_| auth::LogoutError::SessionNotFound)?
            .ok_or(auth::LogoutError::SessionNotFound)?;

        self.session_repo
            .revoke(&session.id)
            .await
            .map_err(|_| auth::LogoutError::SessionNotFound)
    }
}
