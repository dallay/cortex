use async_trait::async_trait;
use futures::{stream::BoxStream, StreamExt};
use huginn_application::{
    loop_engine::{LoopConfig, StandardLoop},
    model_limits::ModelLimitsPolicy,
};
use huginn_core::{
    budget::{BytesDivFourCounter, ModelLimitSource, ModelLimits, TokenCounter},
    context::{ContextCategory, ContextReport, ContextReportObserver},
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

struct TextInstructions(String);

#[async_trait]
impl InstructionSource for TextInstructions {
    async fn load(&self, _: &Path) -> Result<String> {
        Ok(self.0.clone())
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

struct TestTools {
    description: String,
}

impl ToolRegistry for TestTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "test_tool".into(),
            description: self.description.clone(),
            input_schema: serde_json::json!({"type":"object"}),
        }]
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
    engine_with_context_sources(model, config, Arc::new(EmptyTools), Arc::new(Instructions))
}

fn engine_with_context_sources(
    model: Arc<dyn ModelProvider>,
    config: LoopConfig,
    tools: Arc<dyn ToolRegistry>,
    instructions: Arc<dyn InstructionSource>,
) -> StandardLoop {
    StandardLoop {
        model,
        tools,
        sessions: Arc::new(MemorySessions::default()),
        instructions,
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

#[test]
fn bytes_div_four_counter_exposes_stable_estimator_metadata() {
    let counter = BytesDivFourCounter;

    assert_eq!(counter.id(), "huginn-utf8-bytes-div-four");
    assert_eq!(counter.version(), 1);
    assert!(!counter.is_exact());
    assert_eq!(counter.count_bytes(b""), 0);
    assert_eq!(counter.count_bytes(b"abcde"), 2);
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

#[tokio::test]
async fn oversized_tool_definition_fails_before_dispatch_with_category_and_source() {
    let (model, requests) = RecordingModel::new(32_768, None);
    let implementation = engine_with_context_sources(
        model,
        config(4_096, 100),
        Arc::new(TestTools {
            description: "x".repeat(32 * 1024),
        }),
        Arc::new(Instructions),
    );
    let mut session = Session::new(".".into());

    let error = implementation
        .run(
            &mut session,
            "small prompt".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    let AgentError::Model(message) = error else {
        panic!("expected a model fit error, got {error:?}");
    };
    assert!(message.contains("tool_definition"), "{message}");
    assert!(message.contains("source: config"), "{message}");
    assert!(message.contains("compactable"), "{message}");
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn oversized_active_turn_fails_before_dispatch_as_mandatory_adapter_content() {
    let (model, requests) = RecordingModel::new(4_096, Some(256));
    let mut limits = config(32_768, 100);
    limits.model_limits.global_context_window = None;
    let implementation = engine(model, limits);
    let mut session = Session::new(".".into());

    let error = implementation
        .run(
            &mut session,
            "x".repeat(17_000),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    let AgentError::Model(message) = error else {
        panic!("expected a model fit error, got {error:?}");
    };
    assert!(message.contains("mandatory content"), "{message}");
    assert!(message.contains("conversation_message"), "{message}");
    assert!(message.contains("source: adapter"), "{message}");
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn oversized_summary_history_reports_its_category_and_reserved_budget() {
    let (model, requests) = RecordingModel::new(32_768, None);
    let implementation = engine(model, config(4_096, 100));
    let mut session = Session::new(".".into());
    add_complete_turns(&mut session, 1, 10_000);
    session
        .messages
        .push(Message::text(Role::User, "recent request"));
    session
        .messages
        .push(Message::text(Role::Assistant, "recent answer"));

    let error = implementation
        .run(
            &mut session,
            "continue".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();

    let AgentError::Model(message) = error else {
        panic!("expected a summary fit error, got {error:?}");
    };
    assert!(
        message.contains("history exceeds compaction budget"),
        "{message}"
    );
    assert!(
        message.contains("largest category: summary_history"),
        "{message}"
    );
    assert!(
        message.contains("window 4096 (source: config, output reserve: 1024)"),
        "{message}"
    );
    assert!(
        message.contains("start a new session or increase context_tokens or set [model_limits]"),
        "{message}"
    );
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn context_report_budget_accounts_for_categories_reserve_and_headroom() {
    let (model, _) = RecordingModel::new(8_192, None);
    let observer = Arc::new(Reports::default());
    let mut loop_config = config(8_192, 100);
    loop_config.context_report_observer = Some(observer.clone());
    let implementation = engine_with_context_sources(
        model,
        loop_config,
        Arc::new(TestTools {
            description: "test tool".into(),
        }),
        Arc::new(TextInstructions("repository guidance".into())),
    );
    let mut session = Session::new(".".into());
    session.summary = Some("active checkpoint".into());

    implementation
        .run(
            &mut session,
            "active prompt".into(),
            &AutoApprove,
            &Events,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let reports = observer.snapshot();
    let report = reports.first().unwrap();
    let budget = report.budget.as_ref().unwrap();
    assert_eq!(budget.limit_source, ModelLimitSource::Config);
    assert!(budget.output_reserve > 0);
    assert!(budget.headroom > 0);
    assert_eq!(
        budget.window,
        budget.input_budget + budget.output_reserve + budget.headroom
    );
    assert!(budget.accounting.is_estimated());
    for category in [
        ContextCategory::HostPolicy,
        ContextCategory::RepositoryInstructions,
        ContextCategory::ActiveCheckpoint,
        ContextCategory::ConversationMessage,
        ContextCategory::ToolDefinition,
    ] {
        assert!(
            budget
                .category_tokens
                .get(&category)
                .copied()
                .unwrap_or_default()
                > 0,
            "missing estimated tokens for {category:?}"
        );
    }
}
