use huginn_core::context::{
    ContextAuthorityClass, ContextCategory, ContextContribution, ContextContributionState,
    ContextExclusionReason, ContextInclusionReason, ContextOrigin, ContextReport,
    ContextRequestKind,
};

#[test]
fn report_aggregates_estimates_by_category_without_calling_them_usage() {
    let report = ContextReport::new(
        ContextRequestKind::Turn,
        vec![
            ContextContribution {
                category: ContextCategory::ConversationMessage,
                origin: ContextOrigin::SessionMessage { index: 0 },
                authority: ContextAuthorityClass::ContextualData,
                content_hash: format!("sha256:{}", "a".repeat(64)),
                state: ContextContributionState::Included {
                    reason: ContextInclusionReason::AfterCheckpointBoundary,
                },
                estimated_tokens: 7,
            },
            ContextContribution {
                category: ContextCategory::ConversationMessage,
                origin: ContextOrigin::SessionMessage { index: 1 },
                authority: ContextAuthorityClass::ContextualData,
                content_hash: format!("sha256:{}", "b".repeat(64)),
                state: ContextContributionState::Excluded {
                    reason: ContextExclusionReason::CoveredByCheckpoint,
                },
                estimated_tokens: 3,
            },
        ],
    );

    assert_eq!(report.request_kind, ContextRequestKind::Turn);
    assert!(!report.estimator_id.is_empty());
    assert!(report.estimator_version > 0);
    assert_eq!(report.estimated_tokens, 7);
    let category = report
        .category_estimates
        .get(&ContextCategory::ConversationMessage)
        .unwrap();
    assert_eq!(category.included_contributions, 1);
    assert_eq!(category.excluded_contributions, 1);
    assert_eq!(category.included_estimated_tokens, 7);
    assert_eq!(category.excluded_estimated_tokens, 3);
}
