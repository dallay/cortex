use crate::terminal::{RpcEventOutput, RpcWriterMessage, RPC_OUTPUT_QUEUE_CAPACITY};
use crate::{rpc_correlation, rpc_input, rpc_protocol};
use huginn_core::{FollowUpQueue, SteeringQueue};
use std::{io, sync::Arc};

fn run_rpc_writer<W>(
    receiver: tokio::sync::mpsc::Receiver<RpcWriterMessage>,
    output: Arc<RpcEventOutput>,
    writer: W,
) -> io::Result<()>
where
    W: io::Write + Send + 'static,
{
    std::thread::spawn(move || crate::rpc::write_frames(receiver, output, writer))
        .join()
        .expect("RPC writer thread should not panic")
}

#[test]
fn protocol_parser_distinguishes_invalid_json_and_invalid_requests() {
    let invalid_json = rpc_protocol::parse_request("not json").unwrap_err();
    assert_eq!(invalid_json.id, serde_json::Value::Null);
    assert_eq!(invalid_json.code, "invalid_json");
    assert_eq!(invalid_json.message, "The request is not valid JSON.");

    let invalid_request =
        rpc_protocol::parse_request(r#"{"id":7,"command":"close","approved":true}"#).unwrap_err();
    assert_eq!(invalid_request.id, serde_json::json!(7));
    assert_eq!(invalid_request.code, "invalid_request");
    assert_eq!(
        invalid_request.message,
        "The request has an invalid shape or unsupported fields."
    );

    let request = rpc_protocol::parse_request(r#"{"id":8,"command":"close"}"#).unwrap();
    assert_eq!(request.id, 8);
    assert_eq!(request.command, "close");
    assert!(request.prompt.is_none());
    assert!(request.text.is_none());
    assert!(request.operation_id.is_none());
}

#[test]
fn protocol_error_does_not_echo_oversized_invalid_request_ids() {
    let oversized_id = "x".repeat(1_100_000);
    let line = format!(r#"{{"id":"{oversized_id}","command":"close","approved":true}}"#);

    let error = rpc_protocol::parse_request(&line).unwrap_err();

    assert_eq!(error.id, serde_json::Value::Null);
    assert_eq!(error.code, "invalid_request");
}

#[test]
fn protocol_error_frame_has_a_stable_jsonl_shape() {
    let frame = rpc_protocol::error_frame(
        serde_json::Value::Null,
        "invalid_json",
        "The request is not valid JSON.",
    );

    assert_eq!(frame["type"], "response");
    assert_eq!(frame["id"], serde_json::Value::Null);
    assert_eq!(frame["ok"], false);
    assert_eq!(frame["error"]["code"], "invalid_json");
    assert_eq!(frame["error"]["message"], "The request is not valid JSON.");
}

#[test]
fn protocol_read_errors_map_to_fatal_error_codes() {
    assert_eq!(
        rpc_protocol::read_error(&rpc_input::RpcReadError::TooLarge).0,
        "line_too_large"
    );
    assert_eq!(
        rpc_protocol::read_error(&rpc_input::RpcReadError::InvalidUtf8).0,
        "invalid_utf8"
    );
    assert_eq!(
        rpc_protocol::read_error(&rpc_input::RpcReadError::Io).0,
        "input_error"
    );
}

#[test]
fn steering_correlation_preserves_fifo_identity_for_duplicate_text() {
    let pending = [
        (9, "same message".to_owned()),
        (10, "same message".to_owned()),
    ];
    let undelivered = ["same message".to_owned()];

    assert_eq!(
        rpc_correlation::correlate(&pending, &undelivered),
        Some(vec![(9, true), (10, false)])
    );
}

#[test]
fn steering_correlation_rejects_non_fifo_or_excess_undelivered_messages() {
    let pending = [(9, "first".to_owned()), (10, "second".to_owned())];

    assert!(rpc_correlation::correlate(&pending, &["first".to_owned()]).is_none());
    assert!(rpc_correlation::correlate(
        &pending,
        &["first".to_owned(), "second".to_owned(), "extra".to_owned(),]
    )
    .is_none());
}

struct BrokenPipeWriter;

impl io::Write for BrokenPipeWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("fixture broken pipe"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn rpc_writer_reports_broken_stdout() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender
        .try_send(RpcWriterMessage::Frame(b"frame\n".to_vec()))
        .unwrap();

    let result = run_rpc_writer(receiver, output.clone(), BrokenPipeWriter);

    assert!(result.is_err());
    assert!(output.failed());
}

struct FlushFails;

impl io::Write for FlushFails {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("fixture flush failure"))
    }
}

#[test]
fn rpc_writer_reports_shutdown_flush_errors() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender.try_send(RpcWriterMessage::Shutdown).unwrap();

    let result = run_rpc_writer(receiver, output.clone(), FlushFails);

    assert!(result.is_err());
    assert!(output.failed());
}

#[test]
fn rpc_writer_flushes_before_successful_shutdown() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender.try_send(RpcWriterMessage::Shutdown).unwrap();

    run_rpc_writer(receiver, output, io::sink()).unwrap();
}

#[derive(Default)]
struct RecordingWriter {
    bytes: Vec<u8>,
    flushes: usize,
}

impl io::Write for RecordingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

#[tokio::test]
async fn rpc_terminal_results_wait_for_bounded_queue_capacity() {
    let (sender, receiver) = tokio::sync::mpsc::channel(RPC_OUTPUT_QUEUE_CAPACITY);
    let output = Arc::new(RpcEventOutput::new(sender));
    let writer_output = output.clone();
    let (done_sender, done_receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut writer = RecordingWriter::default();
        let result = crate::rpc::write_frames(receiver, writer_output, &mut writer);
        let _ = done_sender.send((result, writer));
    });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let expected_frames = RPC_OUTPUT_QUEUE_CAPACITY * 2 + 1;

    for id in 0..expected_frames {
        output
            .send_terminal_frame(serde_json::json!({"id": id}), deadline)
            .await
            .unwrap();
    }
    output.shutdown_before(deadline).await.unwrap();

    let (result, writer) = tokio::time::timeout(std::time::Duration::from_secs(5), done_receiver)
        .await
        .expect("writer should drain terminal results")
        .unwrap();
    result.unwrap();
    let frames: Vec<_> = String::from_utf8(writer.bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect();
    assert_eq!(frames.len(), expected_frames);
    assert_eq!(frames.first().unwrap()["id"], 0);
    assert_eq!(frames.last().unwrap()["id"], expected_frames - 1);
}

#[tokio::test]
async fn rpc_terminal_result_wait_is_bounded_when_the_writer_stalls() {
    let (sender, _receiver) = tokio::sync::mpsc::channel(RPC_OUTPUT_QUEUE_CAPACITY);
    let output = RpcEventOutput::new(sender);
    for id in 0..RPC_OUTPUT_QUEUE_CAPACITY {
        output.send_frame(serde_json::json!({"id": id})).unwrap();
    }

    let result = output
        .send_terminal_frame(
            serde_json::json!({"id": RPC_OUTPUT_QUEUE_CAPACITY}),
            tokio::time::Instant::now() + std::time::Duration::from_millis(20),
        )
        .await;

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(output.failed());
}

#[test]
fn rpc_writer_preserves_frame_order_and_flushes_each_frame_and_shutdown() {
    let (sender, receiver) = tokio::sync::mpsc::channel(3);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender
        .try_send(RpcWriterMessage::Frame(b"{\"id\":1}\n".to_vec()))
        .unwrap();
    sender
        .try_send(RpcWriterMessage::Frame(b"{\"id\":2}\n".to_vec()))
        .unwrap();
    sender.try_send(RpcWriterMessage::Shutdown).unwrap();
    let (done_sender, done_receiver) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let mut writer = RecordingWriter::default();
        let result = crate::rpc::write_frames(receiver, output, &mut writer);
        done_sender.send((result, writer)).unwrap();
    });

    let (result, writer) = done_receiver.recv().unwrap();
    result.unwrap();
    let frames: Vec<_> = String::from_utf8(writer.bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect();
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[1]["id"], 2);
    assert_eq!(writer.flushes, 3);
}

struct BlockingWriter {
    entered: Option<tokio::sync::oneshot::Sender<()>>,
    release: std::sync::mpsc::Receiver<()>,
}

impl io::Write for BlockingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
            self.release.recv().map_err(io::Error::other)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn rpc_writer_shutdown_is_bounded_and_signals_output_failure() {
    let (sender, receiver) = tokio::sync::mpsc::channel(RPC_OUTPUT_QUEUE_CAPACITY);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    let cancellation = huginn_core::CancellationToken::new();
    output.set_operation(1, cancellation.clone());
    sender
        .try_send(RpcWriterMessage::Frame(b"frame\n".to_vec()))
        .unwrap();
    let (entered_sender, entered_receiver) = tokio::sync::oneshot::channel();
    let (release_sender, release_receiver) = std::sync::mpsc::channel();
    let (done_sender, done_receiver) = tokio::sync::oneshot::channel();
    let (finished_sender, finished_receiver) = tokio::sync::oneshot::channel();
    let writer_output = output.clone();

    std::thread::spawn(move || {
        let writer = BlockingWriter {
            entered: Some(entered_sender),
            release: release_receiver,
        };
        let result = crate::rpc::write_frames(receiver, writer_output, writer);
        let _ = done_sender.send(result);
        let _ = finished_sender.send(());
    });

    tokio::time::timeout(std::time::Duration::from_secs(1), entered_receiver)
        .await
        .expect("writer should enter the blocked write")
        .unwrap();
    let result =
        crate::rpc::finish_writer(&output, done_receiver, std::time::Duration::from_millis(20))
            .await;
    assert!(result.is_err());
    assert!(output.failed());
    assert!(cancellation.is_cancelled());

    release_sender.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), finished_receiver)
        .await
        .expect("writer should exit after the test releases it")
        .unwrap();
}

#[tokio::test]
async fn request_id_output_failure_awaits_the_cancelled_operation() {
    let (sender, _receiver) = tokio::sync::mpsc::channel(RPC_OUTPUT_QUEUE_CAPACITY);
    let output = RpcEventOutput::new(sender.clone());
    let cancellation = huginn_core::CancellationToken::new();
    output.set_operation(1, cancellation.clone());
    for _ in 0..RPC_OUTPUT_QUEUE_CAPACITY {
        sender
            .try_send(RpcWriterMessage::Frame(b"queued\n".to_vec()))
            .unwrap();
    }
    let (completed_sender, completed_receiver) = tokio::sync::oneshot::channel();
    let operation_cancellation = cancellation.clone();
    let mut operation = Box::pin(async move {
        assert!(operation_cancellation.is_cancelled());
        let _ = completed_sender.send(());
    });
    let mut last_request_id = 2;

    let result = crate::rpc::accept_request_id_during_operation(
        r#"{"id":2,"command":"unknown"}"#,
        &mut last_request_id,
        &output,
        &cancellation,
        &mut operation,
    )
    .await;

    assert!(result.is_err());
    completed_receiver.await.unwrap();
    assert!(output.failed());
}

#[tokio::test]
async fn rpc_turn_start_rejects_an_active_follow_up_operation() {
    let follow_ups = FollowUpQueue::default();
    follow_ups.begin_operation().unwrap();
    let steering = SteeringQueue::default();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let output = RpcEventOutput::new(sender);

    assert!(!crate::rpc::begin_rpc_turn(&follow_ups, &steering, &output, 1).unwrap());
    let RpcWriterMessage::Frame(frame) = receiver.recv().await.unwrap() else {
        panic!("the busy response should be a frame");
    };
    let frame: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(frame["error"]["code"], "operation_busy");
    assert_eq!(
        frame["error"]["message"],
        "A previous follow-up operation is still active."
    );
}

#[tokio::test]
async fn rpc_turn_start_rejects_undelivered_steering_and_closes_follow_ups() {
    let follow_ups = FollowUpQueue::default();
    let steering = SteeringQueue::default();
    steering.begin_turn().unwrap();
    steering.push("stale steering").unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let output = RpcEventOutput::new(sender);

    assert!(!crate::rpc::begin_rpc_turn(&follow_ups, &steering, &output, 2).unwrap());
    let RpcWriterMessage::Frame(frame) = receiver.recv().await.unwrap() else {
        panic!("the busy response should be a frame");
    };
    let frame: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(frame["error"]["code"], "operation_busy");
    assert_eq!(
        frame["error"]["message"],
        "The previous turn still has undelivered steering messages."
    );
    assert!(follow_ups.push("must remain closed").is_err());
}

#[tokio::test]
async fn input_reader_preserves_lf_crlf_and_unterminated_final_records() {
    let mut reader =
        rpc_input::RpcRecordReader::from_reader(std::io::Cursor::new(b"first\r\nlast\r".to_vec()))
            .unwrap();

    assert_eq!(
        reader.read_record().await.unwrap().as_deref(),
        Some("first")
    );
    assert_eq!(reader.read_record().await.unwrap().as_deref(), Some("last"));
    assert_eq!(reader.read_record().await.unwrap(), None);
    assert_eq!(reader.read_record().await.unwrap(), None);
    reader.close().unwrap();
}

#[tokio::test]
async fn input_reader_rejects_invalid_utf8_at_line_and_eof_boundaries() {
    for input in [vec![0xff, b'\n'], vec![0xff]] {
        let mut reader =
            rpc_input::RpcRecordReader::from_reader(std::io::Cursor::new(input)).unwrap();
        assert_eq!(
            reader.read_record().await.unwrap_err(),
            rpc_input::RpcReadError::InvalidUtf8
        );
        reader.close().unwrap();
    }
}

#[tokio::test]
async fn input_reader_rejects_records_over_the_byte_limit() {
    let input = vec![b'x'; rpc_input::MAX_RPC_REQUEST_BYTES + 1];
    let mut reader = rpc_input::RpcRecordReader::from_reader(std::io::Cursor::new(input)).unwrap();

    assert_eq!(
        reader.read_record().await.unwrap_err(),
        rpc_input::RpcReadError::TooLarge
    );
    reader.close().unwrap();
}

struct FailingReader;

impl std::io::Read for FailingReader {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("fixture read failure"))
    }
}

#[tokio::test]
async fn input_reader_reports_read_errors() {
    let mut reader = rpc_input::RpcRecordReader::from_reader(FailingReader).unwrap();

    assert_eq!(
        reader.read_record().await.unwrap_err(),
        rpc_input::RpcReadError::Io
    );
    reader.close().unwrap();
}

#[test]
fn input_reader_stops_when_the_consumer_closes_while_a_record_is_queued() {
    let complete_records = b"record\n".repeat(9);
    rpc_input::RpcRecordReader::from_reader(std::io::Cursor::new(complete_records))
        .unwrap()
        .close()
        .unwrap();

    let mut final_record = b"record\n".repeat(8);
    final_record.extend_from_slice(b"partial final record");
    rpc_input::RpcRecordReader::from_reader(std::io::Cursor::new(final_record))
        .unwrap()
        .close()
        .unwrap();
}
