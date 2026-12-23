use crate::rpc_correlation;
use crate::rpc_input::RpcRecordReader;
use crate::rpc_protocol::{error_frame, parse_request, read_error};
use huginn_core::{
    kernel::ServiceSlotHandle, AgentError, AgentLoop, ApprovalPolicy, CancellationToken,
    FollowUpQueue, ModelService, Session, SessionStore, SteeringQueue,
};
use serde_json::Value;
use std::{collections::VecDeque, future::Future, io::Write, sync::Arc, time::Duration};

use crate::terminal::{LinePrompt, Output, RpcEventOutput};

const MAX_RPC_PROMPT_BYTES: usize = 1024 * 1024;
const RPC_TERMINAL_REPORT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const RPC_WRITER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

pub fn write_frames<W>(
    mut receiver: tokio::sync::mpsc::Receiver<super::terminal::RpcWriterMessage>,
    output: Arc<RpcEventOutput>,
    mut stdout: W,
) -> std::io::Result<()>
where
    W: Write,
{
    while let Some(message) = receiver.blocking_recv() {
        match message {
            super::terminal::RpcWriterMessage::Frame(frame) => {
                if let Err(error) = stdout.write_all(&frame).and_then(|()| stdout.flush()) {
                    output.fail();
                    return Err(error);
                }
            }
            super::terminal::RpcWriterMessage::Shutdown => {
                if let Err(error) = stdout.flush() {
                    output.fail();
                    return Err(error);
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

pub async fn finish_writer(
    output: &RpcEventOutput,
    completion: tokio::sync::oneshot::Receiver<std::io::Result<()>>,
    timeout: Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    if output.failed() {
        anyhow::bail!("could not flush or close RPC output");
    }
    output.shutdown_before(deadline).await?;
    match tokio::time::timeout_at(deadline, completion).await {
        Ok(Ok(Ok(()))) if !output.failed() => Ok(()),
        Ok(Ok(Ok(()))) => anyhow::bail!("RPC output failed during shutdown"),
        Ok(Ok(Err(error))) => Err(error.into()),
        Ok(Err(_)) => anyhow::bail!("RPC output writer stopped without a result"),
        Err(_) => {
            output.fail();
            anyhow::bail!("RPC output writer did not shut down before its deadline")
        }
    }
}

pub(crate) struct RpcContext<'a> {
    pub(crate) session: &'a mut Session,
    pub(crate) sessions: &'a dyn SessionStore,
    pub(crate) implementation: &'a dyn AgentLoop,
    pub(crate) prompt_adapter: &'a LinePrompt,
    pub(crate) policy: &'a dyn ApprovalPolicy,
    pub(crate) output: &'a Output,
    pub(crate) model_readiness: &'a ServiceSlotHandle<ModelService>,
    pub(crate) output_channel: std::sync::Arc<RpcEventOutput>,
    pub(crate) steering: std::sync::Arc<SteeringQueue>,
    pub(crate) follow_ups: std::sync::Arc<FollowUpQueue>,
}

pub async fn serve(mut context: RpcContext<'_>) -> anyhow::Result<()> {
    let mut reader = RpcRecordReader::stdin()?;
    let mut last_request_id = 0;
    let mut session_persisted = false;
    let failure_cancel = context.output_channel.failure_token();
    loop {
        if context.output_channel.failed() {
            anyhow::bail!("RPC output failed or exceeded its backpressure limit");
        }
        let line = match tokio::select! {
            biased;
            _ = failure_cancel.cancelled() => {
                anyhow::bail!("RPC output failed or exceeded its backpressure limit");
            }
            result = reader.read_record() => result,
        } {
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
        if !accept_request_id(&line, &mut last_request_id, &context.output_channel)? {
            continue;
        }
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
                if !begin_rpc_turn(
                    &context.follow_ups,
                    &context.steering,
                    &context.output_channel,
                    request.id,
                )? {
                    continue;
                }
                if !session_persisted {
                    if let Err(error) = context.sessions.create(context.session).await {
                        context.steering.finish_turn();
                        context.follow_ups.cancel_and_drain();
                        return Err(error.into());
                    }
                    session_persisted = true;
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
                    &mut reader,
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

async fn run_operation(
    reader: &mut RpcRecordReader,
    context: &mut RpcContext<'_>,
    operation_id: u64,
    prompt: String,
    last_request_id: &mut u64,
) -> anyhow::Result<bool> {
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
            super::PromptLoopContext {
                session: &mut *context.session,
                implementation: context.implementation,
                input: None,
                prompt_adapter: context.prompt_adapter,
                policy: context.policy,
                output: context.output,
                model_readiness: context.model_readiness,
                ephemeral_session: false,
                operation_cancel: Some(cancel.clone()),
            },
        ));
        let failure_cancel = context.output_channel.failure_token();
        let result = loop {
            if close_after {
                break (&mut operation).await;
            }
            tokio::select! {
                biased;
                result = &mut operation => break result,
                request_line = reader.read_record() => {
                    match request_line {
                        Ok(Some(line)) => {
                            let accepted = accept_request_id_during_operation(
                                &line,
                                last_request_id,
                                &context.output_channel,
                                &cancel,
                                &mut operation,
                            )
                            .await;
                            match accepted {
                                Ok(true) => {}
                                Ok(false) => continue,
                                Err(error) => {
                                    drop(operation);
                                    context.output_channel.clear_operation();
                                    let _ = context.steering.finish_turn();
                                    context.follow_ups.cancel_and_drain();
                                    return Err(error);
                                }
                            }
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
        let report_deadline = tokio::time::Instant::now() + RPC_TERMINAL_REPORT_TIMEOUT;
        let mut finished = serde_json::json!({
            "type": "operation_finished",
            "operation_id": current_operation_id,
            "status": status,
        });
        if result.as_ref().is_err_and(|error| {
            error
                .downcast_ref::<super::PromptExpansionFailure>()
                .is_some()
        }) {
            finished["reason"] = Value::from("prompt_expansion_failed");
        }
        context
            .output_channel
            .send_terminal_frame(finished, report_deadline)
            .await?;
        report_steering_results(
            context.steering.finish_turn(),
            &mut pending_steering,
            &context.output_channel,
            report_deadline,
        )
        .await?;
        if result.is_err() && status == "failed" {
            eprintln!("RPC operation {current_operation_id} failed.");
        }
        if status != "completed" {
            report_undelivered_follow_ups(
                &context.follow_ups,
                &mut pending_follow_ups,
                &context.output_channel,
                report_deadline,
                if status == "cancelled" {
                    "cancelled"
                } else {
                    "not_run"
                },
            )
            .await?;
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
                context
                    .output_channel
                    .send_terminal_frame(
                        serde_json::json!({
                            "type": "operation_finished",
                            "operation_id": next_id,
                            "status": "failed",
                            "reason": "steering_window_unavailable",
                        }),
                        report_deadline,
                    )
                    .await?;
                report_undelivered_follow_ups(
                    &context.follow_ups,
                    &mut pending_follow_ups,
                    &context.output_channel,
                    report_deadline,
                    "not_run",
                )
                .await?;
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

async fn report_steering_results(
    undelivered: Vec<String>,
    pending: &mut VecDeque<(u64, String)>,
    output: &RpcEventOutput,
    deadline: tokio::time::Instant,
) -> anyhow::Result<()> {
    let correlated = rpc_correlation::correlate(pending.make_contiguous(), &undelivered)
        .ok_or_else(|| anyhow::anyhow!("steering queue lost request correlation"))?;
    for (id, delivered) in correlated {
        output
            .send_terminal_frame(
                serde_json::json!({
                    "type": "steering_result",
                    "id": id,
                    "status": if delivered {
                        "delivered"
                    } else {
                        "undelivered"
                    },
                }),
                deadline,
            )
            .await?;
    }
    pending.clear();
    Ok(())
}

async fn report_undelivered_follow_ups(
    queue: &FollowUpQueue,
    pending: &mut VecDeque<(u64, String)>,
    output: &RpcEventOutput,
    deadline: tokio::time::Instant,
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
        output
            .send_terminal_frame(
                serde_json::json!({
                    "type": "operation_finished",
                    "operation_id": id,
                    "status": status,
                    "reason": "previous_operation_did_not_complete",
                }),
                deadline,
            )
            .await?;
    }
    Ok(())
}

fn accept_request_id(
    line: &str,
    last_request_id: &mut u64,
    output: &RpcEventOutput,
) -> anyhow::Result<bool> {
    let Some(id) = serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value.get("id").and_then(Value::as_u64))
    else {
        return Ok(true);
    };
    if id == 0 || id <= *last_request_id {
        output.send_frame(error_frame(
            Value::from(id),
            "request_id_order",
            "Request IDs must be positive and strictly increasing.",
        ))?;
        return Ok(false);
    }
    *last_request_id = id;
    Ok(true)
}

pub(crate) async fn accept_request_id_during_operation<F>(
    line: &str,
    last_request_id: &mut u64,
    output: &RpcEventOutput,
    cancel: &CancellationToken,
    operation: &mut F,
) -> anyhow::Result<bool>
where
    F: Future + Unpin,
{
    match accept_request_id(line, last_request_id, output) {
        Ok(accepted) => Ok(accepted),
        Err(error) => {
            cancel.cancel();
            let _ = operation.await;
            Err(error)
        }
    }
}

pub(crate) fn begin_rpc_turn(
    follow_ups: &FollowUpQueue,
    steering: &SteeringQueue,
    output: &RpcEventOutput,
    request_id: u64,
) -> std::io::Result<bool> {
    if follow_ups.begin_operation().is_err() {
        output.send_frame(error_frame(
            Value::from(request_id),
            "operation_busy",
            "A previous follow-up operation is still active.",
        ))?;
        return Ok(false);
    }
    if steering.begin_turn().is_err() {
        follow_ups.cancel_and_drain();
        output.send_frame(error_frame(
            Value::from(request_id),
            "operation_busy",
            "The previous turn still has undelivered steering messages.",
        ))?;
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_returns_when_its_receiver_is_closed() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let output = Arc::new(RpcEventOutput::new(sender));
        receiver.close();

        write_frames(receiver, output, std::io::sink()).unwrap();
    }

    #[tokio::test]
    async fn finish_writer_propagates_completion_errors() {
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let output = RpcEventOutput::new(sender);
        let (completion_sender, completion) = tokio::sync::oneshot::channel();
        completion_sender
            .send(Err(std::io::Error::other("fixture writer failure")))
            .unwrap();

        let error = finish_writer(&output, completion, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("fixture writer failure"));

        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let output = RpcEventOutput::new(sender);
        let (completion_sender, completion) = tokio::sync::oneshot::channel();
        drop(completion_sender);

        let error = finish_writer(&output, completion, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("RPC output writer stopped without a result"));
    }

    #[tokio::test]
    async fn finish_writer_reports_output_failure_during_shutdown() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let output = Arc::new(RpcEventOutput::new(sender));
        let writer_output = output.clone();
        let (completion_sender, completion) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            assert!(matches!(
                receiver.recv().await,
                Some(super::super::terminal::RpcWriterMessage::Shutdown)
            ));
            writer_output.fail();
            completion_sender.send(Ok(())).unwrap();
        });

        let error = finish_writer(&output, completion, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("RPC output failed during shutdown"));
    }

    #[tokio::test]
    async fn steering_results_fail_closed_when_request_correlation_is_lost() {
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let output = RpcEventOutput::new(sender);
        let mut pending = VecDeque::from([(9, "expected".to_owned())]);

        let error = report_steering_results(
            vec!["different".to_owned()],
            &mut pending,
            &output,
            tokio::time::Instant::now() + Duration::from_secs(1),
        )
        .await
        .unwrap_err();

        assert!(error
            .to_string()
            .contains("steering queue lost request correlation"));
        assert_eq!(pending.len(), 1);
    }

    #[tokio::test]
    async fn steering_results_report_undelivered_requests() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let output = RpcEventOutput::new(sender);
        let mut pending = VecDeque::from([(9, "expected".to_owned())]);

        report_steering_results(
            vec!["expected".to_owned()],
            &mut pending,
            &output,
            tokio::time::Instant::now() + Duration::from_secs(1),
        )
        .await
        .unwrap();

        let super::super::terminal::RpcWriterMessage::Frame(frame) = receiver.recv().await.unwrap()
        else {
            panic!("the steering result should be a frame");
        };
        let frame: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(frame["type"], "steering_result");
        assert_eq!(frame["id"], 9);
        assert_eq!(frame["status"], "undelivered");
        assert!(pending.is_empty());
    }

    #[tokio::test]
    async fn follow_up_results_reject_lost_or_reordered_correlations() {
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let output = RpcEventOutput::new(sender);
        let follow_ups = FollowUpQueue::default();
        follow_ups.begin_operation().unwrap();
        follow_ups.push("queued").unwrap();
        let mut missing_pending = VecDeque::new();

        let error = report_undelivered_follow_ups(
            &follow_ups,
            &mut missing_pending,
            &output,
            tokio::time::Instant::now() + Duration::from_secs(1),
            "not_run",
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("follow-up queue lost request correlation"));

        let follow_ups = FollowUpQueue::default();
        follow_ups.begin_operation().unwrap();
        follow_ups.push("queued").unwrap();
        let mut reordered_pending = VecDeque::from([(10, "different".to_owned())]);

        let error = report_undelivered_follow_ups(
            &follow_ups,
            &mut reordered_pending,
            &output,
            tokio::time::Instant::now() + Duration::from_secs(1),
            "not_run",
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("follow-up queue changed its request ordering"));
    }
}
