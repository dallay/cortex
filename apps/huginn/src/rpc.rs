use huginn_core::{
    kernel::ServiceSlotHandle, AgentError, AgentLoop, ApprovalPolicy, CancellationToken,
    FollowUpQueue, ModelService, Session, SteeringQueue,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use crate::terminal::{LinePrompt, Output, RpcEventOutput};

const MAX_RPC_REQUEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_RPC_PROMPT_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RpcRequest {
    id: u64,
    command: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    operation_id: Option<u64>,
}

struct RpcRequestError {
    id: Value,
    code: &'static str,
    message: &'static str,
}

#[derive(Debug)]
enum RpcReadError {
    TooLarge,
    InvalidUtf8,
    Io,
}

pub async fn write_frames<W>(
    mut receiver: tokio::sync::mpsc::Receiver<super::terminal::RpcWriterMessage>,
    output: std::sync::Arc<RpcEventOutput>,
    mut stdout: W,
) -> std::io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt;

    while let Some(message) = receiver.recv().await {
        match message {
            super::terminal::RpcWriterMessage::Frame(frame) => {
                if let Err(error) = stdout.write_all(&frame).await {
                    output.fail();
                    return Err(error);
                }
                if let Err(error) = stdout.flush().await {
                    output.fail();
                    return Err(error);
                }
            }
            super::terminal::RpcWriterMessage::Shutdown => {
                if let Err(error) = stdout.flush().await {
                    output.fail();
                    return Err(error);
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

pub(crate) struct RpcContext<'a> {
    pub(crate) session: &'a mut Session,
    pub(crate) implementation: &'a dyn AgentLoop,
    pub(crate) prompt_adapter: &'a LinePrompt,
    pub(crate) policy: &'a dyn ApprovalPolicy,
    pub(crate) output: &'a Output,
    pub(crate) model_readiness: &'a ServiceSlotHandle<ModelService>,
    pub(crate) output_channel: std::sync::Arc<RpcEventOutput>,
    pub(crate) steering: std::sync::Arc<SteeringQueue>,
    pub(crate) follow_ups: std::sync::Arc<FollowUpQueue>,
}

pub async fn serve<R>(reader: &mut R, mut context: RpcContext<'_>) -> anyhow::Result<()>
where
    R: AsyncBufRead + Unpin,
{
    let mut last_request_id = 0;
    let mut record_bytes = Vec::new();
    let failure_cancel = context.output_channel.failure_token();
    loop {
        let record = tokio::select! {
            biased;
            _ = failure_cancel.cancelled() => {
                anyhow::bail!("RPC output failed or exceeded its backpressure limit");
            }
            record = read_record(reader, &mut record_bytes) => record,
        };
        let line = match record {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(error) => {
                let (code, message) = read_error(&error);
                context
                    .output_channel
                    .send_frame(error_frame(Value::Null, code, message))?;
                return Ok(());
            }
        };
        let request = match parse_request(&line) {
            Ok(request) => request,
            Err(error) => {
                context.output_channel.send_frame(error_frame(
                    error.id,
                    error.code,
                    error.message,
                ))?;
                continue;
            }
        };
        if request.id == 0 || request.id <= last_request_id {
            context.output_channel.send_frame(error_frame(
                Value::from(request.id),
                "request_id_order",
                "Request IDs must be positive and strictly increasing.",
            ))?;
            continue;
        }
        last_request_id = request.id;

        match request.command.as_str() {
            "prompt" => {
                if request.operation_id.is_some() || request.text.is_some() {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "invalid_request",
                        "Prompt requests cannot include operation ID or text fields.",
                    ))?;
                    continue;
                }
                let Some(prompt) = request.prompt else {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "invalid_request",
                        "Prompt requests require a prompt string.",
                    ))?;
                    continue;
                };
                if prompt.trim().is_empty() {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "invalid_request",
                        "Prompt text cannot be empty.",
                    ))?;
                    continue;
                }
                if prompt.len() > MAX_RPC_PROMPT_BYTES {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "prompt_too_large",
                        "Prompt exceeds the 1 MiB limit.",
                    ))?;
                    continue;
                }
                if context.follow_ups.begin_operation().is_err() {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "operation_busy",
                        "A previous follow-up operation is still active.",
                    ))?;
                    continue;
                }
                if context.steering.begin_turn().is_err() {
                    context.follow_ups.cancel_and_drain();
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "operation_busy",
                        "The previous turn still has undelivered steering messages.",
                    ))?;
                    continue;
                }
                if context
                    .output_channel
                    .send_frame(serde_json::json!({
                        "type": "response",
                        "id": request.id,
                        "ok": true,
                        "operation_id": request.id,
                        "session_id": context.session.id,
                    }))
                    .is_err()
                {
                    context.steering.finish_turn();
                    context.follow_ups.cancel_and_drain();
                    anyhow::bail!("RPC output queue is full or closed");
                }
                let close = run_operation(
                    reader,
                    &mut record_bytes,
                    &mut context,
                    request.id,
                    prompt,
                    &mut last_request_id,
                )
                .await?;
                if close {
                    return Ok(());
                }
            }
            "cancel" => {
                context.output_channel.send_frame(error_frame(
                    Value::from(request.id),
                    "operation_not_active",
                    "No operation is active for this cancellation request.",
                ))?;
            }
            "steer" | "follow_up" => {
                context.output_channel.send_frame(error_frame(
                    Value::from(request.id),
                    "operation_not_active",
                    "No operation is active for this control request.",
                ))?;
            }
            "close" => {
                if request.prompt.is_some()
                    || request.text.is_some()
                    || request.operation_id.is_some()
                {
                    context.output_channel.send_frame(error_frame(
                        Value::from(request.id),
                        "invalid_request",
                        "Close requests cannot include prompt or operation fields.",
                    ))?;
                    continue;
                }
                context.output_channel.send_frame(serde_json::json!({
                    "type": "response",
                    "id": request.id,
                    "ok": true,
                    "closed": true,
                }))?;
                return Ok(());
            }
            _ => context.output_channel.send_frame(error_frame(
                Value::from(request.id),
                "unknown_command",
                "The RPC command is not supported.",
            ))?,
        }
    }
}

async fn run_operation<R>(
    reader: &mut R,
    record_bytes: &mut Vec<u8>,
    context: &mut RpcContext<'_>,
    operation_id: u64,
    prompt: String,
    last_request_id: &mut u64,
) -> anyhow::Result<bool>
where
    R: AsyncBufRead + Unpin,
{
    let mut current_operation_id = operation_id;
    let mut current_prompt = prompt;
    let mut close_after = false;
    let mut pending_steering = VecDeque::new();
    let mut pending_follow_ups = VecDeque::new();
    loop {
        let cancel = CancellationToken::default();
        context
            .output_channel
            .set_operation(current_operation_id, cancel.clone());
        let mut operation = Box::pin(super::run_prompt_loop(
            Some(current_prompt),
            &mut *context.session,
            context.implementation,
            None,
            context.prompt_adapter,
            context.policy,
            context.output,
            context.model_readiness,
            false,
            Some(cancel.clone()),
        ));
        let failure_cancel = context.output_channel.failure_token();
        let result = loop {
            if close_after {
                break (&mut operation).await;
            }
            tokio::select! {
                biased;
                result = &mut operation => break result,
                request_line = read_record(reader, record_bytes) => {
                    match request_line {
                        Ok(Some(line)) => {
                            let request = match parse_request(&line) {
                                Ok(request) => request,
                                Err(error) => {
                                    if context.output_channel.send_frame(error_frame(error.id, error.code, error.message)).is_err() {
                                        cancel.cancel();
                                        close_after = true;
                                    }
                                    continue;
                                }
                            };
                            if request.id == 0 || request.id <= *last_request_id {
                                if context.output_channel.send_frame(error_frame(
                                    Value::from(request.id),
                                    "request_id_order",
                                    "Request IDs must be positive and strictly increasing.",
                                )).is_err() {
                                    cancel.cancel();
                                    close_after = true;
                                }
                                continue;
                            }
                            *last_request_id = request.id;
                            let reply = match request.command.as_str() {
                                "cancel" if request.prompt.is_none() && request.text.is_none() => {
                                    if request.operation_id == Some(current_operation_id) {
                                        cancel.cancel();
                                        serde_json::json!({"type":"response","id":request.id,"ok":true,"operation_id":current_operation_id})
                                    } else {
                                        error_frame(Value::from(request.id), "operation_not_active", "The requested operation is not active.")
                                    }
                                }
                                "steer" if request.prompt.is_none() && request.operation_id == Some(current_operation_id) => {
                                    match request.text {
                                        Some(text) => {
                                            let text = text.trim().to_owned();
                                            match context.steering.push(&text) {
                                                Ok(()) => {
                                                    pending_steering.push_back((request.id, text));
                                                    serde_json::json!({"type":"response","id":request.id,"ok":true,"operation_id":current_operation_id,"queued":true,"queue_depth":context.steering.len()})
                                                }
                                                Err(_) => error_frame(Value::from(request.id), "steering_rejected", "Steering is unavailable or its bounded queue is full."),
                                            }
                                        }
                                        None => error_frame(Value::from(request.id), "invalid_request", "Steering requests require a text field."),
                                    }
                                }
                                "follow_up" if request.prompt.is_none() && request.operation_id == Some(current_operation_id) => {
                                    match request.text {
                                        Some(text) => {
                                            let text = text.trim().to_owned();
                                            match context.follow_ups.push(&text) {
                                                Ok(queue_depth) => {
                                                    pending_follow_ups.push_back((request.id, text));
                                                    serde_json::json!({"type":"response","id":request.id,"ok":true,"operation_id":request.id,"queued":true,"queue_depth":queue_depth})
                                                }
                                                Err(_) => error_frame(Value::from(request.id), "follow_up_rejected", "Follow-up is unavailable or its bounded queue is full."),
                                            }
                                        }
                                        None => error_frame(Value::from(request.id), "invalid_request", "Follow-up requests require a text field."),
                                    }
                                }
                                "close" if request.prompt.is_none() && request.text.is_none() && request.operation_id.is_none() => {
                                    close_after = true;
                                    serde_json::json!({"type":"response","id":request.id,"ok":true,"closed":true})
                                }
                                "prompt" => error_frame(Value::from(request.id), "operation_busy", "Only one prompt operation can run at a time."),
                                "cancel" | "steer" | "follow_up" | "close" => error_frame(Value::from(request.id), "invalid_request", "The request contains fields that are not valid for this command or operation."),
                                _ => error_frame(Value::from(request.id), "unknown_command", "The RPC command is not supported."),
                            };
                            if context.output_channel.send_frame(reply).is_err() {
                                cancel.cancel();
                                close_after = true;
                            }
                        }
                        Ok(None) => close_after = true,
                        Err(error) => {
                            let (code, message) = read_error(&error);
                            let _ = context
                                .output_channel
                                .send_frame(error_frame(Value::Null, code, message));
                            cancel.cancel();
                            close_after = true;
                        }
                    }
                }
                _ = failure_cancel.cancelled() => {
                    cancel.cancel();
                    close_after = true;
                }
            }
        };
        drop(operation);
        context.output_channel.clear_operation();
        if context.output_channel.failed() {
            context.follow_ups.cancel_and_drain();
            anyhow::bail!("RPC output failed or exceeded its backpressure limit");
        }
        let status = if cancel.is_cancelled()
            || result.as_ref().is_err_and(|error| {
                error
                    .downcast_ref::<AgentError>()
                    .is_some_and(|error| matches!(error, AgentError::Cancelled))
            }) {
            "cancelled"
        } else if result.is_ok() {
            "completed"
        } else {
            "failed"
        };
        let mut finished = serde_json::json!({
            "type": "operation_finished",
            "operation_id": current_operation_id,
            "status": status,
        });
        if current_operation_id != operation_id
            && result
                .as_ref()
                .is_err_and(|error| error.is::<super::PromptExpansionFailed>())
        {
            finished["reason"] = Value::from("prompt_expansion_failed");
        }
        context.output_channel.send_frame(finished)?;
        report_steering_results(
            context.steering.finish_turn(),
            &mut pending_steering,
            &context.output_channel,
        )?;
        if result.is_err() && status == "failed" {
            eprintln!("RPC operation {current_operation_id} failed.");
        }
        if status != "completed" {
            report_undelivered_follow_ups(
                &context.follow_ups,
                &mut pending_follow_ups,
                &context.output_channel,
                if status == "cancelled" {
                    "cancelled"
                } else {
                    "not_run"
                },
            )?;
            return Ok(close_after);
        }
        if let Some(next_follow_up) = context.follow_ups.next_or_close() {
            let Some((next_id, queued_text)) = pending_follow_ups.pop_front() else {
                anyhow::bail!("follow-up queue lost its request correlation");
            };
            if queued_text != next_follow_up {
                anyhow::bail!("follow-up queue changed its request ordering");
            }
            if context.steering.begin_turn().is_err() {
                context.output_channel.send_frame(serde_json::json!({
                    "type": "operation_finished",
                    "operation_id": next_id,
                    "status": "failed",
                    "reason": "steering_window_unavailable",
                }))?;
                report_undelivered_follow_ups(
                    &context.follow_ups,
                    &mut pending_follow_ups,
                    &context.output_channel,
                    "not_run",
                )?;
                return Ok(close_after);
            }
            current_operation_id = next_id;
            current_prompt = next_follow_up;
            continue;
        }
        if !pending_follow_ups.is_empty() {
            anyhow::bail!("follow-up correlation remains after its queue closed");
        }
        return Ok(close_after);
    }
}

fn report_steering_results(
    undelivered: Vec<String>,
    pending: &mut VecDeque<(u64, String)>,
    output: &RpcEventOutput,
) -> anyhow::Result<()> {
    for message in undelivered {
        let Some(index) = pending.iter().position(|(_, queued)| queued == &message) else {
            anyhow::bail!("steering queue lost request correlation");
        };
        let (id, _) = pending
            .remove(index)
            .expect("the matched steering request remains queued");
        output.send_frame(serde_json::json!({
            "type": "steering_result",
            "id": id,
            "status": "undelivered",
        }))?;
    }
    for (id, _) in pending.drain(..) {
        output.send_frame(serde_json::json!({
            "type": "steering_result",
            "id": id,
            "status": "delivered",
        }))?;
    }
    Ok(())
}

fn report_undelivered_follow_ups(
    queue: &FollowUpQueue,
    pending: &mut VecDeque<(u64, String)>,
    output: &RpcEventOutput,
    status: &str,
) -> anyhow::Result<()> {
    let undelivered = queue.cancel_and_drain();
    anyhow::ensure!(
        undelivered.len() == pending.len(),
        "follow-up queue lost request correlation"
    );
    for (message, (id, queued)) in undelivered.into_iter().zip(pending.drain(..)) {
        anyhow::ensure!(
            message == queued,
            "follow-up queue changed its request ordering"
        );
        output.send_frame(serde_json::json!({
            "type": "operation_finished",
            "operation_id": id,
            "status": status,
            "reason": "previous_operation_did_not_complete",
        }))?;
    }
    Ok(())
}

fn parse_request(line: &str) -> Result<RpcRequest, RpcRequestError> {
    let value = serde_json::from_str::<Value>(line).map_err(|_| RpcRequestError {
        id: Value::Null,
        code: "invalid_json",
        message: "The request is not valid JSON.",
    })?;
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|_| RpcRequestError {
        id,
        code: "invalid_request",
        message: "The request has an invalid shape or unsupported fields.",
    })
}

fn error_frame(id: Value, code: &str, message: &str) -> Value {
    serde_json::json!({
        "type": "response",
        "id": id,
        "ok": false,
        "error": {"code": code, "message": message},
    })
}

fn read_error(error: &RpcReadError) -> (&'static str, &'static str) {
    match error {
        RpcReadError::TooLarge => (
            "line_too_large",
            "The JSONL request exceeds the 2 MiB limit.",
        ),
        RpcReadError::InvalidUtf8 => ("invalid_utf8", "The JSONL request is not valid UTF-8."),
        RpcReadError::Io => ("input_error", "The JSONL input could not be read."),
    }
}

async fn read_record<R>(reader: &mut R, bytes: &mut Vec<u8>) -> Result<Option<String>, RpcReadError>
where
    R: AsyncBufRead + Unpin,
{
    // The caller owns consumed bytes across cancellations of this future.
    loop {
        let available = reader.fill_buf().await.map_err(|_| RpcReadError::Io)?;
        if available.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.unwrap_or(available.len());
        if bytes.len().saturating_add(take) > MAX_RPC_REQUEST_BYTES {
            return Err(RpcReadError::TooLarge);
        }
        bytes.extend_from_slice(&available[..take]);
        reader.consume(take + usize::from(newline.is_some()));
        if newline.is_some() {
            break;
        }
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8(std::mem::take(bytes))
        .map(Some)
        .map_err(|_| RpcReadError::InvalidUtf8)
}

#[cfg(test)]
mod tests {
    use super::{
        parse_request, read_error, read_record, report_steering_results,
        report_undelivered_follow_ups, serve, write_frames, RpcContext, RpcReadError,
    };
    use crate::terminal::{Output, RpcWriterMessage};
    use async_trait::async_trait;
    use huginn_application::authorization::HostPolicy;
    use huginn_core::{
        kernel::{Manifest, Plugin, PluginContext, Supervisor},
        AgentLoop, ApprovalPolicy, CancellationToken, EventSink, FollowUpQueue, ModelService,
        Session, SteeringQueue,
    };
    use std::{
        collections::{BTreeSet, VecDeque},
        io,
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::io::{AsyncRead, AsyncWrite, BufReader, ReadBuf};

    struct TestModelPlugin;

    #[async_trait]
    impl Plugin for TestModelPlugin {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "rpc.test.model".into(),
                provides: vec![huginn_runtime::composition::model_id()],
                requires: Vec::new(),
            }
        }

        async fn activate(&mut self, context: &mut PluginContext) -> huginn_core::Result<()> {
            context.provide(
                huginn_runtime::composition::model_id(),
                ModelService(std::sync::Arc::new(huginn_runtime::model::MockProvider)),
            )
        }
    }

    struct CountingLoop(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl AgentLoop for CountingLoop {
        async fn run(
            &self,
            _: &mut Session,
            _: String,
            _: &dyn ApprovalPolicy,
            _: &dyn EventSink,
            _: CancellationToken,
        ) -> huginn_core::Result<()> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    struct WaitingLoop(std::sync::Arc<tokio::sync::Notify>);

    #[async_trait]
    impl AgentLoop for WaitingLoop {
        async fn run(
            &self,
            _: &mut Session,
            _: String,
            _: &dyn ApprovalPolicy,
            _: &dyn EventSink,
            _: CancellationToken,
        ) -> huginn_core::Result<()> {
            self.0.notified().await;
            Ok(())
        }
    }

    struct TestHost {
        supervisor: Supervisor,
        model_readiness: huginn_core::kernel::ServiceSlotHandle<ModelService>,
        session: Session,
        implementation: std::sync::Arc<CountingLoop>,
        prompt_adapter: std::sync::Arc<crate::terminal::LinePrompt>,
        policy: HostPolicy<crate::terminal::LinePrompt>,
        output: Output,
        output_channel: std::sync::Arc<super::super::terminal::RpcEventOutput>,
        receiver: tokio::sync::mpsc::Receiver<super::super::terminal::RpcWriterMessage>,
        steering: std::sync::Arc<SteeringQueue>,
        follow_ups: std::sync::Arc<FollowUpQueue>,
    }

    impl TestHost {
        async fn new() -> Self {
            let mut supervisor = Supervisor::default();
            supervisor.register(Box::new(TestModelPlugin)).unwrap();
            supervisor.start().await.unwrap();
            let model_readiness = supervisor
                .service_slot_handle::<ModelService>(&huginn_runtime::composition::model_id())
                .unwrap();
            let (output, output_channel, receiver) = Output::rpc();
            let prompt_adapter = std::sync::Arc::new(crate::terminal::LinePrompt::new(None));
            let policy = HostPolicy::new(prompt_adapter.clone(), BTreeSet::new());
            Self {
                supervisor,
                model_readiness,
                session: Session::new(std::env::current_dir().unwrap()),
                implementation: std::sync::Arc::new(CountingLoop(
                    std::sync::atomic::AtomicUsize::new(0),
                )),
                prompt_adapter,
                policy,
                output,
                output_channel,
                receiver,
                steering: std::sync::Arc::new(SteeringQueue::default()),
                follow_ups: std::sync::Arc::new(FollowUpQueue::default()),
            }
        }

        async fn serve_prompt(&mut self) -> anyhow::Result<()> {
            let mut reader =
                BufReader::new(&b"{\"id\":1,\"command\":\"prompt\",\"prompt\":\"test\"}\n"[..]);
            serve(
                &mut reader,
                RpcContext {
                    session: &mut self.session,
                    implementation: self.implementation.as_ref(),
                    prompt_adapter: self.prompt_adapter.as_ref(),
                    policy: &self.policy,
                    output: &self.output,
                    model_readiness: &self.model_readiness,
                    output_channel: self.output_channel.clone(),
                    steering: self.steering.clone(),
                    follow_ups: self.follow_ups.clone(),
                },
            )
            .await
        }

        fn take_frame(&mut self) -> serde_json::Value {
            take_frame(&mut self.receiver)
        }
    }

    struct FailingWriter {
        fail_write: bool,
        fail_flush: bool,
    }

    impl AsyncWrite for FailingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            if std::mem::take(&mut this.fail_write) {
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "test write failure",
                )))
            } else {
                Poll::Ready(Ok(bytes.len()))
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            if std::mem::take(&mut this.fail_flush) {
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "test flush failure",
                )))
            } else {
                Poll::Ready(Ok(()))
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct FailingReader;

    impl AsyncRead for FailingReader {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::Error::other("test read failure")))
        }
    }

    #[test]
    fn protocol_requests_reject_permission_fields() {
        assert!(parse_request(
            r#"{"id":1,"command":"prompt","prompt":"x","allow":["native.shell"]}"#
        )
        .is_err());
        assert!(parse_request(r#"{"id":2,"command":"prompt","prompt":"x"}"#).is_ok());
    }

    #[tokio::test]
    async fn prompt_admission_reports_busy_follow_up_and_pending_steering() {
        let mut host = TestHost::new().await;
        host.follow_ups.begin_operation().unwrap();

        host.serve_prompt().await.unwrap();

        let frame = host.take_frame();
        assert_eq!(frame["error"]["code"], "operation_busy");
        assert!(host.follow_ups.cancel_and_drain().is_empty());
        host.supervisor.shutdown().await;

        let mut host = TestHost::new().await;
        host.steering.push("undelivered input").unwrap();

        host.serve_prompt().await.unwrap();

        let frame = host.take_frame();
        assert_eq!(frame["error"]["code"], "operation_busy");
        assert_eq!(
            host.steering.finish_turn(),
            vec!["undelivered input".to_owned()]
        );
        assert!(host.follow_ups.begin_operation().is_ok());
        assert!(host.follow_ups.cancel_and_drain().is_empty());
        host.supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn prompt_admission_runs_the_loop_and_finishes_a_valid_operation() {
        let mut host = TestHost::new().await;

        host.serve_prompt().await.unwrap();

        let frames: Vec<_> = std::iter::from_fn(|| host.receiver.try_recv().ok())
            .filter_map(|message| match message {
                RpcWriterMessage::Frame(bytes) => {
                    Some(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap())
                }
                RpcWriterMessage::Shutdown => None,
            })
            .collect();
        assert_eq!(
            host.implementation
                .0
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(frames.iter().any(|frame| {
            frame["type"] == "operation_finished"
                && frame["operation_id"] == 1
                && frame["status"] == "completed"
        }));
        host.supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn prompt_admission_cleans_up_queues_when_initial_response_is_backpressured() {
        let mut host = TestHost::new().await;
        for _ in 0..crate::terminal::RPC_OUTPUT_QUEUE_CAPACITY {
            host.output_channel
                .send_frame(serde_json::json!({"type":"event"}))
                .unwrap();
        }

        let error = host.serve_prompt().await.unwrap_err();

        assert!(error.to_string().contains("RPC output queue is full"));
        assert!(host.output_channel.failed());
        assert!(host.follow_ups.begin_operation().is_ok());
        assert!(host.follow_ups.cancel_and_drain().is_empty());
        assert!(host.steering.begin_turn().is_ok());
        assert!(host.steering.finish_turn().is_empty());
        host.supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn failed_follow_up_expansion_reports_remaining_requests_as_not_run() {
        let workspace = tempfile::tempdir().unwrap();
        let prompts = workspace.path().join(".huginn/prompts");
        std::fs::create_dir_all(&prompts).unwrap();
        std::fs::write(prompts.join("review.md"), "Review $2").unwrap();
        let mut supervisor = Supervisor::default();
        supervisor.register(Box::new(TestModelPlugin)).unwrap();
        supervisor.start().await.unwrap();
        let model_readiness = supervisor
            .service_slot_handle::<ModelService>(&huginn_runtime::composition::model_id())
            .unwrap();
        let (output, output_channel, mut receiver) = Output::rpc();
        let steering = std::sync::Arc::new(SteeringQueue::default());
        let follow_ups = std::sync::Arc::new(FollowUpQueue::default());
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let implementation = WaitingLoop(notify.clone());
        let session = Session::new(workspace.path().to_path_buf());
        let prompt_adapter = std::sync::Arc::new(crate::terminal::LinePrompt::new(None));
        let policy = HostPolicy::new(prompt_adapter.clone(), BTreeSet::new());
        let input = br#"{"id":1,"command":"prompt","prompt":"initial"}
{"id":2,"command":"follow_up","operation_id":1,"text":"/prompts:review one"}
{"id":3,"command":"follow_up","operation_id":1,"text":"will not run"}
"#;
        let mut reader = BufReader::new(&input[..]);
        let task = tokio::spawn(async move {
            let mut session = session;
            serve(
                &mut reader,
                RpcContext {
                    session: &mut session,
                    implementation: &implementation,
                    prompt_adapter: prompt_adapter.as_ref(),
                    policy: &policy,
                    output: &output,
                    model_readiness: &model_readiness,
                    output_channel,
                    steering,
                    follow_ups,
                },
            )
            .await
        });
        let mut frames = Vec::new();
        loop {
            let message = tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv())
                .await
                .expect("RPC should accept both follow-up requests")
                .expect("RPC output should remain open");
            let RpcWriterMessage::Frame(bytes) = message else {
                panic!("RPC must not shut down before the operation finishes");
            };
            let frame: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let all_follow_ups_accepted =
                frame["type"] == "response" && frame["id"] == 3 && frame["queued"] == true;
            frames.push(frame);
            if all_follow_ups_accepted {
                break;
            }
        }

        notify.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("RPC should finish after the loop is released")
            .unwrap()
            .unwrap();
        while let Ok(RpcWriterMessage::Frame(bytes)) = receiver.try_recv() {
            frames.push(serde_json::from_slice(&bytes).unwrap());
        }

        assert!(frames.iter().any(|frame| {
            frame["type"] == "operation_finished"
                && frame["operation_id"] == 2
                && frame["status"] == "failed"
                && frame["reason"] == "prompt_expansion_failed"
        }));
        assert!(frames.iter().any(|frame| {
            frame["type"] == "operation_finished"
                && frame["operation_id"] == 3
                && frame["status"] == "not_run"
                && frame["reason"] == "previous_operation_did_not_complete"
        }));
        supervisor.shutdown().await;
    }

    #[test]
    fn rpc_read_errors_have_stable_protocol_codes() {
        assert_eq!(
            read_error(&RpcReadError::TooLarge),
            (
                "line_too_large",
                "The JSONL request exceeds the 2 MiB limit."
            )
        );
        assert_eq!(
            read_error(&RpcReadError::InvalidUtf8),
            ("invalid_utf8", "The JSONL request is not valid UTF-8.")
        );
        assert_eq!(
            read_error(&RpcReadError::Io),
            ("input_error", "The JSONL input could not be read.")
        );
    }

    #[test]
    fn steering_results_preserve_queued_request_correlation() {
        let (_output, rpc, mut receiver) = Output::rpc();
        let mut pending = VecDeque::from([
            (9, "undelivered message".to_owned()),
            (10, "delivered message".to_owned()),
        ]);

        report_steering_results(vec!["undelivered message".to_owned()], &mut pending, &rpc)
            .unwrap();

        let first = take_frame(&mut receiver);
        let second = take_frame(&mut receiver);
        assert_eq!(first["id"], 9);
        assert_eq!(first["status"], "undelivered");
        assert_eq!(second["id"], 10);
        assert_eq!(second["status"], "delivered");
        assert!(pending.is_empty());
    }

    #[test]
    fn undelivered_follow_ups_are_drained_and_correlated() {
        let queue = FollowUpQueue::default();
        queue.begin_operation().unwrap();
        queue.push("first queued message").unwrap();
        queue.push("second queued message").unwrap();
        let mut pending = VecDeque::from([
            (11, "first queued message".to_owned()),
            (12, "second queued message".to_owned()),
        ]);
        let (_output, rpc, mut receiver) = Output::rpc();

        report_undelivered_follow_ups(&queue, &mut pending, &rpc, "not_run").unwrap();

        for id in [11, 12] {
            let frame = take_frame(&mut receiver);
            assert_eq!(frame["type"], "operation_finished");
            assert_eq!(frame["operation_id"], id);
            assert_eq!(frame["status"], "not_run");
        }
        assert!(pending.is_empty());
        assert!(queue.cancel_and_drain().is_empty());
    }

    #[tokio::test]
    async fn request_reader_resumes_a_record_after_its_future_is_dropped() {
        use tokio::io::AsyncWriteExt;

        let (mut input, stream) = tokio::io::duplex(64);
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        input.write_all(b"{\"id\":").await.unwrap();
        tokio::select! {
            biased;
            _ = read_record(&mut reader, &mut bytes) => panic!("record is incomplete"),
            () = std::future::ready(()) => {}
        }
        input.write_all(b"1}\n").await.unwrap();
        assert_eq!(
            read_record(&mut reader, &mut bytes)
                .await
                .unwrap()
                .as_deref(),
            Some("{\"id\":1}")
        );
    }

    #[tokio::test]
    async fn request_reader_accepts_final_line_without_lf_and_rejects_large_input() {
        let mut reader = BufReader::new(&b"{\"id\":1}"[..]);
        assert_eq!(
            read_record(&mut reader, &mut Vec::new())
                .await
                .unwrap()
                .as_deref(),
            Some("{\"id\":1}")
        );
        let large_record = vec![b'x'; super::MAX_RPC_REQUEST_BYTES + 1];
        let mut reader = BufReader::new(large_record.as_slice());
        assert!(matches!(
            read_record(&mut reader, &mut Vec::new()).await,
            Err(RpcReadError::TooLarge)
        ));
        let mut reader = BufReader::new(&b"\xff"[..]);
        assert!(matches!(
            read_record(&mut reader, &mut Vec::new()).await,
            Err(RpcReadError::InvalidUtf8)
        ));
        let mut reader = BufReader::new(FailingReader);
        assert!(matches!(
            read_record(&mut reader, &mut Vec::new()).await,
            Err(RpcReadError::Io)
        ));
    }

    #[tokio::test]
    async fn writer_flushes_frames_and_shutdown_and_handles_closed_channel() {
        let (_output, rpc, receiver) = Output::rpc();
        rpc.send_frame(serde_json::json!({"type":"response"}))
            .unwrap();
        rpc.shutdown().unwrap();
        write_frames(receiver, rpc, tokio::io::sink())
            .await
            .unwrap();

        let (_output, rpc, mut receiver) = Output::rpc();
        receiver.close();
        write_frames(receiver, rpc, tokio::io::sink())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn writer_errors_fail_rpc_and_cancel_the_active_operation() {
        for (fail_write, fail_flush) in [(true, false), (false, true)] {
            let (_output, rpc, receiver) = Output::rpc();
            let cancel = CancellationToken::new();
            rpc.set_operation(7, cancel.clone());
            rpc.send_frame(serde_json::json!({"type":"response"}))
                .unwrap();
            let error = write_frames(
                receiver,
                rpc.clone(),
                FailingWriter {
                    fail_write,
                    fail_flush,
                },
            )
            .await
            .unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            assert!(rpc.failed());
            assert!(cancel.is_cancelled());
            assert!(rpc.failure_token().is_cancelled());
        }

        let (_output, rpc, receiver) = Output::rpc();
        let cancel = CancellationToken::new();
        rpc.set_operation(8, cancel.clone());
        rpc.shutdown().unwrap();
        let error = write_frames(
            receiver,
            rpc.clone(),
            FailingWriter {
                fail_write: false,
                fail_flush: true,
            },
        )
        .await
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(rpc.failed());
        assert!(cancel.is_cancelled());
    }

    fn take_frame(
        receiver: &mut tokio::sync::mpsc::Receiver<super::super::terminal::RpcWriterMessage>,
    ) -> serde_json::Value {
        let super::super::terminal::RpcWriterMessage::Frame(bytes) = receiver.try_recv().unwrap()
        else {
            panic!("expected a queued RPC frame");
        };
        serde_json::from_slice(&bytes).unwrap()
    }
}
