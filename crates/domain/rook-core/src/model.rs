// Domain model — completely agnostic of any provider implementation.
//
// These types are the canonical internal representation.
// Translation to/from provider-specific wire formats happens in `infrastructure/transport-axum`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shared_kernel::{CacheKey, ComboId, ConnectionId, ModelId, ProviderId, RequestId};
use uuid::Uuid;

use crate::ApiKeyId;

// ============================================================================
// User — admin user for MANAGEMENT routes
// ============================================================================

/// User identifier (UUID v4)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UserId(pub Uuid);

impl UserId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn parse_str(s: &str) -> Result<Self, uuid::Error> {
        Uuid::parse_str(s).map(Self)
    }
}

impl Default for UserId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for UserId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A user record — currently only admin exists
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub username: String,
    /// Argon2id hash, or None if password not set yet
    pub password_hash: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a new user
#[derive(Debug, Clone)]
pub struct NewUser {
    pub username: String,
    pub password_hash: Option<String>,
}

/// Password hash wrapped as an opaque string (Argon2id format)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordHash(pub String);

impl PasswordHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for PasswordHash {
    fn from(s: String) -> Self {
        Self(s)
    }
}

// ============================================================================
// Session — session token for MANAGEMENT route auth
// ============================================================================

/// Session identifier (UUID v4)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(pub Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn parse_str(s: &str) -> Result<Self, uuid::Error> {
        Uuid::parse_str(s).map(Self)
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A session record — ties a user to a token
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    /// SHA-256 hash of the raw token bytes
    pub token_hash: String,
    pub user_id: UserId,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked: bool,
}

/// Input for creating a new session
#[derive(Debug, Clone)]
pub struct NewSession {
    pub user_id: UserId,
    /// 32 raw random bytes (not hashed)
    pub token: Vec<u8>,
}

/// ---------------------------------------------------------------------------
/// Request / Response
/// ---------------------------------------------------------------------------
/// API key restriction filters. Empty vecs mean "unrestricted" (all allowed).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiKeyRestrictions {
    /// If non-empty, only these model IDs are allowed.
    pub allowed_models: Vec<ModelId>,
    /// If non-empty, only these provider IDs are allowed.
    pub allowed_providers: Vec<ProviderId>,
    /// Authenticated per-key budget copied from trusted authorization context.
    #[serde(default)]
    pub spending_budget: Option<crate::SpendingBudget>,
}

impl ApiKeyRestrictions {
    /// Whether this key may dispatch to `provider`.
    ///
    /// Ordinary providers follow the allowlist (empty means unrestricted).
    /// Providers in an exclusive-pin namespace (see
    /// [`crate::siwc::requires_exclusive_pin`]) are only permitted when the
    /// allowlist is exactly that one provider, so they never join a failover
    /// pool or become reachable through an unrestricted key.
    pub fn permits_provider(&self, provider: &ProviderId) -> bool {
        if crate::siwc::requires_exclusive_pin(provider.as_str()) {
            return self.allowed_providers.len() == 1 && &self.allowed_providers[0] == provider;
        }
        self.allowed_providers.is_empty() || self.allowed_providers.contains(provider)
    }

    /// The exclusive-pin provider this key is restricted to, if any.
    pub fn exclusive_pin(&self) -> Option<&ProviderId> {
        match self.allowed_providers.as_slice() {
            [only] if crate::siwc::requires_exclusive_pin(only.as_str()) => Some(only),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub id: RequestId,
    pub model: ModelId,
    pub messages: Vec<Message>,
    pub stream: bool,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub tools: Option<serde_json::Value>,
    pub tool_choice: Option<serde_json::Value>,
    pub metadata: RequestMetadata,
    /// API key restrictions — empty vecs mean unrestricted.
    #[serde(default)]
    pub restrictions: ApiKeyRestrictions,
}

impl CompletionRequest {
    /// Derives the cache key from this request.
    /// Includes semantic request fields, allowed providers, and the authenticated API key ID.
    /// Excludes ephemeral fields: request ID, stream mode, and origin metadata.
    pub fn cache_key(&self) -> CacheKey {
        use sha2::{Digest, Sha256};
        use std::collections::BTreeMap;

        // Build canonical representation with sorted keys
        let mut canonical = BTreeMap::new();
        canonical.insert("model", serde_json::to_value(&self.model).unwrap());
        canonical.insert("messages", serde_json::to_value(&self.messages).unwrap());
        canonical.insert("max_tokens", serde_json::to_value(self.max_tokens).unwrap());
        canonical.insert(
            "temperature",
            serde_json::to_value(self.temperature).unwrap(),
        );
        canonical.insert("tools", serde_json::to_value(&self.tools).unwrap());
        canonical.insert(
            "tool_choice",
            serde_json::to_value(&self.tool_choice).unwrap(),
        );
        canonical.insert(
            "allowed_providers",
            serde_json::to_value(&self.restrictions.allowed_providers).unwrap(),
        );
        canonical.insert(
            "api_key_id",
            serde_json::to_value(&self.metadata.api_key_id).unwrap(),
        );

        // Serialize to JSON bytes
        let json_bytes = serde_json::to_vec(&canonical).unwrap();

        // Compute SHA-256
        let mut hasher = Sha256::new();
        hasher.update(&json_bytes);
        let digest = hasher.finalize();

        // Hex-encode to 64-char string
        let signature = hex::encode(digest);

        CacheKey {
            request_id: self.id.clone(),
            signature,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestMetadata {
    /// Origin of the request (e.g. "corvus", "cerebro", "direct")
    pub origin: String,
    /// Whether the response may be cached
    pub cacheable: bool,
    /// Priority tier — lower = higher priority
    pub priority: u8,
    /// Authenticated client API key identifier, if the request used one.
    pub api_key_id: Option<ApiKeyId>,
    /// Requested service tier from the client request, if present.
    pub requested_tier: Option<String>,
    /// Combo identifier for multi-step fallback execution, if present.
    pub combo_id: Option<ComboId>,
}

/// The content of a message in the provider-agnostic domain model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: Vec<Self>,
    },
}

impl MessageContent {
    /// Borrow text content when this is a text block.
    pub fn as_text(&self) -> &str {
        match self {
            Self::Text(s) => s.as_str(),
            Self::ToolUse { .. } | Self::ToolResult { .. } => "",
        }
    }

    /// Consume and return text content, or an empty string for non-text blocks.
    pub fn into_text(self) -> String {
        match self {
            Self::Text(s) => s,
            Self::ToolUse { .. } | Self::ToolResult { .. } => String::new(),
        }
    }
}

impl From<String> for MessageContent {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for MessageContent {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

impl std::fmt::Display for MessageContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_text())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<MessageToolCall>,
}

/// Complete provider-neutral function call attached to an assistant message
/// or completion. `id` is optional because some providers do not supply one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageToolCall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Developer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub id: RequestId,
    pub provider: ProviderId,
    pub model: ModelId,
    pub content: String,
    pub content_blocks: Vec<MessageContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<MessageToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
    pub usage: TokenUsage,
    pub latency_ms: u64,
    /// Provider-level cache hit indicator (parsed from x-cache header).
    /// Some(true) = provider cache hit, Some(false) = provider cache miss, None = not applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit: Option<bool>,
}

/// ---------------------------------------------------------------------------
/// Streaming
/// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct StreamChunk {
    pub id: RequestId,
    pub model: ModelId,
    pub delta: String,
    /// Provider reasoning/thinking text, separate from user-visible content.
    pub thinking: Option<String>,
    /// Structured tool-call fragments carried independently from text deltas.
    pub tool_calls: Vec<ToolCallDelta>,
    pub finish_reason: Option<FinishReason>,
    /// Token usage is emitted on the final chunk only when the provider reports it.
    pub usage: Option<TokenUsage>,
}

/// Provider-neutral fragment of a tool call in a streaming response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallDelta {
    pub index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub function: ToolCallFunctionDelta,
}

/// Function fields are optional because upstream streaming protocols may
/// deliver the name and arguments in separate deltas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallFunctionDelta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// The set of supported API wire formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApiFormat {
    OpenAI,
    Anthropic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ContentFilter,
    ToolCalls,
}

/// ---------------------------------------------------------------------------
/// Token usage & cost
/// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    /// Estimated cost in USD — calculated by the provider adapter
    pub estimated_cost_usd: Option<f64>,
}

/// ---------------------------------------------------------------------------
/// Health
/// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthStatus {
    Healthy {
        provider: ProviderId,
        latency_ms: u64,
    },
    /// Credentials are valid and the upstream is reachable, but the
    /// probe surfaced a non-fatal signal: the caller is rate-limited
    /// (HTTP 429), no API key has been configured yet, or some other
    /// transient condition that should be surfaced as a warning rather
    /// than a hard failure. `is_healthy()` returns `true` for `Warning`
    /// and `last_error()` returns `None` — the warning text lives in
    /// `reason` and is bubbled up to the UI via the
    /// `TestConnectionResult::warning` field.
    Warning {
        provider: ProviderId,
        latency_ms: u64,
        reason: String,
    },
    Unhealthy {
        provider: ProviderId,
        latency_ms: Option<u64>,
        error: String,
    },
    Unknown {
        provider: ProviderId,
        reason: String,
    },
}

impl HealthStatus {
    /// Returns `true` for variants that represent a valid, usable
    /// connection (`Healthy` and `Warning`). `Warning` is considered
    /// healthy because credentials are accepted by the upstream — the
    /// caller is simply rate-limited or has not yet configured a key.
    pub const fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy { .. } | Self::Warning { .. })
    }

    pub const fn provider_id(&self) -> &ProviderId {
        match self {
            Self::Healthy { provider, .. }
            | Self::Warning { provider, .. }
            | Self::Unhealthy { provider, .. }
            | Self::Unknown { provider, .. } => provider,
        }
    }

    pub const fn latency_ms(&self) -> Option<u64> {
        match self {
            Self::Healthy { latency_ms, .. } => Some(*latency_ms),
            Self::Warning { latency_ms, .. } => Some(*latency_ms),
            Self::Unhealthy { latency_ms, .. } => *latency_ms,
            Self::Unknown { .. } => None,
        }
    }

    pub fn last_error(&self) -> Option<&str> {
        match self {
            Self::Unhealthy { error, .. } => Some(error),
            Self::Unknown { reason, .. } => Some(reason),
            // `Warning` carries a soft signal (e.g. "Rate limited, but
            // credentials are valid") that is bubbled up as `warning`
            // on the wire, not as `error`. Returning `None` keeps the
            // legacy /health summary log clean: a warning should not
            // be reported as an error in operator dashboards.
            Self::Healthy { .. } | Self::Warning { .. } => None,
        }
    }
}

/// ---------------------------------------------------------------------------
/// Audit
/// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Success,
    Failure,
    RateLimited,
    Timeout,
}

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub request_id: RequestId,
    pub provider: ProviderId,
    pub model: ModelId,
    pub status: RequestStatus,
    pub usage: Option<TokenUsage>,
    pub latency_ms: u64,
    pub timestamp: DateTime<Utc>,
    /// Combo identifier if this request was part of a combo execution
    pub combo_id: Option<ComboId>,
    /// Step index within the combo (0-based) if applicable
    pub combo_step_index: Option<usize>,
    /// Effective configured connection used for this request, when known.
    pub connection_id: Option<ConnectionId>,
    /// Logical provider runtime identity, distinct from the adapter instance ID.
    pub provider_runtime_id: Option<ProviderId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageEntry {
    pub request_id: RequestId,
    pub provider: ProviderId,
    pub model: ModelId,
    pub status: RequestStatus,
    pub requested_tier: Option<String>,
    pub api_key_id: Option<ApiKeyId>,
    pub connection_id: Option<ConnectionId>,
    pub tokens_prompt: Option<u64>,
    pub tokens_completion: Option<u64>,
    pub tokens_cache_read: Option<u64>,
    pub tokens_cache_creation: Option<u64>,
    pub tokens_reasoning: Option<u64>,
    pub ttft_ms: Option<u64>,
    pub latency_ms: u64,
    pub cost_usd: Option<f64>,
    pub timestamp: DateTime<Utc>,
}

/// A quota/rate-limit value actually reported by an upstream provider.
/// This is deliberately separate from locally measured [`UsageEntry`] data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaObservation {
    /// Provider family and runtime instance are both retained: multiple configured
    /// runtimes of one family may report different limits.
    #[serde(rename = "provider_id", alias = "provider_kind")]
    pub provider_id: String,
    pub provider: ProviderId,
    pub connection_id: Option<ConnectionId>,
    pub metric: String,
    pub source: String,
    pub scope: Option<String>,
    pub window: Option<String>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
    /// Documented relative reset duration in milliseconds, anchored to `observed_at`.
    pub reset_after_milliseconds: Option<u64>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageFilters {
    pub provider: Option<ProviderId>,
    pub model: Option<ModelId>,
    pub api_key_id: Option<ApiKeyId>,
    pub connection_id: Option<ConnectionId>,
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub status: Option<RequestStatus>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Pagination {
    pub offset: u64,
    pub limit: u64,
}

impl Default for Pagination {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: Self::DEFAULT_LIMIT,
        }
    }
}

impl Pagination {
    pub const DEFAULT_LIMIT: u64 = 100;
    pub const MAX_LIMIT: u64 = 1000;

    pub fn clamped(self) -> Self {
        Self {
            offset: self.offset,
            limit: self.limit.min(Self::MAX_LIMIT),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageSummary {
    pub total_requests: u64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_creation_tokens: u64,
    pub total_reasoning_tokens: u64,
    pub avg_ttft_ms: Option<f64>,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CostBreakdown {
    pub total_cost_usd: f64,
    /// Number of matching usage records with a known estimated cost.
    pub known_cost_entries: u64,
    /// Number of matching usage records without a known estimated cost.
    pub unknown_cost_entries: u64,
    pub by_provider: HashMap<ProviderId, f64>,
    pub by_model: HashMap<ModelId, f64>,
    pub by_api_key: HashMap<ApiKeyId, f64>,
}

/// Aggregated usage and cost counters for a single quota time window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindowRollup {
    pub requests: u64,
    pub rate_limited_requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: f64,
    pub known_cost_entries: u64,
    pub unknown_cost_entries: u64,
    /// False when usage summary lookup failed for this window.
    pub usage_available: bool,
    /// False when rate-limit count lookup failed for this window.
    pub rate_limit_available: bool,
    /// False when cost lookup failed for this window.
    pub cost_available: bool,
}

impl Default for QuotaWindowRollup {
    fn default() -> Self {
        Self {
            requests: 0,
            rate_limited_requests: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: 0.0,
            known_cost_entries: 0,
            unknown_cost_entries: 0,
            usage_available: true,
            rate_limit_available: true,
            cost_available: true,
        }
    }
}

impl QuotaWindowRollup {
    /// Window representing a failed/unavailable backend lookup.
    pub fn unavailable() -> Self {
        Self {
            usage_available: false,
            rate_limit_available: false,
            cost_available: false,
            ..Self::default()
        }
    }

    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens
            + self.completion_tokens
            + self.cache_read_tokens
            + self.cache_creation_tokens
            + self.reasoning_tokens
    }
}

/// Aggregated usage and cost counters for one UTC day in the 7-day trend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaTrendPointRollup {
    pub date: String,
    pub requests: u64,
    pub rate_limited_requests: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub known_cost_entries: u64,
    pub unknown_cost_entries: u64,
    /// False when usage summary lookup failed for this day.
    pub usage_available: bool,
    /// False when rate-limit count lookup failed for this day.
    pub rate_limit_available: bool,
    /// False when cost lookup failed for this day.
    pub cost_available: bool,
}

impl QuotaTrendPointRollup {
    pub fn empty(date: String) -> Self {
        Self {
            date,
            requests: 0,
            rate_limited_requests: 0,
            total_tokens: 0,
            cost_usd: 0.0,
            known_cost_entries: 0,
            unknown_cost_entries: 0,
            usage_available: true,
            rate_limit_available: true,
            cost_available: true,
        }
    }

    pub fn unavailable(date: String) -> Self {
        Self {
            usage_available: false,
            rate_limit_available: false,
            cost_available: false,
            ..Self::empty(date)
        }
    }
}

/// Complete quota rollup for a single provider connection across all windows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectionQuotaRollup {
    pub all_time: QuotaWindowRollup,
    pub last_24h: QuotaWindowRollup,
    pub last_7d: QuotaWindowRollup,
    pub trend: Vec<QuotaTrendPointRollup>,
}

/// Batched quota rollup keyed by provider connection ID.
///
/// Connections with no recorded usage rows may be omitted from `by_connection`
/// and are treated as having zero usage across all windows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaRollup {
    pub by_connection: HashMap<ConnectionId, ConnectionQuotaRollup>,
}

// ============================================================================
// Circuit Breaker State — read-only snapshot for observability
// ============================================================================

/// Read-only snapshot of circuit breaker state for a provider.
/// Serialization-safe (no Instant, all timestamps are `DateTime<Utc>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitStateSnapshot {
    /// Number of consecutive failures recorded
    pub failures: u32,
    /// Whether the circuit is currently open (provider unavailable)
    pub is_open: bool,
    /// Last failure timestamp (UTC), or None if no failures
    pub last_failure: Option<DateTime<Utc>>,
    /// Cooldown expiry (UTC), or None if circuit is closed
    pub cooldown_until: Option<DateTime<Utc>>,
    /// Rate limit reset timestamp (Unix epoch seconds), or None if not rate-limited
    pub rate_limit_reset: Option<u64>,
}

// ============================================================================
// Policy — provider routing policies (DALLAY-774)
// ============================================================================

/// Stable identity of a provider target considered by routing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetRef(pub ProviderId);

/// The six explicit, configurable provider-routing policies.
///
/// Replaces the legacy `RoutingStrategy` enum. Each policy has deterministic
/// selection semantics, required evidence, and explicit fallback behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PolicyKind {
    /// First eligible candidate in legacy provider-registration order.
    Priority,
    /// Weighted random over eligible candidates by stable identity.
    Weighted,
    /// Round-robin rotation over eligible candidates.
    RoundRobin,
    /// Minimum raw p95 latency among comparable candidates.
    LeastLatency,
    /// Minimum projected request-cost upper bound in USD.
    LeastCost,
    /// Resolve deterministically to a concrete policy per request.
    Auto,
}

/// Why a policy fell back to a different concrete policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyFallbackReason {
    /// All latency values were unknown; fell back to priority.
    MetricUnavailable,
    /// No comparable signals available for auto resolution.
    NoComparableSignals,
    /// Request has spending budget and comparable USD cost exists.
    BudgetAware,
    /// Streaming request with comparable p95 latency available.
    StreamingLatencyProxy,
    /// Comparable p95 latency evidence available.
    LatencyEvidenceAvailable,
    /// Comparable projected cost evidence available.
    CostEvidenceAvailable,
    /// Weighted selection failed due to configuration error.
    WeightedConfigError,
    /// Values exist but cannot be compared (different currencies, different bases).
    IncompatibleBasis,
}

/// Result of one policy selection decision.
///
/// Contains the selected target, the requested policy, the effective concrete
/// policy (may differ for auto or fallback), and optional fallback reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicySelectionDecision {
    /// The selected target.
    pub selected_target: TargetRef,
    /// The policy requested by the operator.
    pub requested_policy: PolicyKind,
    /// The concrete policy that actually selected the target.
    pub effective_policy: PolicyKind,
    /// Why the effective policy differs from the requested policy.
    pub fallback_reason: Option<PolicyFallbackReason>,
}

// ============================================================================
// Combo — multi-step fallback chains
// ============================================================================

/// Strategy for executing combo steps (MVP: priority-based only)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComboStrategy {
    /// Execute steps in priority order (lower priority = attempted first)
    Priority,
}

/// A single step in a combo fallback chain
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboStep {
    /// The provider to use for this step
    pub provider_id: ProviderId,
    /// The model to request from the provider
    pub model: ModelId,
    /// Optional connection ID for connection-specific routing
    pub connection_id: Option<ConnectionId>,
    /// Priority order (1-255, lower = attempted first)
    pub priority: u8,
}

/// Validation errors for combo creation/update
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComboValidationError {
    /// Combo name is empty
    EmptyName,
    /// Combo name exceeds 100 characters
    NameTooLong,
    /// Combo has no steps
    EmptySteps,
    /// Combo has more than 10 steps
    TooManySteps,
    /// Two or more steps have the same priority
    DuplicatePriority { priority: u8 },
    /// Priority is outside valid range (1-255)
    InvalidPriority { priority: u8 },
}

impl std::fmt::Display for ComboValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "combo name cannot be empty"),
            Self::NameTooLong => write!(f, "combo name cannot exceed 100 characters"),
            Self::EmptySteps => write!(f, "combo must have at least one step"),
            Self::TooManySteps => write!(f, "combo cannot have more than 10 steps"),
            Self::DuplicatePriority { priority } => {
                write!(f, "duplicate priority value: {priority}")
            }
            Self::InvalidPriority { priority } => {
                write!(f, "priority must be between 1 and 255, got: {priority}")
            }
        }
    }
}

impl std::error::Error for ComboValidationError {}

// ============================================================================
// ComboAlias — virtual model (rook/*) mapping to a combo fallback chain
// ============================================================================

/// A virtual combo alias: `rook/coding` -> combo_id.
/// Separate from `ModelAlias` (alias -> canonical model). Exact match only,
/// namespace `rook/` reserved. Regex: `^rook/[a-z0-9][a-z0-9_-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboAlias {
    /// The virtual model name (e.g., "rook/coding")
    pub alias: ModelId,
    /// The combo to execute
    pub combo_id: ComboId,
    /// Creation timestamp
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl ComboAlias {
    pub fn new(alias: ModelId, combo_id: ComboId) -> Self {
        Self {
            alias,
            combo_id,
            created_at: chrono::Utc::now(),
        }
    }

    /// Validate alias shape without a regex dependency.
    pub fn validate_alias_format(alias: &str) -> Result<(), String> {
        const PREFIX: &str = "rook/";
        if !alias.starts_with(PREFIX) {
            return Err("alias must start with 'rook/'".to_string());
        }
        let rest = &alias[PREFIX.len()..];
        if rest.is_empty() {
            return Err("alias name after 'rook/' must not be empty".to_string());
        }
        if rest.len() > 64 {
            return Err("alias name after 'rook/' must be at most 64 chars".to_string());
        }
        let mut chars = rest.chars();
        let first = chars.next().unwrap();
        if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
            return Err("alias must match ^rook/[a-z0-9][a-z0-9_-]{0,63}$".to_string());
        }
        for c in rest.chars() {
            if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
                return Err("alias must match ^rook/[a-z0-9][a-z0-9_-]{0,63}$".to_string());
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        Self::validate_alias_format(self.alias.as_str())
    }
}

// ============================================================================
// ModelAlias — model alias mapping for stable model names
// ============================================================================

/// Model alias mapping — resolves friendly alias names to canonical model IDs
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAlias {
    /// The alias name (e.g., "gpt-4o-latest")
    pub alias: ModelId,
    /// The canonical model ID (e.g., "gpt-4o-2024-05-13")
    pub canonical: ModelId,
    /// Optional provider label for management and display; aliases remain globally unique.
    pub provider_id: Option<ProviderId>,
    /// Creation timestamp
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// A multi-step fallback chain aggregate
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Combo {
    /// Unique combo identifier
    pub id: ComboId,
    /// Human-readable name (unique, 1-100 chars)
    pub name: String,
    /// Execution strategy
    pub strategy: ComboStrategy,
    /// Ordered steps to try
    pub steps: Vec<ComboStep>,
    /// Creation timestamp
    pub created_at: DateTime<Utc>,
    /// Last update timestamp
    pub updated_at: DateTime<Utc>,
}

impl Combo {
    /// Create a new combo with the given parameters.
    /// Note: Call `validate()` to ensure the combo is valid before persisting.
    pub fn new(name: String, strategy: ComboStrategy, steps: Vec<ComboStep>) -> Self {
        let now = Utc::now();
        Self {
            id: ComboId::new(),
            name,
            strategy,
            steps,
            created_at: now,
            updated_at: now,
        }
    }

    /// Validate the combo according to business rules.
    pub fn validate(&self) -> Result<(), ComboValidationError> {
        // Name: 1-100 characters, non-empty
        if self.name.is_empty() {
            return Err(ComboValidationError::EmptyName);
        }
        if self.name.len() > 100 {
            return Err(ComboValidationError::NameTooLong);
        }

        // Steps: 1-10 items
        if self.steps.is_empty() {
            return Err(ComboValidationError::EmptySteps);
        }
        if self.steps.len() > 10 {
            return Err(ComboValidationError::TooManySteps);
        }

        // Priority: unique within combo, range 1-255
        let mut seen_priorities = std::collections::HashSet::new();
        for step in &self.steps {
            if step.priority == 0 {
                return Err(ComboValidationError::InvalidPriority { priority: 0 });
            }
            // Note: u8 max is 255, so no need to check upper bound
            if !seen_priorities.insert(step.priority) {
                return Err(ComboValidationError::DuplicatePriority {
                    priority: step.priority,
                });
            }
        }

        Ok(())
    }

    /// Returns steps sorted by priority ascending (lower priority = attempted first).
    pub fn sorted_steps(&self) -> Vec<&ComboStep> {
        let mut sorted: Vec<&ComboStep> = self.steps.iter().collect();
        sorted.sort_by_key(|s| s.priority);
        sorted
    }
}

impl AuditEntry {
    pub fn success(
        request_id: &RequestId,
        provider: &ProviderId,
        model: &ModelId,
        usage: Option<TokenUsage>,
        latency_ms: u64,
    ) -> Self {
        Self {
            request_id: request_id.clone(),
            provider: provider.clone(),
            model: model.clone(),
            status: RequestStatus::Success,
            usage,
            latency_ms,
            timestamp: Utc::now(),
            combo_id: None,
            combo_step_index: None,
            connection_id: None,
            provider_runtime_id: None,
        }
    }

    pub fn success_with_combo(
        request_id: &RequestId,
        provider: &ProviderId,
        model: &ModelId,
        usage: Option<TokenUsage>,
        latency_ms: u64,
        combo_id: Option<ComboId>,
        combo_step_index: Option<usize>,
    ) -> Self {
        Self {
            request_id: request_id.clone(),
            provider: provider.clone(),
            model: model.clone(),
            status: RequestStatus::Success,
            usage,
            latency_ms,
            timestamp: Utc::now(),
            combo_id,
            combo_step_index,
            connection_id: None,
            provider_runtime_id: None,
        }
    }

    pub fn failure(
        request_id: &RequestId,
        provider: &ProviderId,
        model: &ModelId,
        status: RequestStatus,
        latency_ms: u64,
    ) -> Self {
        Self {
            request_id: request_id.clone(),
            provider: provider.clone(),
            model: model.clone(),
            status,
            usage: None,
            latency_ms,
            timestamp: Utc::now(),
            combo_id: None,
            combo_step_index: None,
            connection_id: None,
            provider_runtime_id: None,
        }
    }

    pub fn failure_with_combo(
        request_id: &RequestId,
        provider: &ProviderId,
        model: &ModelId,
        status: RequestStatus,
        latency_ms: u64,
        combo_id: Option<ComboId>,
        combo_step_index: Option<usize>,
    ) -> Self {
        Self {
            request_id: request_id.clone(),
            provider: provider.clone(),
            model: model.clone(),
            status,
            usage: None,
            latency_ms,
            timestamp: Utc::now(),
            combo_id,
            combo_step_index,
            connection_id: None,
            provider_runtime_id: None,
        }
    }
}

#[cfg(test)]
mod usage_domain_tests {
    use super::*;

    #[test]
    fn pagination_defaults_to_100_and_clamps_to_1000() {
        let default_pagination = Pagination::default();
        assert_eq!(default_pagination.offset, 0);
        assert_eq!(default_pagination.limit, 100);

        let clamped = Pagination {
            offset: 25,
            limit: 5000,
        }
        .clamped();
        assert_eq!(clamped.offset, 25);
        assert_eq!(clamped.limit, 1000);
    }

    #[test]
    fn usage_entry_serializes_nullable_dimensions_and_identifiers() {
        let entry = UsageEntry {
            request_id: RequestId::new(),
            provider: ProviderId::new("openai"),
            model: ModelId::new("gpt-4o"),
            status: RequestStatus::Success,
            requested_tier: Some("premium".to_string()),
            api_key_id: Some(ApiKeyId::new("key_abc123")),
            connection_id: Some(ConnectionId::new()),
            tokens_prompt: Some(10),
            tokens_completion: Some(20),
            tokens_cache_read: None,
            tokens_cache_creation: Some(5),
            tokens_reasoning: None,
            ttft_ms: Some(150),
            latency_ms: 250,
            cost_usd: Some(0.001),
            timestamp: Utc::now(),
        };

        let value = serde_json::to_value(&entry).expect("serialize usage entry");

        assert_eq!(value["provider"], "openai");
        assert_eq!(value["model"], "gpt-4o");
        assert_eq!(value["status"], "success");
        assert_eq!(value["api_key_id"], "key_abc123");
        assert!(value["tokens_cache_read"].is_null());
        assert_eq!(value["tokens_cache_creation"], 5);
        assert!(value["tokens_reasoning"].is_null());
    }
}

#[cfg(test)]
mod token_usage_tests {
    use super::*;

    #[test]
    fn token_usage_serializes_optional_cache_and_reasoning_dimensions() {
        let usage = TokenUsage {
            prompt_tokens: 10,
            completion_tokens: 20,
            total_tokens: 30,
            cache_read_tokens: Some(4),
            cache_creation_tokens: None,
            reasoning_tokens: Some(6),
            estimated_cost_usd: Some(0.00042),
        };

        let value = serde_json::to_value(&usage).expect("serialize token usage");

        assert_eq!(value["cache_read_tokens"], 4);
        assert!(value["cache_creation_tokens"].is_null());
        assert_eq!(value["reasoning_tokens"], 6);
    }
}

#[cfg(test)]
mod message_content_tests {
    use super::*;

    #[test]
    fn as_text_returns_inner_string() {
        let content = MessageContent::Text("hello".to_string());
        assert_eq!(content.as_text(), "hello");
    }

    #[test]
    fn into_text_consumes_and_returns_string() {
        let content = MessageContent::Text("world".to_string());
        assert_eq!(content.into_text(), "world");
    }

    #[test]
    fn from_string_constructs_text_variant() {
        let content = MessageContent::from("test".to_string());
        assert_eq!(content, MessageContent::Text("test".to_string()));
    }

    #[test]
    fn serde_round_trips_message_as_plain_string() {
        // {"role":"user","content":"hi"} must round-trip to MessageContent::Text("hi")
        let json = r#"{"role":"user","content":"hi"}"#;
        let msg: Message = serde_json::from_str(json).expect("deserialize");
        assert_eq!(msg.role, Role::User);
        assert_eq!(msg.content, MessageContent::Text("hi".to_string()));

        let serialized = serde_json::to_string(&msg).expect("serialize");
        assert!(serialized.contains(r#""content":"hi""#));
    }
}

// ============================================================================
// Cache Statistics
// ============================================================================

/// Statistics snapshot for cache operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: u64,
    pub max_entries: u64,
    /// Token cache (Layer 2) metrics — provider-side token caching.
    #[serde(default, skip_serializing_if = "TokenCacheStats::is_zero")]
    pub token_cache: TokenCacheStats,
}

/// Token cache statistics for provider-side token caching (Layer 2).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub tokens_saved: u64,
    pub estimated_cost_saved_usd: f64,
}

impl TokenCacheStats {
    /// Returns true if all fields are zero (used for skip_serializing_if).
    pub fn is_zero(&self) -> bool {
        self.hits == 0
            && self.misses == 0
            && self.tokens_saved == 0
            && self.estimated_cost_saved_usd == 0.0
    }
}

/// A cached signature entry returned by inspection endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureEntry {
    /// SHA-256 signature (64 hex characters)
    pub signature: String,
    pub request_id: RequestId,
    pub model: ModelId,
    pub provider: ProviderId,
    /// When this entry was first cached
    pub cached_at: DateTime<Utc>,
    /// When this entry was last accessed
    pub last_accessed: DateTime<Utc>,
    /// Metadata derived from the original request
    pub request_metadata: SignatureRequestMetadata,
}

/// Request metadata derived from a cached completion request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureRequestMetadata {
    pub message_count: usize,
    pub has_tools: bool,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

impl CacheStats {
    /// Calculate hit rate as hits / (hits + misses)
    /// Returns 0.0 if no requests have been made
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Calculate cache utilization as entries / max_entries
    /// Returns None if max_entries is 0 (unlimited)
    pub fn utilization(&self) -> Option<f64> {
        if self.max_entries == 0 {
            None
        } else {
            Some(self.entries as f64 / self.max_entries as f64)
        }
    }
}

#[cfg(test)]
mod combo_tests {
    use super::*;

    #[test]
    fn combo_new_generates_id_and_timestamps() {
        let combo = Combo::new(
            "test-combo".to_string(),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );
        assert_eq!(combo.name, "test-combo");
        assert_eq!(combo.strategy, ComboStrategy::Priority);
        assert_eq!(combo.steps.len(), 1);
        assert!(combo.created_at <= Utc::now());
        assert!(combo.updated_at <= Utc::now());
    }

    #[test]
    fn combo_validate_rejects_empty_name() {
        let combo = Combo::new(
            String::new(),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );
        assert_eq!(combo.validate(), Err(ComboValidationError::EmptyName));
    }

    #[test]
    fn combo_validate_rejects_name_too_long() {
        let long_name = "a".repeat(101);
        let combo = Combo::new(
            long_name,
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );
        assert_eq!(combo.validate(), Err(ComboValidationError::NameTooLong));
    }

    #[test]
    fn combo_validate_accepts_name_at_max_length() {
        let max_name = "a".repeat(100);
        let combo = Combo::new(
            max_name,
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );
        assert!(combo.validate().is_ok());
    }

    #[test]
    fn combo_validate_rejects_empty_steps() {
        let combo = Combo::new("test".to_string(), ComboStrategy::Priority, vec![]);
        assert_eq!(combo.validate(), Err(ComboValidationError::EmptySteps));
    }

    #[test]
    fn combo_validate_rejects_too_many_steps() {
        let steps: Vec<ComboStep> = (1..=11)
            .map(|i| ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: i as u8,
            })
            .collect();
        let combo = Combo::new("test".to_string(), ComboStrategy::Priority, steps);
        assert_eq!(combo.validate(), Err(ComboValidationError::TooManySteps));
    }

    #[test]
    fn combo_validate_accepts_10_steps() {
        let steps: Vec<ComboStep> = (1..=10)
            .map(|i| ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: i as u8,
            })
            .collect();
        let combo = Combo::new("test".to_string(), ComboStrategy::Priority, steps);
        assert!(combo.validate().is_ok());
    }

    #[test]
    fn combo_validate_rejects_duplicate_priority() {
        let steps = vec![
            ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            },
            ComboStep {
                provider_id: ProviderId::new("anthropic"),
                model: ModelId::new("claude-opus-4"),
                connection_id: None,
                priority: 1,
            },
        ];
        let combo = Combo::new("test".to_string(), ComboStrategy::Priority, steps);
        assert_eq!(
            combo.validate(),
            Err(ComboValidationError::DuplicatePriority { priority: 1 })
        );
    }

    #[test]
    fn combo_validate_rejects_priority_zero() {
        let combo = Combo::new(
            "test".to_string(),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 0,
            }],
        );
        assert_eq!(
            combo.validate(),
            Err(ComboValidationError::InvalidPriority { priority: 0 })
        );
    }

    #[test]
    fn combo_validate_accepts_priority_255() {
        let combo = Combo::new(
            "test".to_string(),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 255,
            }],
        );
        assert!(combo.validate().is_ok());
    }

    #[test]
    fn combo_sorted_steps_returns_ascending_priority() {
        let combo = Combo::new(
            "test".to_string(),
            ComboStrategy::Priority,
            vec![
                ComboStep {
                    provider_id: ProviderId::new("ollama"),
                    model: ModelId::new("llama3.1:70b"),
                    connection_id: None,
                    priority: 3,
                },
                ComboStep {
                    provider_id: ProviderId::new("openai"),
                    model: ModelId::new("gpt-4o"),
                    connection_id: None,
                    priority: 1,
                },
                ComboStep {
                    provider_id: ProviderId::new("anthropic"),
                    model: ModelId::new("claude-opus-4"),
                    connection_id: None,
                    priority: 2,
                },
            ],
        );

        let sorted = combo.sorted_steps();
        assert_eq!(sorted.len(), 3);
        assert_eq!(sorted[0].priority, 1);
        assert_eq!(sorted[0].provider_id, ProviderId::new("openai"));
        assert_eq!(sorted[1].priority, 2);
        assert_eq!(sorted[1].provider_id, ProviderId::new("anthropic"));
        assert_eq!(sorted[2].priority, 3);
        assert_eq!(sorted[2].provider_id, ProviderId::new("ollama"));
    }

    #[test]
    fn combo_validation_error_display() {
        assert_eq!(
            ComboValidationError::EmptyName.to_string(),
            "combo name cannot be empty"
        );
        assert_eq!(
            ComboValidationError::NameTooLong.to_string(),
            "combo name cannot exceed 100 characters"
        );
        assert_eq!(
            ComboValidationError::EmptySteps.to_string(),
            "combo must have at least one step"
        );
        assert_eq!(
            ComboValidationError::TooManySteps.to_string(),
            "combo cannot have more than 10 steps"
        );
        assert_eq!(
            ComboValidationError::DuplicatePriority { priority: 5 }.to_string(),
            "duplicate priority value: 5"
        );
        assert_eq!(
            ComboValidationError::InvalidPriority { priority: 0 }.to_string(),
            "priority must be between 1 and 255, got: 0"
        );
    }

    #[test]
    fn combo_strategy_serializes_as_lowercase() {
        let json = serde_json::to_string(&ComboStrategy::Priority).expect("serialize");
        assert_eq!(json, r#""priority""#);
    }

    #[test]
    fn combo_strategy_deserializes_from_lowercase() {
        let strategy: ComboStrategy = serde_json::from_str(r#""priority""#).expect("deserialize");
        assert_eq!(strategy, ComboStrategy::Priority);
    }
}

#[cfg(test)]
mod cache_key_tests {
    use super::*;

    fn make_request() -> CompletionRequest {
        CompletionRequest {
            id: RequestId::new(),
            model: ModelId::new("gpt-4o"),
            messages: vec![Message {
                tool_calls: vec![],
                role: Role::User,
                content: MessageContent::Text("hello".to_string()),
            }],
            stream: false,
            max_tokens: Some(100),
            temperature: Some(0.7),
            tools: None,
            tool_choice: None,
            metadata: RequestMetadata {
                origin: "test".to_string(),
                cacheable: true,
                priority: 1,
                api_key_id: None,
                requested_tier: None,
                combo_id: None,
            },
            restrictions: ApiKeyRestrictions::default(),
        }
    }

    #[test]
    fn cache_key_determinism() {
        let req = make_request();
        let signatures: Vec<String> = (0..100).map(|_| req.cache_key().signature).collect();

        // All signatures should be identical
        let first = &signatures[0];
        assert!(signatures.iter().all(|s| s == first));
    }

    #[test]
    fn cache_key_excludes_ephemeral_fields() {
        let mut req1 = make_request();
        let mut req2 = make_request();

        // Changing id, stream, metadata should NOT change signature
        req1.id = RequestId::new();
        req2.id = RequestId::new();
        req1.stream = false;
        req2.stream = true;
        req1.metadata.origin = "origin1".to_string();
        req2.metadata.origin = "origin2".to_string();

        assert_eq!(req1.cache_key().signature, req2.cache_key().signature);
    }

    #[test]
    fn cache_key_isolates_authenticated_api_keys() {
        let mut req1 = make_request();
        let mut req2 = make_request();
        req1.metadata.api_key_id = Some(ApiKeyId::new("client-a"));
        req2.metadata.api_key_id = Some(ApiKeyId::new("client-b"));

        assert_ne!(req1.cache_key().signature, req2.cache_key().signature);
    }

    #[test]
    fn cache_key_includes_semantic_fields() {
        let req1 = make_request();
        let mut req2 = make_request();

        // Changing model should change signature
        req2.model = ModelId::new("claude-opus-4");
        assert_ne!(req1.cache_key().signature, req2.cache_key().signature);

        // Changing messages should change signature
        let mut req3 = make_request();
        req3.messages = vec![Message {
            tool_calls: vec![],
            role: Role::User,
            content: MessageContent::Text("goodbye".to_string()),
        }];
        assert_ne!(req1.cache_key().signature, req3.cache_key().signature);
    }

    #[test]
    fn cache_key_signature_is_64_hex_chars() {
        let req = make_request();
        let key = req.cache_key();

        assert_eq!(key.signature.len(), 64);
        assert!(key.signature.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn cache_key_display_shows_first_8_chars() {
        let key = CacheKey::test_key(
            RequestId::new(),
            "abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890".to_string(),
        );
        let display = format!("{}", key);
        assert!(display.contains("abcdef12"));
    }
}

#[cfg(test)]
mod cache_stats_tests {
    use super::*;

    #[test]
    fn hit_rate_with_zero_requests() {
        let stats = CacheStats {
            hits: 0,
            misses: 0,
            evictions: 0,
            entries: 0,
            max_entries: 100,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.hit_rate(), 0.0);
    }

    #[test]
    fn hit_rate_with_only_hits() {
        let stats = CacheStats {
            hits: 10,
            misses: 0,
            evictions: 0,
            entries: 5,
            max_entries: 100,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.hit_rate(), 1.0);
    }

    #[test]
    fn hit_rate_with_mixed_hits_and_misses() {
        let stats = CacheStats {
            hits: 7,
            misses: 3,
            evictions: 0,
            entries: 5,
            max_entries: 100,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.hit_rate(), 0.7);
    }

    #[test]
    fn utilization_with_no_limit() {
        let stats = CacheStats {
            hits: 10,
            misses: 5,
            evictions: 0,
            entries: 50,
            max_entries: 0,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.utilization(), None);
    }

    #[test]
    fn utilization_with_limit() {
        let stats = CacheStats {
            hits: 10,
            misses: 5,
            evictions: 0,
            entries: 50,
            max_entries: 100,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.utilization(), Some(0.5));
    }

    #[test]
    fn utilization_at_capacity() {
        let stats = CacheStats {
            hits: 10,
            misses: 5,
            evictions: 2,
            entries: 100,
            max_entries: 100,
            token_cache: TokenCacheStats::default(),
        };
        assert_eq!(stats.utilization(), Some(1.0));
    }
}

#[cfg(test)]
mod health_status_tests {
    use super::*;
    use shared_kernel::ProviderId;

    fn pid() -> ProviderId {
        ProviderId::new("openai-primary")
    }

    #[test]
    fn healthy_is_healthy_and_has_no_error() {
        let s = HealthStatus::Healthy {
            provider: pid(),
            latency_ms: 42,
        };
        assert!(s.is_healthy());
        assert_eq!(s.last_error(), None);
        assert_eq!(s.latency_ms(), Some(42));
        assert_eq!(s.provider_id().as_str(), "openai-primary");
    }

    #[test]
    fn warning_is_healthy_and_has_no_error() {
        let s = HealthStatus::Warning {
            provider: pid(),
            latency_ms: 50,
            reason: "Rate limited, but credentials are valid".to_string(),
        };
        // Warning is "valid but flagged" — credentials are accepted.
        assert!(s.is_healthy(), "Warning should be considered healthy");
        // The warning text is surfaced via TestConnectionResult.warning,
        // not via last_error(), so the /health summary stays clean.
        assert_eq!(s.last_error(), None);
        assert_eq!(s.latency_ms(), Some(50));
        assert_eq!(s.provider_id().as_str(), "openai-primary");
    }

    #[test]
    fn unhealthy_is_not_healthy_and_surfaces_error() {
        let s = HealthStatus::Unhealthy {
            provider: pid(),
            latency_ms: None,
            error: "auth rejected: HTTP 401".to_string(),
        };
        assert!(!s.is_healthy());
        assert_eq!(s.last_error(), Some("auth rejected: HTTP 401"));
        assert_eq!(s.latency_ms(), None);
    }

    #[test]
    fn unknown_is_not_healthy_and_surfaces_reason() {
        let s = HealthStatus::Unknown {
            provider: pid(),
            reason: "health_check_not_supported".to_string(),
        };
        assert!(!s.is_healthy());
        assert_eq!(s.last_error(), Some("health_check_not_supported"));
        assert_eq!(s.latency_ms(), None);
    }
}
