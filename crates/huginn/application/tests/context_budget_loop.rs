use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::{
    loop_engine::{LoopConfig, StandardLoop},
    model_limits::ModelLimitsPolicy,
};
use huginn_core::{
    budget::{ModelLimitSource, ModelLimits},
    AgentError, AgentLoop, ApprovalDecision, ApprovalPolicy, ApprovalRequest, CancellationToken,
    Event, EventSink, InstructionSource, Message, ModelDelta, ModelProvider, ModelRequest, Result,
    Role, Session, SessionInfo, SessionStore, ToolDefinition, ToolRegistry, UsageAttribution,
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

struct RecordingModel {
    attribution: UsageAttribution,
    limits: ModelLimits,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl RecordingModel {
    fn new(
        context_window: u32,
        max_output_tokens: Option<u32>,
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
                max_output_tokens,
                source: ModelLimitSource::Adapter,
            },
            requests: requests.clone(),
        });
        (model, requests)
    }
}

#[async_trait]
impl ModelProvider for RecordingModel {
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
        let summary = request
            .messages
            .first()
            .is_some_and(|message| message.content.starts_with("Summarize repository work"));
        self.requests.lock().unwrap().push(request);
        let text = if summary { "short summary" } else { "answer" };
        Ok(
            futures::stream::iter([Ok(ModelDelta::Text(text.into())), Ok(ModelDelta::Finished)])
                .boxed(),
        )
    }
}

struct PinningModel(Mutex<VecDeque<Arc<dyn ModelProvider>>>);

#[async_trait]
impl ModelProvider for PinningModel {
    async fn pin_turn(&self, _: CancellationToken) -> Result<Option<Arc<dyn ModelProvider>>> {
        Ok(self.0.lock().unwrap().pop_front())
    }

    async fn stream(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>> {
        Err(AgentError::Model(
            "the pinning provider must not receive requests".into(),
        ))
    }
}

fn engine(model: Arc<dyn ModelProvider>, config: LoopConfig) -> StandardLoop {
    StandardLoop {
        model,
        tools: Arc::new(EmptyTools),
        sessions: Arc::new(MemorySessions::default()),
        instructions: Arc::new(Instructions),
        config,
        lifecycle: CancellationToken::new(),
    }
}

fn config(context_window: u32, max_output_tokens: u32) -> LoopConfig {
    LoopConfig {
        max_output_tokens,
        model_limits: ModelLimitsPolicy {
            global_context_window: Some(context_window),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn add_complete_turns(session: &mut Session, turns: usize, chars_per_message: usize) {
    for turn in 0..turns {
        session.messages.push(Message::text(
            Role::User,
            format!("turn-{turn}-{}", "u".repeat(chars_per_message)),
        ));
        session.messages.push(Message::text(
            Role::Assistant,
            format!("reply-{turn}-{}", "a".repeat(chars_per_message)),
        ));
    }
}

#[tokio::test]
async fn byte_heavy_context_under_input_budget_does_not_compact() {
    let (model, requests) = RecordingModel::new(32_768, None);
    let implementation = engine(model, config(8_192, 100));
    let mut session = Session::new(".".into());
    add_complete_turns(&mut session, 2, 3_000);
    let bytes = serde_json::to_vec(&session.messages).unwrap().len();
    assert!(
        (11_000..13_000).contains(&bytes),
        "fixture has {bytes} JSON bytes"
    );

    implementation
        .run(
            &mut session,
            "continue".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(session
        .events
        .iter()
        .all(|event| !matches!(event, Event::Compacted { .. })));
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn token_estimate_triggers_compaction_at_approximately_six_thousand_five_hundred_tokens() {
    let (model, requests) = RecordingModel::new(32_768, None);
    let implementation = engine(model, config(8_192, 100));
    let mut session = Session::new(".".into());
    add_complete_turns(&mut session, 2, 6_500);
    let bytes = serde_json::to_vec(&session.messages).unwrap().len();
    assert!(
        (25_000..27_000).contains(&bytes),
        "fixture has {bytes} JSON bytes"
    );

    implementation
        .run(
            &mut session,
            "continue".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(session
        .events
        .iter()
        .any(|event| matches!(event, Event::Compacted { .. })));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].messages[0]
        .content
        .starts_with("Summarize repository work"));
}

#[tokio::test]
async fn adapter_window_and_output_limit_cap_the_turn_request() {
    let (model, requests) = RecordingModel::new(4_096, Some(256));
    let mut limits = config(32_768, 1_024);
    limits.model_limits.global_context_window = None;
    let implementation = engine(model, limits);
    let mut session = Session::new(".".into());

    implementation
        .run(
            &mut session,
            "hello".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(requests.lock().unwrap()[0].max_tokens, 256);
}

#[tokio::test]
async fn invalid_adapter_window_fails_before_a_model_request() {
    let (model, requests) = RecordingModel::new(1_000, Some(256));
    let mut limits = config(32_768, 1_024);
    limits.model_limits.global_context_window = None;
    let implementation = engine(model, limits);
    let mut session = Session::new(".".into());

    let error = implementation
        .run(
            &mut session,
            "hello".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("invalid context limits"), "{error}");
    assert!(error.contains("window-1000"), "{error}");
    assert!(error.contains("context window 1000"), "{error}");
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn each_pinned_turn_resolves_its_own_budget_before_dispatch() {
    let (first, first_requests) = RecordingModel::new(8_192, None);
    let (second, second_requests) = RecordingModel::new(4_096, None);
    let pinning = Arc::new(PinningModel(Mutex::new(VecDeque::from([
        first as Arc<dyn ModelProvider>,
        second as Arc<dyn ModelProvider>,
    ]))));
    let implementation = engine(
        pinning,
        LoopConfig {
            max_output_tokens: 100,
            ..Default::default()
        },
    );
    let mut session = Session::new(".".into());
    add_complete_turns(&mut session, 2, 500);
    session
        .messages
        .push(Message::text(Role::User, "recent request"));
    session
        .messages
        .push(Message::text(Role::Assistant, "recent answer"));

    implementation
        .run(
            &mut session,
            "first pinned turn".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    implementation
        .run(
            &mut session,
            "n".repeat(6_000),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(first_requests.lock().unwrap().len(), 1);
    let second_requests = second_requests.lock().unwrap();
    assert_eq!(second_requests.len(), 2);
    assert!(second_requests[0].messages[0]
        .content
        .starts_with("Summarize repository work"));
    assert!(session
        .events
        .iter()
        .any(|event| matches!(event, Event::Compacted { .. })));
}
