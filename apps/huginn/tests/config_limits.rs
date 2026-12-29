use huginn::config::Config;
use huginn_application::model_limits::ModelLimitOverride;
use huginn_core::budget::HeadroomPolicy;

fn parse_config(text: &str) -> anyhow::Result<Config> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("config.toml");
    std::fs::write(&path, text)?;
    Config::load(Some(&path))
}

fn validate(text: &str) -> anyhow::Result<Config> {
    let config = parse_config(text)?;
    config.validate_common()?;
    Ok(config)
}

fn assert_error_mentions(result: anyhow::Result<Config>, key: &str) {
    let error = result.err().expect("configuration should be invalid");
    assert!(format!("{error:#}").contains(key), "{error:#}");
}

#[test]
fn empty_config_uses_model_resolution_defaults() {
    let config = parse_config("").expect("empty configuration should parse");

    assert_eq!(config.context_tokens, None);
    assert!(config.model_limits.is_empty());
    assert!(config.validate_common().is_ok());
}

#[test]
fn full_access_and_always_approval_map_to_the_effective_policy() {
    use huginn_application::permission_policy::{ApprovalMode, ProcessProfile};

    let config = parse_config("[permissions]\nprofile = 'full-access'\napproval = 'always'\n")
        .expect("valid permission settings should parse");
    let policy = config.effective_policy();

    assert_eq!(policy.profile(), ProcessProfile::FullAccess);
    assert_eq!(policy.approval_mode(), ApprovalMode::Always);
}

#[test]
fn runtime_limits_reject_values_outside_supported_ranges() {
    for (text, message) in [
        ("timeout_secs = 0\n", "timeouts must be between 1 and 3600"),
        (
            "timeout_secs = 3601\n",
            "timeouts must be between 1 and 3600",
        ),
        (
            "tool_timeout_secs = 0\n",
            "timeouts must be between 1 and 3600",
        ),
        (
            "tool_timeout_secs = 3601\n",
            "timeouts must be between 1 and 3600",
        ),
        ("max_iterations = 0\n", "max_iterations"),
        ("max_iterations = 101\n", "max_iterations"),
        ("max_output_tokens = 0\n", "max_output_tokens"),
    ] {
        assert_error_mentions(validate(text), message);
    }
}

#[test]
fn model_readiness_distinguishes_unconfigured_and_invalid_settings() {
    let unconfigured = parse_config("").unwrap();
    let error = unconfigured.require_model().unwrap_err().to_string();
    assert!(error.contains("huginn auth login"), "{error}");
    assert!(error.contains("HUGINN_BASE_URL"), "{error}");
    assert!(error.contains("HUGINN_MODEL"), "{error}");

    let ready = parse_config("provider = 'mock'\n").unwrap();
    ready.require_model().unwrap();

    let invalid = parse_config("base_url = 'not a URL'\nmodel = 'fixture'\n").unwrap();
    assert_eq!(
        invalid.model_readiness(),
        huginn::config::ModelReadiness::Invalid
    );
}

#[test]
fn explicit_missing_config_does_not_fall_back_to_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.toml");

    let error = Config::load(Some(&missing)).err().unwrap();

    assert!(format!("{error:#}").contains("cannot read configuration"));
}

#[test]
fn invalid_utf8_configuration_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.toml");
    std::fs::write(&path, b"provider = 'mock'\n\xff").unwrap();

    let error = Config::load(Some(&path)).err().unwrap();

    assert!(format!("{error:#}").contains("invalid utf-8"));
}

#[test]
fn toml_model_limits_example_builds_the_expected_policies() {
    let config = validate(
        r#"
context_tokens = 16000
max_output_tokens = 4096
context_headroom_tokens = 3000

[model_limits."openai/gpt-5-nano"]
context_window = 200000
max_output_tokens = 32000
"#,
    )
    .expect("the documented TOML example should validate");

    let expected_override = ModelLimitOverride {
        context_window: 200_000,
        max_output_tokens: Some(32_000),
    };
    let policy = config.model_limits_policy();
    assert_eq!(policy.global_context_window, Some(16_000));
    assert_eq!(
        policy.per_model.get("openai/gpt-5-nano"),
        Some(&expected_override)
    );
    assert_eq!(config.headroom_policy(), HeadroomPolicy::Tokens(3_000));
}

#[test]
fn unknown_model_limit_fields_are_rejected() {
    let error = parse_config("[model_limits.\"x\"]\ncontext_window = 4096\nunknown = 1\n")
        .err()
        .expect("unknown model limit fields should fail to parse");

    assert!(format!("{error:#}").contains("unknown"), "{error:#}");
}

#[test]
fn context_tokens_below_the_minimum_are_rejected_by_key() {
    assert_error_mentions(validate("context_tokens = 512\n"), "context_tokens");
}

#[test]
fn fallback_budget_rejects_an_output_limit_that_leaves_too_little_input() {
    assert_error_mentions(validate("max_output_tokens = 30000\n"), "fallback window");
}

#[test]
fn per_model_budget_rejects_an_output_limit_that_leaves_too_little_input() {
    assert_error_mentions(
        validate("max_output_tokens = 4000\n[model_limits.\"m\"]\ncontext_window = 4096\n"),
        "model_limits.\"m\"",
    );
}

#[test]
fn output_limit_uses_budget_formula_instead_of_half_window_rule() {
    assert!(validate("max_output_tokens = 20000\ncontext_tokens = 100000\n").is_ok());
}

#[test]
fn per_model_catalog_output_cap_is_used_during_startup_validation() {
    let config = validate(
        r#"
context_tokens = 100000
max_output_tokens = 30000

[model_limits."openai/gpt-4o"]
context_window = 24000
"#,
    )
    .expect("the catalog output cap should make the configured model budget valid");

    let catalog_limits = huginn_application::model_limits::catalog_limits("openai", "gpt-4o")
        .expect("gpt-4o should have catalog limits");
    assert_eq!(catalog_limits.max_output_tokens, Some(16_384));
    assert_eq!(
        24_000 - catalog_limits.max_output_tokens.unwrap() - 2_400,
        5_216
    );
    assert!(config.validate_common().is_ok());
}

#[test]
fn context_budget_validation_rejects_or_accepts_the_minimum_input_boundary() {
    let error = validate("context_tokens = 4096\nmax_output_tokens = 2000\n")
        .err()
        .expect("default headroom must leave too little input");
    let message = format!("{error:#}");
    assert!(message.contains("leaves only 48 input tokens"), "{message}");
    assert!(message.contains("at least 1024 are required"), "{message}");

    assert!(validate(
        "context_tokens = 4096\nmax_output_tokens = 2000\ncontext_headroom_tokens = 1024\n"
    )
    .is_ok());
}

#[test]
fn context_prune_tool_output_bytes_overrides_default_and_rejects_zero() {
    let config = validate("context_prune_tool_output_bytes = 2048\n")
        .expect("positive pruning threshold must be accepted");
    assert_eq!(
        config.tool_output_pruning_policy(),
        huginn_core::budget::ToolOutputPruningPolicy::Bytes(2048)
    );

    let default_config = validate("").expect("default config must be valid");
    assert_eq!(
        default_config.tool_output_pruning_policy(),
        huginn_core::budget::ToolOutputPruningPolicy::Default
    );

    let error = validate("context_prune_tool_output_bytes = 0\n")
        .err()
        .expect("zero pruning threshold must be rejected");
    assert!(
        format!("{error:#}").contains("context_prune_tool_output_bytes must be greater than zero")
    );
}
