use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::loop_engine::{LoopConfig, StandardLoop};
use huginn_core::{
    budget::{HeadroomPolicy, ModelLimitSource, ModelLimits},
    context::{COMPACTION_TEMPLATE_SECTIONS, COMPACTION_TEMPLATE_VERSION},
    AgentLoop, CancellationToken, CompactionFormatCompliance, CompactionTrigger,
    ContextCheckpointRecord, Event, EventSink, InstructionSource, Message, ModelDelta,
    ModelProvider, ModelRequest, Result, Role, Session, SessionInfo, SessionStore, ToolCall,
    ToolDefinition, ToolRegistry, UsageAttribution,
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
struct RecordingSessions {
    session: Mutex<Option<Session>>,
    checkpoints: Mutex<Vec<ContextCheckpointRecord>>,
}

impl RecordingSessions {
    fn checkpoints(&self) -> Vec<ContextCheckpointRecord> {
        self.checkpoints.lock().unwrap().clone()
    }
}

#[async_trait]
impl SessionStore for RecordingSessions {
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
        Ok(self.checkpoints())
    }
}

#[derive(Default)]
struct RecordingEvents(Mutex<Vec<Event>>);

impl EventSink for RecordingEvents {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event);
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

struct ScriptedModel {
    limits: ModelLimits,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    responses: Mutex<VecDeque<Vec<ModelDelta>>>,
}

impl ScriptedModel {
    fn new(
        context_window: u32,
        max_output_tokens: Option<u32>,
        responses: Vec<Vec<ModelDelta>>,
    ) -> (Arc<Self>, Arc<Mutex<Vec<ModelRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let model = Arc::new(Self {
            limits: ModelLimits {
                context_window,
                max_output_tokens,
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
        Some(UsageAttribution {
            provider: Some("fixture".into()),
            connection: Some("test-connection".into()),
            model: "test-model".into(),
        })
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
            .unwrap_or_else(|| {
                vec![
                    ModelDelta::Text("fallback summary".into()),
                    ModelDelta::Finished,
                ]
            });
        Ok(futures::stream::iter(deltas.into_iter().map(Ok)).boxed())
    }
}

fn structured_summary_body(label: &str) -> String {
    COMPACTION_TEMPLATE_SECTIONS
        .iter()
        .map(|heading| format!("{heading}\n- {label}"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn add_turns(session: &mut Session, count: usize, bytes_per_turn: usize) {
    for index in 0..count {
        session.messages.push(Message::text(
            Role::User,
            format!("u{index}: {}", "x".repeat(bytes_per_turn)),
        ));
        session
            .messages
            .push(Message::text(Role::Assistant, format!("a{index}")));
    }
}

#[tokio::test]
async fn structured_summary_records_template_version_compliance_trigger_and_scaled_output_cap() {
    let mut session = Session::new("/tmp/workspace".into());
    add_turns(&mut session, 2, 100);

    let (model, requests) = ScriptedModel::new(
        32_768,
        Some(8_192),
        vec![vec![
            ModelDelta::Text(structured_summary_body("work")),
            ModelDelta::Finished,
        ]],
    );
    let sessions = Arc::new(RecordingSessions::default());
    let events = RecordingEvents::default();
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: sessions.clone(),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            max_output_tokens: 4_096,
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    agent
        .compact(&mut session, &events, CancellationToken::new())
        .await
        .unwrap();

    // Budget-derived output cap on 32k window scales to 4096 (no longer hardcoded 1024).
    let recorded_requests = requests.lock().unwrap();
    assert_eq!(recorded_requests.len(), 1);
    assert_eq!(recorded_requests[0].max_tokens, 4_096);
    assert!(recorded_requests[0].messages[0]
        .content
        .contains("## Non-Authorization Notice"));

    let checkpoints = sessions.checkpoints();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(
        checkpoints[0].template_version,
        Some(COMPACTION_TEMPLATE_VERSION)
    );
    assert_eq!(
        checkpoints[0].format_compliance,
        Some(CompactionFormatCompliance::Structured)
    );
    assert_eq!(checkpoints[0].trigger, Some(CompactionTrigger::Manual));

    // Additive Event::Compacted carries checkpoint_id and trigger.
    let compacted_event = events
        .0
        .lock()
        .unwrap()
        .iter()
        .find(|e| matches!(e, Event::Compacted { .. }))
        .cloned()
        .expect("compacted event emitted");
    assert!(matches!(
        compacted_event,
        Event::Compacted {
            through: 4,
            checkpoint_id: Some(ref id),
            trigger: Some(CompactionTrigger::Manual),
        } if id == &checkpoints[0].checkpoint_id
    ));
}

#[tokio::test]
async fn unstructured_summary_is_accepted_fail_soft_while_tool_calls_fail_closed() {
    let mut session = Session::new("/tmp/workspace".into());
    add_turns(&mut session, 2, 100);

    // Unstructured non-empty summary -> accepted with UnstructuredFallback.
    let (model, _) = ScriptedModel::new(
        16_384,
        Some(4_096),
        vec![vec![
            ModelDelta::Text("Plain prose summary without headings.".into()),
            ModelDelta::Finished,
        ]],
    );
    let sessions = Arc::new(RecordingSessions::default());
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: sessions.clone(),
        instructions: Arc::new(Instructions),
        config: LoopConfig::default(),
        lifecycle: CancellationToken::new(),
    };
    agent
        .compact(
            &mut session,
            &RecordingEvents::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        sessions.checkpoints()[0].format_compliance,
        Some(CompactionFormatCompliance::UnstructuredFallback)
    );

    // Summary returning tool_calls -> fail closed.
    let mut session2 = Session::new("/tmp/workspace".into());
    add_turns(&mut session2, 2, 100);
    let (bad_model, _) = ScriptedModel::new(
        16_384,
        Some(4_096),
        vec![vec![
            ModelDelta::Text("summary".into()),
            ModelDelta::ToolCall(ToolCall {
                id: "c1".into(),
                name: "run_shell".into(),
                arguments: serde_json::json!({}),
            }),
            ModelDelta::Finished,
        ]],
    );
    let sessions2 = Arc::new(RecordingSessions::default());
    let agent2 = StandardLoop {
        model: bad_model,
        tools: Arc::new(EmptyTools),
        sessions: sessions2.clone(),
        instructions: Arc::new(Instructions),
        config: LoopConfig::default(),
        lifecycle: CancellationToken::new(),
    };
    assert!(agent2
        .compact(
            &mut session2,
            &RecordingEvents::default(),
            CancellationToken::new()
        )
        .await
        .is_err());
    assert!(sessions2.checkpoints().is_empty());
    assert!(session2.summary.is_none());
}

#[tokio::test]
async fn bounded_multi_round_chunking_persists_chained_checkpoints_and_reports_limit_exhaustion() {
    // Window 2048, output_reserve 256, headroom 256 -> summary_input_budget = 1536 tokens (~6144 bytes).
    // Each turn is ~3600 bytes (~900 tokens), so 1 turn fits per round, 2 turns do not fit in 1 round.
    // 2 turns total -> completes in 2 chained rounds!
    let mut session = Session::new("/tmp/workspace".into());
    add_turns(&mut session, 2, 3_600);

    let (model, _) = ScriptedModel::new(
        2_048,
        Some(256),
        vec![
            vec![
                ModelDelta::Text(structured_summary_body("round 1")),
                ModelDelta::Finished,
            ],
            vec![
                ModelDelta::Text(structured_summary_body("round 2")),
                ModelDelta::Finished,
            ],
        ],
    );
    let sessions = Arc::new(RecordingSessions::default());
    let agent = StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: sessions.clone(),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    agent
        .compact(
            &mut session,
            &RecordingEvents::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let checkpoints = sessions.checkpoints();
    assert_eq!(checkpoints.len(), 2);
    assert_eq!(checkpoints[0].source_from, 0);
    assert_eq!(checkpoints[0].source_through, 2);
    assert_eq!(checkpoints[0].parent_checkpoint_id, None);
    assert_eq!(checkpoints[1].source_from, 2);
    assert_eq!(checkpoints[1].source_through, 4);
    assert_eq!(
        checkpoints[1].parent_checkpoint_id.as_deref(),
        Some(checkpoints[0].checkpoint_id.as_str())
    );
    assert_eq!(session.summary_through, 4);

    // Now test exhausting MAX_COMPACTION_CHUNK_ROUNDS (3): 4 turns of 3600 bytes each
    // -> 3 rounds succeed and persist 3 chained checkpoints, then fails with diagnostic naming rounds + ranges!
    let mut big_session = Session::new("/tmp/workspace".into());
    add_turns(&mut big_session, 4, 3_600);
    let (model4, _) = ScriptedModel::new(
        2_048,
        Some(256),
        vec![
            vec![ModelDelta::Text("r1".into()), ModelDelta::Finished],
            vec![ModelDelta::Text("r2".into()), ModelDelta::Finished],
            vec![ModelDelta::Text("r3".into()), ModelDelta::Finished],
        ],
    );
    let sessions4 = Arc::new(RecordingSessions::default());
    let agent4 = StandardLoop {
        model: model4,
        tools: Arc::new(EmptyTools),
        sessions: sessions4.clone(),
        instructions: Arc::new(Instructions),
        config: LoopConfig {
            max_output_tokens: 256,
            context_headroom: HeadroomPolicy::Tokens(256),
            ..LoopConfig::default()
        },
        lifecycle: CancellationToken::new(),
    };

    let error = agent4
        .compact(
            &mut big_session,
            &RecordingEvents::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    let msg = error.to_string();
    assert!(msg.contains("3 round(s)"), "{msg}");
    assert!(msg.contains("covered [0..6)"), "{msg}");
    assert!(msg.contains("uncovered [6..8)"), "{msg}");
    // All 3 completed rounds remain durably persisted and chained.
    assert_eq!(sessions4.checkpoints().len(), 3);
    assert_eq!(big_session.summary_through, 6);
}
