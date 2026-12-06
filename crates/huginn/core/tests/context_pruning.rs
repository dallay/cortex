use huginn_core::{
    budget::{ToolOutputPruningPolicy, MAX_PRUNE_TOOL_OUTPUT_BYTES, MIN_PRUNE_TOOL_OUTPUT_BYTES},
    context::{prunable_tool_boundary, pruned_tool_output_placeholder},
    Message, Role, ToolCall,
};

#[test]
fn default_pruning_threshold_scales_with_input_budget_and_clamps() {
    let policy = ToolOutputPruningPolicy::Default;
    // Small budget clamps to MIN_PRUNE_TOOL_OUTPUT_BYTES
    assert_eq!(policy.threshold_bytes(1_024), MIN_PRUNE_TOOL_OUTPUT_BYTES);
    // Mid-range budget scales smoothly: 25_396 * 4 / 32 = 3_174
    let mid = policy.threshold_bytes(25_396);
    assert!(mid > MIN_PRUNE_TOOL_OUTPUT_BYTES && mid < MAX_PRUNE_TOOL_OUTPUT_BYTES);
    assert_eq!(mid, 3_174);
    // Large budget clamps to MAX_PRUNE_TOOL_OUTPUT_BYTES
    assert_eq!(policy.threshold_bytes(200_000), MAX_PRUNE_TOOL_OUTPUT_BYTES);
}

#[test]
fn explicit_pruning_threshold_overrides_budget_derivation() {
    let policy = ToolOutputPruningPolicy::Bytes(1_500);
    assert_eq!(policy.threshold_bytes(1_024), 1_500);
    assert_eq!(policy.threshold_bytes(200_000), 1_500);
}

#[test]
fn pruned_tool_placeholder_is_deterministic_and_notes_read_only_retention() {
    let digest = "a".repeat(64);
    let first = pruned_tool_output_placeholder(Some("call-42"), 8_192, &digest);
    let second = pruned_tool_output_placeholder(Some("call-42"), 8_192, &digest);
    assert_eq!(first, second);
    assert!(first.contains("call-42"));
    assert!(first.contains("8192"));
    assert!(first.contains(&digest));
    assert!(first.contains("retained in session history"));
    assert!(first.contains("read-only"));
    assert!(first.contains("do not replay effects"));
}

#[test]
fn prunable_tool_boundary_protects_active_turn_and_previous_completed_turn() {
    let messages = vec![
        // Turn 1 (complete, indices 0..4) — prunable when turn 3 is active
        Message::text(Role::User, "turn 1"),
        Message {
            role: Role::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({}),
            }],
            tool_call_id: None,
        },
        Message::tool("c1".into(), "big output 1".into()),
        Message::text(Role::Assistant, "done 1"),
        // Turn 2 (immediately preceding completed turn, indices 4..8) — protected
        Message::text(Role::User, "turn 2"),
        Message {
            role: Role::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "c2".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({}),
            }],
            tool_call_id: None,
        },
        Message::tool("c2".into(), "big output 2".into()),
        Message::text(Role::Assistant, "done 2"),
        // Turn 3 (active turn, index 8) — protected
        Message::text(Role::User, "turn 3"),
    ];

    // With summary_through = 0 and protected_before = 8:
    // Turn 1 ends at 4, Turn 2 ends at 8 -> prunable boundary is 4 (Turn 2 & Turn 3 protected).
    assert_eq!(prunable_tool_boundary(&messages, 0, 8), 4);

    // If summary_through already covers Turn 1 (4), only Turn 2 is complete before Turn 3 -> nothing prunable.
    assert_eq!(prunable_tool_boundary(&messages, 4, 8), 4);

    // If only 1 completed turn exists before active turn -> nothing prunable.
    assert_eq!(prunable_tool_boundary(&messages[..5], 0, 4), 0);
}
