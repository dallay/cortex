// config — load and validate RookConfig from TOML

use rook_core::ApiKeyTier;
use rook_usecases::PricingConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Name of the per-user directory that holds Cortex configuration and state.
pub const CORTEX_HOME_DIR: &str = ".cortex";

/// Product directory for Rook inside the Cortex home.
pub const ROOK_HOME_DIR: &str = "rook";

const DEFAULT_CONFIG_TOML: &str = r#"
[server]
host = "127.0.0.1"
port = 3773

[routing]
strategy = "priority"

[cache]
enabled = true
ttl_secs = 300
"#;

/// Resolve `~/.cortex`, the shared base for every Cortex product.
///
/// Uses the operating system home directory instead of the platform
/// configuration directory, so macOS, Linux and Windows agree on one layout.
pub fn cortex_home_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(CORTEX_HOME_DIR)
}

/// Default configuration file: `~/.cortex/rook/config.toml`.
///
/// `ROOK_CONFIG` still takes precedence; this is only the fallback.
pub fn default_config_path() -> PathBuf {
    cortex_home_dir().join(ROOK_HOME_DIR).join("config.toml")
}

/// Root configuration for rook
#[derive(Debug, Clone, Deserialize)]
pub struct RookConfig {
    /// Declarative provider/model metadata; optional connection-scoped overrides.
    #[serde(default)]
    pub model_catalog: Vec<rook_core::ModelDeclaration>,
    pub server: ServerConfig,
    pub routing: RoutingConfig,
    pub cache: CacheConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub provider_crud: ProviderCrudConfig,
    #[serde(default)]
    pub rate_limiting: RateLimiterConfig,
    #[serde(default)]
    pub usage: UsageConfig,
    #[serde(default)]
    pub pricing: PricingConfig,
    /// Combo (multi-step fallback chain) definitions
    #[serde(default)]
    pub combos: Vec<ComboConfig>,
    /// Model aliases configuration
    #[serde(default)]
    pub model_aliases: ModelAliasesConfig,
    /// Telemetry configuration
    #[serde(default)]
    pub telemetry: TelemetryConfig,
    /// Administrative SSRF exceptions for configurable OpenAI-compatible endpoints.
    #[serde(default)]
    pub provider_endpoint_policy: rook_core::EndpointPolicyConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DatabaseConfig {
    #[serde(rename = "db_path")]
    pub db_path: String,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            db_path: "~/.cortex/rook/rook.db".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AuthConfig {
    #[serde(default)]
    pub api_keys: ApiKeysAuthConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiKeysAuthConfig {
    pub enabled: bool,
    #[serde(default = "default_allow_env_fallback")]
    pub allow_env_fallback: bool,
}

impl Default for ApiKeysAuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_env_fallback: false,
        }
    }
}

const fn default_allow_env_fallback() -> bool {
    false
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelAliasesConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_seed: bool,
}

impl Default for ModelAliasesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_seed: true,
        }
    }
}

impl From<ModelAliasesConfig> for rook_usecases::route_request::ModelAliasesConfig {
    fn from(cfg: ModelAliasesConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            auto_seed: cfg.auto_seed,
        }
    }
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelemetryConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_telemetry_max_observations")]
    pub max_observations: usize,
    #[serde(default = "default_telemetry_max_age_seconds")]
    pub max_age_seconds: u64,
    #[serde(default = "default_telemetry_cleanup_interval_seconds")]
    pub cleanup_interval_seconds: u64,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_observations: default_telemetry_max_observations(),
            max_age_seconds: default_telemetry_max_age_seconds(),
            cleanup_interval_seconds: default_telemetry_cleanup_interval_seconds(),
        }
    }
}

const fn default_telemetry_max_observations() -> usize {
    1000
}

const fn default_telemetry_max_age_seconds() -> u64 {
    3600
}

const fn default_telemetry_cleanup_interval_seconds() -> u64 {
    60
}

impl From<TelemetryConfig> for observability::TelemetryConfig {
    fn from(cfg: TelemetryConfig) -> Self {
        use std::time::Duration;
        Self {
            max_observations: cfg.max_observations,
            max_age: Duration::from_secs(cfg.max_age_seconds),
            cleanup_interval: Duration::from_secs(cfg.cleanup_interval_seconds),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderCrudConfig {
    #[serde(default = "default_provider_crud_enabled")]
    pub enabled: bool,
}

impl Default for ProviderCrudConfig {
    fn default() -> Self {
        Self {
            enabled: default_provider_crud_enabled(),
        }
    }
}

const fn default_provider_crud_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct UsageConfig {
    #[serde(default = "default_usage_retention_days")]
    pub retention_days: u32,
    #[serde(default = "default_usage_sweep_interval_hours")]
    pub sweep_interval_hours: u32,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            retention_days: default_usage_retention_days(),
            sweep_interval_hours: default_usage_sweep_interval_hours(),
        }
    }
}

const fn default_usage_retention_days() -> u32 {
    90
}

const fn default_usage_sweep_interval_hours() -> u32 {
    6
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// Optional overrides for local-only Codex browser login.
    pub codex_accounts: Option<CodexAccountsConfig>,
    /// Sign in with ChatGPT registrations for a private self-hosted runtime
    /// (ADR-0002). Present only when explicitly configured.
    #[serde(default)]
    pub siwc: Option<SiwcConfig>,
    /// Background health check interval in seconds (default: 30)
    #[serde(default = "default_health_check_interval_secs")]
    pub health_check_interval_secs: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexAccountsConfig {
    /// Retained for compatibility with existing configs; linking is enabled automatically on supported local hosts.
    #[serde(default = "default_codex_enabled")]
    pub enabled: bool,
    #[serde(default = "default_codex_client_id")]
    pub client_id: String,
    #[serde(default)]
    pub state_dir: Option<std::path::PathBuf>,
}

/// Explicit opt-in for Sign in with ChatGPT. Unix only.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiwcConfig {
    /// Absolute, owner-only (0700) directory holding the encrypted SIWC
    /// state. Never shared between Rook processes.
    pub state_dir: std::path::PathBuf,
}

const fn default_codex_enabled() -> bool {
    true
}

pub fn default_codex_client_id() -> String {
    "app_EMoamEEZ73f0CkXaXp7hrann".into()
}

const fn default_health_check_interval_secs() -> u64 {
    30
}

/// Configuration for a single step in a combo fallback chain
#[derive(Debug, Clone, Deserialize)]
pub struct ComboStepConfig {
    /// Provider ID to use for this step
    pub provider_id: String,
    /// Model to request from the provider
    pub model: String,
    /// Priority order (lower = attempted first, 1-255)
    pub priority: u8,
}

/// Configuration for a combo (multi-step fallback chain)
#[derive(Debug, Clone, Deserialize)]
pub struct ComboConfig {
    /// Unique combo ID (used for X-Rook-Combo header reference)
    pub id: String,
    /// Human-readable name
    pub name: String,
    /// Execution strategy (currently only "priority" supported)
    #[serde(default = "default_combo_strategy")]
    pub strategy: String,
    /// Ordered steps to try in fallback order
    pub steps: Vec<ComboStepConfig>,
}

fn default_combo_strategy() -> String {
    "priority".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct RoutingConfig {
    pub strategy: StrategyConfig,
    /// Default combo UUID used only without an X-Rook-Combo header or rook/* alias.
    #[serde(default)]
    pub default_combo: Option<String>,
    /// Identity-keyed weights for the `weighted` policy.
    /// Maps target IDs (provider connection IDs) to nonnegative finite weights.
    #[serde(default)]
    pub weights: std::collections::HashMap<String, f64>,
}

impl RoutingConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (target, weight) in &self.weights {
            if target.trim().is_empty() {
                return Err("routing weight target key must not be empty".to_string());
            }
            if !weight.is_finite() || *weight < 0.0 {
                return Err(format!(
                    "routing weight for target '{target}' must be finite and non-negative"
                ));
            }
        }
        if matches!(self.strategy, StrategyConfig::Weighted)
            && self.weights.values().sum::<f64>().is_infinite()
        {
            return Err("routing.weights total must be finite".to_string());
        }
        if matches!(self.strategy, StrategyConfig::Weighted)
            && !self.weights.values().any(|weight| *weight > 0.0)
        {
            return Err(
                "routing.weights must contain at least one positive weight when strategy is weighted"
                    .to_string(),
            );
        }
        Ok(())
    }

    pub fn weights_by_provider(&self) -> HashMap<shared_kernel::ProviderId, f64> {
        self.weights
            .iter()
            .map(|(target, weight)| (shared_kernel::ProviderId::new(target), *weight))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StrategyConfig {
    Priority,
    RoundRobin,
    Weighted,
    LeastLatency,
    LeastCost,
    Auto,
}

impl From<StrategyConfig> for rook_core::PolicyKind {
    fn from(s: StrategyConfig) -> Self {
        match s {
            StrategyConfig::Priority => Self::Priority,
            StrategyConfig::RoundRobin => Self::RoundRobin,
            StrategyConfig::Weighted => Self::Weighted,
            StrategyConfig::LeastLatency => Self::LeastLatency,
            StrategyConfig::LeastCost => Self::LeastCost,
            StrategyConfig::Auto => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CacheConfig {
    pub enabled: bool,
    #[serde(rename = "ttl_secs")]
    pub ttl_secs: u64,
    #[serde(default)]
    pub max_entries: Option<usize>,
    /// Layer 1: signature-based request deduplication.
    #[serde(default)]
    pub signature_cache: SignatureCacheConfig,
    /// Unsupported legacy settings, accepted only for configuration compatibility.
    #[serde(default)]
    pub token_cache: TokenCacheConfig,
}

/// Configuration for Layer 1 signature cache (request deduplication).
#[derive(Debug, Clone, Deserialize)]
pub struct SignatureCacheConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Enable GET /api/cache/signatures and GET /api/cache/signature/:sig endpoints.
    #[serde(default = "default_true")]
    pub inspection_endpoints: bool,
}

/// Unsupported provider-side token-cache settings. Explicit keys emit startup warnings.
#[derive(Debug, Clone, Deserialize)]
pub struct TokenCacheConfig {
    /// Legacy mode, accepted for compatibility but unsupported at runtime.
    #[serde(default = "default_cache_mode")]
    pub mode: CacheMode,
    /// Legacy provider list, accepted for compatibility but unsupported at runtime.
    #[serde(default)]
    pub providers: Vec<String>,
}

/// Legacy token-cache modes; none currently controls cache-control injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheMode {
    /// Inject cache-control only for known supporting providers (Anthropic, DeepSeek, Qwen, ZAI).
    Auto,
    /// Always inject cache-control header regardless of provider.
    Always,
    /// Never inject cache-control header (token caching disabled).
    Never,
}

impl Default for SignatureCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            inspection_endpoints: true,
        }
    }
}

impl Default for TokenCacheConfig {
    fn default() -> Self {
        Self {
            mode: CacheMode::Never,
            providers: Vec::new(),
        }
    }
}

const fn default_cache_mode() -> CacheMode {
    CacheMode::Never
}

impl CacheConfig {
    pub const fn ttl(&self) -> Duration {
        Duration::from_secs(self.ttl_secs)
    }

    /// Validate cache configuration at startup
    pub fn validate(&self) -> Result<(), String> {
        // Reject TTL > 24 hours (86400 seconds)
        if self.ttl_secs > 86400 {
            return Err(format!(
                "cache.ttl_secs ({}) exceeds 24h maximum (86400)",
                self.ttl_secs
            ));
        }

        // Reject max_entries = Some(0)
        if self.max_entries == Some(0) {
            return Err(
                "cache.max_entries must be greater than 0 or None for unlimited".to_string(),
            );
        }

        // Validate signature_cache (currently just structural checks)
        if !self.signature_cache.enabled && self.signature_cache.inspection_endpoints {
            tracing::warn!(
                "cache.signature_cache settings are compatibility-only and have no runtime effect; \
                 cache.enabled controls response caching and cache inspection"
            );
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RateLimiterConfig {
    #[serde(default = "default_rate_limiting_enabled")]
    pub enabled: bool,
    #[serde(default = "default_tier")]
    pub default_tier: ApiKeyTier,
    #[serde(default)]
    pub tiers: HashMap<ApiKeyTier, TierConfig>,
    #[serde(default)]
    pub ip_limits: IpRateLimitConfig,
}

impl Default for RateLimiterConfig {
    fn default() -> Self {
        let mut tiers = HashMap::new();
        // Default values match the original hardcoded tier_params for backward compatibility
        tiers.insert(
            ApiKeyTier::Free,
            TierConfig {
                requests_per_minute: 100, // 100 capacity, ~1.67/s refill (original: 100 cap, 10/s)
                requests_per_day: Some(1000),
            },
        );
        tiers.insert(
            ApiKeyTier::Pro,
            TierConfig {
                requests_per_minute: 1000, // 1000 capacity, ~16.67/s refill (original: 1000 cap, 100/s)
                requests_per_day: Some(100000),
            },
        );
        tiers.insert(
            ApiKeyTier::Enterprise,
            TierConfig {
                requests_per_minute: 10000, // 10000 capacity, ~166.67/s refill (original: 10000 cap, 1000/s)
                requests_per_day: Some(10000000),
            },
        );
        Self {
            enabled: false,
            default_tier: ApiKeyTier::Free,
            tiers,
            ip_limits: IpRateLimitConfig::default(),
        }
    }
}

const fn default_rate_limiting_enabled() -> bool {
    false
}

const fn default_tier() -> ApiKeyTier {
    ApiKeyTier::Free
}

#[derive(Debug, Clone, Deserialize)]
pub struct TierConfig {
    pub requests_per_minute: u32,
    pub requests_per_day: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IpRateLimitConfig {
    #[serde(default = "default_ip_requests_per_minute")]
    pub requests_per_minute: u32,
}

impl Default for IpRateLimitConfig {
    fn default() -> Self {
        Self {
            requests_per_minute: default_ip_requests_per_minute(),
        }
    }
}

const fn default_ip_requests_per_minute() -> u32 {
    30
}

/// Sanitized, read-only snapshot of active runtime configuration safe to expose
/// to authenticated administrators. Contains no secrets, credentials, or file paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeSettingsSnapshot {
    pub server: ServerSettingsSnapshot,
    pub routing: RoutingSettingsSnapshot,
    pub cache: CacheSettingsSnapshot,
    pub telemetry: ToggleSettingsSnapshot,
    pub rate_limiting: ToggleSettingsSnapshot,
    pub auth: AuthSettingsSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerSettingsSnapshot {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutingSettingsSnapshot {
    pub strategy: StrategyConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CacheSettingsSnapshot {
    pub enabled: bool,
    pub ttl_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToggleSettingsSnapshot {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthSettingsSnapshot {
    pub api_keys: ToggleSettingsSnapshot,
}

impl From<&RookConfig> for RuntimeSettingsSnapshot {
    fn from(config: &RookConfig) -> Self {
        Self {
            server: ServerSettingsSnapshot {
                host: config.server.host.clone(),
                port: config.server.port,
            },
            routing: RoutingSettingsSnapshot {
                strategy: config.routing.strategy,
            },
            cache: CacheSettingsSnapshot {
                enabled: config.cache.enabled,
                ttl_secs: config.cache.ttl_secs,
            },
            telemetry: ToggleSettingsSnapshot {
                enabled: config.telemetry.enabled,
            },
            rate_limiting: ToggleSettingsSnapshot {
                enabled: config.rate_limiting.enabled,
            },
            auth: AuthSettingsSnapshot {
                api_keys: ToggleSettingsSnapshot {
                    enabled: config.auth.api_keys.enabled,
                },
            },
        }
    }
}

impl RookConfig {
    /// Load config from a TOML file, expanding ~ in paths.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        Self::load_file(open_config_file(path)?)
    }

    /// Load config from a TOML file, or use built-in defaults if it is absent.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        let file = match open_config_file(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(
                    config_path = %path.display(),
                    "configuration file not found; using built-in defaults"
                );
                return Self::parse(DEFAULT_CONFIG_TOML);
            }
            Err(error) => return Err(error.into()),
        };

        Self::load_file(file)
    }

    fn load_file(file: std::fs::File) -> anyhow::Result<Self> {
        const MAX_CONFIG_SIZE_BYTES: u64 = 10 * 1024 * 1024;
        const SIZE_ERROR: &str = "configuration file exceeds maximum allowed size of 10 MiB";
        anyhow::ensure!(file.metadata()?.len() <= MAX_CONFIG_SIZE_BYTES, SIZE_ERROR);
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_SIZE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() as u64 <= MAX_CONFIG_SIZE_BYTES, SIZE_ERROR);
        let content = String::from_utf8(bytes).map_err(|error| error.utf8_error())?;
        Self::parse(&content)
    }

    pub fn parse(content: &str) -> anyhow::Result<Self> {
        let value: toml::Value = toml::from_str(content)?;
        let unsupported_token_cache_keys = ["mode", "providers"].map(|key| {
            value
                .get("cache")
                .and_then(|cache| cache.get("token_cache"))
                .and_then(|token_cache| token_cache.get(key))
                .is_some()
        });
        let mut config: Self = value.try_into()?;
        for (key, present) in ["mode", "providers"]
            .into_iter()
            .zip(unsupported_token_cache_keys)
        {
            if present {
                tracing::warn!(
                    key = %format!("cache.token_cache.{key}"),
                    "unsupported setting; remove this key from configuration; provider token-cache injection is not implemented; response caching is unaffected"
                );
            }
        }

        if config.database.db_path.starts_with('~') {
            let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home dir"))?;
            config.database.db_path = config
                .database
                .db_path
                .replace('~', home.to_str().unwrap_or(""));
        }

        config
            .routing
            .validate()
            .map_err(|error| anyhow::anyhow!("invalid routing config: {error}"))?;

        // Validate combo configurations
        models_catalog::StaticModelCatalog::with_declarations(config.model_catalog.clone())
            .map_err(|error| anyhow::anyhow!("invalid model catalog: {error}"))?;
        Self::validate_combos(&config.combos);
        config
            .provider_endpoint_policy
            .validate()
            .map_err(|error| {
                anyhow::anyhow!("invalid provider endpoint grant configuration: {error}")
            })?;

        // Validate cache configuration
        config
            .cache
            .validate()
            .map_err(|e| anyhow::anyhow!("invalid cache config: {}", e))?;

        Ok(config)
    }

    /// Validate combo configurations and emit warnings for issues
    fn validate_combos(combos: &[ComboConfig]) {
        let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        for combo in combos {
            Self::validate_combo_metadata(combo, &mut seen_names, &mut seen_ids);
            Self::validate_combo_steps(combo);
            Self::validate_combo_step_count(combo);
        }
    }

    fn validate_combo_metadata(
        combo: &ComboConfig,
        seen_names: &mut std::collections::HashSet<String>,
        seen_ids: &mut std::collections::HashSet<String>,
    ) {
        if !seen_names.insert(combo.name.clone()) {
            tracing::warn!(
                combo_name = %combo.name,
                "duplicate combo name found in config - later definition will override"
            );
        }

        if !seen_ids.insert(combo.id.clone()) {
            tracing::warn!(
                combo_id = %combo.id,
                "duplicate combo ID found in config - later definition will override"
            );
        }

        if combo.strategy != "priority" {
            tracing::warn!(
                combo_name = %combo.name,
                strategy = %combo.strategy,
                "unsupported combo strategy - only 'priority' is supported in this version"
            );
        }
    }

    fn validate_combo_steps(combo: &ComboConfig) {
        use std::collections::HashMap;

        let mut priorities: HashMap<u8, usize> = HashMap::new();
        for (idx, step) in combo.steps.iter().enumerate() {
            if let Some(prev_idx) = priorities.insert(step.priority, idx) {
                tracing::warn!(
                    combo_name = %combo.name,
                    priority = step.priority,
                    step_indices = format!("{prev_idx}, {idx}"),
                    "duplicate priority within combo - execution order may be unpredictable"
                );
            }

            if step.priority == 0 {
                tracing::warn!(
                    combo_name = %combo.name,
                    step_index = idx,
                    "priority must be between 1 and 255, got 0 - this combo may fail at runtime"
                );
            }
        }
    }

    fn validate_combo_step_count(combo: &ComboConfig) {
        if combo.steps.is_empty() {
            tracing::warn!(
                combo_name = %combo.name,
                "combo has no steps - it will fail at runtime"
            );
        } else if combo.steps.len() > 10 {
            tracing::warn!(
                combo_name = %combo.name,
                step_count = combo.steps.len(),
                "combo has more than 10 steps - maximum is 10, this may fail at runtime"
            );
        }
    }
}

fn open_config_file(path: &Path) -> std::io::Result<std::fs::File> {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "configuration path must not contain parent directory traversal ('..')",
        ));
    }
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    std::fs::File::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The routing strategy surface is exactly the six explicit policies;
    /// every other value must be rejected at parse time.
    #[test]
    fn routing_strategy_accepts_exactly_the_six_supported_policies() {
        let accepted = [
            "priority",
            "weighted",
            "round-robin",
            "least-latency",
            "least-cost",
            "auto",
        ];
        for value in accepted {
            let parsed: Result<StrategyConfig, _> =
                serde::Deserialize::deserialize(serde_json::Value::String(value.into()));
            assert!(parsed.is_ok(), "{value} must be a configurable strategy");
        }
        let rejected = ["model-based", "weighted-random", "least_cost", "roundrobin"];
        for value in rejected {
            let parsed: Result<StrategyConfig, _> =
                serde::Deserialize::deserialize(serde_json::Value::String(value.into()));
            assert!(
                parsed.is_err(),
                "{value} must not be a configurable strategy"
            );
        }
    }

    /// Writes a configuration file and loads it through the public boundary.
    fn load_config(toml: &str) -> anyhow::Result<RookConfig> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, toml).expect("write config");
        RookConfig::load(&path)
    }

    #[test]
    fn config_file_limit_accepts_exact_size() {
        const LIMIT: usize = 10 * 1024 * 1024;
        let mut text = ROUTING_WEIGHT_CONFIG.to_owned();
        text.push('\n');
        text.push('#');
        text.extend(std::iter::repeat_n(' ', LIMIT - text.len()));
        let config = load_config(&text).expect("10 MiB configuration must load");
        assert_eq!(config.routing.weights.get("openai-primary"), Some(&7.0));
    }

    #[test]
    fn config_file_limit_rejects_oversize_before_utf8_decoding() {
        const LIMIT: usize = 10 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut bytes = vec![b' '; LIMIT + 1];
        bytes[LIMIT] = 0xff;
        std::fs::write(&path, bytes).unwrap();

        let error = RookConfig::load(&path).expect_err("oversized configuration must fail");
        assert!(
            error.to_string().contains("maximum allowed size of 10 MiB"),
            "{error:#}"
        );
    }

    #[test]
    fn codex_accounts_default_to_the_public_codex_client_id() {
        let config: CodexAccountsConfig =
            toml::from_str(r#"state_dir = "/absolute/path/to/codex-state""#)
                .expect("state directory alone should configure Codex linking");

        assert_eq!(config.client_id, "app_EMoamEEZ73f0CkXaXp7hrann");
    }

    #[test]
    fn siwc_requires_an_explicit_state_directory_and_rejects_unknown_fields() {
        let config: SiwcConfig = toml::from_str(r#"state_dir = "/srv/rook/siwc-state""#)
            .expect("state directory configures SIWC");
        assert_eq!(
            config.state_dir,
            std::path::PathBuf::from("/srv/rook/siwc-state")
        );
        assert!(
            toml::from_str::<SiwcConfig>("").is_err(),
            "state_dir is required"
        );
        assert!(
            toml::from_str::<SiwcConfig>("state_dir = \"/x\"\napi_base = \"http://127.0.0.1:1\"")
                .is_err(),
            "no endpoint overrides through configuration"
        );
    }

    const ROUTING_WEIGHT_CONFIG: &str = r#"
        [server]
        host = "127.0.0.1"
        port = 3000

        [routing]
        strategy = "weighted"

        [routing.weights]
        "openai-primary" = 7.0

        [cache]
        enabled = false
        ttl_secs = 300
    "#;

    #[test]
    fn routing_weights_load_for_the_weighted_policy() {
        let config = load_config(ROUTING_WEIGHT_CONFIG).expect("valid weights must load");
        assert_eq!(config.routing.weights.get("openai-primary"), Some(&7.0));
    }

    #[test]
    fn routing_weights_reject_negative_values_at_load() {
        let toml =
            ROUTING_WEIGHT_CONFIG.replace("\"openai-primary\" = 7.0", "\"openai-primary\" = -1.0");
        let error = load_config(&toml).expect_err("negative weights must be rejected");
        assert!(
            error.to_string().contains("weight"),
            "error must name the invalid weight: {error}"
        );
    }

    #[test]
    fn routing_weights_reject_non_finite_values_at_load() {
        let toml =
            ROUTING_WEIGHT_CONFIG.replace("\"openai-primary\" = 7.0", "\"openai-primary\" = inf");
        let error = load_config(&toml).expect_err("non-finite weights must be rejected");
        assert!(
            error.to_string().contains("weight"),
            "error must name the invalid weight: {error}"
        );
    }

    #[test]
    fn routing_weights_reject_empty_target_keys_at_load() {
        let toml = ROUTING_WEIGHT_CONFIG.replace("\"openai-primary\"", "\"\"");
        let error = load_config(&toml).expect_err("empty weight keys must be rejected");
        assert!(
            error.to_string().contains("weight"),
            "error must name the invalid weight: {error}"
        );
    }

    #[test]
    fn weighted_policy_rejects_overflowing_total_weight_at_load() {
        let toml = ROUTING_WEIGHT_CONFIG.replace(
            "\"openai-primary\" = 7.0",
            "\"openai-primary\" = 1.0e308\n\"anthropic-backup\" = 1.0e308",
        );
        let error = load_config(&toml).expect_err("overflowing total weight must be rejected");
        assert!(error.to_string().contains("total"), "{error}");
    }

    #[test]
    fn weighted_policy_requires_at_least_one_positive_weight_at_load() {
        let toml =
            ROUTING_WEIGHT_CONFIG.replace("\"openai-primary\" = 7.0", "\"openai-primary\" = 0.0");
        let error = load_config(&toml).expect_err("all-zero weights must be rejected");
        assert!(
            error.to_string().contains("weight"),
            "error must name the invalid weight: {error}"
        );
    }

    #[test]
    fn weighted_policy_requires_configured_weights_at_load() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "weighted"

            [cache]
            enabled = false
            ttl_secs = 300
        "#;
        let error = load_config(toml).expect_err("missing weights must be rejected");
        assert!(
            error.to_string().contains("weight"),
            "error must name the missing weight: {error}"
        );
    }

    #[test]
    fn routing_weights_are_exposed_keyed_by_provider_identity() {
        let toml = ROUTING_WEIGHT_CONFIG.replace(
            "\"openai-primary\" = 7.0",
            "\"openai-primary\" = 7.0\n\"anthropic-backup\" = 3.0",
        );
        let config = load_config(&toml).expect("valid weights must load");
        let weights = config.routing.weights_by_provider();
        assert_eq!(
            weights.get(&shared_kernel::ProviderId::new("openai-primary")),
            Some(&7.0)
        );
        assert_eq!(
            weights.get(&shared_kernel::ProviderId::new("anthropic-backup")),
            Some(&3.0)
        );
    }

    #[test]
    fn default_config_path_lives_under_the_cortex_home() {
        let home = dirs::home_dir().expect("home directory");
        assert_eq!(
            default_config_path(),
            home.join(".cortex").join("rook").join("config.toml")
        );
    }

    #[test]
    fn cortex_home_dir_is_shared_across_products() {
        assert_eq!(
            cortex_home_dir(),
            dirs::home_dir().expect("home directory").join(".cortex")
        );
    }

    #[test]
    fn default_database_path_lives_under_the_cortex_home() {
        assert_eq!(DatabaseConfig::default().db_path, "~/.cortex/rook/rook.db");
    }

    #[test]
    fn test_health_check_interval_defaults_to_30() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = false
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.server.health_check_interval_secs, 30);
    }

    #[test]
    fn test_health_check_interval_can_be_overridden() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000
            health_check_interval_secs = 10

            [routing]
            strategy = "priority"

            [cache]
            enabled = false
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.server.health_check_interval_secs, 10);
    }

    #[test]
    fn test_combo_config_parses_correctly() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"
            default_combo = "main-chain"

            [cache]
            enabled = false
            ttl_secs = 300

            [[combos]]
            id = "main-chain"
            name = "OpenAI → Anthropic → Ollama"
            strategy = "priority"

              [[combos.steps]]
              provider_id = "openai-primary"
              model = "gpt-4o"
              priority = 1

              [[combos.steps]]
              provider_id = "anthropic-primary"
              model = "claude-opus-4"
              priority = 2

              [[combos.steps]]
              provider_id = "ollama-local"
              model = "llama3"
              priority = 3
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.routing.default_combo, Some("main-chain".to_string()));
        assert_eq!(config.combos.len(), 1);

        let combo = &config.combos[0];
        assert_eq!(combo.id, "main-chain");
        assert_eq!(combo.name, "OpenAI → Anthropic → Ollama");
        assert_eq!(combo.strategy, "priority");
        assert_eq!(combo.steps.len(), 3);

        assert_eq!(combo.steps[0].provider_id, "openai-primary");
        assert_eq!(combo.steps[0].model, "gpt-4o");
        assert_eq!(combo.steps[0].priority, 1);

        assert_eq!(combo.steps[2].provider_id, "ollama-local");
        assert_eq!(combo.steps[2].model, "llama3");
        assert_eq!(combo.steps[2].priority, 3);
    }

    #[test]
    fn test_combo_config_defaults_to_empty() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = false
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.combos.len(), 0);
        assert_eq!(config.routing.default_combo, None);
    }

    #[test]
    fn test_combo_strategy_defaults_to_priority() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = false
            ttl_secs = 300

            [[combos]]
            id = "test-combo"
            name = "Test Combo"

              [[combos.steps]]
              provider_id = "openai"
              model = "gpt-4"
              priority = 1
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.combos[0].strategy, "priority");
    }

    // -------------------------------------------------------------------------
    // Dual-Layer Cache Config Tests
    // -------------------------------------------------------------------------

    #[test]
    fn test_cache_signature_cache_defaults_to_enabled() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert!(config.cache.signature_cache.enabled);
        assert!(config.cache.signature_cache.inspection_endpoints);
    }

    #[test]
    fn test_cache_token_cache_defaults_to_never() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.cache.token_cache.mode, CacheMode::Never);
        assert!(config.cache.token_cache.providers.is_empty());
    }

    #[test]
    fn test_cache_token_cache_mode_parses_auto() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.token_cache]
            mode = "auto"
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.cache.token_cache.mode, CacheMode::Auto);
    }

    #[test]
    fn test_cache_token_cache_mode_parses_always() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.token_cache]
            mode = "always"
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.cache.token_cache.mode, CacheMode::Always);
    }

    #[test]
    fn test_cache_token_cache_mode_parses_never() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.token_cache]
            mode = "never"
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(config.cache.token_cache.mode, CacheMode::Never);
    }

    #[test]
    fn test_cache_token_cache_providers_parses_list() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.token_cache]
            mode = "auto"
            providers = ["anthropic", "deepseek", "qwen"]
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert_eq!(
            config.cache.token_cache.providers,
            vec!["anthropic", "deepseek", "qwen"]
        );
    }

    #[test]
    fn test_cache_signature_cache_can_be_disabled() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.signature_cache]
            enabled = false
            inspection_endpoints = false
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert!(!config.cache.signature_cache.enabled);
        assert!(!config.cache.signature_cache.inspection_endpoints);
    }

    #[test]
    fn test_cache_validate_accepts_valid_config() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300
            max_entries = 1000

            [cache.signature_cache]
            enabled = true
            inspection_endpoints = true

            [cache.token_cache]
            mode = "auto"
            providers = ["anthropic"]
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        assert!(config.cache.validate().is_ok());
    }

    #[test]
    fn test_cache_validate_rejects_ttl_over_24h() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 86401
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        let err = config.cache.validate().unwrap_err();
        assert!(err.contains("86401"));
        assert!(err.contains("24h"));
    }

    #[test]
    fn test_cache_validate_rejects_zero_max_entries() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300
            max_entries = 0
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        let err = config.cache.validate().unwrap_err();
        assert!(err.contains("max_entries"));
    }

    #[test]
    fn test_cache_token_cache_invalid_mode_rejected_by_toml_parser() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300

            [cache.token_cache]
            mode = "invalid_mode"
        "#;

        let result: Result<RookConfig, _> = toml::from_str(toml);
        assert!(
            result.is_err(),
            "Expected TOML parsing to reject invalid CacheMode"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("unknown variant") || err_msg.contains("invalid_mode"));
    }

    #[test]
    fn test_cache_token_cache_empty_defaults() {
        let toml = r#"
            [server]
            host = "127.0.0.1"
            port = 3000

            [routing]
            strategy = "priority"

            [cache]
            enabled = true
            ttl_secs = 300
        "#;

        let config: RookConfig = toml::from_str(toml).expect("parse config");
        // When not specified, token_cache defaults to CacheMode::Never and empty providers list
        assert_eq!(config.cache.token_cache.mode, CacheMode::Never);
        assert!(config.cache.token_cache.providers.is_empty());
    }

    #[test]
    fn combo_step_validation_accepts_unique_nonzero_priorities() {
        let combo = ComboConfig {
            id: "combo-a".to_string(),
            name: "Combo A".to_string(),
            strategy: "priority".to_string(),
            steps: vec![
                ComboStepConfig {
                    provider_id: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    priority: 1,
                },
                ComboStepConfig {
                    provider_id: "anthropic".to_string(),
                    model: "claude".to_string(),
                    priority: 2,
                },
            ],
        };
        let warnings = capture_warnings(|| {
            RookConfig::validate_combo_steps(&combo);
            RookConfig::validate_combo_step_count(&combo);
        });
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn combo_step_validation_warns_on_duplicate_priorities_and_zero() {
        let combo = ComboConfig {
            id: "combo-a".to_string(),
            name: "Combo A".to_string(),
            strategy: "priority".to_string(),
            steps: vec![
                ComboStepConfig {
                    provider_id: "openai".to_string(),
                    model: "gpt-4o".to_string(),
                    priority: 0,
                },
                ComboStepConfig {
                    provider_id: "anthropic".to_string(),
                    model: "claude".to_string(),
                    priority: 0,
                },
            ],
        };
        let warnings = capture_warnings(|| RookConfig::validate_combo_steps(&combo));
        assert!(
            warnings.contains(
                &"duplicate priority within combo - execution order may be unpredictable"
                    .to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
        assert!(
            warnings.contains(
                &"priority must be between 1 and 255, got 0 - this combo may fail at runtime"
                    .to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
    }

    #[test]
    fn combo_step_count_validation_warns_on_empty_and_oversized_chains() {
        let empty = ComboConfig {
            id: "empty".to_string(),
            name: "Empty".to_string(),
            strategy: "priority".to_string(),
            steps: Vec::new(),
        };
        let warnings = capture_warnings(|| RookConfig::validate_combo_step_count(&empty));
        assert!(
            warnings.contains(&"combo has no steps - it will fail at runtime".to_string()),
            "unexpected warnings: {warnings:?}"
        );

        let too_many = ComboConfig {
            id: "large".to_string(),
            name: "Large".to_string(),
            strategy: "priority".to_string(),
            steps: (0..11)
                .map(|index| ComboStepConfig {
                    provider_id: format!("provider-{index}"),
                    model: format!("model-{index}"),
                    priority: index + 1,
                })
                .collect(),
        };
        let warnings = capture_warnings(|| RookConfig::validate_combo_step_count(&too_many));
        assert!(
            warnings.contains(
                &"combo has more than 10 steps - maximum is 10, this may fail at runtime"
                    .to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
    }

    #[test]
    fn combo_metadata_validation_warns_on_duplicates_and_unknown_strategy() {
        let combo = ComboConfig {
            id: "combo-a".to_string(),
            name: "Combo A".to_string(),
            strategy: "round-robin".to_string(),
            steps: Vec::new(),
        };
        let mut seen_names = std::collections::HashSet::new();
        let mut seen_ids = std::collections::HashSet::new();
        // Seed the seen sets so the combo collides with itself.
        seen_names.insert("Combo A".to_string());
        seen_ids.insert("combo-a".to_string());

        let warnings = capture_warnings(|| {
            RookConfig::validate_combo_metadata(&combo, &mut seen_names, &mut seen_ids);
        });
        assert!(
            warnings.contains(
                &"duplicate combo name found in config - later definition will override"
                    .to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
        assert!(
            warnings.contains(
                &"duplicate combo ID found in config - later definition will override".to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
        assert!(
            warnings.contains(
                &"unsupported combo strategy - only 'priority' is supported in this version"
                    .to_string()
            ),
            "unexpected warnings: {warnings:?}"
        );
    }

    #[test]
    fn combo_metadata_validation_accepts_a_unique_priority_combo() {
        let combo = ComboConfig {
            id: "combo-a".to_string(),
            name: "Combo A".to_string(),
            strategy: "priority".to_string(),
            steps: Vec::new(),
        };
        let mut seen_names = std::collections::HashSet::new();
        let mut seen_ids = std::collections::HashSet::new();

        let warnings = capture_warnings(|| {
            RookConfig::validate_combo_metadata(&combo, &mut seen_names, &mut seen_ids);
        });
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    // ---------------------------------------------------------------------
    // Warning capture
    //
    // The combo validators only report problems through `tracing::warn!`, so
    // the tests install a subscriber that collects the emitted messages.
    // ---------------------------------------------------------------------

    #[derive(Clone, Default)]
    struct WarnCapture {
        messages: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl tracing::Subscriber for WarnCapture {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() >= tracing::Level::WARN
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = MessageVisitor::default();
            event.record(&mut visitor);
            self.messages
                .lock()
                .expect("warning capture lock")
                .push(visitor.message);
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[derive(Default)]
    struct MessageVisitor {
        message: String,
    }

    impl tracing::field::Visit for MessageVisitor {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.message = format!("{value:?}");
            }
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "message" {
                self.message = value.to_string();
            }
        }
    }

    fn capture_warnings(body: impl FnOnce()) -> Vec<String> {
        let capture = WarnCapture::default();
        let sink = capture.messages.clone();
        tracing::subscriber::with_default(capture, body);
        let messages = sink.lock().expect("warning capture lock").clone();
        messages
    }

    #[test]
    fn open_config_file_rejects_parent_dir_traversal() {
        let err = open_config_file(Path::new("/tmp/rook/../config.toml"))
            .expect_err("parent directory traversal must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}
