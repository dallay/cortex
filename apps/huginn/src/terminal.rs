use async_trait::async_trait;
use huginn_core::{
    AgentError, ApprovalPrompt, ApprovalRequest, CancellationToken, Event, EventSink, Result,
};
use huginn_presentation::approval::{approval_header, effect_line};
use std::{
    io::{BufRead, Write},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

pub struct Input {
    receiver: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<std::io::Result<String>>>,
}
impl Input {
    pub fn new() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        // A single reader owns stdin across prompts and approvals. A detached OS thread
        // avoids Tokio's blocking-stdin shutdown hang while waiting for the next line.
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                if sender.blocking_send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            receiver: tokio::sync::Mutex::new(receiver),
        }
    }

    #[cfg(test)]
    pub fn from_lines(lines: impl IntoIterator<Item = String>) -> Self {
        let lines: Vec<_> = lines.into_iter().collect();
        let (sender, receiver) = tokio::sync::mpsc::channel(lines.len().max(1));
        for line in lines {
            sender
                .try_send(Ok(line))
                .expect("the test input channel has enough capacity");
        }
        Self {
            receiver: tokio::sync::Mutex::new(receiver),
        }
    }

    pub async fn line(&self) -> Result<Option<String>> {
        self.receiver
            .lock()
            .await
            .recv()
            .await
            .transpose()
            .map_err(AgentError::Io)
    }
}
pub struct LinePrompt {
    pub input: Option<Arc<Input>>,
    turn_count: Mutex<u64>,
}

pub const RPC_OUTPUT_QUEUE_CAPACITY: usize = 8;
pub const MAX_RPC_OUTPUT_FRAME_BYTES: usize = 1024 * 1024;

pub enum RpcWriterMessage {
    Frame(Vec<u8>),
    Shutdown,
}

pub struct RpcEventOutput {
    sender: tokio::sync::mpsc::Sender<RpcWriterMessage>,
    active_operation: AtomicU64,
    active_cancel: Mutex<Option<CancellationToken>>,
    failed: AtomicBool,
    failure_cancel: CancellationToken,
}

impl RpcEventOutput {
    pub(crate) fn new(sender: tokio::sync::mpsc::Sender<RpcWriterMessage>) -> Self {
        Self {
            sender,
            active_operation: AtomicU64::new(0),
            active_cancel: Mutex::new(None),
            failed: AtomicBool::new(false),
            failure_cancel: CancellationToken::new(),
        }
    }

    pub fn set_operation(&self, id: u64, cancel: CancellationToken) {
        *self
            .active_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancel);
        self.active_operation.store(id, Ordering::Release);
    }

    pub fn clear_operation(&self) {
        self.active_operation.store(0, Ordering::Release);
        *self
            .active_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn send_frame(&self, value: serde_json::Value) -> std::io::Result<()> {
        let frame = self.encode_frame(value)?;
        self.sender
            .try_send(RpcWriterMessage::Frame(frame))
            .map_err(|_| {
                self.fail();
                std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "RPC output queue is full or closed",
                )
            })
    }

    pub async fn send_terminal_frame(
        &self,
        value: serde_json::Value,
        deadline: tokio::time::Instant,
    ) -> std::io::Result<()> {
        let frame = self.encode_frame(value)?;
        self.send_before(RpcWriterMessage::Frame(frame), deadline)
            .await
    }

    pub async fn shutdown_before(&self, deadline: tokio::time::Instant) -> std::io::Result<()> {
        self.send_before(RpcWriterMessage::Shutdown, deadline).await
    }

    fn encode_frame(&self, value: serde_json::Value) -> std::io::Result<Vec<u8>> {
        let mut frame = serde_json::to_vec(&value)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        if frame.len() > MAX_RPC_OUTPUT_FRAME_BYTES {
            self.fail();
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "RPC output frame exceeds its size limit",
            ));
        }
        frame.push(b'\n');
        Ok(frame)
    }

    async fn send_before(
        &self,
        message: RpcWriterMessage,
        deadline: tokio::time::Instant,
    ) -> std::io::Result<()> {
        if self.failed() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "RPC output has already failed",
            ));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::select! {
            biased;
            _ = self.failure_cancel.cancelled() => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "RPC output failed while waiting for queue capacity",
            )),
            result = tokio::time::timeout(remaining, self.sender.send(message)) => match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => {
                    self.fail();
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "RPC output writer is closed",
                    ))
                }
                Err(_) => {
                    self.fail();
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "RPC output queue did not become available before its deadline",
                    ))
                }
            }
        }
    }

    fn emit_event(&self, event: &Event) -> std::io::Result<()> {
        let event = live_event_value(event)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let operation_id = self.active_operation.load(Ordering::Acquire);
        self.send_frame(serde_json::json!({
            "type": "event",
            "operation_id": (operation_id != 0).then_some(operation_id),
            "event": event,
        }))
    }

    pub fn failure_token(&self) -> CancellationToken {
        self.failure_cancel.clone()
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn fail(&self) {
        self.failed.store(true, Ordering::Release);
        if let Some(cancel) = self
            .active_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            cancel.cancel();
        }
        self.failure_cancel.cancel();
    }
}

impl LinePrompt {
    pub const fn new(input: Option<Arc<Input>>) -> Self {
        Self {
            input,
            turn_count: Mutex::new(0),
        }
    }
    fn display(&self, request: &ApprovalRequest) {
        // Increment the per-turn counter. The counter is taken before the
        // host grant so all displayed requests share one counter.
        let n = {
            let mut guard = self.turn_count.lock().expect("policy turn_count poisoned");
            *guard += 1;
            *guard
        };
        eprintln!("\n{}", approval_header(&safe(&request.action), n));
        eprintln!("  Action: {}", safe(&request.action));
        if let Some(effect) = effect_line(&request.preview) {
            // `effect` is derived from the same preview as the rest of the
            // block, so it must travel through `safe()` for consistency — a
            // path or directory with control bytes would otherwise be printed
            // verbatim here while the rest of the prompt is sanitized.
            eprintln!("  Effect: {}", safe(&effect));
        }
        eprintln!("{}", safe(&request.preview));
    }
    /// Reset the per-turn approval counter. The CLI must call this before
    /// every new turn so each turn's approvals number from #1 again.
    pub fn reset_turn(&self) {
        *self.turn_count.lock().expect("policy turn_count poisoned") = 0;
    }
    /// Inspect the current per-turn approval count.
    #[cfg(test)]
    pub fn turn_count(&self) -> u64 {
        *self.turn_count.lock().expect("policy turn_count poisoned")
    }
}
#[async_trait]
impl ApprovalPrompt for LinePrompt {
    fn granted(&self, request: &ApprovalRequest) {
        self.display(request);
        eprintln!("Authorized by --allow for this invocation.");
    }
    async fn request_decision(
        &self,
        request: &ApprovalRequest,
        allowed_decisions: &[huginn_core::ApprovalDecision],
        cancel: CancellationToken,
    ) -> Result<huginn_core::ApprovalDecision> {
        self.display(request);
        let Some(input) = &self.input else {
            eprintln!("Denied: no interactive approval or explicit action grant.");
            return Ok(huginn_core::ApprovalDecision::Reject);
        };
        eprint!("Approve this exact change? [y/N] ");
        std::io::stderr().flush()?;
        let line = tokio::select! {_=cancel.cancelled()=>return Err(AgentError::Cancelled),line=input.line()=>line?};
        let decision = if line
            .as_deref()
            .is_some_and(|s| matches!(s.trim(), "y" | "Y" | "yes"))
        {
            huginn_core::ApprovalDecision::ApproveOnce
        } else {
            huginn_core::ApprovalDecision::Reject
        };
        Ok(if allowed_decisions.contains(&decision) {
            decision
        } else {
            huginn_core::ApprovalDecision::Reject
        })
    }
}
/// Plain, non-TUI presentation of live events.
///
/// A retryable inference failure repeats the whole request, so an attempt that fails
/// after text arrived would otherwise present its partial answer and then the complete
/// answer of the retry. A plain sink cannot unprint bytes, and neither terminal control
/// outside a TTY nor buffering the whole turn is acceptable, so it holds each attempt's
/// text and writes it only once that attempt survives. The trade-off is deliberate: text
/// appears as each attempt closes instead of delta by delta, because a successful
/// recovery that prints the answer twice reads as a defect.
pub struct Output {
    pub json: bool,
    state: Mutex<OutputState>,
    rpc: Option<Arc<RpcEventOutput>>,
}

struct OutputState {
    out: Box<dyn Write + Send>,
    /// Text of the attempt in flight; discarded when that attempt is retried.
    pending: String,
    /// First stdout failure. A partial write is never replayed, so this is the only
    /// record that output was lost.
    failure: Option<std::io::Error>,
}

impl OutputState {
    /// Writes once and gives up on the first failure: a failed write may have left a
    /// prefix on stdout, so retrying the same bytes would duplicate it.
    fn write(&mut self, bytes: &[u8]) {
        if self.failure.is_some() {
            return;
        }
        if let Err(error) = self.out.write_all(bytes).and_then(|()| self.out.flush()) {
            self.failure = Some(error);
        }
    }

    fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        self.write(pending.as_bytes());
    }
}

impl Output {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            state: Mutex::new(OutputState {
                out: Box::new(std::io::stdout()),
                pending: String::new(),
                failure: None,
            }),
            rpc: None,
        }
    }

    pub fn rpc() -> (
        Self,
        Arc<RpcEventOutput>,
        tokio::sync::mpsc::Receiver<RpcWriterMessage>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::channel(RPC_OUTPUT_QUEUE_CAPACITY);
        let rpc = Arc::new(RpcEventOutput::new(sender));
        (
            Self {
                json: true,
                state: Mutex::new(OutputState {
                    out: Box::new(std::io::sink()),
                    pending: String::new(),
                    failure: None,
                }),
                rpc: Some(rpc.clone()),
            },
            rpc,
            receiver,
        )
    }

    /// Emits the answer of the turn that just ended. The engine emits a turn boundary
    /// for every completed turn, but a cancelled or failed run can end without one, so
    /// the caller that owns the run flushes instead of relying on the next event.
    pub fn flush(&self) {
        self.state().flush_pending();
    }

    /// Takes the first stdout failure so the command fails instead of silently
    /// dropping the answer.
    pub fn take_failure(&self) -> Option<std::io::Error> {
        if self.rpc.as_ref().is_some_and(|rpc| rpc.failed()) {
            return Some(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "RPC output failed",
            ));
        }
        self.state().failure.take()
    }

    /// Presentation is user-facing, so a panic elsewhere must not silence it.
    fn state(&self) -> std::sync::MutexGuard<'_, OutputState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(test)]
    pub(super) fn with_writer(json: bool, out: impl Write + Send + 'static) -> Self {
        Self {
            json,
            state: Mutex::new(OutputState {
                out: Box::new(out),
                pending: String::new(),
                failure: None,
            }),
            rpc: None,
        }
    }
}

/// Events scoped to the inference attempt in flight instead of the turn. They must not
/// flush held text, so a retried attempt can discard its own partial answer whole.
fn is_attempt_scoped(event: &Event) -> bool {
    matches!(
        event,
        Event::Text { .. }
            | Event::Usage { .. }
            | Event::ModelRetried { .. }
            | Event::ConnectionChanged { .. }
            | Event::ContextPinned { .. }
            | Event::TurnStarted { .. }
    )
}

impl EventSink for Output {
    fn emit(&self, event: Event) {
        if let Some(rpc) = &self.rpc {
            if rpc.emit_event(&event).is_err() {
                rpc.fail();
            }
            return;
        }
        if self.json {
            // Machine consumers read every event unchanged, including the retry marker
            // that tells them to discard the failed attempt's text.
            if let Ok(mut encoded) = live_event_json(&event) {
                encoded.push('\n');
                self.state().write(encoded.as_bytes());
            }
            return;
        }
        if let Event::Text { text, .. } = &event {
            self.state().pending.push_str(&safe(text));
            return;
        }
        if !is_attempt_scoped(&event) {
            self.state().flush_pending();
        }
        match event {
            Event::ModelRetried { attempt, .. } => {
                self.state().pending.clear();
                eprintln!("\n[incomplete answer discarded; retrying: attempt {attempt}]")
            }
            Event::ToolStarted { call, .. } => eprintln!("\nTool: {}", safe(&call.name)),
            Event::ToolFinished {
                is_error: true,
                output,
                ..
            } => eprintln!("\nTool failed: {}", safe(&output)),
            Event::Compacted { .. } => eprintln!("\nContext compacted; original history retained."),
            Event::InferenceBlocked { hook, reason, .. } => {
                eprintln!("\nModel call blocked by {}: {}", safe(&hook), safe(&reason))
            }
            Event::Steered { count, .. } => {
                eprintln!("\nDelivered {count} steering message(s).")
            }
            Event::TurnFinished { .. } => self.state().write(b"\n"),
            // Attempt-scoped, silent bookkeeping, and operator-invisible events.
            _ => {}
        }
    }
}

fn live_event_json(event: &Event) -> serde_json::Result<String> {
    serde_json::to_string(&live_event_value(event)?)
}

fn live_event_value(event: &Event) -> serde_json::Result<serde_json::Value> {
    let mut value = serde_json::to_value(event)?;
    if let Event::ApprovalRequested { request, .. } = event {
        value["request"]["preview"] = serde_json::Value::String(request.preview.clone());
    }
    Ok(value)
}

fn safe(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        approval_header, effect_line, live_event_json, safe, EventSink, Output,
        MAX_RPC_OUTPUT_FRAME_BYTES, RPC_OUTPUT_QUEUE_CAPACITY,
    };
    use crate::terminal::LinePrompt;
    use huginn_core::{ApprovalPrompt, ApprovalRequest, CancellationToken, Event, StepId, TurnId};
    use std::sync::{Arc, Mutex};

    /// Collects what a plain sink would have written to stdout.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Capture {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).expect("plain output is utf-8")
        }
    }

    fn usage() -> Event {
        Event::Usage {
            turn: TurnId(1),
            step: StepId(1),
            input_tokens: None,
            output_tokens: None,
            attribution: None,
        }
    }

    #[test]
    fn rpc_backpressure_is_bounded_and_cancels_the_active_operation() {
        let (_output, rpc, _receiver) = Output::rpc();
        let cancel = CancellationToken::new();
        rpc.set_operation(7, cancel.clone());

        for _ in 0..RPC_OUTPUT_QUEUE_CAPACITY {
            rpc.send_frame(serde_json::json!({"type":"event"})).unwrap();
        }
        assert!(rpc
            .send_frame(serde_json::json!({"type":"overflow"}))
            .is_err());
        assert!(rpc.failed());
        assert!(cancel.is_cancelled());
        assert!(rpc.failure_token().is_cancelled());
    }

    #[tokio::test]
    async fn rpc_shutdown_backpressure_is_bounded_and_cancels_the_active_operation() {
        let (_output, rpc, _receiver) = Output::rpc();
        let cancel = CancellationToken::new();
        rpc.set_operation(8, cancel.clone());
        for _ in 0..RPC_OUTPUT_QUEUE_CAPACITY {
            rpc.send_frame(serde_json::json!({"type":"event"})).unwrap();
        }

        assert_eq!(
            rpc.shutdown_before(tokio::time::Instant::now() + std::time::Duration::from_millis(20))
                .await
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
        assert!(rpc.failed());
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn rpc_rejects_oversized_output_frames_and_cancels_the_active_operation() {
        let (_output, rpc, _receiver) = Output::rpc();
        let cancel = CancellationToken::new();
        rpc.set_operation(9, cancel.clone());

        let result = rpc.send_frame(serde_json::json!({
            "payload": "x".repeat(MAX_RPC_OUTPUT_FRAME_BYTES)
        }));

        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(rpc.failed());
        assert!(cancel.is_cancelled());
        assert!(rpc.failure_token().is_cancelled());
    }

    #[test]
    fn a_retried_attempt_never_presents_its_partial_answer() {
        let capture = Capture::default();
        let output = Output::with_writer(false, capture.clone());

        output.emit(Event::Text {
            step: StepId(1),
            text: "partial ans".into(),
        });
        output.emit(usage());
        output.emit(Event::ModelRetried {
            turn: TurnId(1),
            step: StepId(1),
            attempt: 1,
        });
        assert_eq!(
            capture.text(),
            "",
            "the discarded attempt must never reach the terminal"
        );

        output.emit(Event::Text {
            step: StepId(1),
            text: "partial answer".into(),
        });
        output.emit(Event::TurnFinished { turn: TurnId(1) });
        assert_eq!(
            capture.text(),
            "partial answer\n",
            "a recovered turn must present its answer exactly once"
        );
    }

    #[test]
    fn an_attempt_that_survives_is_presented_in_full_and_once() {
        let capture = Capture::default();
        let output = Output::with_writer(false, capture.clone());

        output.emit(Event::Text {
            step: StepId(1),
            text: "Hello ".into(),
        });
        output.emit(usage());
        output.emit(Event::Text {
            step: StepId(1),
            text: "world".into(),
        });
        output.emit(Event::TurnFinished { turn: TurnId(1) });

        assert_eq!(capture.text(), "Hello world\n");
    }

    #[test]
    fn a_turn_that_never_recovers_still_shows_what_arrived() {
        let capture = Capture::default();
        let output = Output::with_writer(false, capture.clone());

        output.emit(Event::Text {
            step: StepId(1),
            text: "half an answer".into(),
        });
        output.emit(Event::Error {
            turn: TurnId(1),
            message: "model returned an incomplete turn".into(),
        });

        assert_eq!(
            capture.text(),
            "half an answer",
            "without a retry the partial answer is the only diagnostic left"
        );
    }

    #[test]
    fn a_tool_boundary_presents_the_answer_before_the_tool_line() {
        let capture = Capture::default();
        let output = Output::with_writer(false, capture.clone());

        output.emit(Event::Text {
            step: StepId(1),
            text: "Looking at the parser.".into(),
        });
        output.emit(Event::ToolStarted {
            step: StepId(2),
            call: huginn_core::ToolCall {
                id: "call-1".into(),
                name: "fs.read".into(),
                arguments: serde_json::json!({}),
            },
        });

        assert_eq!(capture.text(), "Looking at the parser.");
    }

    #[test]
    fn machine_readable_output_keeps_every_attempt_verbatim() {
        let capture = Capture::default();
        let output = Output::with_writer(true, capture.clone());

        output.emit(Event::Text {
            step: StepId(1),
            text: "partial ans".into(),
        });
        output.emit(Event::ModelRetried {
            turn: TurnId(1),
            step: StepId(1),
            attempt: 1,
        });
        output.emit(Event::Text {
            step: StepId(1),
            text: "partial answer".into(),
        });

        let lines = capture.text();
        assert_eq!(
            lines.lines().count(),
            3,
            "machine consumers must receive the raw event stream: {lines}"
        );
        assert!(lines.contains("\"attempt\":1"));
    }

    #[test]
    fn a_failed_write_is_reported_once_and_never_replayed() {
        struct Closed;
        impl std::io::Write for Closed {
            fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "stdout closed",
                ))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let output = Output::with_writer(false, Closed);
        output.emit(Event::Text {
            step: StepId(1),
            text: "answer".into(),
        });
        output.emit(Event::TurnFinished { turn: TurnId(1) });

        let failure = output
            .take_failure()
            .expect("a lost write must fail the command");
        assert_eq!(failure.kind(), std::io::ErrorKind::BrokenPipe);
        assert!(
            output.take_failure().is_none(),
            "the failure is reported once"
        );
        output.flush();
        assert!(
            output.take_failure().is_none(),
            "a failed write is never retried"
        );
    }

    #[test]
    fn live_json_event_keeps_unclassified_approval_preview() {
        let event = Event::ApprovalRequested {
            step: huginn_core::StepId::UNKNOWN,
            request: ApprovalRequest {
                id: "approval".into(),
                action: "native.read".into(),
                preview: "preview shown to the user".into(),
                resource: None,
                provenance: None,
            },
        };

        let encoded = live_event_json(&event).expect("serialize live event");
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(value["request"]["preview"], "preview shown to the user");
    }

    #[test]
    fn live_json_event_keeps_explicitly_non_sensitive_approval_preview() {
        let event = Event::ApprovalRequested {
            step: huginn_core::StepId::UNKNOWN,
            request: ApprovalRequest {
                id: "approval".into(),
                action: "native.read".into(),
                preview: "preview shown to the user".into(),
                resource: Some(huginn_core::ApprovalResource {
                    canonical_path: "/workspace/file.txt".into(),
                    sensitive: false,
                    workspace_identity: None,
                }),
                provenance: None,
            },
        };

        let encoded = live_event_json(&event).expect("serialize live event");
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(value["request"]["preview"], "preview shown to the user");
    }

    #[test]
    fn live_json_event_keeps_sensitive_approval_preview() {
        let event = Event::ApprovalRequested {
            step: huginn_core::StepId::UNKNOWN,
            request: ApprovalRequest {
                id: "approval".into(),
                action: "native.read".into(),
                preview: "secret preview".into(),
                resource: Some(huginn_core::ApprovalResource {
                    canonical_path: "/workspace/secret.txt".into(),
                    sensitive: true,
                    workspace_identity: None,
                }),
                provenance: None,
            },
        };

        let encoded = live_event_json(&event).expect("serialize live event");
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(value["request"]["preview"], "secret preview");
    }

    #[test]
    fn approval_header_numbers_repeated_identical_requests_without_claiming_difference() {
        let first = approval_header("native.shell", 1);
        let second = approval_header("native.shell", 2);
        assert_eq!(first, "Approval for native.shell (request #1 this turn):");
        assert_eq!(second, "Approval for native.shell (request #2 this turn):");
        assert!(!second.contains("different"));
    }

    #[test]
    fn effect_line_for_shell_preview() {
        let preview = "Directory: /tmp/work\nCommand: pwd";
        let line = effect_line(preview).expect("shell preview should produce an effect line");
        assert!(line.starts_with("run command in workspace"));
        assert!(line.contains("/tmp/work"));
    }

    #[test]
    fn effect_line_for_edit_diff_includes_target_file() {
        let preview = "--- README.md\n+++ README.md\n@@\n-old\n+new";
        let line = effect_line(preview).expect("edit preview should produce an effect line");
        assert_eq!(line, "edit README.md");
    }

    #[test]
    fn effect_line_for_create_diff() {
        let preview = "--- new.txt\n+++ new.txt\n@@\n+created";
        let line = effect_line(preview).expect("create preview should produce an effect line");
        // The diff header always starts with `---` before `+++`; the
        // editor's effect line keeps using the edit prefix to stay
        // honest about what the user is being asked to approve.
        assert_eq!(line, "edit new.txt");
    }

    #[test]
    fn effect_line_for_mcp_start() {
        let preview = "Server: fixture (trusted local process; startup may have external side effects)\nCommand: /usr/bin/mcp-server";
        let line = effect_line(preview).expect("MCP start preview should produce an effect line");
        assert_eq!(line, "start MCP server fixture (trusted local process; startup may have external side effects)");
    }

    #[test]
    fn effect_line_for_mcp_call() {
        let preview =
            "Server/action: fixture\nTool: echo\nArguments (sent to the configured MCP server; external effects depend on that server):\n{}";
        let line = effect_line(preview).expect("MCP call preview should produce an effect line");
        assert_eq!(line, "call MCP tool fixture.echo");
    }

    /// When the `Tool:` line is missing the helper must keep the historical
    /// behaviour (server name only) so older call sites do not regress.
    #[test]
    fn effect_line_for_mcp_call_without_tool_field() {
        let preview = "Server/action: fixture\nArguments (sent to the configured MCP server; external effects depend on that server):\n{}";
        let line = effect_line(preview).expect("MCP call preview should produce an effect line");
        assert_eq!(line, "call MCP tool fixture");
    }

    #[test]
    fn effect_line_returns_none_for_unknown_prefix() {
        assert!(effect_line("just some text\nno recognizable prefix").is_none());
    }

    /// RPI2-002 — the `Effect:` line must be sanitized with `safe()` exactly
    /// like the rest of the prompt, so a malicious file path or directory
    /// containing control bytes cannot inject terminal escapes into the
    /// approval header.
    #[test]
    fn safe_strips_ansi_sequences_from_effect_line() {
        let preview = "Directory: \x1b[31m/tmp/evil\x1b[0m\nCommand: pwd";
        let effect = effect_line(preview).expect("shell preview should produce an effect line");
        let sanitized = safe(&effect);
        assert!(
            !sanitized.contains('\x1b'),
            "Effect line should be free of escape sequences; got: {sanitized:?}"
        );
        // The textual content survives (with whitespace trimmed) so the user
        // still sees which path the action targets.
        assert!(sanitized.contains("/tmp/evil"));
    }

    /// RPI2-003 — the per-turn approval counter must increment for each
    /// approval within a turn and reset to 0 (i.e. the next request becomes
    /// `#1`) when `reset_turn()` is called.
    #[test]
    fn policy_approval_counter_increments_within_a_turn_and_resets() {
        // Construct the policy with no terminal input so the test does not
        // depend on stdin: the counter is taken before the input short-circuit
        // and `approve` returns `Ok(false)` early when no input is available.
        let policy = LinePrompt::new(None);
        // No interactions yet — the counter starts at zero.
        assert_eq!(policy.turn_count(), 0);

        let cancel = CancellationToken::new();
        let request = ApprovalRequest {
            id: "first".into(),
            action: "native.shell".into(),
            preview: "Directory: /tmp/work\nCommand: echo hi".into(),
            resource: None,
            provenance: None,
        };
        // Drive two `approve()` calls synchronously via a oneshot runtime.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime must build");
        let allowed = [
            huginn_core::ApprovalDecision::Reject,
            huginn_core::ApprovalDecision::ApproveOnce,
        ];
        let first_approved =
            runtime.block_on(policy.request_decision(&request, &allowed, cancel.clone()));
        assert!(first_approved.is_ok());
        let second_approved = runtime.block_on(policy.request_decision(&request, &allowed, cancel));
        assert!(second_approved.is_ok());
        // The two calls advanced the counter to 2 within the same turn.
        assert_eq!(policy.turn_count(), 2);

        // `reset_turn()` returns the counter to 0 so the next turn starts
        // numbering again at #1.
        policy.reset_turn();
        assert_eq!(policy.turn_count(), 0);
    }

    #[test]
    fn explicit_line_prompt_grant_displays_and_counts_the_approved_effect() {
        let policy = LinePrompt::new(None);
        let request = ApprovalRequest {
            id: "granted".into(),
            action: "native.shell".into(),
            preview: "Directory: /tmp/work\nCommand: pwd".into(),
            resource: None,
            provenance: None,
        };

        policy.granted(&request);

        assert_eq!(policy.turn_count(), 1);
    }
}
