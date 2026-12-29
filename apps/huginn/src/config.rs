use anyhow::Context;
use huginn_application::model_limits::{ModelLimitOverride, ModelLimitsPolicy};
use huginn_core::budget::{ContextBudget, HeadroomPolicy, ModelLimitSource, ModelLimits};
use huginn_presentation::settings::UiConfig;
use huginn_runtime::mcp::ServerConfig;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

const MAX_CONFIG_SIZE_BYTES: u64 = 10 * 1024 * 1024;

pub(crate) fn check_config_size(size: u64) -> io::Result<()> {
    if size > MAX_CONFIG_SIZE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "configuration file exceeds maximum allowed size of 10 MiB",
        ));
    }
    Ok(())
}

pub(crate) fn read_config_text(file: File) -> io::Result<String> {
    check_config_size(file.metadata()?.len())?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_SIZE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    check_config_size(bytes.len() as u64)?;
    String::from_utf8(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.utf8_error()))
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub provider: String,
    pub base_url: Option<String>,
    pub allow_loopback_http: bool,
    pub model: Option<String>,
    pub api_key_env: Option<String>,
    pub db: PathBuf,
    pub timeout_secs: u64,
    pub tool_timeout_secs: u64,
    pub max_iterations: usize,
    pub context_tokens: Option<usize>,
    pub max_output_tokens: u32,
    pub context_headroom_tokens: Option<u32>,
    pub context_prune_tool_output_bytes: Option<usize>,
    pub model_limits: BTreeMap<String, ModelLimitConfig>,
    pub mcp: Vec<ServerConfig>,
    #[serde(default)]
    pub permissions: PermissionConfig,
    /// Optional non-protected agent guidance customization (ADR-0027 D5).
    #[serde(default)]
    pub prompt: PromptConfig,
    /// Optional instruction discovery and budget settings (ADR-0027 D1/D3).
    #[serde(default)]
    pub instructions: InstructionsConfig,
    /// TUI preferences — populated from `[ui]` in `config.toml`. REQ-10,
    /// REQ-11: default-tolerant; inner structs do **not** carry
    /// `deny_unknown_fields`.
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(skip)]
    pub provider_explicit: bool,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PromptConfig {
    pub guidance_override: Option<String>,
    pub guidance_append: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct InstructionsConfig {
    pub global_dir: Option<PathBuf>,
    pub max_total_bytes: Option<usize>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModelLimitConfig {
    pub context_window: u32,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ConfiguredProfile {
    Restricted,
    Workspace,
    FullAccess,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ConfiguredApprovalMode {
    OnRequest,
    Always,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PermissionConfig {
    pub profile: ConfiguredProfile,
    pub approval: ConfiguredApprovalMode,
}

impl Default for PermissionConfig {
    fn default() -> Self {
        Self {
            profile: ConfiguredProfile::Restricted,
            approval: ConfiguredApprovalMode::OnRequest,
        }
    }
}

/// Name of the per-user directory that holds Cortex configuration and state.
pub const CORTEX_HOME_DIR: &str = ".cortex";

/// Product directory for Huginn inside the Cortex home.
pub const HUGINN_HOME_DIR: &str = "huginn";

/// Resolve `~/.cortex`, the shared base for every Cortex product.
///
/// Uses the operating system home directory instead of the platform
/// configuration directory, so macOS, Linux and Windows agree on one layout.
pub fn cortex_home_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(CORTEX_HOME_DIR)
}

/// Map an optional explicit path to the file that readers and writers use.
pub fn resolve_with(explicit: Option<&Path>, primary: &Path) -> PathBuf {
    explicit.map_or_else(|| primary.to_path_buf(), Path::to_path_buf)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelReadiness {
    Ready,
    Unconfigured,
    Invalid,
}
impl Default for Config {
    fn default() -> Self {
        let root = cortex_home_dir().join(HUGINN_HOME_DIR);
        Self {
            provider: "openai".into(),
            base_url: None,
            allow_loopback_http: false,
            model: None,
            api_key_env: Some("HUGINN_API_KEY".into()),
            db: root.join("sessions.db"),
            timeout_secs: 120,
            tool_timeout_secs: 60,
            max_iterations: 20,
            context_tokens: None,
            max_output_tokens: 4096,
            context_headroom_tokens: None,
            context_prune_tool_output_bytes: None,
            model_limits: BTreeMap::new(),
            mcp: vec![],
            permissions: PermissionConfig::default(),
            prompt: PromptConfig::default(),
            instructions: InstructionsConfig::default(),
            ui: UiConfig::defaults(),
            provider_explicit: false,
        }
    }
}
pub const UNCONFIGURED_MODEL_CLI_GUIDANCE: &str = "No model configured. Run `huginn auth login` for interactive setup, or set HUGINN_BASE_URL and HUGINN_MODEL for headless environments.";

pub const UNCONFIGURED_MODEL_TUI_GUIDANCE: &str = "No model configured. Use /login, then /model. No restart needed. (Or run `huginn auth login` from the CLI.)";

impl Config {
    pub fn headroom_policy(&self) -> HeadroomPolicy {
        self.context_headroom_tokens
            .map_or(HeadroomPolicy::Default, HeadroomPolicy::Tokens)
    }

    pub fn tool_output_pruning_policy(&self) -> huginn_core::budget::ToolOutputPruningPolicy {
        self.context_prune_tool_output_bytes.map_or(
            huginn_core::budget::ToolOutputPruningPolicy::Default,
            huginn_core::budget::ToolOutputPruningPolicy::Bytes,
        )
    }

    pub fn prompt_guidance(&self) -> huginn_core::context::PromptGuidanceConfig {
        huginn_core::context::PromptGuidanceConfig {
            guidance_override: self.prompt.guidance_override.clone(),
            guidance_append: self.prompt.guidance_append.clone(),
        }
    }

    pub fn instruction_loader_config(
        &self,
    ) -> huginn_runtime::instructions::InstructionLoaderConfig {
        let default_global = cortex_home_dir().join(HUGINN_HOME_DIR);
        huginn_runtime::instructions::InstructionLoaderConfig {
            global_dir: Some(
                self.instructions
                    .global_dir
                    .clone()
                    .unwrap_or(default_global),
            ),
            max_total_bytes: self
                .instructions
                .max_total_bytes
                .unwrap_or(huginn_core::context::DEFAULT_INSTRUCTION_BUDGET_BYTES),
            guards: None,
        }
    }

    pub fn model_limits_policy(&self) -> ModelLimitsPolicy {
        ModelLimitsPolicy {
            global_context_window: self.context_tokens.map(|value| value as u32),
            per_model: self
                .model_limits
                .iter()
                .map(|(key, limits)| {
                    (
                        key.clone(),
                        ModelLimitOverride {
                            context_window: limits.context_window,
                            max_output_tokens: limits.max_output_tokens,
                        },
                    )
                })
                .collect(),
        }
    }

    pub fn effective_policy(&self) -> huginn_application::permission_policy::EffectivePolicy {
        use huginn_application::permission_policy::{
            ApprovalMode, EffectivePolicy, PolicySettings, ProcessProfile, ProjectTrust,
        };
        let settings = PolicySettings {
            profile: match self.permissions.profile {
                ConfiguredProfile::Restricted => ProcessProfile::Restricted,
                ConfiguredProfile::Workspace => ProcessProfile::Workspace,
                ConfiguredProfile::FullAccess => ProcessProfile::FullAccess,
            },
            approval_mode: match self.permissions.approval {
                ConfiguredApprovalMode::OnRequest => ApprovalMode::OnRequest,
                ConfiguredApprovalMode::Always => ApprovalMode::Always,
            },
        };
        EffectivePolicy::resolve(settings, None, ProjectTrust::default())
    }

    /// Fill any unset optional fields from the canonical `HUGINN_*`
    /// environment variables, falling back to the legacy `AGENT_*` names
    /// with a one-shot deprecation warning. Custom values explicitly
    /// configured in TOML or via CLI flags are preserved.
    pub fn model_readiness(&self) -> ModelReadiness {
        if self.provider == "mock" {
            return ModelReadiness::Ready;
        }
        if self.base_url.is_none() && self.model.is_none() && !self.provider_explicit {
            return ModelReadiness::Unconfigured;
        }
        if self.base_url.is_none() || self.model.is_none() {
            return ModelReadiness::Invalid;
        }
        if self.validate_model().is_ok() {
            ModelReadiness::Ready
        } else {
            ModelReadiness::Invalid
        }
    }

    pub fn require_model(&self) -> anyhow::Result<()> {
        match self.model_readiness() {
            ModelReadiness::Ready => Ok(()),
            ModelReadiness::Unconfigured => anyhow::bail!("{UNCONFIGURED_MODEL_CLI_GUIDANCE}"),
            ModelReadiness::Invalid => self.validate_model(),
        }
    }

    pub fn fill_from_env(&mut self) {
        if self.base_url.is_none() {
            self.base_url = Self::env_with_legacy_fallback("HUGINN_BASE_URL", "AGENT_BASE_URL");
        }
        if self.model.is_none() {
            self.model = Self::env_with_legacy_fallback("HUGINN_MODEL", "AGENT_MODEL");
        }
    }

    /// Resolve the API key from the configured env var, falling back to
    /// the legacy `AGENT_API_KEY` only when the canonical name was left
    /// at its default. Custom env names are not migrated.
    pub fn resolve_api_key(&self) -> anyhow::Result<Option<String>> {
        let Some(name) = self.api_key_env.as_deref().filter(|name| !name.is_empty()) else {
            return Ok(None);
        };
        if let Ok(value) = std::env::var(name) {
            return Ok(Some(value));
        }
        if name == "HUGINN_API_KEY" {
            if let Ok(value) = std::env::var("AGENT_API_KEY") {
                eprintln!("warning: AGENT_API_KEY is deprecated; use HUGINN_API_KEY");
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    fn env_with_legacy_fallback(canonical: &str, legacy: &str) -> Option<String> {
        if let Ok(value) = std::env::var(canonical) {
            return Some(value);
        }
        if let Ok(value) = std::env::var(legacy) {
            eprintln!("warning: {legacy} is deprecated; use {canonical}");
            return Some(value);
        }
        None
    }

    pub fn primary_config_path() -> PathBuf {
        cortex_home_dir().join(HUGINN_HOME_DIR).join("config.toml")
    }

    /// Resolve the configuration file that `load` reads.
    ///
    /// An explicit `--config` wins; otherwise the file is
    /// `~/.cortex/huginn/config.toml`. Persistence must derive its target from
    /// this so a save never creates a file that `load` would not read.
    pub fn resolve_path(explicit: Option<&Path>) -> PathBuf {
        resolve_with(explicit, &Self::primary_config_path())
    }

    pub fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        // Resolution order, all read-only:
        // 1. Explicit --config (highest priority, never falls back).
        // 2. ~/.cortex/huginn/config.toml.
        let resolved = Self::resolve_path(path);
        // Operator --config or fixed host config; intentionally outside workspace.
        // Evidence: docs/security/semgrep-path-exceptions.md#huginn-config
        // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        match File::open(&resolved) {
            Ok(file) => {
                let text = read_config_text(file)
                    .with_context(|| format!("cannot read configuration {}", resolved.display()))?;
                Self::parse(&text)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && path.is_none() => {
                Ok(Self::default())
            }
            Err(error) => Err(error)
                .with_context(|| format!("cannot read configuration {}", resolved.display())),
        }
    }

    fn parse(text: &str) -> anyhow::Result<Self> {
        let provider_explicit = toml::from_str::<toml::Value>(text)
            .ok()
            .and_then(|value| value.as_table().map(|table| table.contains_key("provider")))
            .unwrap_or(false);
        let config = toml::from_str::<Self>(text)
            .map(|mut config| {
                config.provider_explicit = provider_explicit;
                config
            })
            .context("invalid Huginn TOML configuration")?;
        config
            .prompt_guidance()
            .validate()
            .context("invalid [prompt] configuration")?;
        Ok(config)
    }
    pub fn create_model(&self) -> anyhow::Result<std::sync::Arc<dyn huginn_core::ModelProvider>> {
        if self.model_readiness() == ModelReadiness::Unconfigured {
            return Ok(std::sync::Arc::new(
                huginn_runtime::model::UnconfiguredModelProvider,
            ));
        }
        let factories = huginn_runtime::model::ProviderFactories::builtin();
        let key =
            if factories.uses_credentials(&self.provider)? {
                match self.api_key_env.as_deref().filter(|name| !name.is_empty()) {
                    Some(name) => Some(self.resolve_api_key()?.with_context(|| {
                        format!("credential environment variable {name} is unset")
                    })?),
                    None => None,
                }
            } else {
                None
            };
        Ok(factories.create(
            &self.provider,
            &huginn_runtime::model::ProviderConfig {
                base_url: self.base_url.clone(),
                model: self.model.clone(),
                key,
                timeout_secs: self.timeout_secs,
                allow_loopback_http: self.allow_loopback_http,
            },
        )?)
    }
    pub fn validate_common(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=3600).contains(&self.timeout_secs) && (1..=3600).contains(&self.tool_timeout_secs),
            "timeouts must be between 1 and 3600 seconds"
        );
        anyhow::ensure!(
            (1..=100).contains(&self.max_iterations),
            "max_iterations must be between 1 and 100"
        );
        anyhow::ensure!(
            self.max_output_tokens > 0,
            "max_output_tokens must be greater than zero"
        );
        if let Some(prune_bytes) = self.context_prune_tool_output_bytes {
            anyhow::ensure!(
                prune_bytes > 0,
                "context_prune_tool_output_bytes must be greater than zero"
            );
        }
        if let Some(context_tokens) = self.context_tokens {
            anyhow::ensure!(
                (1024..=1_000_000).contains(&context_tokens),
                "context_tokens must be between 1024 and 1000000"
            );
            let limits = ModelLimits {
                context_window: context_tokens as u32,
                max_output_tokens: None,
                source: ModelLimitSource::Config,
            };
            ContextBudget::resolve(&limits, self.max_output_tokens, self.headroom_policy())
                .map_err(|error| {
                    anyhow::anyhow!("invalid context limits for context_tokens: {error}")
                })?;
        }

        for (key, configured) in &self.model_limits {
            anyhow::ensure!(
                (1024..=10_000_000).contains(&configured.context_window),
                "model_limits.\"{key}\" context_window must be between 1024 and 10000000"
            );
            if let Some(max_output_tokens) = configured.max_output_tokens {
                anyhow::ensure!(
                    max_output_tokens > 0,
                    "model_limits.\"{key}\" max_output_tokens must be greater than zero"
                );
            }
            let limits = ModelLimits {
                context_window: configured.context_window,
                max_output_tokens: configured.max_output_tokens.or_else(|| {
                    let (provider, model) = key.split_once('/')?;
                    huginn_application::model_limits::catalog_limits(provider, model)
                        .and_then(|limits| limits.max_output_tokens)
                }),
                source: ModelLimitSource::Config,
            };
            ContextBudget::resolve(&limits, self.max_output_tokens, self.headroom_policy())
                .map_err(|error| {
                    anyhow::anyhow!("invalid context limits for model_limits.\"{key}\": {error}")
                })?;
        }

        if self.context_tokens.is_none() {
            let fallback = ModelLimits::fallback();
            ContextBudget::resolve(&fallback, self.max_output_tokens, self.headroom_policy())
                .map_err(|error| {
                    anyhow::anyhow!("invalid context limits for fallback window: {error}")
                })?;
        }

        Ok(())
    }

    fn validate_model(&self) -> anyhow::Result<()> {
        huginn_runtime::model::ProviderFactories::builtin().create(
            &self.provider,
            &huginn_runtime::model::ProviderConfig {
                base_url: self.base_url.clone(),
                model: self.model.clone(),
                key: None,
                timeout_secs: self.timeout_secs,
                allow_loopback_http: self.allow_loopback_http,
            },
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod permission_config_tests {
    use super::*;

    #[test]
    fn config_file_limit_accepts_exact_size() {
        const LIMIT: usize = 10 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut text = "provider = 'mock'\n#".to_owned();
        text.extend(std::iter::repeat_n(' ', LIMIT - text.len()));
        std::fs::write(&path, text).unwrap();

        let config = Config::load(Some(&path)).expect("10 MiB configuration must load");
        assert_eq!(config.provider, "mock");
    }

    #[test]
    fn config_file_limit_rejects_oversize_before_utf8_decoding() {
        const LIMIT: usize = 10 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut bytes = vec![b' '; LIMIT + 1];
        bytes[LIMIT] = 0xff;
        std::fs::write(&path, bytes).unwrap();

        let error = Config::load(Some(&path))
            .err()
            .expect("oversized configuration must fail");
        assert!(
            format!("{error:#}").contains("maximum allowed size of 10 MiB"),
            "{error:#}"
        );
    }

    #[test]
    fn permission_defaults_are_restrictive_and_on_request() {
        let config = Config::parse("").expect("empty configuration uses defaults");
        let policy = config.effective_policy();
        assert_eq!(
            policy.profile(),
            huginn_application::permission_policy::ProcessProfile::Restricted
        );
        assert_eq!(
            policy.approval_mode(),
            huginn_application::permission_policy::ApprovalMode::OnRequest
        );
        assert_eq!(
            policy.trust().state(),
            huginn_application::permission_policy::TrustState::Untrusted
        );
        assert_eq!(policy.trust().provenance(), None);
    }

    #[test]
    fn configured_policy_values_are_resolved_explicitly() {
        let config =
            Config::parse("[permissions]\nprofile = 'workspace'\napproval = 'on-request'\n")
                .expect("known policy values parse");
        let policy = config.effective_policy();
        assert_eq!(
            policy.profile(),
            huginn_application::permission_policy::ProcessProfile::Workspace
        );
        assert_eq!(
            policy.approval_mode(),
            huginn_application::permission_policy::ApprovalMode::OnRequest
        );
    }

    #[test]
    fn explicit_context_window_is_not_rejected_by_fallback_limit() {
        let explicit_config = Config {
            context_tokens: Some(100_000),
            max_output_tokens: 40_000,
            ..Config::default()
        };
        assert!(explicit_config.validate_common().is_ok());

        let fallback_config = Config {
            context_tokens: None,
            max_output_tokens: 30_000,
            ..Config::default()
        };
        assert!(fallback_config
            .validate_common()
            .unwrap_err()
            .to_string()
            .contains("fallback window"));
    }

    #[test]
    fn unknown_profile_fails_configuration_loading() {
        let error = Config::parse("[permissions]\nprofile = 'unknown'\n")
            .err()
            .expect("unknown profile must not fall back to a permissive choice");
        assert!(error
            .to_string()
            .contains("invalid Huginn TOML configuration"));
    }
}
