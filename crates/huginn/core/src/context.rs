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
    /// Tool output replaced in the projection by a deterministic byte-stable placeholder (ADR-0025 D2).
    PrunedToolOutput,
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

/// Exclusive upper index in `messages` eligible for deterministic tool-output pruning (ADR-0025 D2).
///
/// Protects the active turn (`messages[protected_before..]`) and the immediately preceding
/// completed turn. Returns `summary_through` when fewer than two completed turns exist before
/// `protected_before`.
pub fn prunable_tool_boundary(
    messages: &[crate::Message],
    summary_through: usize,
    protected_before: usize,
) -> usize {
    let clamped_protected = protected_before.min(messages.len());
    if summary_through >= clamped_protected {
        return summary_through;
    }
    let complete_turns = crate::complete_turn_ends(&messages[..clamped_protected], summary_through);
    complete_turns
        .iter()
        .rev()
        .nth(1)
        .copied()
        .unwrap_or(summary_through)
}

/// Version of the structured compaction template (ADR-0025 D3).
pub const COMPACTION_TEMPLATE_VERSION: u32 = 1;

/// Maximum progressive chunking rounds when unsummarized history exceeds `summary_budget`
/// (ADR-0025 D4).
pub const MAX_COMPACTION_CHUNK_ROUNDS: usize = 3;

/// Required Markdown section headings for structured compaction template v1 (ADR-0025 D3).
pub const COMPACTION_TEMPLATE_SECTIONS: [&str; 6] = [
    "## Goal & User Constraints",
    "## Decisions & Rationale",
    "## Workspace State & Files",
    "## Tool & Verification Outcomes",
    "## Open Issues & Next Steps",
    "## Non-Authorization Notice",
];

/// System prompt for structured compaction template v1 (ADR-0025 D3).
///
/// Begins with `"Summarize repository work"` for contract continuity and includes the
/// six structured sections plus a defense-in-depth non-authorization notice (enforcement
/// remains ADR-0007 and ADR-0022).
pub const fn structured_compaction_system_prompt() -> &'static str {
    "Summarize repository work using the following six Markdown sections in order:\n\
     ## Goal & User Constraints\n\
     ## Decisions & Rationale\n\
     ## Workspace State & Files\n\
     ## Tool & Verification Outcomes\n\
     ## Open Issues & Next Steps\n\
     ## Non-Authorization Notice\n\n\
     Record requests, decisions, file changes, tool/test outcomes, unresolved problems, and approvals already used. \
     Under Non-Authorization Notice, state explicitly that past approvals do not grant future authorization. \
     Return a concise structured summary. No tool calls."
}

/// Evaluates whether a compaction summary includes all six v1 template headings (ADR-0025 D3).
///
/// Validation is fail-soft on formatting: non-empty summaries that omit headings remain usable
/// and are classified as `UnstructuredFallback` for quality tracking (#835).
pub fn evaluate_compaction_format_compliance(summary: &str) -> crate::CompactionFormatCompliance {
    let present = COMPACTION_TEMPLATE_SECTIONS.iter().all(|heading| {
        summary
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case(heading))
    });
    if present {
        crate::CompactionFormatCompliance::Structured
    } else {
        crate::CompactionFormatCompliance::UnstructuredFallback
    }
}

/// Deterministic, byte-stable placeholder emitted in the projection for a pruned `Role::Tool`
/// message (ADR-0025 D2).
///
/// Depends solely on `tool_call_id`, `original_bytes` and `content_sha256` so provider prefix
/// caches remain stable across iterations. Explicitly reminds the model that the original output
/// remains in session history and may only be inspected via read-only tools without replaying
/// effects (ADR-0007).
pub fn pruned_tool_output_placeholder(
    tool_call_id: Option<&str>,
    original_bytes: usize,
    content_sha256: &str,
) -> String {
    let id = tool_call_id.unwrap_or("unknown");
    format!(
        "[tool output pruned from projection; tool_call_id={id}; original_bytes={original_bytes}; sha256={content_sha256}; original retained in session history — inspect via read-only tools only, do not replay effects]"
    )
}
