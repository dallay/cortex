use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::loop_engine::{LoopConfig, StandardLoop};
use huginn_core::{
    budget::{HeadroomPolicy, ModelLimitSource, ModelLimits, ToolOutputPruningPolicy},
    context::{
        ContextBudgetAccounting, ContextContributionState, ContextInclusionReason, ContextOrigin,
        ContextReport, ContextReportObserver, ContextRequestKind,
    },
    AgentLoop, ApprovalDecision, ApprovalPolicy, ApprovalRequest, CancellationToken, Event,
    EventSink, InstructionSource, Message, ModelDelta, ModelProvider, ModelRequest, Result, Role,
    Session, SessionInfo, SessionStore, ToolCall, ToolDefinition, ToolRegistry, UsageAttribution,
};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
};

struct Instructions;

#[async_trait]
impl InstructionSource for Instructions {
    async fn load(&self, _: &Path) -> Result<String> {
        Ok(String::new())
    }
}

#[derive(Default)]
struct MemorySessions(Mutex<Option<Session>>);

#[async_trait]
impl SessionStore for MemorySessions {
    async fn save(&self, session: &Session) -> Result<()> {
        *self.0.lock().unwrap() = Some(session.clone());
        Ok(())
    }

    async fn load(&self, _: &str) -> Result<Session> {
        Ok(self.0.lock().unwrap().clone().unwrap())
    }

    async fn list(&self) -> Result<Vec<SessionInfo>> {
        Ok(vec![])
    }
}

struct Events;

impl EventSink for Events {
    fn emit(&self, _: Event) {}
}

struct AutoApprove;

#[async_trait]
impl ApprovalPolicy for AutoApprove {
    async fn approve(&self, _: &ApprovalRequest, _: CancellationToken) -> Result<ApprovalDecision> {
        Ok(ApprovalDecision::ApproveOnce)
    }
}

struct EmptyTools;

impl ToolRegistry for EmptyTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![]
    }

    fn get(&self, _: &str) -> Option<Arc<dyn huginn_core::Tool>> {
        None
    }
}

#[derive(Default)]
struct Reports(Mutex<Vec<ContextReport>>);

impl ContextReportObserver for Reports {
    fn observe(&self, report: &ContextReport) {
        self.0.lock().unwrap().push(report.clone());
    }
}

impl Reports {
    fn snapshot(&self) -> Vec<ContextReport> {
        self.0.lock().unwrap().clone()
    }
}

struct ScriptedModel {
    attribution: UsageAttribution,
    limits: ModelLimits,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    responses: Mutex<VecDeque<Vec<ModelDelta>>>,
}

impl ScriptedModel {
    fn new(
        context_window: u32,
        responses: Vec<Vec<ModelDelta>>,
    ) -> (Arc<Self>, Arc<Mutex<Vec<ModelRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let model = Arc::new(Self {
            attribution: UsageAttribution {
                provider: Some("fixture".into()),
                connection: Some("test-connection".into()),
                model: format!("window-{context_window}"),
            },
            limits: ModelLimits {
                context_window,
                max_output_tokens: Some(256),
                source: ModelLimitSource::Adapter,
            },
            requests: requests.clone(),
            responses: Mutex::new(responses.into()),
        });
        (model, requests)
    }
}

#[async_trait]
impl ModelProvider for ScriptedModel {
    fn attribution(&self) -> Option<UsageAttribution> {
        Some(self.attribution.clone())
    }

    fn model_limits(&self) -> Option<ModelLimits> {
        Some(self.limits)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        self.requests.lock().unwrap().push(request);
        let deltas = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![ModelDelta::Text("ok".into()), ModelDelta::Finished]);
        Ok(futures::stream::iter(deltas.into_iter().map(Ok)).boxed())
    }
}

fn assistant_tool_call(id: &str, name: &str) -> Message {
    Message {
        role: Role::Assistant,
        content: String::new(),
        images: vec![],
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        }],
        tool_call_id: None,
    }
}

fn session_with_two_tool_turns(old_tool_bytes: usize, recent_tool_bytes: usize) -> Session {
    let mut session = Session::new("/tmp/workspace".into());
    // Turn 1 (older completed turn — eligible for pruning when Turn 3 runs)
    session
        .messages
        .push(Message::text(Role::User, "read old file"));
    session
        .messages
        .push(assistant_tool_call("call-old", "read_file"));
    session
        .messages
        .push(Message::tool("call-old".into(), "A".repeat(old_tool_bytes)));
    session
        .messages
        .push(Message::text(Role::Assistant, "finished turn 1"));
    // Turn 2 (immediately preceding completed turn — protected from pruning)
    session
        .messages
        .push(Message::text(Role::User, "read recent file"));
    session
        .messages
        .push(assistant_tool_call("call-recent", "read_file"));
    session.messages.push(Message::tool(
        "call-recent".into(),
        "B".repeat(recent_tool_bytes),
    ));
    session
        .messages
        .push(Message::text(Role::Assistant, "finished turn 2"));
    session
}

#[tokio::test]
async fn pruning_old_tool_output_skips_summarization_preserves_history_and_reports_pruned_state() {
    // Window 2048, output_reserve 256, headroom 256 -> input_budget = 1536 tokens (~6144 bytes).
    // Turn 1 tool output is 6000 bytes (~1500 tokens), pushing total over input_budget.
    // Turn 2 tool output is 800 bytes (~200 tokens), protected.
    let mut session = session_with_two_tool_turns(6_000, 800);
    let original_old_content = session.messages[2].content.clone();
    let original_recent_content = session.messages[6].content.clone();

    let (model, requests) = ScriptedModel::new(
        2_048,
        vec![vec![
            ModelDelta::Text("answer after pruning".into()),
            ModelDelta::Finished,
        ]],
    );
    let reports = Arc::new(Reports::default());
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: Arc::new(MemorySessions::default()),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            context_report_observer: Some(reports.clone()),
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            tool_output_pruning: ToolOutputPruningPolicy::Default,
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    agent
        .run(
            &mut session,
            "continue work".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Only 1 request was sent: summarization was skipped!
    let recorded_requests = requests.lock().unwrap();
    assert_eq!(recorded_requests.len(), 1);
    assert!(session.summary.is_none());
    assert_eq!(session.summary_through, 0);

    // Non-destructive: Session.messages still holds verbatim original tool outputs.
    assert_eq!(session.messages[2].content, original_old_content);
    assert_eq!(session.messages[6].content, original_recent_content);

    // In the projected request: Turn 1's tool output is pruned, Turn 2's is untouched.
    let sent = &recorded_requests[0].messages;
    let old_tool = sent
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-old"))
        .expect("old tool result must remain paired in projection");
    assert!(old_tool.content.contains("call-old"));
    assert!(old_tool.content.contains("6000"));
    assert!(old_tool.content.contains("retained in session history"));
    assert!(old_tool.content.len() < original_old_content.len());

    let recent_tool = sent
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-recent"))
        .expect("recent tool result must remain in projection");
    assert_eq!(recent_tool.content, original_recent_content);

    // ContextReport marks Turn 1's tool message as PrunedToolOutput.
    let observed = reports.snapshot();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].request_kind, ContextRequestKind::Turn);
    let old_contrib = observed[0]
        .contributions
        .iter()
        .find(|c| c.origin == ContextOrigin::SessionMessage { index: 2 })
        .expect("old tool contribution present");
    assert_eq!(
        old_contrib.state,
        ContextContributionState::Included {
            reason: ContextInclusionReason::PrunedToolOutput,
        }
    );
    let recent_contrib = observed[0]
        .contributions
        .iter()
        .find(|c| c.origin == ContextOrigin::SessionMessage { index: 6 })
        .expect("recent tool contribution present");
    assert_eq!(
        recent_contrib.state,
        ContextContributionState::Included {
            reason: ContextInclusionReason::AfterCheckpointBoundary,
        }
    );
}

#[tokio::test]
async fn pruned_projection_is_byte_stable_across_turns_and_invalidates_stale_usage_anchor() {
    // Window 2048, output_reserve 256, headroom 256 -> input_budget = 1536 tokens.
    // Keep Turn 1's tool output (3200 bytes) under input_budget initially so Turn 3 dispatches
    // without pruning and establishes a real production ContextUsageAnchor (with provider
    // input_tokens = 1500). Turn 4 pushes that real provider-anchored total past input_budget,
    // proving the unchanged projection accepts the anchor, then pruning activates and invalidates
    // it (falling back to Estimated), and Turn 5 keeps the placeholder byte-identical and re-anchors.
    let mut session = session_with_two_tool_turns(3_200, 400);
    let (model, requests) = ScriptedModel::new(
        2_048,
        vec![
            vec![
                ModelDelta::Usage {
                    input_tokens: Some(1_500),
                    output_tokens: Some(10),
                    semantics: huginn_core::UsageSemantics::Cumulative,
                },
                ModelDelta::Text("turn 3 reply".into()),
                ModelDelta::Finished,
            ],
            vec![
                ModelDelta::Usage {
                    input_tokens: Some(600),
                    output_tokens: Some(10),
                    semantics: huginn_core::UsageSemantics::Cumulative,
                },
                ModelDelta::Text("turn 4 reply".into()),
                ModelDelta::Finished,
            ],
            vec![
                ModelDelta::Usage {
                    input_tokens: Some(640),
                    output_tokens: Some(10),
                    semantics: huginn_core::UsageSemantics::Cumulative,
                },
                ModelDelta::Text("turn 5 reply".into()),
                ModelDelta::Finished,
            ],
        ],
    );

    let reports = Arc::new(Reports::default());
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: Arc::new(MemorySessions::default()),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            context_report_observer: Some(reports.clone()),
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            tool_output_pruning: ToolOutputPruningPolicy::Default,
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    // Turn 3 runs without pruning and establishes a genuine production anchor (1500 tokens).
    agent
        .run(
            &mut session,
            "turn 3".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(session.pruned_tool_messages.is_empty());
    let established_anchor = session
        .context_usage_anchor
        .clone()
        .expect("turn 3 must establish a real production usage anchor");
    assert_eq!(established_anchor.input_tokens, 1_500);

    // Turn 4's prompt pushes the real provider-anchored count (1500 + delta) over input_budget (1536),
    // which activates pruning on call-old and invalidates the pre-pruning anchor!
    agent
        .run(
            &mut session,
            "turn 4 prompt pushing provider-anchored total past input budget".repeat(4),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(session.pruned_tool_messages.contains(&2));

    // Turn 5 keeps call-old pruned with byte-identical placeholder AND reuses Turn 4's anchor (600).
    agent
        .run(
            &mut session,
            "turn 5".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    let pruned_turn_4 = recorded[1]
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-old"))
        .unwrap();
    let pruned_turn_5 = recorded[2]
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-old"))
        .unwrap();
    assert_eq!(pruned_turn_4.content, pruned_turn_5.content);

    let observed = reports.snapshot();
    assert_eq!(observed.len(), 3);
    // Turn 4 invalidated the pre-pruning production anchor and fell back to Estimated.
    assert!(matches!(
        observed[1].budget.as_ref().unwrap().accounting,
        ContextBudgetAccounting::Estimated { .. }
    ));
    // Turn 5 preserved byte-stability and re-used Turn 4's ProviderAnchored count (600).
    assert!(matches!(
        observed[2].budget.as_ref().unwrap().accounting,
        ContextBudgetAccounting::ProviderAnchored {
            provider_input_tokens: 600,
            ..
        }
    ));
}

#[tokio::test]
async fn compaction_still_runs_when_pruning_alone_is_insufficient() {
    // Window 2048, output_reserve 256, headroom 256 -> input_budget = 1536 tokens (~6144 bytes).
    // Turn 1 user (3600 bytes) + Turn 2 protected tool (2800 bytes) exceed input_budget even
    // after Turn 1's tool output (1000 bytes) is pruned, while Turn 1 itself fits summary_budget.
    let mut session = session_with_two_tool_turns(1_000, 2_800);
    session.messages[0].content = "U".repeat(3_600);

    let (model, requests) = ScriptedModel::new(
        2_048,
        vec![
            vec![
                ModelDelta::Text("compact summary".into()),
                ModelDelta::Finished,
            ],
            vec![
                ModelDelta::Text("final answer".into()),
                ModelDelta::Finished,
            ],
        ],
    );
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: Arc::new(MemorySessions::default()),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            tool_output_pruning: ToolOutputPruningPolicy::Bytes(256),
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    agent
        .run(
            &mut session,
            "continue".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Request 1 = summary, Request 2 = turn.
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(session.summary.as_deref(), Some("compact summary"));
    assert_eq!(session.summary_through, 4);
    // Pruned indices covered by the new checkpoint are cleaned up.
    assert!(session.pruned_tool_messages.is_empty());
}
