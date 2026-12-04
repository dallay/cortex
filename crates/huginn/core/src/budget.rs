//! Host-owned context budget policy (ADR-0024). Pure; no I/O, provider or UI dependency.

/// Conservative window used when no config, adapter or catalog value is known.
pub const FALLBACK_CONTEXT_WINDOW: u32 = 32_768;
/// Smallest headroom kept below the window regardless of the percentage rule.
pub const MIN_HEADROOM_TOKENS: u32 = 2_048;
/// Default headroom share of the window, in percent.
pub const DEFAULT_HEADROOM_PERCENT: u32 = 10;
/// Smallest accepted context window.
pub const MIN_CONTEXT_WINDOW: u32 = 1_024;
/// Smallest input budget a resolved configuration may leave for the request.
pub const MIN_INPUT_BUDGET: u32 = 1_024;

/// Origin of the model limits used to resolve a context budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelLimitSource {
    /// Limits supplied by configuration.
    Config,
    /// Limits supplied by a provider adapter.
    Adapter,
    /// Limits supplied by a model catalog.
    Catalog,
    /// Conservative limits used when no other source is known.
    Fallback,
}

impl ModelLimitSource {
    /// Stable lowercase label for reports and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Adapter => "adapter",
            Self::Catalog => "catalog",
            Self::Fallback => "fallback",
        }
    }
}

/// Context and output limits for a model, including their source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    /// Maximum context window in tokens.
    pub context_window: u32,
    /// Model's maximum output tokens when known.
    pub max_output_tokens: Option<u32>,
    /// Source of these model limits.
    pub source: ModelLimitSource,
}

impl ModelLimits {
    /// Returns conservative limits when no config, adapter or catalog value is known.
    pub fn fallback() -> Self {
        Self {
            context_window: FALLBACK_CONTEXT_WINDOW,
            max_output_tokens: None,
            source: ModelLimitSource::Fallback,
        }
    }
}

/// Rule used to reserve headroom below the model context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadroomPolicy {
    /// max(DEFAULT_HEADROOM_PERCENT % of window (integer division), MIN_HEADROOM_TOKENS).
    Default,
    /// Reserves an explicit number of tokens.
    Tokens(
        /// Explicit headroom in tokens.
        u32,
    ),
}

/// Resolved token allocation for one model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    /// Model context window in tokens.
    pub window: u32,
    /// Tokens reserved for model output.
    pub output_reserve: u32,
    /// Tokens kept as headroom below the window.
    pub headroom: u32,
    /// Tokens available for request input after output and headroom reservations.
    pub input_budget: u32,
    /// Source of the model limits used for this budget.
    pub source: ModelLimitSource,
}

/// Error returned when model limits cannot provide the minimum input budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetError {
    /// The context window is below the accepted minimum.
    WindowTooSmall {
        /// The supplied context window in tokens.
        window: u32,
        /// The minimum accepted context window in tokens.
        min: u32,
        /// Stable label for the source of the model limits.
        source: &'static str,
    },
    /// The configured output reservation is zero.
    ZeroOutput,
    /// The remaining context window is below the minimum input budget.
    InsufficientInput {
        /// The supplied context window in tokens.
        window: u32,
        /// Tokens reserved for model output.
        output_reserve: u32,
        /// Tokens reserved as headroom.
        headroom: u32,
        /// Saturated tokens available for request input.
        input_budget: u32,
        /// The minimum required input budget in tokens.
        min: u32,
        /// Stable label for the source of the model limits.
        source: &'static str,
    },
}

impl std::fmt::Display for BudgetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WindowTooSmall {
                window,
                min,
                source,
            } => write!(
                formatter,
                "context window {window} is below the minimum of {min} tokens (source: {source})"
            ),
            Self::ZeroOutput => formatter.write_str("max_output_tokens must be greater than zero"),
            Self::InsufficientInput {
                window,
                output_reserve,
                headroom,
                input_budget,
                min,
                source,
            } => write!(
                formatter,
                "context window {window} leaves only {input_budget} input tokens after reserving {output_reserve} for output and {headroom} headroom; at least {min} are required (source: {source})"
            ),
        }
    }
}

impl std::error::Error for BudgetError {}

impl ContextBudget {
    /// Resolves model limits and reservations into a validated context budget.
    pub fn resolve(
        limits: &ModelLimits,
        configured_max_output: u32,
        headroom: HeadroomPolicy,
    ) -> Result<Self, BudgetError> {
        let window = limits.context_window;
        if window < MIN_CONTEXT_WINDOW {
            return Err(BudgetError::WindowTooSmall {
                window,
                min: MIN_CONTEXT_WINDOW,
                source: limits.source.as_str(),
            });
        }

        if configured_max_output == 0 {
            return Err(BudgetError::ZeroOutput);
        }

        let output_reserve = match limits.max_output_tokens {
            Some(max_output) if max_output > 0 => configured_max_output.min(max_output),
            _ => configured_max_output,
        };

        let headroom = match headroom {
            HeadroomPolicy::Default => {
                let percentage = u64::from(window) * u64::from(DEFAULT_HEADROOM_PERCENT) / 100;
                percentage.max(u64::from(MIN_HEADROOM_TOKENS)) as u32
            }
            HeadroomPolicy::Tokens(tokens) => tokens,
        };

        let reserved = u64::from(output_reserve) + u64::from(headroom);
        let input_budget = u64::from(window).saturating_sub(reserved) as u32;
        if input_budget < MIN_INPUT_BUDGET {
            return Err(BudgetError::InsufficientInput {
                window,
                output_reserve,
                headroom,
                input_budget,
                min: MIN_INPUT_BUDGET,
                source: limits.source.as_str(),
            });
        }

        Ok(Self {
            window,
            output_reserve,
            headroom,
            input_budget,
            source: limits.source,
        })
    }
}

/// The S1 estimator (`huginn-utf8-bytes-div-four` v1): ceil(bytes / 4).
pub fn estimate_tokens_from_bytes(bytes: usize) -> usize {
    bytes.div_ceil(4)
}
