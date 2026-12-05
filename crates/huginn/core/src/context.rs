use std::collections::BTreeMap;

pub const CONTEXT_ESTIMATOR_ID: &str = "huginn-utf8-bytes-div-four";
pub const CONTEXT_ESTIMATOR_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContextCategory {
    HostPolicy,
    RepositoryInstructions,
    SkillCatalog,
    InvokedSkill,
    ActiveCheckpoint,
    ConversationMessage,
    SummaryHistory,
    ToolDefinition,
}

impl ContextCategory {
    /// Stable lowercase label for reports and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostPolicy => "host_policy",
            Self::RepositoryInstructions => "repository_instructions",
            Self::SkillCatalog => "skill_catalog",
            Self::InvokedSkill => "invoked_skill",
            Self::ActiveCheckpoint => "active_checkpoint",
            Self::ConversationMessage => "conversation_message",
            Self::SummaryHistory => "summary_history",
            Self::ToolDefinition => "tool_definition",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAuthorityClass {
    HostPolicy,
    DelegatedGuidance,
    ContextualData,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextOrigin {
    HostPolicy,
    RepositoryInstructions,
    SkillCatalog,
    InvokedSkill,
    ActiveCheckpoint,
    SessionMessage { index: usize },
    SummaryInput,
    ToolDefinition { name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextExclusionReason {
    Absent,
    Empty,
    NotInvoked,
    CoveredByCheckpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextInclusionReason {
    RequiredHostPolicy,
    AvailableSource,
    SelectedSkill,
    ActiveCheckpoint,
    AfterCheckpointBoundary,
    SummarySource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextContributionState {
    Included { reason: ContextInclusionReason },
    Excluded { reason: ContextExclusionReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRequestKind {
    Turn,
    Summary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextContribution {
    pub category: ContextCategory,
    pub origin: ContextOrigin,
    pub authority: ContextAuthorityClass,
    pub content_hash: String,
    pub state: ContextContributionState,
    pub estimated_tokens: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextCategoryEstimate {
    pub included_contributions: usize,
    pub excluded_contributions: usize,
    pub included_estimated_tokens: usize,
    pub excluded_estimated_tokens: usize,
}

/// How the input token total in a `ContextBudgetReport` was accounted (ADR-0024 D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextBudgetAccounting {
    /// Counted solely by the host estimator; never a provider-reported count.
    Estimated {
        /// Estimated input tokens from the host counter.
        estimated_tokens: usize,
    },
    /// Anchored to the last provider-reported input count plus an estimate of later items.
    ProviderAnchored {
        /// Last provider-reported input token count.
        provider_input_tokens: u64,
        /// Estimated tokens added after the anchored request.
        delta_estimated_tokens: usize,
        /// Combined input token total used for budget checks.
        total_tokens: usize,
    },
}

impl ContextBudgetAccounting {
    /// Input token total used for budget comparisons.
    pub const fn total_tokens(self) -> usize {
        match self {
            Self::Estimated { estimated_tokens } => estimated_tokens,
            Self::ProviderAnchored { total_tokens, .. } => total_tokens,
        }
    }

    /// True when the count contains no provider-reported anchor.
    pub const fn is_estimated(self) -> bool {
        matches!(self, Self::Estimated { .. })
    }
}

/// Per-request budget breakdown attached to a `ContextReport` (ADR-0024 D1, D2, D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextBudgetReport {
    pub window: u32,
    pub output_reserve: u32,
    pub headroom: u32,
    pub input_budget: u32,
    pub limit_source: crate::budget::ModelLimitSource,
    pub accounting: ContextBudgetAccounting,
    pub category_tokens: BTreeMap<ContextCategory, usize>,
    pub remaining_input_tokens: usize,
}

impl ContextBudgetReport {
    pub fn from_budget(
        budget: crate::budget::ContextBudget,
        accounting: ContextBudgetAccounting,
        category_estimates: &BTreeMap<ContextCategory, ContextCategoryEstimate>,
    ) -> Self {
        let category_tokens = category_estimates
            .iter()
            .map(|(&category, estimate)| (category, estimate.included_estimated_tokens))
            .collect();
        let remaining_input_tokens =
            (budget.input_budget as usize).saturating_sub(accounting.total_tokens());
        Self {
            window: budget.window,
            output_reserve: budget.output_reserve,
            headroom: budget.headroom,
            input_budget: budget.input_budget,
            limit_source: budget.source,
            accounting,
            category_tokens,
            remaining_input_tokens,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextReport {
    pub request_kind: ContextRequestKind,
    pub estimator_id: &'static str,
    pub estimator_version: u32,
    pub contributions: Vec<ContextContribution>,
    pub category_estimates: BTreeMap<ContextCategory, ContextCategoryEstimate>,
    pub estimated_tokens: usize,
    pub budget: Option<ContextBudgetReport>,
}

impl ContextReport {
    pub fn new(request_kind: ContextRequestKind, contributions: Vec<ContextContribution>) -> Self {
        let mut category_estimates: BTreeMap<ContextCategory, ContextCategoryEstimate> =
            BTreeMap::new();
        let mut estimated_tokens = 0_usize;
        for contribution in &contributions {
            let estimate = category_estimates.entry(contribution.category).or_default();
            match contribution.state {
                ContextContributionState::Included { .. } => {
                    estimate.included_contributions += 1;
                    estimate.included_estimated_tokens += contribution.estimated_tokens;
                    estimated_tokens += contribution.estimated_tokens;
                }
                ContextContributionState::Excluded { .. } => {
                    estimate.excluded_contributions += 1;
                    estimate.excluded_estimated_tokens += contribution.estimated_tokens;
                }
            }
        }
        Self {
            request_kind,
            estimator_id: CONTEXT_ESTIMATOR_ID,
            estimator_version: CONTEXT_ESTIMATOR_VERSION,
            contributions,
            category_estimates,
            estimated_tokens,
            budget: None,
        }
    }

    pub fn with_budget(mut self, budget: ContextBudgetReport) -> Self {
        self.budget = Some(budget);
        self
    }
}

pub trait ContextReportObserver: Send + Sync {
    fn observe(&self, report: &ContextReport);
}
