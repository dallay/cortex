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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextReport {
    pub request_kind: ContextRequestKind,
    pub estimator_id: &'static str,
    pub estimator_version: u32,
    pub contributions: Vec<ContextContribution>,
    pub category_estimates: BTreeMap<ContextCategory, ContextCategoryEstimate>,
    pub estimated_tokens: usize,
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
        }
    }
}

pub trait ContextReportObserver: Send + Sync {
    fn observe(&self, report: &ContextReport);
}
