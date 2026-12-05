use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::loop_engine::{LoopConfig, StandardLoop};
use huginn_conformance::assert_context_report_conforms;
use huginn_core::{
    budget::{HeadroomPolicy, ModelLimitSource, ModelLimits, ToolOutputPruningPolicy},
    context::{
        ContextContributionState, ContextInclusionReason, ContextOrigin, ContextReport,
        ContextReportObserver, COMPACTION_TEMPLATE_SECTIONS, COMPACTION_TEMPLATE_VERSION,
    },
    AgentLoop, ApprovalDecision, ApprovalPolicy, ApprovalRequest, CancellationToken,
    CompactionFormatCompliance, CompactionTrigger, ContextCheckpointRecord, Event, EventSink,
    InstructionSource, Message, ModelDelta, ModelProvider, ModelRequest, Result, Role, Session,
    SessionInfo, SessionStore, ToolCall, ToolDefinition, ToolRegistry, TurnId, UsageAttribution,
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
};

struct EmptyInstructions;

#[async_trait]
impl InstructionSource for EmptyInstructions {
    async fn load(&self, _: &Path) -> Result<String> {
        Ok(String::new())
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

struct DenyAll;

#[async_trait]
impl ApprovalPolicy for DenyAll {
    async fn approve(&self, _: &ApprovalRequest, _: CancellationToken) -> Result<ApprovalDecision> {
        Ok(ApprovalDecision::Reject)
    }
}

#[derive(Default)]
struct MemoryCheckpointStore {
    session: Mutex<Option<Session>>,
    checkpoints: Mutex<Vec<ContextCheckpointRecord>>,
}

#[async_trait]
impl SessionStore for MemoryCheckpointStore {
    async fn save(&self, session: &Session) -> Result<()> {
        *self.session.lock().unwrap() = Some(session.clone());
        Ok(())
    }

    async fn save_with_checkpoint(
        &self,
        session: &Session,
        checkpoint: &ContextCheckpointRecord,
    ) -> Result<()> {
        self.checkpoints.lock().unwrap().push(checkpoint.clone());
        *self.session.lock().unwrap() = Some(session.clone());
        Ok(())
    }

    async fn load(&self, _: &str) -> Result<Session> {
        Ok(self.session.lock().unwrap().clone().unwrap())
    }

    async fn list(&self) -> Result<Vec<SessionInfo>> {
        Ok(vec![])
    }

    async fn list_checkpoints(&self, _: &str) -> Result<Vec<ContextCheckpointRecord>> {
        Ok(self.checkpoints.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<Event>>);

impl EventSink for Events {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

#[derive(Default)]
struct Reports(Mutex<Vec<ContextReport>>);

impl ContextReportObserver for Reports {
    fn observe(&self, report: &ContextReport) {
        self.0.lock().unwrap().push(report.clone());
    }
}

struct ScriptedModel {
    window: u32,
    responses: Mutex<VecDeque<Result<Vec<ModelDelta>>>>,
}

#[async_trait]
impl ModelProvider for ScriptedModel {
    fn attribution(&self) -> Option<UsageAttribution> {
        Some(UsageAttribution {
            provider: Some("conformance".into()),
            connection: Some("conn".into()),
            model: "s3-model".into(),
        })
    }

    fn model_limits(&self) -> Option<ModelLimits> {
        Some(ModelLimits {
            context_window: self.window,
            max_output_tokens: Some(256),
            source: ModelLimitSource::Adapter,
        })
    }

    async fn stream(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(vec![ModelDelta::Text("ok".into()), ModelDelta::Finished]))?;
        Ok(futures::stream::iter(next.into_iter().map(Ok)).boxed())
    }
}

fn structured_summary(tag: &str) -> String {
    COMPACTION_TEMPLATE_SECTIONS
        .iter()
        .map(|h| format!("{h}\n- {tag}"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[tokio::test]
async fn s3_conformance_non_destructive_pruning_append_only_lineage_recovery_and_branching() {
    let mut session = Session::new("/tmp/workspace".into());
    // Turn 1 with large tool output
    session.messages.push(Message::text(Role::User, "turn 1"));
    session.messages.push(Message {
        role: Role::Assistant,
        content: String::new(),
        images: vec![],
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({}),
        }],
        tool_call_id: None,
    });
    session
        .messages
        .push(Message::tool("c1".into(), "X".repeat(5_500)));
    session
        .messages
        .push(Message::text(Role::Assistant, "turn 1 done"));
    session.events.extend([
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(1),
        },
        Event::TurnFinished { turn: TurnId(1) },
    ]);
    // Turn 2 (protected when Turn 3 runs)
    session.messages.push(Message::text(Role::User, "turn 2"));
    session
        .messages
        .push(Message::text(Role::Assistant, "turn 2 done"));
    session.events.extend([
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(2),
        },
        Event::TurnFinished { turn: TurnId(2) },
    ]);
    session.turn_seq = 2;

    let original_tool_payload = session.messages[2].content.clone();
    let store = Arc::new(MemoryCheckpointStore::default());
    let reports = Arc::new(Reports::default());
    let model = Arc::new(ScriptedModel {
        window: 2_048,
        responses: Mutex::new(VecDeque::from([
            // Turn 3 reply (pruning skips compaction!)
            Ok(vec![
                ModelDelta::Text("turn 3 done".into()),
                ModelDelta::Finished,
            ]),
            // Manual compact #1 (covers turns 1..3)
            Ok(vec![
                ModelDelta::Text(structured_summary("cp1")),
                ModelDelta::Finished,
            ]),
            // Turn 4 reply
            Ok(vec![
                ModelDelta::Text("turn 4 done".into()),
                ModelDelta::Finished,
            ]),
            // Manual compact #2 (covers turn 4, chained to cp1)
            Ok(vec![
                ModelDelta::Text(structured_summary("cp2")),
                ModelDelta::Finished,
            ]),
            // Failed compact #3 (empty summary -> fail closed, no state mutation)
            Ok(vec![ModelDelta::Text("   ".into()), ModelDelta::Finished]),
        ])),
    });
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: store.clone(),
        instructions: Arc::new(EmptyInstructions),
        config: LoopConfig {
            context_report_observer: Some(reports.clone()),
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            tool_output_pruning: ToolOutputPruningPolicy::Default,
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    // 1. Run Turn 3 -> deterministic pruning activates, skips summarization, reports conform.
    agent
        .run(
            &mut session,
            "turn 3".into(),
            &DenyAll,
            &Events::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(session.messages[2].content, original_tool_payload);
    assert!(session.summary.is_none());
    let turn3_report = reports.0.lock().unwrap()[0].clone();
    assert_context_report_conforms(&turn3_report).unwrap();
    assert!(turn3_report.contributions.iter().any(|c| {
        c.origin == ContextOrigin::SessionMessage { index: 2 }
            && c.state
                == ContextContributionState::Included {
                    reason: ContextInclusionReason::PrunedToolOutput,
                }
    }));

    // 2. First manual compaction -> cp1 persisted with template_version=1 & Structured.
    agent
        .compact(&mut session, &Events::default(), CancellationToken::new())
        .await
        .unwrap();
    // 3. Run Turn 4 & second manual compaction -> cp2 chained to cp1.
    agent
        .run(
            &mut session,
            "turn 4".into(),
            &DenyAll,
            &Events::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    agent
        .compact(&mut session, &Events::default(), CancellationToken::new())
        .await
        .unwrap();

    let chain = store.list_checkpoints(&session.id).await.unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0].template_version, Some(COMPACTION_TEMPLATE_VERSION));
    assert_eq!(
        chain[0].format_compliance,
        Some(CompactionFormatCompliance::Structured)
    );
    assert_eq!(chain[0].trigger, Some(CompactionTrigger::Manual));
    assert_eq!(
        chain[1].parent_checkpoint_id.as_deref(),
        Some(chain[0].checkpoint_id.as_str())
    );

    // 4. Failed compaction on Turn 5 preserves cp2 & history atomically.
    session.messages.push(Message::text(Role::User, "turn 5"));
    session
        .messages
        .push(Message::text(Role::Assistant, "turn 5 done"));
    session.events.extend([
        Event::TurnStarted {
            session_id: session.id.clone(),
            turn: TurnId(5),
        },
        Event::TurnFinished { turn: TurnId(5) },
    ]);
    session.turn_seq = 5;
    assert!(agent
        .compact(&mut session, &Events::default(), CancellationToken::new())
        .await
        .is_err());
    assert_eq!(store.list_checkpoints(&session.id).await.unwrap().len(), 2);
    assert_eq!(session.summary_through, chain[1].covered_through);

    // 5. Historical branching at Turn 3 (after cp1, before cp2) selects cp1 and verifies digest.
    let (branch, copied) = session
        .fork_completed_turn_with_checkpoints(3, &chain, sha256_prefixed)
        .unwrap();
    assert_eq!(copied, vec![chain[0].clone()]);
    assert_eq!(branch.summary_through, chain[0].covered_through);
    assert_eq!(branch.context_checkpoint_lineage, Some(chain[0].lineage()));
    // Original history preserved verbatim.
    assert_eq!(session.messages[2].content, original_tool_payload);
}
