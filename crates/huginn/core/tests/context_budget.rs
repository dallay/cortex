use huginn_core::budget::*;

#[test]
fn fallback_limits_resolve_default_budget() {
    let budget =
        ContextBudget::resolve(&ModelLimits::fallback(), 4096, HeadroomPolicy::Default).unwrap();

    assert_eq!(budget.window, 32_768);
    assert_eq!(budget.output_reserve, 4096);
    assert_eq!(budget.headroom, 3276);
    assert_eq!(budget.input_budget, 25_396);
    assert_eq!(budget.source, ModelLimitSource::Fallback);
}

#[test]
fn default_headroom_uses_minimum_for_small_windows() {
    let limits = ModelLimits {
        context_window: 8000,
        max_output_tokens: None,
        source: ModelLimitSource::Config,
    };

    let budget = ContextBudget::resolve(&limits, 100, HeadroomPolicy::Default).unwrap();

    assert_eq!(budget.headroom, 2048);
    assert_eq!(budget.input_budget, 5852);
}

#[test]
fn known_model_output_limit_caps_configured_output() {
    let limits = ModelLimits {
        context_window: 10_000,
        max_output_tokens: Some(1000),
        source: ModelLimitSource::Adapter,
    };

    let budget = ContextBudget::resolve(&limits, 4096, HeadroomPolicy::Tokens(500)).unwrap();

    assert_eq!(budget.output_reserve, 1000);
}

#[test]
fn zero_model_output_limit_is_treated_as_unknown() {
    let limits = ModelLimits {
        context_window: 10_000,
        max_output_tokens: Some(0),
        source: ModelLimitSource::Catalog,
    };

    let budget = ContextBudget::resolve(&limits, 4096, HeadroomPolicy::Tokens(500)).unwrap();

    assert_eq!(budget.output_reserve, 4096);
}

#[test]
fn explicit_headroom_tokens_are_reserved() {
    let limits = ModelLimits {
        context_window: 10_000,
        max_output_tokens: None,
        source: ModelLimitSource::Config,
    };

    let budget = ContextBudget::resolve(&limits, 1000, HeadroomPolicy::Tokens(500)).unwrap();

    assert_eq!(budget.input_budget, 8500);
}

#[test]
fn window_below_minimum_reports_source_label() {
    let limits = ModelLimits {
        context_window: 1023,
        max_output_tokens: None,
        source: ModelLimitSource::Adapter,
    };

    let error = ContextBudget::resolve(&limits, 100, HeadroomPolicy::Default).unwrap_err();

    assert!(matches!(
        error,
        BudgetError::WindowTooSmall {
            window: 1023,
            min: 1024,
            source: "adapter"
        }
    ));
}

#[test]
fn zero_configured_output_is_rejected() {
    let error =
        ContextBudget::resolve(&ModelLimits::fallback(), 0, HeadroomPolicy::Default).unwrap_err();

    assert_eq!(error, BudgetError::ZeroOutput);
}

#[test]
fn insufficient_budget_saturates_to_zero_without_panicking() {
    let limits = ModelLimits {
        context_window: 4096,
        max_output_tokens: None,
        source: ModelLimitSource::Config,
    };

    let error = ContextBudget::resolve(&limits, 4000, HeadroomPolicy::Default).unwrap_err();

    assert!(matches!(
        error,
        BudgetError::InsufficientInput {
            window: 4096,
            output_reserve: 4000,
            headroom: 2048,
            input_budget: 0,
            min: 1024,
            source: "config"
        }
    ));
}

#[test]
fn budget_just_below_minimum_fails_and_exact_minimum_succeeds() {
    let limits = ModelLimits {
        context_window: 4096,
        max_output_tokens: None,
        source: ModelLimitSource::Catalog,
    };

    let below = ContextBudget::resolve(&limits, 1024, HeadroomPolicy::Tokens(2049));
    assert!(matches!(
        below,
        Err(BudgetError::InsufficientInput {
            input_budget: 1023,
            min: 1024,
            ..
        })
    ));

    let at_minimum = ContextBudget::resolve(&limits, 1024, HeadroomPolicy::Tokens(2048));
    assert!(matches!(
        at_minimum,
        Ok(ContextBudget {
            input_budget: 1024,
            ..
        })
    ));
}

#[test]
fn maximum_window_and_headroom_do_not_overflow() {
    let limits = ModelLimits {
        context_window: u32::MAX,
        max_output_tokens: None,
        source: ModelLimitSource::Fallback,
    };

    let error = ContextBudget::resolve(&limits, 1, HeadroomPolicy::Tokens(u32::MAX)).unwrap_err();

    assert!(matches!(
        error,
        BudgetError::InsufficientInput {
            input_budget: 0,
            ..
        }
    ));
}

#[test]
fn model_limit_sources_have_stable_labels() {
    assert_eq!(ModelLimitSource::Config.as_str(), "config");
    assert_eq!(ModelLimitSource::Adapter.as_str(), "adapter");
    assert_eq!(ModelLimitSource::Catalog.as_str(), "catalog");
    assert_eq!(ModelLimitSource::Fallback.as_str(), "fallback");
}

#[test]
fn byte_estimator_rounds_up_by_four() {
    assert_eq!(estimate_tokens_from_bytes(0), 0);
    assert_eq!(estimate_tokens_from_bytes(1), 1);
    assert_eq!(estimate_tokens_from_bytes(4), 1);
    assert_eq!(estimate_tokens_from_bytes(5), 2);
    assert_eq!(estimate_tokens_from_bytes(4096), 1024);
}

#[test]
fn error_display_includes_window_and_source() {
    let small_window_error = ContextBudget::resolve(
        &ModelLimits {
            context_window: 1023,
            max_output_tokens: None,
            source: ModelLimitSource::Catalog,
        },
        100,
        HeadroomPolicy::Default,
    )
    .unwrap_err()
    .to_string();
    assert!(small_window_error.contains("1023"));
    assert!(small_window_error.contains("catalog"));

    let insufficient_error = ContextBudget::resolve(
        &ModelLimits {
            context_window: 4096,
            max_output_tokens: None,
            source: ModelLimitSource::Adapter,
        },
        4000,
        HeadroomPolicy::Default,
    )
    .unwrap_err()
    .to_string();
    assert!(insufficient_error.contains("4096"));
    assert!(insufficient_error.contains("adapter"));
}
