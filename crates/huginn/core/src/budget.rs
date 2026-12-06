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
/// Lower clamp (in bytes) when deriving the deterministic tool-output pruning threshold from `input_budget`.
pub const MIN_PRUNE_TOOL_OUTPUT_BYTES: usize = 256;
/// Upper clamp (in bytes) when deriving the deterministic tool-output pruning threshold from `input_budget`.
pub const MAX_PRUNE_TOOL_OUTPUT_BYTES: usize = 8_192;

/// Single counting abstraction for context budgeting and reporting (ADR-0024 D2).
/// Exact per-provider tokenizers can implement this trait later without changing callers.
pub trait TokenCounter: Send + Sync {
    /// Stable identifier for the estimator or tokenizer.
    fn id(&self) -> &'static str;
    /// Monotonic version of the counting implementation.
    fn version(&self) -> u32;
    /// Whether counts come from an exact tokenizer (`true`) or an estimate (`false`).
    fn is_exact(&self) -> bool;
    /// Counts tokens for a serialized byte slice.
    fn count_bytes(&self, bytes: &[u8]) -> usize;
}

/// Default S1/S2 estimator (`huginn-utf8-bytes-div-four` v1): ceil(bytes / 4).
#[derive(Debug, Clone, Copy, Default)]
pub struct BytesDivFourCounter;

impl TokenCounter for BytesDivFourCounter {
    fn id(&self) -> &'static str {
        crate::context::CONTEXT_ESTIMATOR_ID
    }

    fn version(&self) -> u32 {
        crate::context::CONTEXT_ESTIMATOR_VERSION
    }

    fn is_exact(&self) -> bool {
        false
    }

    fn count_bytes(&self, bytes: &[u8]) -> usize {
        estimate_tokens_from_bytes(bytes.len())
    }
}

/// Provider-reported input token count from the last successful turn request,
/// used as an anchor for subsequent budget checks (ADR-0024 D2).
///
/// In-memory only: never persisted across process restarts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextUsageAnchor {
    /// Provider, connection, and model identity that produced this usage count.
    pub attribution: crate::UsageAttribution,
    /// Provider registration generation that produced this usage count, when available.
    pub connection_generation: Option<u64>,
    /// Provider-reported `input_tokens` for that request.
    pub input_tokens: u64,
    /// `session.messages.len()` at the time the anchored request was dispatched.
    /// Messages at indices `>= message_count` are items added after the anchored request.
    pub message_count: usize,
    /// `session.summary_through` at the time the anchored request was dispatched.
    pub summary_through: usize,
    /// SHA-256 digest of the non-message projection prefix (host policy, repository instructions,
    /// skill catalog, invoked skill, active checkpoint, and tool definitions) at dispatch time.
    pub projection_digest: String,
}

impl ContextUsageAnchor {
    /// Returns `true` when this anchor is valid for the current request context:
    /// - same provider/connection/model attribution (non-None),
    /// - same connection generation,
    /// - same `summary_through` (no compaction since),
    /// - same `projection_digest` (no projection change since),
    /// - session messages were not truncated below `message_count`.
    pub fn matches(
        &self,
        current_attribution: Option<&crate::UsageAttribution>,
        current_connection_generation: Option<u64>,
        summary_through: usize,
        projection_digest: &str,
        current_message_count: usize,
    ) -> bool {
        current_attribution.is_some_and(|attr| attr == &self.attribution)
            && self.connection_generation == current_connection_generation
            && self.summary_through == summary_through
            && self.projection_digest == projection_digest
            && current_message_count >= self.message_count
    }
}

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

/// Rule used to determine when older completed-turn tool outputs are eligible
/// for deterministic projection pruning before summarization (ADR-0025 D2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolOutputPruningPolicy {
    /// Derives the byte threshold from `input_budget`:
    /// `(input_budget * 4) / 32`, clamped to `[MIN_PRUNE_TOOL_OUTPUT_BYTES, MAX_PRUNE_TOOL_OUTPUT_BYTES]`.
    #[default]
    Default,
    /// Uses an explicit byte threshold above which eligible tool outputs are pruned.
    Bytes(usize),
}

impl ToolOutputPruningPolicy {
    /// Resolves the byte threshold for a given `input_budget`.
    pub fn threshold_bytes(self, input_budget: u32) -> usize {
        match self {
            Self::Default => ((input_budget as usize).saturating_mul(4) / 32)
                .clamp(MIN_PRUNE_TOOL_OUTPUT_BYTES, MAX_PRUNE_TOOL_OUTPUT_BYTES),
            Self::Bytes(bytes) => bytes,
        }
    }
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

    /// Derives the summary output token cap from the resolved turn budget (ADR-0025 D3).
    ///
    /// Scales with the model window (`window / 8`, clamped to `[1024, 4096]`) while never
    /// exceeding the turn's resolved `output_reserve`, giving the 6-section structured template
    /// adequate room without starving summarization input.
    pub fn summary_output_cap(self) -> u32 {
        let ceiling = (self.window / 8).clamp(1_024, 4_096);
        self.output_reserve.min(ceiling).max(1)
    }
}

/// The S1 estimator (`huginn-utf8-bytes-div-four` v1): ceil(bytes / 4).
pub fn estimate_tokens_from_bytes(bytes: usize) -> usize {
    bytes.div_ceil(4)
}
