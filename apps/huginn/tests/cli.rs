use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use huginn_core::{complete_turn_ends, Event, SessionStore, TurnId};
use huginn_runtime::sessions::SqliteSessions;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};

#[path = "support/binary_path.rs"]
mod binary_path;
#[path = "support/session_storage.rs"]
mod session_storage;

/// Build the `huginn` binary command for tests. The argument list mirrors the
/// harness used by the first CLI integration tests; the chat subcommand is the
/// default and does not need to be passed explicitly when the prompt is the
/// only positional argument.
fn huginn_command(workspace: &Path, db: &Path) -> Command {
    make_db_parent_private(db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .arg("--provider")
        .arg("mock")
        .arg("--workspace")
        .arg(workspace)
        .arg("--db")
        .arg(db)
        .arg("--json");
    command
}

fn make_db_parent_private(db: &Path) {
    session_storage::make_db_parent_private(db);
}

/// Run a prepared CLI command off the async worker thread.
///
/// The integration tests drive a real binary, so the process API is
/// synchronous; the blocking call stays in a plain function and the caller
/// awaits it through `spawn_blocking`.
fn run_blocking(mut command: Command) -> std::process::Output {
    command.output().expect("the test command should run")
}

async fn run_command(command: Command) -> std::process::Output {
    tokio::task::spawn_blocking(move || run_blocking(command))
        .await
        .expect("the blocking command task should not panic")
}

async fn run_command_with_input(mut command: Command, input: &[u8]) -> std::process::Output {
    let input = input.to_vec();
    tokio::task::spawn_blocking(move || {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("the test command should run");
        child
            .stdin
            .take()
            .expect("the command should have piped stdin")
            .write_all(&input)
            .expect("the scripted input should be written");
        child
            .wait_with_output()
            .expect("the test command should exit")
    })
    .await
    .expect("the blocking command task should not panic")
}

#[test]
fn auth_login_is_discoverable_and_rejects_piped_input_without_creating_storage() {
    let help = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("auth"));
    let help = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["auth", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("login"));
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("absent/sessions.db");
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .arg("--db")
        .arg(&db)
        .args(["auth", "login"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
    assert!(!db.parent().unwrap().exists());
}

#[cfg(unix)]
#[tokio::test]
async fn no_session_run_keeps_the_conversation_out_of_session_storage() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args([
            "--json",
            "--no-session",
            "run",
            "keep this session ephemeral",
        ]);

    let output = run_command(command).await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|event| event["type"] == "turn_finished"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ephemeral"));
    assert!(!db.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn no_session_chat_keeps_multiple_turns_in_memory_without_session_storage() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("absent/sessions.db");
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--no-session", "--line-mode", "chat"]);

    let output = run_command_with_input(
        command,
        b"first ephemeral turn\nsecond ephemeral turn\n/exit\n",
    )
    .await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Offline mock: first ephemeral turn"));
    assert!(stdout.contains("Offline mock: second ephemeral turn"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ephemeral; not saved or resumable"));
    assert!(!db.exists());
    assert!(!db.parent().unwrap().exists());
}

#[cfg(unix)]
#[tokio::test]
async fn no_session_rejects_persistent_session_commands_before_opening_storage() {
    let data = tempfile::tempdir().unwrap();
    for (index, arguments) in [
        &["resume", "not-a-session"][..],
        &["branch", "not-a-session"][..],
        &["sessions"][..],
    ]
    .into_iter()
    .enumerate()
    {
        let db = data.path().join(format!("{index}/sessions.db"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .args(["--provider", "mock", "--db"])
            .arg(&db)
            .arg("--no-session")
            .args(arguments);
        let output = run_command(command).await;

        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--no-session can only be used with")
        );
        assert!(!db.parent().unwrap().exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn run_combines_piped_stdin_before_the_argument_and_keeps_json_on_stdout() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--json", "run", "argument suffix"]);

    let output = run_command_with_input(command, b"piped prefix\n").await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let text = events
        .iter()
        .find(|event| event["type"] == "text")
        .and_then(|event| event["text"].as_str())
        .unwrap();
    assert!(text.contains("piped prefix\nargument suffix"));
}

#[cfg(unix)]
#[tokio::test]
async fn run_accepts_piped_stdin_without_an_argument() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--json", "run"]);

    let output = run_command_with_input(command, b"prompt from stdin\n").await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|event| {
        event["type"] == "text"
            && event["text"]
                .as_str()
                .unwrap()
                .contains("prompt from stdin")
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn run_normalizes_crlf_from_piped_stdin() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--json", "run"]);

    let output = run_command_with_input(command, b"prompt from stdin\r\n").await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|event| {
        event["type"] == "text"
            && event["text"]
                .as_str()
                .unwrap()
                .contains("prompt from stdin")
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn run_rejects_empty_and_combined_oversized_prompts_before_storage() {
    let cases = [
        (None, Vec::new(), "non-empty piped stdin"),
        (None, b" \r\n".to_vec(), "non-empty piped stdin"),
        (Some("  ".to_owned()), Vec::new(), "non-empty piped stdin"),
        (
            Some("suffix".to_owned()),
            vec![b'x'; 1024 * 1024],
            "combined prompt exceeds",
        ),
    ];
    for (argument, input, expected_error) in cases {
        let workspace = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let db = data.path().join("absent/sessions.db");
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .args(["--provider", "mock", "--workspace"])
            .arg(workspace.path())
            .args(["--db"])
            .arg(&db)
            .args(["--json", "run"]);
        if let Some(argument) = argument {
            command.arg(argument);
        }

        let output = run_command_with_input(command, &input).await;

        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!db.parent().unwrap().exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn run_rejects_invalid_piped_stdin_before_opening_session_storage() {
    for (input, expected_error) in [
        (vec![0xff], "not valid UTF-8"),
        (vec![b'x'; 1024 * 1024 + 1], "maximum size"),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let db = data.path().join("absent/sessions.db");
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .args(["--provider", "mock", "--workspace"])
            .arg(workspace.path())
            .args(["--db"])
            .arg(&db)
            .args(["run"]);

        let output = run_command_with_input(command, &input).await;

        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!db.parent().unwrap().exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_correlates_sequential_prompts_in_a_persistent_process() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = tokio::io::BufReader::new(child.stdout.take().unwrap());
    let mut frames = Vec::new();

    for (id, text) in [(7, "rpc handshake"), (8, "second rpc prompt")] {
        let request = serde_json::json!({"id": id, "command": "prompt", "prompt": text});
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        input.flush().await.unwrap();
        loop {
            let mut line = String::new();
            let read = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                reader.read_line(&mut line),
            )
            .await
            .expect("RPC should respond before the deadline")
            .unwrap();
            assert_ne!(read, 0, "RPC closed before operation {id} completed");
            let frame: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
            let finished = frame["type"] == "operation_finished"
                && frame["operation_id"] == id
                && frame["status"] == "completed";
            frames.push(frame);
            if finished {
                break;
            }
        }
    }

    let close = serde_json::json!({"id": 9, "command": "close"});
    input
        .write_all(format!("{close}\n").as_bytes())
        .await
        .unwrap();
    input.flush().await.unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let close_frame: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(close_frame["type"], "response");
    assert_eq!(close_frame["id"], 9);
    assert_eq!(close_frame["closed"], true);
    drop(input);
    let mut trailing = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut trailing)
        .await
        .unwrap();
    assert!(child.wait_with_output().await.unwrap().status.success());

    let session_id = frames
        .iter()
        .find(|frame| frame["type"] == "response" && frame["id"] == 7)
        .and_then(|frame| frame["session_id"].as_str())
        .unwrap();
    assert!(!session_id.is_empty());
    for id in [7, 8] {
        assert!(frames.iter().any(|frame| {
            frame["type"] == "response" && frame["id"] == id && frame["ok"] == true
        }));
        assert!(frames.iter().any(|frame| {
            frame["type"] == "event"
                && frame["operation_id"] == id
                && frame["event"]["type"] == "turn_started"
        }));
    }
    assert!(frames.iter().any(|frame| {
        frame["type"] == "response" && frame["id"] == 8 && frame["session_id"] == session_id
    }));
    assert!(frames.iter().all(|frame| frame.get("type").is_some()));
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_close_acknowledges_without_starting_a_turn() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .arg("rpc");
    let input = format!("{}\n", serde_json::json!({"id": 1, "command": "close"}));

    let output = run_command_with_input(command, input.as_bytes()).await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frames: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["type"], "response");
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[0]["closed"], true);
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_exits_on_output_failure_while_stdin_remains_open() {
    use tokio::io::AsyncWriteExt;

    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&db)
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    drop(child.stdout.take());
    stdin.write_all(b"malformed json\n").await.unwrap();
    let output = tokio::time::timeout(std::time::Duration::from_secs(8), child.wait_with_output())
        .await
        .expect("RPC should exit even while stdin is open")
        .unwrap();
    drop(stdin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("RPC output"));
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_reports_prompt_template_expansion_failure_without_sending_to_provider() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .arg("rpc");
    let input = format!(
        "{}\n{}\n",
        serde_json::json!({"id": 1, "command": "prompt", "prompt": "/prompts:missing"}),
        serde_json::json!({"id": 2, "command": "close"})
    );

    let output = run_command_with_input(command, input.as_bytes()).await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frames: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(frames.iter().any(|frame| {
        frame["type"] == "operation_finished"
            && frame["operation_id"] == 1
            && frame["status"] == "failed"
            && frame["reason"] == "prompt_expansion_failed"
    }));
    assert!(frames.iter().any(|frame| {
        frame["type"] == "response" && frame["id"] == 2 && frame["closed"] == true
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_rejects_malformed_unknown_and_permission_fields_without_turns() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .arg("rpc");
    let input = format!(
        "{{\"id\":1,\n{}\n{}\n{}\n",
        serde_json::json!({
            "id": 2,
            "command": "prompt",
            "prompt": "must not run",
            "allow": ["native.shell"]
        }),
        serde_json::json!({"id": 3, "command": "execute"}),
        serde_json::json!({"id": 3, "command": "close"})
    );

    let output = run_command_with_input(command, input.as_bytes()).await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frames: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 4);
    assert!(frames.iter().all(|frame| frame["type"] == "response"));
    assert!(frames
        .iter()
        .any(|frame| { frame["id"].is_null() && frame["error"]["code"] == "invalid_json" }));
    assert!(frames
        .iter()
        .any(|frame| { frame["id"] == 2 && frame["error"]["code"] == "invalid_request" }));
    assert!(frames
        .iter()
        .any(|frame| { frame["id"] == 3 && frame["error"]["code"] == "unknown_command" }));
    assert!(frames
        .iter()
        .any(|frame| { frame["id"] == 3 && frame["error"]["code"] == "request_id_order" }));
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_rejects_invalid_prompts_and_idle_controls_without_starting_turns() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .arg("rpc");
    let requests = [
        serde_json::json!({"id": 0, "command": "close"}),
        serde_json::json!({"id": 1, "command": "prompt", "prompt": "x", "operation_id": 9}),
        serde_json::json!({"id": 2, "command": "prompt", "prompt": "x", "text": "extra"}),
        serde_json::json!({"id": 3, "command": "prompt"}),
        serde_json::json!({"id": 4, "command": "prompt", "prompt": "  "}),
        serde_json::json!({
            "id": 5,
            "command": "prompt",
            "prompt": "x".repeat(1024 * 1024 + 1)
        }),
        serde_json::json!({"id": 6, "command": "cancel", "operation_id": 1}),
        serde_json::json!({"id": 7, "command": "steer", "operation_id": 1, "text": "x"}),
        serde_json::json!({"id": 8, "command": "follow_up", "operation_id": 1, "text": "x"}),
        serde_json::json!({"id": 9, "command": "close", "prompt": "extra"}),
        serde_json::json!({"id": 10, "command": "unsupported"}),
        serde_json::json!({"id": 10, "command": "close"}),
        serde_json::json!({"id": 11, "command": "close"}),
    ];
    let mut input = String::new();
    for request in &requests[..requests.len() - 1] {
        input.push_str(&request.to_string());
        input.push_str("\r\n");
    }
    input.push_str(&requests.last().unwrap().to_string());

    let output = run_command_with_input(command, input.as_bytes()).await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frames: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), requests.len());
    assert!(frames.iter().all(|frame| frame["type"] == "response"));
    for (frame, (id, code)) in frames.iter().zip([
        (0, "request_id_order"),
        (1, "invalid_request"),
        (2, "invalid_request"),
        (3, "invalid_request"),
        (4, "invalid_request"),
        (5, "prompt_too_large"),
        (6, "operation_not_active"),
        (7, "operation_not_active"),
        (8, "operation_not_active"),
        (9, "invalid_request"),
        (10, "unknown_command"),
        (10, "request_id_order"),
    ]) {
        assert_eq!(frame["id"], id);
        assert_eq!(frame["error"]["code"], code);
    }
    assert_eq!(frames.last().unwrap()["id"], 11);
    assert_eq!(frames.last().unwrap()["closed"], true);
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_reports_invalid_utf8_and_oversized_records() {
    for (input, expected_code) in [
        (vec![0xff, b'\n'], "invalid_utf8"),
        (vec![b'x'; 2 * 1024 * 1024 + 1], "line_too_large"),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let db = data.path().join("sessions.db");
        make_db_parent_private(&db);
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .args(["--provider", "mock", "--workspace"])
            .arg(workspace.path())
            .args(["--db"])
            .arg(&db)
            .arg("rpc");

        let output = run_command_with_input(command, &input).await;

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let frames: Vec<serde_json::Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["id"], serde_json::Value::Null);
        assert_eq!(frames[0]["error"]["code"], expected_code);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_cancel_stops_an_active_model_request_without_replaying_it() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "provider = \"openai\"\nbase_url = \"{endpoint}\"\nmodel = \"cancel-test\"\napi_key_env = \"HUGINN_RPC_TEST_KEY\"\nallow_loopback_http = true\ntimeout_secs = 30\n"
        ),
    )
    .unwrap();
    let (request_started, mut request_started_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = tokio::io::BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        assert!(request_line.starts_with("POST /v1/chat/completions "));
        request_started.send(()).unwrap();
        let mut rest = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut rest),
        )
        .await
        .expect("cancel should close the pending model request")
        .unwrap();
    });
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--config"])
        .arg(&config)
        .args(["--workspace"])
        .arg(&workspace)
        .args(["--db"])
        .arg(&db)
        .arg("rpc")
        .env("HUGINN_RPC_TEST_KEY", "test-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = tokio::io::BufReader::new(child.stdout.take().unwrap());
    let prompt = serde_json::json!({
        "id": 1,
        "command": "prompt",
        "prompt": "wait for cancellation"
    });
    input
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    input.flush().await.unwrap();

    let mut frames = Vec::new();
    let mut turn_started = false;
    let mut controls_sent = false;
    let control_requests = [
        serde_json::json!({"id": 2, "command": "prompt", "prompt": "must not start concurrently"}),
        serde_json::json!({"id": 2, "command": "close"}),
        serde_json::json!({"id": 3, "command": "cancel", "operation_id": 99}),
        serde_json::json!({"id": 4, "command": "steer", "operation_id": 99, "text": "wrong operation"}),
        serde_json::json!({"id": 5, "command": "follow_up", "operation_id": 1}),
        serde_json::json!({"id": 6, "command": "steer", "operation_id": 1}),
        serde_json::json!({"id": 7, "command": "steer", "operation_id": 1, "text": "  "}),
        serde_json::json!({"id": 8, "command": "follow_up", "operation_id": 1, "text": "  "}),
        serde_json::json!({"id": 9, "command": "close", "text": "extra"}),
        serde_json::json!({"id": 10, "command": "unknown"}),
        serde_json::json!({"id": 11, "command": "steer", "operation_id": 1, "text": "  stop after this step  "}),
        serde_json::json!({"id": 12, "command": "steer", "operation_id": 1, "text": "stop after this step"}),
        serde_json::json!({"id": 13, "command": "follow_up", "operation_id": 1, "text": "  continue after completion  "}),
        serde_json::json!({"id": 14, "command": "cancel", "operation_id": 1}),
    ];
    let mut control_index = 0;
    let mut malformed_json_sent = false;
    let mut awaiting_control_response = None;
    let mut finished_status = None;
    loop {
        let mut line = String::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reader.read_line(&mut line),
        )
        .await
        .expect("RPC should respond before the deadline")
        .unwrap();
        if read == 0 {
            let status = child.wait().await.unwrap();
            let mut stderr = String::new();
            if let Some(mut child_stderr) = child.stderr.take() {
                child_stderr.read_to_string(&mut stderr).await.unwrap();
            }
            panic!("RPC closed before the operation finished; status={status}; stderr={stderr}; frames={frames:#?}");
        }
        let frame: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
        if frame["type"] == "event" && frame["event"]["type"] == "turn_started" {
            turn_started = true;
        }
        if frame["type"] == "operation_finished" {
            finished_status = frame["status"].as_str().map(str::to_owned);
        }
        if frame["type"] == "response"
            && awaiting_control_response
                .as_ref()
                .is_some_and(|id| frame.get("id") == Some(id))
        {
            awaiting_control_response = None;
        }
        frames.push(frame);
        let root_finished = frames
            .iter()
            .any(|frame| frame["type"] == "operation_finished" && frame["operation_id"] == 1);
        let steering_reports = frames
            .iter()
            .filter(|frame| {
                frame["type"] == "steering_result" && (frame["id"] == 11 || frame["id"] == 12)
            })
            .count();
        let follow_up_finished = frames
            .iter()
            .any(|frame| frame["type"] == "operation_finished" && frame["operation_id"] == 13);
        if root_finished && steering_reports == 2 && follow_up_finished {
            break;
        }
        if turn_started && !controls_sent {
            tokio::time::timeout(std::time::Duration::from_secs(5), &mut request_started_rx)
                .await
                .expect("model request should start")
                .unwrap();
            controls_sent = true;
            turn_started = false;
        }
        if controls_sent
            && awaiting_control_response.is_none()
            && control_index == 1
            && !malformed_json_sent
        {
            awaiting_control_response = Some(serde_json::Value::Null);
            input.write_all(b"{invalid-json}\n").await.unwrap();
            input.flush().await.unwrap();
            malformed_json_sent = true;
        } else if controls_sent
            && awaiting_control_response.is_none()
            && control_index < control_requests.len()
        {
            let request = &control_requests[control_index];
            awaiting_control_response = Some(request["id"].clone());
            input
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            input.flush().await.unwrap();
            control_index += 1;
        }
    }
    assert!(
        frames.iter().any(|frame| {
            frame["type"] == "response"
                && frame["id"] == 2
                && frame["error"]["code"] == "operation_busy"
        }),
        "RPC did not reject a concurrent prompt: {frames:#?}"
    );
    assert!(
        frames.iter().any(|frame| {
            frame["type"] == "response"
                && frame["id"] == 11
                && frame["operation_id"] == 1
                && frame["queued"] == true
        }),
        "RPC did not queue steering: {frames:#?}"
    );
    for id in [11, 12] {
        assert!(frames.iter().any(|frame| {
            frame["type"] == "response"
                && frame["id"] == id
                && frame["operation_id"] == 1
                && frame["queued"] == true
        }));
        assert!(frames.iter().any(|frame| {
            frame["type"] == "steering_result"
                && frame["id"] == id
                && frame["status"] == "undelivered"
        }));
    }
    assert!(frames.iter().any(|frame| {
        frame["type"] == "response"
            && frame["id"] == 13
            && frame["operation_id"] == 13
            && frame["queued"] == true
    }));
    assert!(frames.iter().any(|frame| {
        frame["type"] == "operation_finished"
            && frame["operation_id"] == 13
            && frame["status"] == "cancelled"
    }));
    assert!(
        frames.iter().any(|frame| {
            frame["type"] == "response" && frame["id"] == 14 && frame["ok"] == true
        }),
        "RPC did not acknowledge cancellation: {frames:#?}"
    );
    for (id, code) in [
        (2, "request_id_order"),
        (3, "operation_not_active"),
        (4, "invalid_request"),
        (5, "invalid_request"),
        (6, "invalid_request"),
        (7, "steering_rejected"),
        (8, "follow_up_rejected"),
        (9, "invalid_request"),
        (10, "unknown_command"),
    ] {
        assert!(
            frames.iter().any(|frame| {
                frame["type"] == "response" && frame["id"] == id && frame["error"]["code"] == code
            }),
            "missing error response for request {id}: {frames:#?}"
        );
    }
    assert_eq!(
        finished_status.as_deref(),
        Some("cancelled"),
        "RPC frames: {frames:#?}"
    );
    assert!(!frames
        .iter()
        .any(|frame| { frame["type"] == "event" && frame["event"]["type"] == "turn_finished" }));
    drop(input);
    let mut trailing = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut trailing)
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    server.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_runs_queued_follow_up_after_the_current_turn_succeeds() {
    use axum::{routing::post, Json, Router};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let prompt_directory = workspace.join(".huginn/prompts");
    std::fs::create_dir_all(&prompt_directory).unwrap();
    std::fs::write(prompt_directory.join("first.md"), "/prompts:second").unwrap();
    std::fs::write(
        prompt_directory.join("second.md"),
        "unexpected recursive expansion",
    )
    .unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "provider = \"openai\"\nbase_url = \"{endpoint}\"\nmodel = \"follow-up-test\"\napi_key_env = \"HUGINN_RPC_TEST_KEY\"\nallow_loopback_http = true\n"
        ),
    )
    .unwrap();
    let request_count = Arc::new(AtomicUsize::new(0));
    let received_first = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new(tokio::sync::Notify::new());
    let received_follow_up = Arc::new(tokio::sync::Notify::new());
    let release_follow_up = Arc::new(tokio::sync::Notify::new());
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let route_count = request_count.clone();
    let route_received = received_first.clone();
    let route_release = release_first.clone();
    let route_received_follow_up = received_follow_up.clone();
    let route_release_follow_up = release_follow_up.clone();
    let route_captured = captured.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let request_count = route_count.clone();
            let received_first = route_received.clone();
            let release_first = route_release.clone();
            let received_follow_up = route_received_follow_up.clone();
            let release_follow_up = route_release_follow_up.clone();
            let captured = route_captured.clone();
            async move {
                let index = request_count.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(request);
                if index == 0 {
                    received_first.notify_one();
                    release_first.notified().await;
                } else {
                    received_follow_up.notify_one();
                    release_follow_up.notified().await;
                }
                let text = if index == 0 {
                    "first turn response"
                } else {
                    "follow-up turn response"
                };
                let body = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                    serde_json::to_string(text).unwrap()
                );
                ([ ("content-type", "text/event-stream") ], body)
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--config"])
        .arg(&config)
        .args(["--workspace"])
        .arg(&workspace)
        .args(["--db"])
        .arg(&db)
        .arg("rpc")
        .env("HUGINN_RPC_TEST_KEY", "test-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = tokio::io::BufReader::new(child.stdout.take().unwrap());
    let prompt = serde_json::json!({"id": 1, "command": "prompt", "prompt": "start root turn"});
    input
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    input.flush().await.unwrap();

    let mut frames = Vec::new();
    let mut close_acknowledged = false;
    let mut partial_close_sent = false;
    let mut close_suffix_sent = false;
    loop {
        let mut line = String::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            reader.read_line(&mut line),
        )
        .await
        .expect("RPC should start the root turn")
        .unwrap();
        assert_ne!(read, 0, "RPC closed before its first model request");
        let frame: Value = serde_json::from_str(line.trim_end()).unwrap();
        let started = frame["type"] == "event"
            && frame["operation_id"] == 1
            && frame["event"]["type"] == "turn_started";
        frames.push(frame);
        if started {
            tokio::time::timeout(std::time::Duration::from_secs(5), received_first.notified())
                .await
                .expect("the first model request should reach the local server");
            break;
        }
    }

    let follow_up = serde_json::json!({
        "id": 2,
        "command": "follow_up",
        "operation_id": 1,
        "text": "  /prompts:first  "
    });
    input
        .write_all(format!("{follow_up}\n").as_bytes())
        .await
        .unwrap();
    input.flush().await.unwrap();
    loop {
        let mut line = String::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            reader.read_line(&mut line),
        )
        .await
        .expect("RPC should acknowledge and complete the follow-up")
        .unwrap();
        assert_ne!(read, 0, "RPC closed before the follow-up completed");
        let frame: Value = serde_json::from_str(line.trim_end()).unwrap();
        let accepted = frame["type"] == "response" && frame["id"] == 2 && frame["ok"] == true;
        if frame["type"] == "response" && frame["id"] == 3 && frame["closed"] == true {
            close_acknowledged = true;
        }
        frames.push(frame);
        if accepted {
            release_first.notify_one();
            tokio::time::timeout(
                std::time::Duration::from_secs(8),
                received_follow_up.notified(),
            )
            .await
            .expect("the follow-up model request should reach the local server");
            input.write_all(b"{\"id\":3,").await.unwrap();
            input.flush().await.unwrap();
            partial_close_sent = true;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            release_follow_up.notify_one();
        }
        let root_done = frames.iter().any(|frame| {
            frame["type"] == "operation_finished"
                && frame["operation_id"] == 1
                && frame["status"] == "completed"
        });
        let follow_up_done = frames.iter().any(|frame| {
            frame["type"] == "operation_finished"
                && frame["operation_id"] == 2
                && frame["status"] == "completed"
        });
        if follow_up_done && partial_close_sent && !close_suffix_sent {
            input.write_all(b"\"command\":\"close\"}\n").await.unwrap();
            input.flush().await.unwrap();
            close_suffix_sent = true;
        }
        if root_done && follow_up_done && close_acknowledged {
            break;
        }
    }

    drop(input);
    let mut trailing = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut trailing)
        .await
        .unwrap();
    assert!(child.wait_with_output().await.unwrap().status.success());
    server.abort();

    assert!(frames.iter().any(|frame| {
        frame["type"] == "event"
            && frame["operation_id"] == 2
            && frame["event"]["type"] == "turn_started"
    }));
    let requests = captured.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "user" && message["content"] == "/prompts:second"));
}

#[cfg(unix)]
#[test]
fn json_read_only_turn_lists_and_resumes_a_session() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("hello.txt"), "hello").unwrap();
    let db = data.path().join("sessions.db");
    let invoke = |args: &[&str]| {
        let mut command = huginn_command(workspace.path(), &db);
        command.args(args);
        command.output().unwrap()
    };
    let output = invoke(&["run", "list files"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|e| e["type"] == "tool_finished"));
    assert!(events.iter().any(|e| e["type"] == "turn_finished"));
    let listed = invoke(&["sessions"]);
    assert!(listed.status.success());
    let info: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let id = info["id"].as_str().unwrap();
    let resumed = invoke(&["resume", id, "--prompt", "continue"]);
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let doctor = invoke(&["doctor"]);
    assert!(doctor.status.success());
    let doctor: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(doctor["rook_compatibility"], "unsupported");
}

#[cfg(unix)]
#[tokio::test]
async fn branch_creates_a_new_session_without_model_configuration() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    std::fs::write(workspace.path().join("hello.txt"), "hello").unwrap();

    let mut create = huginn_command(workspace.path(), &db);
    create.args(["run", "list files"]);
    let created = run_command(create).await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let mut list = huginn_command(workspace.path(), &db);
    list.arg("sessions");
    let listed = run_command(list).await;
    assert!(listed.status.success());
    let source: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let source_id = source["id"].as_str().unwrap();
    let sessions = SqliteSessions::open(&db).unwrap();
    let source_before = sessions.load(source_id).await.unwrap();
    let original_tool_events = source_before
        .events
        .iter()
        .filter(|event| matches!(event, huginn_core::Event::ToolStarted { .. }))
        .count();
    assert!(original_tool_events > 0);

    make_db_parent_private(&db);
    let mut branch_command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    branch_command
        .arg("--db")
        .arg(&db)
        .arg("branch")
        .arg(source_id)
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY");
    let branch = run_command(branch_command).await;

    assert!(
        branch.status.success(),
        "{}",
        String::from_utf8_lossy(&branch.stderr)
    );
    let branch_id = String::from_utf8(branch.stdout).unwrap();
    let branch_id = branch_id.trim();
    assert!(!branch_id.is_empty());
    assert_ne!(branch_id, source_id);

    let branch_session = sessions.load(branch_id).await.unwrap();
    let branch_value = serde_json::to_value(&branch_session).unwrap();
    assert_eq!(branch_value["parent_id"], source_id);
    assert_eq!(branch_value["forked_at_turn"], source_before.turn_seq);
    assert_eq!(
        serde_json::to_value(&branch_session.messages).unwrap(),
        serde_json::to_value(&source_before.messages).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&branch_session.events).unwrap(),
        serde_json::to_value(&source_before.events).unwrap()
    );
    assert_eq!(branch_session.summary, source_before.summary);
    assert_eq!(
        branch_session.summary_through,
        source_before.summary_through
    );
    assert_eq!(branch_session.turn_seq, source_before.turn_seq);

    let mut list_branches = huginn_command(workspace.path(), &db);
    list_branches.arg("sessions");
    let listed = run_command(list_branches).await;
    assert!(listed.status.success());
    let sessions_info: Vec<serde_json::Value> = String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(sessions_info.len(), 2);
    assert!(sessions_info
        .iter()
        .any(|info| { info["id"] == branch_id && info["parent_id"] == source_id }));

    let mut resume_branch = huginn_command(workspace.path(), &db);
    resume_branch.args(["resume", branch_id, "--prompt", "continue from branch"]);
    let resumed = run_command(resume_branch).await;
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let branch_after_resume = sessions.load(branch_id).await.unwrap();
    assert_eq!(
        branch_after_resume
            .events
            .iter()
            .filter(|event| matches!(event, huginn_core::Event::ToolStarted { .. }))
            .count(),
        original_tool_events,
        "resuming a branch must not replay prior tool calls"
    );
    let source_after = sessions.load(source_id).await.unwrap();
    assert_eq!(
        serde_json::to_value(source_after).unwrap(),
        serde_json::to_value(source_before).unwrap(),
        "branching and resuming its child must not mutate the source"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn branch_at_turn_excludes_later_history_and_can_be_resumed() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("hello.txt"), "hello").unwrap();
    let db = data.path().join("sessions.db");

    let mut create = huginn_command(workspace.path(), &db);
    create.args(["run", "list files"]);
    let created = run_command(create).await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let mut list = huginn_command(workspace.path(), &db);
    list.arg("sessions");
    let listed = run_command(list).await;
    let source_info: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let source_id = source_info["id"].as_str().unwrap();

    let mut continue_source = huginn_command(workspace.path(), &db);
    continue_source.args(["resume", source_id, "--prompt", "second completed turn"]);
    let continued = run_command(continue_source).await;
    assert!(
        continued.status.success(),
        "{}",
        String::from_utf8_lossy(&continued.stderr)
    );

    let sessions = SqliteSessions::open(&db).unwrap();
    let source_before = sessions.load(source_id).await.unwrap();
    let turn_ends = complete_turn_ends(&source_before.messages, 0);
    assert_eq!(turn_ends.len(), 2);
    let first_finish = source_before
        .events
        .iter()
        .position(|event| matches!(event, Event::TurnFinished { turn: TurnId(1) }))
        .unwrap()
        + 1;

    make_db_parent_private(&db);
    let mut branch_command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    branch_command
        .arg("--db")
        .arg(&db)
        .arg("--json")
        .args(["branch", source_id, "--turn", "1"])
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY");
    let branch = run_command(branch_command).await;
    assert!(
        branch.status.success(),
        "{}",
        String::from_utf8_lossy(&branch.stderr)
    );
    let branch: serde_json::Value = serde_json::from_slice(&branch.stdout).unwrap();
    let branch_id = branch["id"].as_str().unwrap();
    let branch_session = sessions.load(branch_id).await.unwrap();

    assert_eq!(branch_session.forked_at_turn, Some(1));
    assert_eq!(branch_session.turn_seq, 1);
    assert_eq!(branch_session.messages.len(), turn_ends[0]);
    assert_eq!(branch_session.events.len(), first_finish);
    assert_eq!(
        serde_json::to_value(&branch_session.messages).unwrap(),
        serde_json::to_value(&source_before.messages[..turn_ends[0]]).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&branch_session.events).unwrap(),
        serde_json::to_value(&source_before.events[..first_finish]).unwrap()
    );
    let copied_tool_events = branch_session
        .events
        .iter()
        .filter(|event| matches!(event, Event::ToolStarted { .. }))
        .count();
    assert_eq!(
        serde_json::to_value(sessions.load(source_id).await.unwrap()).unwrap(),
        serde_json::to_value(source_before).unwrap()
    );

    let mut resume_branch = huginn_command(workspace.path(), &db);
    resume_branch.args(["resume", branch_id, "--prompt", "continue from first turn"]);
    let resumed = run_command(resume_branch).await;
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let branch_after_resume = sessions.load(branch_id).await.unwrap();
    assert_eq!(
        branch_after_resume
            .events
            .iter()
            .filter(|event| matches!(event, Event::ToolStarted { .. }))
            .count(),
        copied_tool_events,
        "resuming a historical branch must not repeat prior tool effects"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sessions_command_lists_human_readable_rows_without_json() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);

    let mut create = Command::new(env!("CARGO_BIN_EXE_huginn"));
    create
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&db)
        .args(["run", "create a session"]);
    let created = run_command(create).await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let sessions = SqliteSessions::open(&db).unwrap();
    let session = sessions.list().await.unwrap().pop().unwrap();
    let mut stored = sessions.load(&session.id).await.unwrap();
    stored.interrupted = true;
    sessions.save(&stored).await.unwrap();

    let mut create_another = Command::new(env!("CARGO_BIN_EXE_huginn"));
    create_another
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&db)
        .args(["run", "create a second session"]);
    let created = run_command(create_another).await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let mut list = Command::new(env!("CARGO_BIN_EXE_huginn"));
    list.arg("--db").arg(&db).arg("sessions");
    let listed = run_command(list).await;

    assert!(listed.status.success());
    let row = String::from_utf8(listed.stdout).unwrap();
    let rows: Vec<_> = row.lines().collect();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.ends_with("\tinterrupted")));
    assert!(rows.iter().any(|row| !row.ends_with("\tinterrupted")));
}

#[cfg(unix)]
#[tokio::test]
async fn run_without_workspace_uses_the_current_directory() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);

    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["--provider", "mock", "--db"])
        .arg(&db)
        .args(["--json", "run", "use the current directory"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sessions = SqliteSessions::open(&db).unwrap();
    let saved = sessions.list().await.unwrap().pop().unwrap();
    assert_eq!(saved.workspace, std::env::current_dir().unwrap());
}

#[cfg(unix)]
#[test]
fn resume_rejects_a_different_workspace_before_running_the_prompt() {
    let saved_workspace = tempfile::tempdir().unwrap();
    let requested_workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");

    let mut create = huginn_command(saved_workspace.path(), &db);
    create.args(["run", "create a session"]);
    let created = create.output().unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let mut list = huginn_command(saved_workspace.path(), &db);
    list.arg("sessions");
    let listed = list.output().unwrap();
    assert!(listed.status.success());
    let session: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let id = session["id"].as_str().unwrap();

    let mut resume = huginn_command(requested_workspace.path(), &db);
    resume.args(["resume", id, "--prompt", "this prompt must not run"]);
    let rejected = resume.output().unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr)
        .contains("resume workspace differs from saved session"));
    assert!(
        rejected.stdout.is_empty(),
        "unexpected output: {}",
        String::from_utf8_lossy(&rejected.stdout)
    );

    let branch = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .arg("--workspace")
        .arg(requested_workspace.path())
        .arg("--db")
        .arg(&db)
        .args(["branch", id])
        .output()
        .unwrap();
    assert!(!branch.status.success());
    assert!(String::from_utf8_lossy(&branch.stderr)
        .contains("branch workspace differs from saved session"));
}

#[cfg(all(unix, feature = "experimental-wasm"))]
#[test]
fn wasm_tool_and_hook_selection_limits_and_command_scopes_are_enforced() {
    for (flag, expected) in [
        (
            "--experimental-wasm-tool",
            "at most 8 external WASM tool components",
        ),
        (
            "--experimental-wasm-tool-hook",
            "at most 8 external WASM tool hook components",
        ),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        for component in 0..9 {
            command.arg(flag).arg(format!("component-{component}.wasm"));
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }

    for (flag, expected) in [
        (
            "--experimental-wasm-tool",
            "--experimental-wasm-tool is available only for chat, run, resume or rpc",
        ),
        (
            "--experimental-wasm-tool-hook",
            "--experimental-wasm-tool-hook is available only for chat, run, resume or rpc",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
            .arg(flag)
            .arg("unused-component.wasm")
            .args(["skills", "list"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[cfg(unix)]
#[test]
fn run_without_model_fails_with_configuration_guidance() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    make_db_parent_private(&data.path().join("sessions.db"));
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(data.path().join("sessions.db"))
        .args(["run", "hello"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("No model configured"), "got: {stderr}");
    assert!(stderr.contains("HUGINN_BASE_URL"), "got: {stderr}");
}

#[cfg(unix)]
#[tokio::test]
async fn line_mode_skips_blank_input_and_reports_missing_model_without_exiting() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--line-mode", "chat"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY");

    let output = run_command_with_input(command, b"\nhello\n/quit\n").await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("No model configured"), "got: {stderr}");
    assert!(stderr.contains("HUGINN_BASE_URL"), "got: {stderr}");
}

#[cfg(unix)]
#[tokio::test]
async fn line_mode_recovers_after_prompt_template_error() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let prompts = workspace.path().join(".huginn/prompts");
    std::fs::create_dir_all(&prompts).unwrap();
    std::fs::write(prompts.join("review.md"), "Review $2").unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--line-mode", "chat"])
        .env("HOME", home.path());

    let output = run_command_with_input(
        command,
        b"\n/prompts:review one\ncontinue after error\n/exit\n",
    )
    .await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("$2"),
        "template error was not shown: {stderr}"
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Offline mock: continue after error"));
}

#[cfg(unix)]
#[tokio::test]
async fn line_mode_compact_decline_continues_the_conversation() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&db)
        .args(["--line-mode", "chat"]);

    let output =
        run_command_with_input(command, b"/compact\nn\nhello after decline\n/quit\n").await;

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("Compaction skipped."));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Offline mock: hello after decline"));
}

#[cfg(unix)]
#[test]
fn doctor_reports_unconfigured_without_api_key_or_network() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    make_db_parent_private(&data.path().join("sessions.db"));
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(data.path().join("sessions.db"))
        .arg("doctor")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .env_remove("HUGINN_API_KEY")
        .env_remove("AGENT_BASE_URL")
        .env_remove("AGENT_MODEL")
        .env_remove("AGENT_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["model_readiness"], "unconfigured");
    assert_eq!(report["api_key_resolved"], false);
}

#[cfg(unix)]
#[test]
fn invalid_runtime_config_fails_before_database_creation() {
    let config_dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let config = config_dir.path().join("invalid.toml");
    std::fs::write(&config, "provider = \"openai\"\n").unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    let invoke = |subcommand: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .arg("--config")
            .arg(&config)
            .arg("--db")
            .arg(&db)
            .arg(subcommand)
            .env_remove("HUGINN_BASE_URL")
            .env_remove("HUGINN_MODEL")
            .env_remove("AGENT_BASE_URL")
            .env_remove("AGENT_MODEL")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.output().unwrap()
    };

    let invalid = invoke("doctor");
    assert!(!invalid.status.success());
    assert!(
        !db.exists(),
        "invalid config must not create the session database"
    );

    let sessions = invoke("sessions");
    assert!(
        sessions.status.success(),
        "{}",
        String::from_utf8_lossy(&sessions.stderr)
    );
}

#[cfg(unix)]
#[test]
fn run_mode_forwards_compact_as_a_regular_prompt() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    let mut command = huginn_command(workspace.path(), &db);
    command.arg("run").arg("/compact");
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("Offline mock: /compact"), "got: {stdout}");
}

/// Outcome of driving the huginn over a pseudo-terminal.
struct PtyRun {
    /// Captured output (the bytes the huginn wrote to the PTY). Useful for
    /// asserting against NDJSON events emitted with `--json`.
    output: String,
    /// Exit status of the huginn process.
    status: portable_pty::ExitStatus,
}

/// Drive the `huginn` chat subcommand over a PTY backed by `portable-pty`.
///
/// The script feeds the given lines (each terminated with `\r`) to the
/// child, captures every byte the child writes, and waits for the chat loop
/// to exit. The implementation is fully self-contained: no `expect` binary,
/// no shell quoting, and the script is parameterised by an iterator of lines
/// so the tests can express their intent clearly.
fn run_chat_with_pty(workspace: &Path, db: &Path, script: &[&str]) -> PtyRun {
    make_db_parent_private(db);
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("pty pair must open");

    let mut builder = CommandBuilder::new(binary_path::huginn());
    builder.arg("--provider");
    builder.arg("mock");
    builder.arg("--workspace");
    builder.arg(workspace);
    builder.arg("--db");
    builder.arg(db);
    builder.arg("--json");
    builder.arg("chat");
    // Suppress the parent terminal from forwarding signals. The PTY slave is
    // already attached, and signalfd-style passthrough is not required for
    // these short-lived scripted runs.
    builder.env_remove("RUST_LOG");

    let mut child = pair
        .slave
        .spawn_command(builder)
        .expect("huginn must spawn");
    drop(pair.slave);

    // The reader thread accumulates every byte the huginn writes; we lock the
    // shared string only long enough to append, so the test thread can poll it
    // while the script is being driven.
    let reader = pair.master.try_clone_reader().expect("pty reader clone");
    let captured = Arc::new(Mutex::new(String::new()));
    let captured_for_thread = Arc::clone(&captured);
    let reader_handle = std::thread::spawn(move || {
        let mut reader = reader;
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = String::from_utf8_lossy(&buffer[..n]).into_owned();
                    captured_for_thread
                        .lock()
                        .expect("capture mutex poisoned")
                        .push_str(&chunk);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    // Feed the script line by line. Each line is suffixed with `\r` so the
    // line-based `Input` reader sees a complete line; we wait briefly for the
    // prompt to flush before the next send to avoid losing bytes.
    let mut writer = pair.master.take_writer().expect("pty writer");
    let deadline = Instant::now() + Duration::from_secs(15);
    for line in script {
        if Instant::now() > deadline {
            panic!("script timed out before sending all lines");
        }
        writer
            .write_all(line.as_bytes())
            .expect("pty write must succeed");
        writer.write_all(b"\r").expect("pty write must succeed");
        writer.flush().expect("pty flush must succeed");
        // Give the huginn time to process the previous line. A short sleep is
        // acceptable here because the script is fixed-size; the harness is
        // intentionally not driving a real-time conversation.
        std::thread::sleep(Duration::from_millis(150));
    }

    // Close the writer so the huginn's stdin sees EOF and the chat loop
    // returns. `portable-pty` requires dropping the writer to deliver EOF to
    // the child reliably across platforms.
    drop(writer);
    // Bound the wait so a regression in the huginn's shutdown path cannot
    // stall the test forever. Poll `try_wait` and only kill the child if the
    // deadline expires; on the kill path we never call `reader_handle.join()`
    // because the reader can remain blocked in `read()` even after the child
    // dies, and a blocking join would defeat the deadline. The test fails
    // and the thread is leaked on purpose.
    let shutdown_deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait().expect("try_wait must succeed") {
            Some(status) => break status,
            None => {
                if Instant::now() > shutdown_deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("huginn did not exit within shutdown deadline");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    // Drain any remaining bytes the huginn may have written between the last
    // script line and the exit. We only join the reader when it has already
    // finished so a regression in the pty's read path cannot block the
    // test; if the deadline expires the thread is leaked and the test
    // fails. Collecting the captured output happens unconditionally.
    let reader_deadline = Instant::now() + Duration::from_secs(2);
    while !reader_handle.is_finished() && Instant::now() < reader_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let reader_output = if reader_handle.is_finished() {
        reader_handle.join().ok();
        captured.lock().expect("capture mutex poisoned").clone()
    } else {
        panic!("pty reader thread did not finish within deadline");
    };
    PtyRun {
        output: reader_output,
        status,
    }
}

#[cfg(unix)]
#[test]
fn chat_compact_emits_ndjson_event_after_confirmation() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    let PtyRun { output, status } = run_chat_with_pty(
        workspace.path(),
        &db,
        &["first completed turn", "/compact", "y", "/quit"],
    );
    assert!(status.success(), "huginn failed; transcript:\n{output}");
    assert!(
        output.contains("\"type\":\"compacted\""),
        "compacted event missing; transcript:\n{output}"
    );
    assert!(output.contains("\"through\":2"), "transcript:\n{output}");
}

#[cfg(unix)]
#[test]
fn chat_compact_decline_emits_no_compacted_event() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    let PtyRun { output, status } = run_chat_with_pty(
        workspace.path(),
        &db,
        &["first completed turn", "/compact", "n", "/quit"],
    );
    assert!(status.success(), "huginn failed; transcript:\n{output}");
    assert!(
        output.contains("Compaction skipped."),
        "transcript:\n{output}"
    );
    assert!(
        !output.contains("\"type\":\"compacted\""),
        "compacted event leaked after decline; transcript:\n{output}"
    );
}
