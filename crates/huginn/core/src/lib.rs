//! Product-owned contracts for Huginn, the Cortex coding agent. No terminal or Rook dependencies.
mod admission;
pub use admission::SessionOperation;
pub mod budget;
pub mod connections;
pub mod context;
pub mod kernel;
pub mod providers;
pub use kernel::{ServiceHandle, ServiceLease, ServiceSlotHandle};
mod turn;
pub use turn::complete_turn_ends;
pub mod usage;
pub use usage::{
    ReportedUsage, RequestUsageAccumulator, TurnUsage, UsageAttribution, UsageCompleteness,
    UsageSemantics,
};

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    any::Any,
    collections::{BTreeSet, VecDeque},
    fmt::Write as _,
    path::PathBuf,
    sync::Arc,
};
pub use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("configuration: {0}")]
    Configuration(String),
    #[error("model: {0}")]
    Model(String),
    /// The inference transport failed before a complete answer.
    ///
    /// Repeating the same request is safe because inference has no host effect. Effects
    /// are never retried: `Tool` and `Cancelled` end the turn instead.
    #[error("transient inference failure: {0}")]
    Inference(String),
    /// The provider rejected the request because it exceeded the model context window.
    #[error("model context window exceeded")]
    ContextOverflow,
    #[error("tool: {0}")]
    Tool(String),
    #[error("session: {0}")]
    Session(String),
    #[error("composition: {0}")]
    Composition(String),
    #[error(transparent)]
    Provider(#[from] providers::ProviderError),
    #[error(transparent)]
    Connection(#[from] connections::ConnectionError),
    #[error("operation cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
pub type Result<T> = std::result::Result<T, AgentError>;

impl AgentError {
    /// Whether repeating the *same request* is safe.
    ///
    /// Only inference qualifies, and only when it produced no host effect. This is the
    /// single place the loop asks that question, so a new variant cannot be retried by
    /// accident.
    pub const fn is_retryable_inference(&self) -> bool {
        matches!(self, Self::Inference(_))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// In-memory image attachments for the active session only; never persisted to SQLite.
    #[serde(skip)]
    pub images: Vec<ImageAttachment>,
}
impl Message {
    pub fn text(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: None,
            images: vec![],
        }
    }

    pub fn context_frame(source: &str, content: &str) -> Self {
        let source = escape_context_component(source, false);
        let content = escape_context_component(content, true);
        Self::text(
            Role::User,
            format!(
                "<<<HUGINN_CONTEXT_START>>>\nSource: {source}\nContent:\n{content}\n<<<HUGINN_CONTEXT_END>>>"
            ),
        )
    }

    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: None,
            images,
        }
    }

    /// Returns content safe for persistence, representing image attachments with text markers.
    pub fn persistence_content(&self) -> String {
        let count = self.images.len();
        let mut content = self.content.clone();
        if count > 0 {
            let marker = if count == 1 {
                "[Image attachment omitted from persisted history]".to_string()
            } else {
                format!("[{count} image attachments omitted from persisted history]")
            };
            if content.trim().is_empty() {
                content = marker;
            } else {
                content.push('\n');
                content.push_str(&marker);
            }
        }
        content
    }

    pub const fn tool(id: String, content: String) -> Self {
        Self {
            role: Role::Tool,
            content,
            tool_calls: vec![],
            tool_call_id: Some(id),
            images: vec![],
        }
    }
}

/// Neutralizes host delimiters and role markers. The single-line source also escapes
/// line breaks; content keeps `\n` and `\t` so guidance stays readable, since only
/// the host-owned delimiters (neutralized below) can open or close a frame.
fn escape_context_component(input: &str, keep_lines: bool) -> String {
    const START: &str = "<<<HUGINN_CONTEXT_START>>>";
    const END: &str = "<<<HUGINN_CONTEXT_END>>>";

    let mut escaped = String::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let remaining = &input[index..];
        if let Some(delimiter) = [START, END]
            .into_iter()
            .find(|delimiter| remaining.starts_with(delimiter))
        {
            escaped.push_str("\\x3c");
            escaped.push_str(&delimiter[1..]);
            index += delimiter.len();
            continue;
        }
        if remaining.starts_with("<|") {
            escaped.push_str("\\x3c|");
            index += 2;
            continue;
        }

        let character = remaining.chars().next().expect("index is in bounds");
        match character {
            '\n' | '\t' if keep_lines => escaped.push(character),
            '\\' if keep_lines => escaped.push(character),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\u{2028}' => escaped.push_str("\\u{2028}"),
            '\u{2029}' => escaped.push_str("\\u{2029}"),
            character if character.is_control() => {
                let _ = write!(escaped, "\\u{{{:04x}}}", character as u32);
            }
            character => escaped.push(character),
        }
        index += character.len_utf8();
    }
    escaped
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: u32,
}
#[derive(Debug, Clone)]
pub enum ModelDelta {
    Text(String),
    ToolCall(ToolCall),
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        semantics: UsageSemantics,
    },
    Finished,
}
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Static adapters are configured by default; sentinels and routers report readiness.
    fn is_configured(&self) -> bool {
        true
    }
    /// Inference identity used by this provider instance, when known.
    fn attribution(&self) -> Option<UsageAttribution> {
        None
    }
    /// Generation of the active connection backing this provider, if managed by a router.
    fn connection_generation(&self) -> Option<u64> {
        None
    }
    /// Limits reported by the adapter for the model it serves (ADR-0024 D1, source `adapter`).
    /// `None` means the adapter does not know; callers fall back to catalog and defaults.
    fn model_limits(&self) -> Option<crate::budget::ModelLimits> {
        None
    }
    /// Fix the inference identity for one entire turn, including compaction.
    /// Static providers keep their existing implementation. Routers return a
    /// revocable snapshot; callers must reuse it rather than pin each request.
    async fn pin_turn(&self, _cancel: CancellationToken) -> Result<Option<Arc<dyn ModelProvider>>> {
        Ok(None)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<BoxStream<'static, Result<ModelDelta>>>;
}

/// Identity of one `AgentLoop::run` invocation within a session.
///
/// Zero is reserved for events persisted before this identity existed: it means
/// "unknown", never "the first turn". Allocation starts at one and is persisted
/// with the session so a resumed session never reuses a recorded identity.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct TurnId(pub u64);

impl TurnId {
    /// Reserved for events persisted before turn identity existed.
    pub const UNKNOWN: Self = Self(0);
}

/// Identity of one model call inside a turn. Zero means unknown.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct StepId(pub u64);

impl StepId {
    /// Reserved for events persisted before step identity existed.
    pub const UNKNOWN: Self = Self(0);
}

/// Non-cryptographic provenance digest (FNV-1a, 64 bit, hex).
///
/// Used to state *which* context a turn was pinned to, so a later audit can tell two
/// turns apart. It is not a security boundary and cannot authenticate content.
pub fn fingerprint(bytes: &[u8]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Steering messages are bounded and never grants: the host decides what to inject.
pub const MAX_STEERING_MESSAGES: usize = 8;
pub const MAX_STEERING_BYTES: usize = 4096;
pub const MAX_FOLLOW_UP_MESSAGES: usize = 8;
pub const MAX_FOLLOW_UP_BYTES: usize = 4096;

/// Mailbox the host writes into while a turn is running.
///
/// The loop drains it at step boundaries, so an injected message reaches the model at a
/// point where no tool is mid-flight and no result is being assembled.
pub struct SteeringQueue {
    state: std::sync::Mutex<SteeringState>,
}

#[derive(Default)]
struct SteeringState {
    pending: VecDeque<String>,
    accepting: bool,
}

impl Default for SteeringQueue {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(SteeringState {
                pending: VecDeque::new(),
                accepting: true,
            }),
        }
    }
}

impl SteeringQueue {
    /// Refuses rather than dropping or replacing: losing a steering message silently
    /// would let the model act on a partial instruction.
    pub fn push(&self, message: &str) -> Result<()> {
        let message = validate_queued_text(message, "steering", MAX_STEERING_BYTES)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.accepting {
            return Err(AgentError::Configuration(
                "steering is unavailable outside an active turn".into(),
            ));
        }
        if state.pending.len() >= MAX_STEERING_MESSAGES {
            return Err(AgentError::Configuration(format!(
                "at most {MAX_STEERING_MESSAGES} steering messages can wait"
            )));
        }
        state.pending.push_back(message);
        Ok(())
    }

    pub fn take(&self) -> Vec<String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending.drain(..).collect()
    }

    /// Opens the active-turn window after confirming no stale input remains.
    pub fn begin_turn(&self) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.pending.is_empty() {
            return Err(AgentError::Configuration(
                "undelivered steering messages remain from the previous turn".into(),
            ));
        }
        state.accepting = true;
        Ok(())
    }

    /// Closes the active-turn window and returns messages that missed its final step.
    pub fn finish_turn(&self) -> Vec<String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.accepting = false;
        state.pending.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Default)]
struct FollowUpState {
    pending: VecDeque<String>,
    accepting: bool,
}

/// Bounded mailbox for messages submitted after the active work completes.
///
/// Unlike steering, follow-ups are consumed by the host only after a successful
/// operation and become separate persisted user turns.
#[derive(Default)]
pub struct FollowUpQueue {
    state: std::sync::Mutex<FollowUpState>,
}

impl FollowUpQueue {
    /// Opens a new operation window. Pending messages from a previous operation
    /// must be recovered before another operation can accept follow-ups.
    pub fn begin_operation(&self) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.accepting || !state.pending.is_empty() {
            return Err(AgentError::Configuration(
                "previous follow-up operation is still active or has pending messages".into(),
            ));
        }
        state.accepting = true;
        Ok(())
    }

    pub fn push(&self, message: &str) -> Result<usize> {
        let message = validate_queued_text(message, "follow-up", MAX_FOLLOW_UP_BYTES)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.accepting {
            return Err(AgentError::Configuration(
                "follow-up is unavailable outside an active operation".into(),
            ));
        }
        if state.pending.len() >= MAX_FOLLOW_UP_MESSAGES {
            return Err(AgentError::Configuration(format!(
                "at most {MAX_FOLLOW_UP_MESSAGES} follow-up messages can wait"
            )));
        }
        state.pending.push_back(message);
        Ok(state.pending.len())
    }

    /// Returns one message or closes the operation atomically when the queue is empty.
    pub fn next_or_close(&self) -> Option<String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.accepting {
            return None;
        }
        if let Some(message) = state.pending.pop_front() {
            return Some(message);
        }
        state.accepting = false;
        None
    }

    /// Closes the operation and returns all messages that were not yet delivered.
    pub fn cancel_and_drain(&self) -> Vec<String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.accepting = false;
        state.pending.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn validate_queued_text(message: &str, name: &str, max_bytes: usize) -> Result<String> {
    let message = message.trim();
    if message.is_empty() {
        return Err(AgentError::Configuration(format!(
            "a {name} message cannot be empty"
        )));
    }
    if message.len() > max_bytes {
        return Err(AgentError::Configuration(format!(
            "a {name} message cannot exceed {max_bytes} bytes"
        )));
    }
    Ok(message.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    ConnectionChanged {
        snapshot: providers::ConnectionSnapshot,
    },
    TurnStarted {
        session_id: String,
        /// Missing on records written before turn identity existed.
        #[serde(default)]
        turn: TurnId,
    },
    Text {
        /// Missing on records written before step identity existed.
        #[serde(default)]
        step: StepId,
        text: String,
    },
    ToolStarted {
        #[serde(default)]
        step: StepId,
        call: ToolCall,
    },
    ApprovalRequested {
        #[serde(default)]
        step: StepId,
        request: ApprovalRequest,
    },
    ApprovalResolved {
        #[serde(default)]
        step: StepId,
        id: String,
        approved: bool,
    },
    ToolFinished {
        #[serde(default)]
        step: StepId,
        id: String,
        output: String,
        is_error: bool,
    },
    Usage {
        #[serde(default)]
        turn: TurnId,
        #[serde(default)]
        step: StepId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<UsageAttribution>,
    },
    Compacted {
        through: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<CompactionTrigger>,
    },
    /// A retryable inference failure was repeated; no effect had been taken.
    ModelRetried {
        turn: TurnId,
        step: StepId,
        attempt: u32,
    },
    /// The turn pinned its system context; later steps reuse exactly this.
    ContextPinned {
        turn: TurnId,
        bytes: usize,
        digest: String,
    },
    /// The host injected messages into a running turn; they are history now.
    Steered {
        turn: TurnId,
        step: StepId,
        count: usize,
    },
    /// A turn-level hook refused the model call. No request was made.
    InferenceBlocked {
        turn: TurnId,
        step: StepId,
        hook: String,
        reason: String,
    },
    TurnFinished {
        #[serde(default)]
        turn: TurnId,
    },
    Error {
        /// Unknown for legacy records and diagnostics outside an allocated turn.
        #[serde(default)]
        turn: TurnId,
        message: String,
    },
}
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);

    fn emit_for(&self, _operation: OperationId, event: Event) {
        self.emit(event);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct OperationId(pub u64);

pub struct ScopedEventSink<'a> {
    pub sink: &'a dyn EventSink,
    pub operation: OperationId,
}

impl EventSink for ScopedEventSink<'_> {
    fn emit(&self, event: Event) {
        self.sink.emit_for(self.operation, event);
    }

    fn emit_for(&self, _operation: OperationId, event: Event) {
        self.sink.emit_for(self.operation, event);
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    /// Specific action identity, e.g. native.shell or mcp.github.search.
    pub action: String,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub resource: Option<ApprovalResource>,
    /// Host runtime provenance is deliberately omitted from persisted history.
    #[serde(skip)]
    pub provenance: Option<ApprovalProvenance>,
}

impl Serialize for ApprovalRequest {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct PersistedApprovalRequest<'a> {
            id: &'a str,
            action: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            preview: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            resource: Option<&'a ApprovalResource>,
        }

        let explicitly_non_sensitive = self
            .resource
            .as_ref()
            .is_some_and(|resource| !resource.sensitive);
        PersistedApprovalRequest {
            id: &self.id,
            action: &self.action,
            preview: explicitly_non_sensitive.then_some(self.preview.as_str()),
            resource: self
                .resource
                .as_ref()
                .filter(|resource| !resource.sensitive),
        }
        .serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResource {
    pub canonical_path: std::path::PathBuf,
    pub sensitive: bool,
    #[serde(skip)]
    pub workspace_identity: Option<WorkspaceIdentity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkspaceIdentity {
    pub volume: u64,
    pub file: u64,
}

/// Runtime-stamped origin. Registration wrappers overwrite any tool-supplied value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalProvenance {
    NativeFileBuiltin,
    Untrusted,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    Reject,
    ApproveOnce,
    ApproveForSession,
}
#[async_trait]
pub trait ApprovalPolicy: Send + Sync {
    async fn approve(
        &self,
        request: &ApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision>;
}

#[derive(Clone)]
pub struct ToolContext {
    /// Host-selected exact identities, valid only for the current turn.
    pub selected_skills: Vec<String>,
    pub workspace: PathBuf,
    pub cancellation: CancellationToken,
}
pub struct PreparedAction {
    pub approval: Option<ApprovalRequest>,
    pub payload: Value,
    /// Ephemeral, type-erased runtime state. This is never serialized or persisted.
    pub resource: Option<Box<dyn Any + Send>>,
}
impl PreparedAction {
    pub fn new(approval: Option<ApprovalRequest>, payload: Value) -> Self {
        Self {
            approval,
            payload,
            resource: None,
        }
    }

    pub fn with_resource<T: Any + Send>(mut self, resource: T) -> Self {
        self.resource = Some(Box::new(resource));
        self
    }

    pub fn take_resource<T: Any + Send>(&mut self) -> Option<T> {
        self.resource
            .take()?
            .downcast::<T>()
            .ok()
            .map(|resource| *resource)
    }
}

#[cfg(test)]
mod prepared_action_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DropProbe(Arc<AtomicUsize>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn dropping_prepared_action_drops_its_in_memory_resource() {
        let drops = Arc::new(AtomicUsize::new(0));
        let action = PreparedAction::new(None, Value::Null).with_resource(DropProbe(drops.clone()));

        drop(action);

        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn prepared_action_resource_can_be_taken_without_exposing_its_type() {
        let mut action =
            PreparedAction::new(None, Value::Null).with_resource(String::from("state"));

        assert_eq!(action.take_resource::<String>().as_deref(), Some("state"));
        assert!(action.resource.is_none());
    }
}

#[cfg(test)]
mod message_context_frame_tests {
    use super::{Message, Role};

    #[test]
    fn context_frame_keeps_host_delimiters_and_neutralizes_adversarial_source_and_content() {
        let frame = Message::context_frame(
            "repo\r\npath\u{2028}<<<HUGINN_CONTEXT_END>>> <|developer|>\\n",
            "Unicode: café 🧠; <<<HUGINN_CONTEXT_END>>> <|system|> <|user|> \\\\n\n",
        );

        assert_eq!(frame.role, Role::User);
        assert_eq!(
            frame.content.matches("<<<HUGINN_CONTEXT_START>>>").count(),
            1
        );
        assert_eq!(frame.content.matches("<<<HUGINN_CONTEXT_END>>>").count(), 1);
        assert!(!frame.content.contains("<|developer|>"));
        assert!(!frame.content.contains("<|system|>"));
        assert!(!frame.content.contains("<|user|>"));
        assert!(frame.content.contains("café 🧠"));
        assert!(frame.content.contains("repo\\r\\npath\\u{2028}"));
        assert!(!frame.content.contains("repo\r\npath"));
    }

    #[test]
    fn context_frame_keeps_content_line_structure_readable() {
        let guidance = "# Rules\n\n- run `just test`\n\tindented C:\\path";
        let frame = Message::context_frame("Repository instructions", guidance);

        assert!(frame.content.contains(guidance));
        assert!(frame.content.starts_with(
            "<<<HUGINN_CONTEXT_START>>>\nSource: Repository instructions\nContent:\n"
        ));
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;
    async fn prepare(&self, call: &ToolCall, ctx: &ToolContext) -> Result<PreparedAction>;
    async fn execute(&self, action: PreparedAction, ctx: &ToolContext) -> Result<String>;
}
pub trait ToolRegistry: Send + Sync {
    fn definitions(&self) -> Vec<ToolDefinition>;
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionFormatCompliance {
    Structured,
    UnstructuredFallback,
}

impl CompactionFormatCompliance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Structured => "structured",
            Self::UnstructuredFallback => "unstructured_fallback",
        }
    }

    pub fn from_storage(value: &str) -> Option<Self> {
        match value {
            "structured" => Some(Self::Structured),
            "unstructured_fallback" => Some(Self::UnstructuredFallback),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    Auto,
    Overflow,
    Manual,
}

impl CompactionTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Overflow => "overflow",
            Self::Manual => "manual",
        }
    }

    pub fn from_storage(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "overflow" => Some(Self::Overflow),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpointLineage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_from: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_through: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<String>,
}

/// Durable append-only checkpoint record stored authoritatively in `session_checkpoints`
/// (ADR-0025 D1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpointRecord {
    pub checkpoint_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    pub source_session_id: String,
    pub source_from: usize,
    pub source_through: usize,
    pub source_digest: String,
    pub covered_through: usize,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_compliance: Option<CompactionFormatCompliance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<CompactionTrigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_version: Option<u32>,
}

/// Canonical domain bytes for computing and verifying a v4 checkpoint's `source_digest`
/// (ADR-0025 D5).
///
/// Covers `(parent_checkpoint_id, template_version, normalized messages)` so lineage
/// verification in `huginn-core` is decoupled from application prompt wording.
pub fn canonical_checkpoint_source_bytes(
    parent_checkpoint_id: Option<&str>,
    template_version: u32,
    messages: &[Message],
) -> Result<Vec<u8>> {
    let normalized: Vec<Message> = messages
        .iter()
        .map(|msg| Message {
            role: msg.role.clone(),
            content: msg.persistence_content(),
            images: Vec::new(),
            tool_calls: msg.tool_calls.clone(),
            tool_call_id: msg.tool_call_id.clone(),
        })
        .collect();
    let messages_json = serde_json::to_vec(&normalized)?;
    let parent = parent_checkpoint_id.unwrap_or_default().as_bytes();
    let version = template_version.to_be_bytes();
    let mut out =
        Vec::with_capacity(8 + parent.len() + 8 + version.len() + 8 + messages_json.len());
    for field in [parent, version.as_slice(), messages_json.as_slice()] {
        out.extend_from_slice(&(field.len() as u64).to_be_bytes());
        out.extend_from_slice(field);
    }
    Ok(out)
}

impl ContextCheckpointRecord {
    /// Extracts lineage metadata corresponding to this durable checkpoint.
    pub fn lineage(&self) -> ContextCheckpointLineage {
        ContextCheckpointLineage {
            checkpoint_id: Some(self.checkpoint_id.clone()),
            parent_checkpoint_id: self.parent_checkpoint_id.clone(),
            source_session_id: Some(self.source_session_id.clone()),
            source_from: Some(self.source_from),
            source_through: Some(self.source_through),
            source_digest: Some(self.source_digest.clone()),
        }
    }

    /// Validates lineage invariants and non-empty summary content.
    pub fn is_valid(&self) -> bool {
        !self.summary.trim().is_empty() && self.lineage().is_valid_for(self.covered_through)
    }

    /// Builds a durable checkpoint record from the session's active provenanced checkpoint,
    /// returning `None` when the session has no checkpoint or only an unprovenanced legacy v1/v2
    /// summary without a `checkpoint_id`.
    pub fn from_session_active(session: &Session) -> Option<Self> {
        let summary = session.summary.as_ref()?;
        let lineage = session.context_checkpoint_lineage.as_ref()?;
        Some(Self {
            checkpoint_id: lineage.checkpoint_id.clone()?,
            parent_checkpoint_id: lineage.parent_checkpoint_id.clone(),
            source_session_id: lineage.source_session_id.clone()?,
            source_from: lineage.source_from?,
            source_through: lineage.source_through?,
            source_digest: lineage.source_digest.clone()?,
            covered_through: session.summary_through,
            summary: summary.clone(),
            template_version: None,
            format_compliance: None,
            trigger: None,
            strategy_id: None,
            strategy_version: None,
        })
    }
}

impl ContextCheckpointLineage {
    fn is_valid_for(&self, through: usize) -> bool {
        let (
            Some(checkpoint_id),
            Some(source_session_id),
            Some(source_from),
            Some(source_through),
            Some(source_digest),
        ) = (
            self.checkpoint_id.as_deref(),
            self.source_session_id.as_deref(),
            self.source_from,
            self.source_through,
            self.source_digest.as_deref(),
        )
        else {
            return false;
        };
        let Some(digest) = source_digest.strip_prefix("sha256:") else {
            return false;
        };
        !checkpoint_id.is_empty()
            && self
                .parent_checkpoint_id
                .as_deref()
                .is_none_or(|parent| !parent.is_empty())
            && !source_session_id.is_empty()
            && source_from < source_through
            && source_through == through
            && digest.len() == 64
            && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    /// Versioned catalog snapshot metadata, never skill bodies or permission grants.
    pub skill_catalog_fingerprint: Option<String>,
    pub id: String,
    pub workspace: PathBuf,
    pub messages: Vec<Message>,
    pub events: Vec<Event>,
    pub summary: Option<String>,
    pub summary_through: usize,
    /// In-memory provider usage anchor for the active session (ADR-0024 D2); never persisted.
    pub context_usage_anchor: Option<budget::ContextUsageAnchor>,
    /// In-memory indices of `Role::Tool` messages currently projected as deterministic
    /// placeholders (ADR-0025 D2); never persisted, keeps prefix caches byte-stable.
    pub pruned_tool_messages: BTreeSet<usize>,
    /// In-memory nested instruction documents discovered on tool access during this session
    /// (ADR-0027 D4); never persisted, isolated per session.
    pub nested_instructions: Vec<context::InstructionDocument>,
    /// Optional lineage for the active context checkpoint.
    pub context_checkpoint_lineage: Option<ContextCheckpointLineage>,
    /// A persisted unfinished turn is recovered, never automatically replayed.
    pub interrupted: bool,
    /// Monotonic turn allocator. Zero on sessions written before turn identity.
    pub turn_seq: u64,
    /// Parent session for a branch. Missing on sessions written before branching.
    pub parent_id: Option<String>,
    /// One-based completed-turn ordinal represented by this branch's starting snapshot.
    pub forked_at_turn: Option<u64>,
}

#[derive(Serialize)]
struct SessionCheckpointV3<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_checkpoint_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_from: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_through: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_digest: Option<&'a str>,
    summary: &'a str,
    covered_through: usize,
}

#[derive(Serialize)]
struct SessionV3<'a> {
    skill_catalog_fingerprint: &'a Option<String>,
    id: &'a str,
    workspace: &'a PathBuf,
    messages: &'a [Message],
    events: &'a [Event],
    #[serde(skip_serializing_if = "Option::is_none")]
    context_checkpoint: Option<SessionCheckpointV3<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_checkpoint_id: Option<&'a str>,
    interrupted: bool,
    turn_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_at_turn: Option<u64>,
}

impl Serialize for Session {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if !self.has_valid_summary_boundary() {
            return Err(serde::ser::Error::custom(
                "session contains an invalid active context checkpoint",
            ));
        }
        let checkpoint = self.summary.as_deref().map(|summary| {
            let lineage = self.context_checkpoint_lineage.as_ref();
            SessionCheckpointV3 {
                checkpoint_id: lineage.and_then(|value| value.checkpoint_id.as_deref()),
                parent_checkpoint_id: lineage
                    .and_then(|value| value.parent_checkpoint_id.as_deref()),
                source_session_id: lineage.and_then(|value| value.source_session_id.as_deref()),
                source_from: lineage.and_then(|value| value.source_from),
                source_through: lineage.and_then(|value| value.source_through),
                source_digest: lineage.and_then(|value| value.source_digest.as_deref()),
                summary,
                covered_through: self.summary_through,
            }
        });
        SessionV3 {
            skill_catalog_fingerprint: &self.skill_catalog_fingerprint,
            id: &self.id,
            workspace: &self.workspace,
            messages: &self.messages,
            events: &self.events,
            context_checkpoint: checkpoint,
            active_checkpoint_id: None,
            interrupted: self.interrupted,
            turn_seq: self.turn_seq,
            parent_id: self.parent_id.as_deref(),
            forked_at_turn: self.forked_at_turn,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct SessionCheckpointStored {
    summary: String,
    covered_through: usize,
    #[serde(default)]
    checkpoint_id: Option<String>,
    #[serde(default)]
    parent_checkpoint_id: Option<String>,
    #[serde(default)]
    source_session_id: Option<String>,
    #[serde(default)]
    source_from: Option<usize>,
    #[serde(default)]
    source_through: Option<usize>,
    #[serde(default)]
    source_digest: Option<String>,
}

#[derive(Deserialize)]
struct SessionStored {
    #[serde(default)]
    skill_catalog_fingerprint: Option<String>,
    id: String,
    workspace: PathBuf,
    messages: Vec<Message>,
    events: Vec<Event>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    summary_through: usize,
    #[serde(default)]
    context_checkpoint: Option<SessionCheckpointStored>,
    #[serde(default)]
    active_checkpoint_id: Option<String>,
    interrupted: bool,
    #[serde(default)]
    turn_seq: u64,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    forked_at_turn: Option<u64>,
}

impl<'de> Deserialize<'de> for Session {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let stored = SessionStored::deserialize(deserializer)?;
        if stored.active_checkpoint_id.is_some()
            && (stored.context_checkpoint.is_some()
                || stored.summary.is_some()
                || stored.summary_through != 0)
        {
            return Err(serde::de::Error::custom(
                "session contains both active_checkpoint_id and inline checkpoint data",
            ));
        }
        let (summary, summary_through, context_checkpoint_lineage) =
            if let Some(checkpoint) = stored.context_checkpoint {
                if stored.summary.is_some() || stored.summary_through != 0 {
                    return Err(serde::de::Error::custom(
                        "session contains both legacy summary and context checkpoint",
                    ));
                }
                let lineage = ContextCheckpointLineage {
                    checkpoint_id: checkpoint.checkpoint_id,
                    parent_checkpoint_id: checkpoint.parent_checkpoint_id,
                    source_session_id: checkpoint.source_session_id,
                    source_from: checkpoint.source_from,
                    source_through: checkpoint.source_through,
                    source_digest: checkpoint.source_digest,
                };
                let lineage = (lineage.checkpoint_id.is_some()
                    || lineage.parent_checkpoint_id.is_some()
                    || lineage.source_session_id.is_some()
                    || lineage.source_from.is_some()
                    || lineage.source_through.is_some()
                    || lineage.source_digest.is_some())
                .then_some(lineage);
                (
                    Some(checkpoint.summary),
                    checkpoint.covered_through,
                    lineage,
                )
            } else {
                (stored.summary, stored.summary_through, None)
            };
        Ok(Self {
            skill_catalog_fingerprint: stored.skill_catalog_fingerprint,
            id: stored.id,
            workspace: stored.workspace,
            messages: stored.messages,
            events: stored.events,
            summary,
            summary_through,
            context_usage_anchor: None,
            pruned_tool_messages: BTreeSet::new(),
            nested_instructions: Vec::new(),
            context_checkpoint_lineage,
            interrupted: stored.interrupted,
            turn_seq: stored.turn_seq,
            parent_id: stored.parent_id,
            forked_at_turn: stored.forked_at_turn,
        })
    }
}

impl Session {
    /// Serializes the session for durable storage. When `active_checkpoint_id` is `Some`,
    /// emits the v4 pointer representation without duplicating the checkpoint body (ADR-0025 D1).
    pub fn to_storage_json(
        &self,
        active_checkpoint_id: Option<&str>,
    ) -> std::result::Result<String, serde_json::Error> {
        if !self.has_valid_summary_boundary() {
            return Err(serde::ser::Error::custom(
                "session contains an invalid active context checkpoint",
            ));
        }
        let checkpoint = if active_checkpoint_id.is_some() {
            None
        } else {
            self.summary.as_deref().map(|summary| {
                let lineage = self.context_checkpoint_lineage.as_ref();
                SessionCheckpointV3 {
                    checkpoint_id: lineage.and_then(|value| value.checkpoint_id.as_deref()),
                    parent_checkpoint_id: lineage
                        .and_then(|value| value.parent_checkpoint_id.as_deref()),
                    source_session_id: lineage.and_then(|value| value.source_session_id.as_deref()),
                    source_from: lineage.and_then(|value| value.source_from),
                    source_through: lineage.and_then(|value| value.source_through),
                    source_digest: lineage.and_then(|value| value.source_digest.as_deref()),
                    summary,
                    covered_through: self.summary_through,
                }
            })
        };
        serde_json::to_string(&SessionV3 {
            skill_catalog_fingerprint: &self.skill_catalog_fingerprint,
            id: &self.id,
            workspace: &self.workspace,
            messages: &self.messages,
            events: &self.events,
            context_checkpoint: checkpoint,
            active_checkpoint_id,
            interrupted: self.interrupted,
            turn_seq: self.turn_seq,
            parent_id: self.parent_id.as_deref(),
            forked_at_turn: self.forked_at_turn,
        })
    }

    /// Deserializes a stored session JSON payload and returns its optional v4
    /// `active_checkpoint_id` pointer for hydration from `session_checkpoints`.
    pub fn from_storage_json(
        data: &str,
    ) -> std::result::Result<(Self, Option<String>), serde_json::Error> {
        let stored: SessionStored = serde_json::from_str(data)?;
        if stored.active_checkpoint_id.is_some()
            && (stored.context_checkpoint.is_some()
                || stored.summary.is_some()
                || stored.summary_through != 0)
        {
            return Err(serde::de::Error::custom(
                "session contains both active_checkpoint_id and inline checkpoint data",
            ));
        }
        let active_checkpoint_id = stored.active_checkpoint_id.clone();
        let (summary, summary_through, context_checkpoint_lineage) =
            if let Some(checkpoint) = stored.context_checkpoint {
                if stored.summary.is_some() || stored.summary_through != 0 {
                    return Err(serde::de::Error::custom(
                        "session contains both legacy summary and context checkpoint",
                    ));
                }
                let lineage = ContextCheckpointLineage {
                    checkpoint_id: checkpoint.checkpoint_id,
                    parent_checkpoint_id: checkpoint.parent_checkpoint_id,
                    source_session_id: checkpoint.source_session_id,
                    source_from: checkpoint.source_from,
                    source_through: checkpoint.source_through,
                    source_digest: checkpoint.source_digest,
                };
                let lineage = (lineage.checkpoint_id.is_some()
                    || lineage.parent_checkpoint_id.is_some()
                    || lineage.source_session_id.is_some()
                    || lineage.source_from.is_some()
                    || lineage.source_through.is_some()
                    || lineage.source_digest.is_some())
                .then_some(lineage);
                (
                    Some(checkpoint.summary),
                    checkpoint.covered_through,
                    lineage,
                )
            } else {
                (stored.summary, stored.summary_through, None)
            };
        let session = Self {
            skill_catalog_fingerprint: stored.skill_catalog_fingerprint,
            id: stored.id,
            workspace: stored.workspace,
            messages: stored.messages,
            events: stored.events,
            summary,
            summary_through,
            context_usage_anchor: None,
            pruned_tool_messages: BTreeSet::new(),
            nested_instructions: Vec::new(),
            context_checkpoint_lineage,
            interrupted: stored.interrupted,
            turn_seq: stored.turn_seq,
            parent_id: stored.parent_id,
            forked_at_turn: stored.forked_at_turn,
        };
        Ok((session, active_checkpoint_id))
    }

    /// Hydrates the active checkpoint fields in memory from an authoritative checkpoint record.
    pub fn apply_active_checkpoint(&mut self, checkpoint: &ContextCheckpointRecord) {
        self.summary = Some(checkpoint.summary.clone());
        self.summary_through = checkpoint.covered_through;
        self.context_checkpoint_lineage = Some(checkpoint.lineage());
    }

    /// Whether the active checkpoint covers a valid exclusive message boundary.
    pub fn has_valid_summary_boundary(&self) -> bool {
        if self.summary.is_none() {
            return self.summary_through == 0 && self.context_checkpoint_lineage.is_none();
        }
        self.summary_through <= self.messages.len()
            && !self
                .messages
                .get(self.summary_through)
                .is_some_and(|message| message.role != Role::User)
            && self
                .context_checkpoint_lineage
                .as_ref()
                .is_none_or(|lineage| lineage.is_valid_for(self.summary_through))
    }

    /// Creates an independent copy of a complete session head.
    pub fn fork_completed_head(&self) -> Result<Self> {
        if self.interrupted {
            return Err(AgentError::Session(
                "cannot branch an interrupted session".into(),
            ));
        }
        if self.messages.is_empty()
            || complete_turn_ends(&self.messages, 0).last() != Some(&self.messages.len())
        {
            return Err(AgentError::Session(
                "cannot branch a session without a complete final turn".into(),
            ));
        }
        if !self.has_valid_tool_call_pairs() {
            return Err(AgentError::Session(
                "cannot branch a session with incomplete tool-call history".into(),
            ));
        }
        if !self.has_valid_summary_boundary() {
            return Err(AgentError::Session(
                "cannot branch a session with an invalid summary boundary".into(),
            ));
        }

        let completed_turns = complete_turn_ends(&self.messages, 0).len();
        let forked_at_turn = u64::try_from(completed_turns).map_err(|_| {
            AgentError::Session("completed turn count exceeds supported range".into())
        })?;
        let mut branch = self.for_persistence();
        branch.id = uuid::Uuid::new_v4().to_string();
        branch.parent_id = Some(self.id.clone());
        branch.forked_at_turn = Some(forked_at_turn);
        branch.interrupted = false;
        Ok(branch)
    }

    /// Creates an independent branch after the one-based `turn_ordinal`.
    pub fn fork_completed_turn(&self, turn_ordinal: u64) -> Result<Self> {
        let message_ends = complete_turn_ends(&self.messages, 0);
        let turn_count = u64::try_from(message_ends.len()).map_err(|_| {
            AgentError::Session("completed turn count exceeds supported range".into())
        })?;
        if turn_ordinal == 0 || turn_ordinal > turn_count {
            return Err(AgentError::Session(format!(
                "completed turn must be between 1 and {turn_count}"
            )));
        }
        if turn_ordinal == turn_count {
            return self.fork_completed_head();
        }

        let event_ends = self.completed_turn_event_ends()?;
        if event_ends.len() != message_ends.len() {
            return Err(AgentError::Session(
                "cannot branch because completed message and event histories do not align".into(),
            ));
        }
        let index = usize::try_from(turn_ordinal - 1)
            .map_err(|_| AgentError::Session("completed turn index is out of range".into()))?;
        let message_end = message_ends[index];
        let (_, event_end) = event_ends[index];

        let mut branch = self.fork_completed_head()?;
        branch.messages.truncate(message_end);
        branch.events.truncate(event_end);
        branch.forked_at_turn = Some(turn_ordinal);
        branch.turn_seq = branch
            .events
            .iter()
            .filter_map(|event| match event {
                Event::TurnStarted { turn, .. } | Event::TurnFinished { turn }
                    if *turn != TurnId::UNKNOWN =>
                {
                    Some(turn.0)
                }
                _ => None,
            })
            .max()
            .unwrap_or(turn_ordinal)
            .max(turn_ordinal);
        if branch.summary_through > message_end {
            branch.summary = None;
            branch.summary_through = 0;
            branch.context_checkpoint_lineage = None;
        }
        if branch.events.iter().any(
            |event| matches!(event, Event::Compacted { through, .. } if *through > message_end),
        ) {
            return Err(AgentError::Session(
                "cannot branch because a compacted event exceeds the selected history".into(),
            ));
        }
        Ok(branch)
    }

    /// Creates an independent branch at the latest completed head while copying and verifying
    /// all append-only checkpoints whose `covered_through <= self.messages.len()` (ADR-0025 D5).
    pub fn fork_completed_head_with_checkpoints(
        &self,
        checkpoints: &[ContextCheckpointRecord],
        hash_bytes: impl Fn(&[u8]) -> String,
    ) -> Result<(Self, Vec<ContextCheckpointRecord>)> {
        let mut branch = self.fork_completed_head()?;
        let copied =
            self.verify_and_filter_checkpoints(checkpoints, branch.messages.len(), hash_bytes)?;
        if let Some(latest) = copied.last() {
            branch.apply_active_checkpoint(latest);
        }
        Ok((branch, copied))
    }

    /// Creates an independent branch after the one-based `turn_ordinal`, selecting the latest
    /// valid checkpoint with `covered_through <= message_end` from `checkpoints` and verifying
    /// canonical `source_digest` values for v4 checkpoints (ADR-0025 D5).
    pub fn fork_completed_turn_with_checkpoints(
        &self,
        turn_ordinal: u64,
        checkpoints: &[ContextCheckpointRecord],
        hash_bytes: impl Fn(&[u8]) -> String,
    ) -> Result<(Self, Vec<ContextCheckpointRecord>)> {
        let message_ends = complete_turn_ends(&self.messages, 0);
        let turn_count = u64::try_from(message_ends.len()).map_err(|_| {
            AgentError::Session("completed turn count exceeds supported range".into())
        })?;
        if turn_ordinal == turn_count {
            return self.fork_completed_head_with_checkpoints(checkpoints, hash_bytes);
        }
        let mut branch = self.fork_completed_turn(turn_ordinal)?;
        let message_end = branch.messages.len();
        let copied = self.verify_and_filter_checkpoints(checkpoints, message_end, hash_bytes)?;
        if let Some(latest) = copied.last() {
            branch.apply_active_checkpoint(latest);
        } else if branch.summary_through > message_end {
            branch.summary = None;
            branch.summary_through = 0;
            branch.context_checkpoint_lineage = None;
        }
        Ok((branch, copied))
    }

    fn verify_and_filter_checkpoints(
        &self,
        checkpoints: &[ContextCheckpointRecord],
        message_end: usize,
        hash_bytes: impl Fn(&[u8]) -> String,
    ) -> Result<Vec<ContextCheckpointRecord>> {
        let mut copied = Vec::new();
        for checkpoint in checkpoints {
            if checkpoint.covered_through > message_end {
                continue;
            }
            if !checkpoint.is_valid()
                || checkpoint.source_through > message_end
                || checkpoint.source_from >= checkpoint.source_through
            {
                return Err(AgentError::Session(
                    "cannot branch because a checkpoint has invalid lineage bounds".into(),
                ));
            }
            if let Some(template_version) = checkpoint.template_version {
                let bytes = canonical_checkpoint_source_bytes(
                    checkpoint.parent_checkpoint_id.as_deref(),
                    template_version,
                    &self.messages[checkpoint.source_from..checkpoint.source_through],
                )?;
                let expected = hash_bytes(&bytes);
                if checkpoint.source_digest != expected {
                    return Err(AgentError::Session(format!(
                        "cannot branch because checkpoint {} failed source_digest verification",
                        checkpoint.checkpoint_id
                    )));
                }
            }
            copied.push(checkpoint.clone());
        }
        Ok(copied)
    }

    fn completed_turn_event_ends(&self) -> Result<Vec<(TurnId, usize)>> {
        let mut started = BTreeSet::new();
        let mut unknown_starts = 0_usize;
        let mut last_started = None;
        let mut finished = Vec::new();
        for (index, event) in self.events.iter().enumerate() {
            match event {
                Event::TurnStarted { turn, .. } => {
                    if *turn == TurnId::UNKNOWN {
                        unknown_starts += 1;
                    } else {
                        if last_started.is_some_and(|previous| *turn <= previous) {
                            return Err(AgentError::Session(
                                "cannot branch because turn start identities are out of order"
                                    .into(),
                            ));
                        }
                        last_started = Some(*turn);
                        if !started.insert(*turn) {
                            return Err(AgentError::Session(
                                "cannot branch because a turn start is duplicated".into(),
                            ));
                        }
                    }
                }
                Event::TurnFinished { turn } => {
                    if *turn == TurnId::UNKNOWN {
                        if unknown_starts == 0 {
                            return Err(AgentError::Session(
                                "cannot branch because a completed turn has no matching start"
                                    .into(),
                            ));
                        }
                        unknown_starts -= 1;
                    } else if !started.remove(turn) {
                        return Err(AgentError::Session(
                            "cannot branch because a completed turn has no matching start".into(),
                        ));
                    }
                    if finished.last().is_some_and(|(previous, _)| {
                        *previous != TurnId::UNKNOWN && *turn != TurnId::UNKNOWN && turn <= previous
                    }) {
                        return Err(AgentError::Session(
                            "cannot branch because completed turn identities are out of order"
                                .into(),
                        ));
                    }
                    finished.push((*turn, index + 1));
                }
                _ => {}
            }
        }
        Ok(finished)
    }

    /// Whether every persisted tool call has exactly one ordered result.
    pub fn has_valid_tool_call_pairs(&self) -> bool {
        let mut pending = BTreeSet::new();
        for message in &self.messages {
            match &message.role {
                Role::Assistant => {
                    if !pending.is_empty() {
                        return false;
                    }
                    for call in &message.tool_calls {
                        if call.id.is_empty() || !pending.insert(call.id.as_str()) {
                            return false;
                        }
                    }
                }
                Role::Tool => {
                    let Some(id) = message.tool_call_id.as_deref() else {
                        return false;
                    };
                    if !pending.remove(id) {
                        return false;
                    }
                }
                Role::User | Role::System if !pending.is_empty() => return false,
                Role::User | Role::System => {}
            }
        }
        pending.is_empty()
    }

    pub fn in_memory_image_bytes(&self) -> usize {
        self.messages
            .iter()
            .flat_map(|m| &m.images)
            .map(|img| img.bytes.len())
            .sum()
    }

    /// Returns a persistence-safe copy with raw image bytes omitted and replaced by
    /// lightweight non-sensitive textual markers so `sessions.db` never stores image blobs
    /// and saving never clones in-memory image payloads.
    pub fn for_persistence(&self) -> Self {
        let messages = self
            .messages
            .iter()
            .map(|msg| Message {
                role: msg.role.clone(),
                content: msg.persistence_content(),
                images: Vec::new(),
                tool_calls: msg.tool_calls.clone(),
                tool_call_id: msg.tool_call_id.clone(),
            })
            .collect();
        Self {
            skill_catalog_fingerprint: self.skill_catalog_fingerprint.clone(),
            id: self.id.clone(),
            workspace: self.workspace.clone(),
            messages,
            events: self.events.clone(),
            summary: self.summary.clone(),
            summary_through: self.summary_through,
            context_usage_anchor: None,
            pruned_tool_messages: BTreeSet::new(),
            nested_instructions: Vec::new(),
            context_checkpoint_lineage: self.context_checkpoint_lineage.clone(),
            interrupted: self.interrupted,
            turn_seq: self.turn_seq,
            parent_id: self.parent_id.clone(),
            forked_at_turn: self.forked_at_turn,
        }
    }

    pub fn new(workspace: PathBuf) -> Self {
        Self {
            skill_catalog_fingerprint: None,
            id: uuid::Uuid::new_v4().to_string(),
            workspace,
            messages: vec![],
            events: vec![],
            summary: None,
            summary_through: 0,
            context_usage_anchor: None,
            pruned_tool_messages: BTreeSet::new(),
            nested_instructions: Vec::new(),
            context_checkpoint_lineage: None,
            interrupted: false,
            turn_seq: 0,
            parent_id: None,
            forked_at_turn: None,
        }
    }

    /// Allocates the next turn identity and persists the counter with the session.
    ///
    /// The counter, not the event log, is the allocator: a session whose events were
    /// truncated still cannot reuse an identity it already handed out.
    /// Fails instead of saturating: reusing one identity for every later turn would
    /// make two turns indistinguishable in an audit.
    pub fn allocate_turn(&mut self) -> Result<TurnId> {
        let next = self
            .turn_seq
            .checked_add(1)
            .ok_or_else(|| AgentError::Session("turn counter exhausted in this session".into()))?;
        self.turn_seq = next;
        Ok(TurnId(next))
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub workspace: PathBuf,
    pub interrupted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_at_turn: Option<u64>,
}
#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn save(&self, session: &Session) -> Result<()>;
    /// Inserts a new session without replacing an existing identity.
    async fn create(&self, _session: &Session) -> Result<()> {
        Err(AgentError::Session(
            "session store does not support insert-only creation".into(),
        ))
    }
    async fn load(&self, id: &str) -> Result<Session>;
    async fn list(&self) -> Result<Vec<SessionInfo>>;
    /// Atomically appends `checkpoint` and persists the updated `session` (ADR-0025 D1).
    /// Simple in-memory test doubles inherit a fallback to `save(session)`.
    async fn save_with_checkpoint(
        &self,
        session: &Session,
        _checkpoint: &ContextCheckpointRecord,
    ) -> Result<()> {
        self.save(session).await
    }
    /// Inserts a new session with its copied append-only checkpoint chain atomically (ADR-0025 D5).
    /// Fails closed when `checkpoints` is non-empty and the store does not implement durable
    /// checkpoint chain persistence.
    async fn create_with_checkpoints(
        &self,
        session: &Session,
        checkpoints: &[ContextCheckpointRecord],
    ) -> Result<()> {
        if !checkpoints.is_empty() {
            return Err(AgentError::Session(
                "session store does not support persisting checkpoint history".into(),
            ));
        }
        self.create(session).await
    }
    /// Returns all append-only checkpoints persisted for `session_id` in insertion order.
    async fn list_checkpoints(&self, _session_id: &str) -> Result<Vec<ContextCheckpointRecord>> {
        Ok(Vec::new())
    }
}
/// Optional operations declared by an implementation for its current configuration.
///
/// Discovery is synchronous and side-effect-free: it must not acquire provider leases
/// or perform I/O. A declaration describes support, not readiness or authorization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentLoopCapabilities {
    pub compaction: bool,
    pub skill_commands: bool,
    /// The loop acquires its model and session store from the kernel per turn, so a
    /// substitution between turns is honored instead of served by a retired provider.
    pub rebinds_services: bool,
}

/// A certifiable loop admits one in-process operation per exact `Session::id`.
///
/// This applies across snapshots and loop instances. Acquire a
/// `SessionOperation` before host access in `run` and supported `compact`;
/// hold it through final persistence. Busy admission returns `AgentError::Session`
/// immediately with no queue, mutation, event, or host effect. Different sessions
/// remain independent. Reuse the completed snapshot or reload before retrying;
/// admission provides no merge or stale-snapshot protection.
#[async_trait]
pub trait AgentLoop: Send + Sync {
    /// Conservative by default so existing implementations need not opt in.
    fn capabilities(&self) -> AgentLoopCapabilities {
        AgentLoopCapabilities::default()
    }

    /// Host-owned discovery only. Entries are not plugin command contributions.
    async fn skill_commands(
        &self,
        _workspace: &std::path::Path,
        _cancellation: CancellationToken,
    ) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    async fn run(
        &self,
        session: &mut Session,
        prompt: String,
        approvals: &dyn ApprovalPolicy,
        events: &dyn EventSink,
        cancellation: CancellationToken,
    ) -> Result<()>;

    /// Run a turn with validated in-memory image attachments.
    async fn run_with_images(
        &self,
        session: &mut Session,
        prompt: String,
        images: Vec<ImageAttachment>,
        approvals: &dyn ApprovalPolicy,
        events: &dyn EventSink,
        cancellation: CancellationToken,
    ) -> Result<()> {
        if !images.is_empty() {
            return Err(AgentError::Model(
                "image attachments are not supported by this agent loop".into(),
            ));
        }
        self.run(session, prompt, approvals, events, cancellation)
            .await
    }

    /// Compact completed conversation history when supported by this loop.
    async fn compact(
        &self,
        _session: &mut Session,
        _events: &dyn EventSink,
        _cancellation: CancellationToken,
    ) -> Result<()> {
        Err(AgentError::Model(
            "manual compaction is not supported by this agent loop".into(),
        ))
    }
}

// Wrappers let the composition kernel register trait objects through typed services.
pub struct ModelService(pub Arc<dyn ModelProvider>);
pub struct ToolsService(pub Arc<dyn ToolRegistry>);
pub struct SessionsService(pub Arc<dyn SessionStore>);
pub struct LoopService(pub Arc<dyn AgentLoop>);

/// Stable service id for the replaceable agent loop.
///
/// It lives in the contract crate so a plugin outside the host application can name
/// the service it provides (ADR-0017).
pub fn agent_loop_id() -> kernel::ServiceId {
    kernel::ServiceId::new("agent:loop", 1)
}

/// Stable service id for the model provider a loop calls.
///
/// A loop that leases this slot instead of pinning a provider keeps working when the
/// host substitutes `agent:model` between turns (ADR-0017).
pub fn model_id() -> kernel::ServiceId {
    kernel::ServiceId::new("agent:model", 1)
}

/// Stable service id for the session store a loop persists through.
///
/// Leased like [`model_id`]: a substituted store is picked up at the next turn.
pub fn sessions_id() -> kernel::ServiceId {
    kernel::ServiceId::new("agent:sessions", 1)
}

/// Workspace context supplied by a replaceable adapter.
#[async_trait]
pub trait InstructionSource: Send + Sync {
    async fn load(&self, workspace: &std::path::Path) -> Result<String>;

    /// Load instructions with per-document provenance, scope, and visible budget omission (ADR-0027 D2).
    async fn load_structured(
        &self,
        workspace: &std::path::Path,
    ) -> Result<context::ResolvedInstructions> {
        let rendered = self.load(workspace).await?;
        Ok(context::ResolvedInstructions::legacy(rendered))
    }

    /// Discover nested `AGENTS.md` files for a project-local path touched by a tool (ADR-0027 D4).
    async fn discover_nested(
        &self,
        _workspace: &std::path::Path,
        _accessed_path: &std::path::Path,
    ) -> Result<Vec<context::InstructionDocument>> {
        Ok(Vec::new())
    }
}
pub struct InstructionsService(pub Arc<dyn InstructionSource>);

/// Presentation collects a fresh user decision; it receives no permission grants.
#[async_trait]
pub trait ApprovalPrompt: Send + Sync {
    fn is_available(&self) -> bool {
        true
    }
    async fn request_decision(
        &self,
        request: &ApprovalRequest,
        allowed_decisions: &[ApprovalDecision],
        cancel: CancellationToken,
    ) -> Result<ApprovalDecision>;
    fn granted(&self, _request: &ApprovalRequest) {}
}
pub mod hooks;
pub mod images;
pub mod siwc;
pub mod tools;
pub use images::{
    ImageAttachment, ImageFormat, MAX_IMAGES_PER_MESSAGE, MAX_IMAGE_BYTES, MAX_SESSION_IMAGE_BYTES,
};
