use crate::terminal::{RpcEventOutput, RpcWriterMessage};
use crate::{rpc_correlation, rpc_input, rpc_protocol};
use huginn_core::{FollowUpQueue, SteeringQueue};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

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

#[tokio::test]
async fn rpc_writer_reports_broken_stdout() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender
        .try_send(RpcWriterMessage::Frame(b"frame\n".to_vec()))
        .unwrap();
    let (reader, writer) = tokio::io::duplex(16);
    drop(reader);

    let result = crate::rpc::write_frames(receiver, output.clone(), writer).await;

    assert!(result.is_err());
    assert!(output.failed());
}

struct FlushFails;

impl tokio::io::AsyncWrite for FlushFails {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::other("fixture flush failure")))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn rpc_writer_reports_shutdown_flush_errors() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender.try_send(RpcWriterMessage::Shutdown).unwrap();

    let result = crate::rpc::write_frames(receiver, output.clone(), FlushFails).await;

    assert!(result.is_err());
    assert!(output.failed());
}

#[tokio::test]
async fn rpc_writer_flushes_before_successful_shutdown() {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let output = Arc::new(RpcEventOutput::new(sender.clone()));
    sender.try_send(RpcWriterMessage::Shutdown).unwrap();

    crate::rpc::write_frames(receiver, output, tokio::io::sink())
        .await
        .unwrap();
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
