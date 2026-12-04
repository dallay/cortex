#![cfg(unix)]
#[path = "../../../crates/huginn/presentation/tests/support/pty.rs"]
mod support;

#[path = "support/binary_path.rs"]
mod binary_path;

#[cfg(feature = "experimental-wasm")]
#[path = "../../../crates/huginn/runtime/tests/support/wasm_component.rs"]
mod wasm_component;

use huginn_core::connections::{ConnectionRecord, ConnectionSettings, ConnectionStore, SecretMode};
use portable_pty::CommandBuilder;
use std::os::unix::fs::PermissionsExt;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use support::Pty;

const TUI_READY_FOOTER: &str =
    "Huginn — Enter sends / Alt+Enter follow-up / Shift+Enter newline / /help";

#[tokio::test]
async fn unavailable_persisted_provider_shows_explicit_component_loading_guidance() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    private_database_parent(&db);
    let provider_db = db.with_extension("providers.db");
    {
        let store = huginn_runtime::connections::SqliteConnections::open(&provider_db).unwrap();
        let mut metadata = store.load().await.unwrap();
        let id = uuid::Uuid::new_v4();
        metadata.version = 1;
        metadata.selected = Some(id);
        metadata.connections.insert(
            id,
            ConnectionRecord {
                id,
                revision: uuid::Uuid::new_v4(),
                settings: ConnectionSettings {
                    provider: "fixture-provider".into(),
                    endpoint: None,
                    model: "fixture-model".into(),
                    requires_secret: false,
                    allow_loopback_http: false,
                    reasoning_effort: None,
                },
                mode: SecretMode::Secure,
                secret: None,
            },
        );
        store.save(0, &metadata).await.unwrap();
    }

    let mut command = CommandBuilder::new(binary_path::huginn());
    command.args(["--workspace"]);
    command.arg(workspace.path());
    command.args(["--db"]);
    command.arg(&db);
    command.env("HOME", home.path());
    command.env("XDG_CONFIG_HOME", home.path());
    for name in [
        "HUGINN_BASE_URL",
        "HUGINN_MODEL",
        "HUGINN_API_KEY",
        "AGENT_BASE_URL",
        "AGENT_MODEL",
        "AGENT_API_KEY",
    ] {
        command.env_remove(name);
    }

    let mut pty = Pty::start_sized(command, true, 30, 260);
    pty.wait_for("Huginn");
    pty.wait_for("No model configured");
    pty.send("\x1b[200~hello\x1b[201~\r");
    pty.wait_for("The persisted provider component is not loaded");
    pty.wait_for("--experimental-wasm-provider <path>");

    let screen = pty.screen_text();
    assert!(
        !screen.contains("No model configured. Use /login"),
        "the TUI showed generic login recovery instead of component-loading guidance: {screen}"
    );
    pty.send("/quit\r");
    let output = pty.finish(true);
    assert!(
        !output.contains("Offline mock:"),
        "an unavailable persisted provider must not fall back to mock inference: {output}"
    );
}

fn command(workspace: &Path, db: &Path) -> CommandBuilder {
    private_database_parent(db);
    let mut command = CommandBuilder::new(binary_path::huginn());
    command.args(["--provider", "mock", "--workspace"]);
    command.arg(workspace);
    command.arg("--db");
    command.arg(db);
    command
}

fn private_database_parent(db: &Path) {
    std::fs::set_permissions(
        db.parent().expect("database parent"),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("temporary database directory must be private");
}

fn wait_for_screen(pty: &Pty, text: &str, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if pty.screen_text().contains(text) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

struct GatedChatServer {
    base_url: String,
    requests: tokio::sync::mpsc::UnboundedReceiver<(usize, serde_json::Value)>,
    release_first: Option<tokio::sync::oneshot::Sender<()>>,
    release_second: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for GatedChatServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn gated_chat_server() -> GatedChatServer {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    let (request_tx, requests) = tokio::sync::mpsc::unbounded_channel();
    let (release_first, first_gate) = tokio::sync::oneshot::channel();
    let (release_second, second_gate) = tokio::sync::oneshot::channel();
    let first_gate = Arc::new(Mutex::new(Some(first_gate)));
    let second_gate = Arc::new(Mutex::new(Some(second_gate)));
    let request_index = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let first_gate = first_gate.clone();
            let second_gate = second_gate.clone();
            let request_index = request_index.clone();
            move |Json(request): Json<Value>| {
                let index = request_index.fetch_add(1, Ordering::SeqCst);
                let request_tx = request_tx.clone();
                let gate = match index {
                    0 => first_gate.lock().unwrap().take(),
                    1 => second_gate.lock().unwrap().take(),
                    _ => None,
                };
                async move {
                    let _ = request_tx.send((index, request));
                    if let Some(gate) = gate {
                        let _ = gate.await;
                    }
                    let text = if index == 0 {
                        "initial response"
                    } else {
                        "follow-up response"
                    };
                    let response = json!({
                        "choices": [{
                            "delta": {"content": text},
                            "finish_reason": "stop"
                        }]
                    });
                    let stream = format!("data: {response}\n\ndata: [DONE]\n\n");
                    ([("content-type", "text/event-stream")], stream)
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    GatedChatServer {
        base_url,
        requests,
        release_first: Some(release_first),
        release_second: Some(release_second),
        task,
    }
}

fn openai_tui_command(
    config: &Path,
    workspace: &Path,
    db: &Path,
    base_url: &str,
) -> CommandBuilder {
    private_database_parent(db);
    let mut command = CommandBuilder::new(binary_path::huginn());
    command.args(["--config"]);
    command.arg(config);
    command.args(["--provider", "openai", "--base-url"]);
    command.arg(base_url);
    command.args(["--model", "follow-up-test", "--workspace"]);
    command.arg(workspace);
    command.args(["--db"]);
    command.arg(db);
    command
}

fn isolate_model_environment(command: &mut CommandBuilder) {
    command.env("HUGINN_API_KEY", "test-only-key");
    for name in [
        "HUGINN_BASE_URL",
        "HUGINN_MODEL",
        "AGENT_BASE_URL",
        "AGENT_MODEL",
        "AGENT_API_KEY",
    ] {
        command.env_remove(name);
    }
}

#[cfg(feature = "experimental-wasm")]
#[test]
fn explicitly_selected_wasm_tool_runs_in_ratatui_chat() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("sessions.db");
    let component = wasm_component::tool_component();
    let mut cmd = command(workspace.path(), &db);
    cmd.env("HOME", home.path());
    cmd.arg("--experimental-wasm-tool");
    cmd.arg(component);
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~huginn-mock: uppercase {\"value\":\"tui\"}\x1b[201~\r");
    pty.wait_for("TUI");
    pty.send("/quit\r");
    pty.finish(true);
}

#[cfg(feature = "experimental-wasm")]
#[test]
fn wasm_tool_imports_are_rejected_before_interactive_startup() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let component = wasm_component::component();
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .env("HOME", home.path())
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(home.path().join("sessions.db"))
        .arg("--experimental-wasm-tool")
        .arg(component)
        .arg("chat");
    let output = command.output().unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot import host interfaces"), "{stderr}");
    assert!(
        !stderr.contains("interactive mode needs a terminal"),
        "{stderr}"
    );
}

#[test]
fn guard_block_is_visible_without_approval_and_releases_the_composer() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("sessions.db");
    let mut cmd = command(root.path(), &db);
    cmd.env("HOME", home.path());
    cmd.args(["--allow", "native.shell"]);
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~huginn-mock: shell {\"command\":\"echo .env\"}\x1b[201~\r");
    pty.wait_for("blocked by hook guards.native");
    // The guard block ends the turn, but the transcript can render before the
    // host synchronizes the session. Enter during a turn is steering, not a
    // new turn, so wait for the idle status before proving that the composer
    // accepts a new message.
    pty.wait_for("Idle|");
    pty.send("\x1b[200~after guard block\x1b[201~\r");
    pty.wait_for("Offline mock: after guard block");
    pty.send("/quit\r");
    pty.finish(true);
    let connection = rusqlite::Connection::open(db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: serde_json::Value = serde_json::from_str(&data).unwrap();
    let events = saved["events"].as_array().unwrap();
    assert!(!events
        .iter()
        .any(|event| event["type"] == "approval_requested"));
    assert!(events
        .iter()
        .any(|event| event["type"] == "tool_finished" && event["is_error"] == true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_during_inference_is_injected_at_the_next_step_and_persisted() {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    use tokio::sync::oneshot;

    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("sessions.db");
    private_database_parent(&db);

    let (first_request_tx, first_request_rx) = oneshot::channel::<Value>();
    let first_request_tx = Arc::new(Mutex::new(Some(first_request_tx)));
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let (second_request_tx, second_request_rx) = oneshot::channel::<Value>();
    let second_request_tx = Arc::new(Mutex::new(Some(second_request_tx)));
    let request_index = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let first_request_tx = first_request_tx.clone();
            let release_rx = release_rx.clone();
            let second_request_tx = second_request_tx.clone();
            let request_index = request_index.clone();
            move |Json(request): Json<Value>| {
                let index = request_index.fetch_add(1, Ordering::SeqCst);
                let first_request_tx = first_request_tx.clone();
                let release_rx = release_rx.clone();
                let second_request_tx = second_request_tx.clone();
                async move {
                    let stream = if index == 0 {
                        if let Some(sender) = first_request_tx.lock().unwrap().take() {
                            let _ = sender.send(request);
                        }
                        let release = release_rx.lock().unwrap().take().unwrap();
                        let _ = release.await;
                        let response = json!({
                            "choices": [{
                                "delta": {"tool_calls": [{
                                    "index": 0,
                                    "id": "call-list-files",
                                    "type": "function",
                                    "function": {
                                        "name": "list_files",
                                        "arguments": "{\"path\":\".\"}"
                                    }
                                }]},
                                "finish_reason": "tool_calls"
                            }]
                        });
                        format!("data: {response}\n\ndata: [DONE]\n\n")
                    } else {
                        if let Some(sender) = second_request_tx.lock().unwrap().take() {
                            let _ = sender.send(request);
                        }
                        let response = json!({
                            "choices": [{
                                "delta": {"content": "direction applied"},
                                "finish_reason": "stop"
                            }]
                        });
                        format!("data: {response}\n\ndata: [DONE]\n\n")
                    };
                    ([("content-type", "text/event-stream")], stream)
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let config = home.path().join("config.toml");
    std::fs::write(&config, "allow_loopback_http = true\n").unwrap();
    let mut cmd = CommandBuilder::new(binary_path::huginn());
    cmd.args(["--config"]);
    cmd.arg(&config);
    cmd.args(["--provider", "openai", "--base-url"]);
    cmd.arg(&base_url);
    cmd.args(["--model", "steering-test", "--workspace"]);
    cmd.arg(workspace.path());
    cmd.args(["--db"]);
    cmd.arg(&db);
    cmd.env("HOME", home.path());
    cmd.env("HUGINN_API_KEY", "test-only-key");
    for name in [
        "HUGINN_BASE_URL",
        "HUGINN_MODEL",
        "AGENT_BASE_URL",
        "AGENT_MODEL",
        "AGENT_API_KEY",
    ] {
        cmd.env_remove(name);
    }
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~begin the task\x1b[201~\r");
    let first_request = tokio::time::timeout(std::time::Duration::from_secs(10), first_request_rx)
        .await
        .expect("the first model request should reach the controlled endpoint")
        .unwrap();
    assert!(first_request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| { message["role"] == "user" && message["content"] == "begin the task" }));
    pty.send("\x1b[200~narrow the change\x1b[201~\r");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let queued = loop {
        let screen = pty.screen_text();
        if screen.contains("Steering queued") {
            break true;
        }
        if screen.contains("Steering is unavailable") {
            break false;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the TUI did not report steering delivery: {screen}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    release_tx.send(()).unwrap();
    let second_request =
        tokio::time::timeout(std::time::Duration::from_secs(10), second_request_rx)
            .await
            .expect("the second model request should reach the controlled endpoint")
            .unwrap();
    pty.wait_for("direction applied");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("\x03");
    pty.finish(true);
    server.abort();

    assert!(queued, "the production TUI did not enqueue steering");
    assert!(
        second_request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "user" && message["content"] == "narrow the change"
            }),
        "the next inference request must include the queued steering: {second_request}"
    );

    let connection = rusqlite::Connection::open(db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: serde_json::Value = serde_json::from_str(&data).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| is_conversation_user(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(users, ["begin the task", "narrow the change",]);
    let events = saved["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "steered" && event["count"] == 1)
            .count(),
        1,
        "the session must persist one steering event: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn_started")
            .count(),
        1,
        "steering must remain within the active turn: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follow_up_during_a_turn_runs_as_a_new_persisted_turn() {
    use serde_json::Value;

    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("sessions.db");
    let config = home.path().join("config.toml");
    std::fs::write(&config, "allow_loopback_http = true\n").unwrap();
    let mut server = gated_chat_server().await;
    let mut cmd = openai_tui_command(&config, workspace.path(), &db, &server.base_url);
    isolate_model_environment(&mut cmd);
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~start the task\x1b[201~\r");

    let (first_index, first_request) =
        tokio::time::timeout(std::time::Duration::from_secs(10), server.requests.recv())
            .await
            .expect("initial request reaches the controlled provider")
            .unwrap();
    assert_eq!(first_index, 0);
    assert!(!first_request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["content"] == "queue this follow-up one"));

    pty.send("\x1b[200~queue this follow-up one\x1b[201~\x1b\r");
    let queued = wait_for_screen(&pty, "Follow-up queued", std::time::Duration::from_secs(2));
    pty.send("\x1b[200~queue this follow-up two\x1b[201~");
    pty.send("\x1b[13;2u");
    pty.send("second line");
    pty.send("\x1b[106;5u");
    pty.send("third line");
    pty.send("\x1b\r");
    let both_queued = wait_for_screen(
        &pty,
        "Follow-up queued (2 waiting)",
        std::time::Duration::from_secs(2),
    );
    server.release_first.take().unwrap().send(()).unwrap();

    let mut second_user_present = false;
    let mut third_user_present = false;
    if queued {
        let (second_index, second_request) =
            tokio::time::timeout(std::time::Duration::from_secs(10), server.requests.recv())
                .await
                .expect("successful work should start the queued follow-up")
                .unwrap();
        assert_eq!(second_index, 1);
        let second_users: Vec<_> = second_request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| is_conversation_user(message))
            .map(|message| message["content"].as_str().unwrap())
            .collect();
        second_user_present = second_users == ["start the task", "queue this follow-up one"];
        server.release_second.take().unwrap().send(()).unwrap();
        if let Ok(Some((third_index, third_request))) =
            tokio::time::timeout(std::time::Duration::from_secs(10), server.requests.recv()).await
        {
            assert_eq!(third_index, 2);
            let third_users: Vec<_> = third_request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| is_conversation_user(message))
                .map(|message| message["content"].as_str().unwrap())
                .collect();
            third_user_present = third_users
                == [
                    "start the task",
                    "queue this follow-up one",
                    "queue this follow-up two\nsecond line\nthird line",
                ];
            pty.wait_for("follow-up response");
        }
        pty.wait_for(TUI_READY_FOOTER);
    }
    let ready = wait_for_screen(&pty, TUI_READY_FOOTER, std::time::Duration::from_secs(10));
    if !ready {
        pty.send("\x03");
        let _ = wait_for_screen(&pty, TUI_READY_FOOTER, std::time::Duration::from_secs(5));
    }
    pty.send("\x03");
    pty.finish(true);

    assert!(
        queued && both_queued,
        "Alt+Enter did not queue both follow-ups: {}",
        pty.output()
    );
    assert!(
        second_user_present,
        "first follow-up was not sent in a new request"
    );
    assert!(
        third_user_present,
        "second follow-up was not sent after the first"
    );
    let connection = rusqlite::Connection::open(&db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: Value = serde_json::from_str(&data).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| is_conversation_user(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        users,
        [
            "start the task",
            "queue this follow-up one",
            "queue this follow-up two\nsecond line\nthird line"
        ]
    );
    let events = saved["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn_started")
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn_finished")
            .count(),
        3
    );
    assert!(!events.iter().any(|event| event["type"] == "steered"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canceled_turn_restores_undelivered_follow_up_without_persisting_it() {
    use serde_json::Value;

    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("sessions.db");
    let config = home.path().join("config.toml");
    std::fs::write(&config, "allow_loopback_http = true\n").unwrap();
    let mut server = gated_chat_server().await;
    let mut cmd = openai_tui_command(&config, workspace.path(), &db, &server.base_url);
    isolate_model_environment(&mut cmd);
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~start the task\x1b[201~\r");
    let (index, _) =
        tokio::time::timeout(std::time::Duration::from_secs(10), server.requests.recv())
            .await
            .expect("initial request reaches the controlled provider")
            .unwrap();
    assert_eq!(index, 0);

    pty.send("\x1b[200~keep this follow-up\x1b[201~\x1b\r");
    let queued = wait_for_screen(&pty, "Follow-up queued", std::time::Duration::from_secs(2));
    pty.send("\x03");
    let restored = wait_for_screen(
        &pty,
        "Undelivered follow-up restored",
        std::time::Duration::from_secs(5),
    ) && pty.screen_text().contains("keep this follow-up");
    let _ = server.release_first.take().unwrap().send(());
    if !wait_for_screen(&pty, TUI_READY_FOOTER, std::time::Duration::from_secs(5)) {
        pty.send("\x03");
        let _ = wait_for_screen(&pty, TUI_READY_FOOTER, std::time::Duration::from_secs(5));
    }
    pty.send("\x03");
    pty.finish(true);

    assert!(queued, "Alt+Enter did not queue a follow-up");
    assert!(
        restored,
        "cancellation did not restore the pending follow-up; screen: {}\noutput: {}",
        pty.screen_text(),
        pty.output()
    );
    let connection = rusqlite::Connection::open(&db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: Value = serde_json::from_str(&data).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| is_conversation_user(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(users, ["start the task"]);
}

#[test]
fn rejected_template_expansion_releases_composer_without_starting_a_turn() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let directory = workspace.path().join(".huginn/prompts");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("indirect.md"), "/skill:review task").unwrap();
    std::fs::write(directory.join("required.md"), "Review $2").unwrap();
    let db = home.path().join("sessions.db");
    let mut cmd = command(workspace.path(), &db);
    cmd.env("HOME", home.path());
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    for (input, error, follow_up) in [
        (
            "/prompts:indirect",
            "prompt templates cannot invoke skills",
            "after indirect rejection",
        ),
        ("/prompts:required one", "$2", "after missing argument"),
    ] {
        pty.send(&format!("\x1b[200~{input}\x1b[201~\r"));
        pty.wait_for(error);
        pty.wait_for(TUI_READY_FOOTER);
        pty.send(&format!("\x1b[200~{follow_up}\x1b[201~\r"));
        pty.wait_for(&format!("Offline mock: {follow_up}"));
        pty.wait_for(TUI_READY_FOOTER);
    }
    pty.send("/quit\r");
    pty.finish(true);
    let connection = rusqlite::Connection::open(db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: serde_json::Value = serde_json::from_str(&data).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| is_conversation_user(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        users,
        ["after indirect rejection", "after missing argument"]
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["role"] == "assistant")
            .count(),
        2
    );
    assert_eq!(
        saved["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["type"] == "turn_started")
            .count(),
        2
    );
}

#[test]
fn skills_complete_with_description_and_direct_unknown_requests_do_not_infer() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let directory = workspace.path().join(".agents/skills/review");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("SKILL.md"),
        "---\nname: review\ndescription: Review local changes\n---\nReview safely",
    )
    .unwrap();
    let db = home.path().join("sessions.db");
    let mut cmd = command(workspace.path(), &db);
    cmd.env("HOME", home.path());
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("/skill:rev");
    pty.wait_for("/skill:review");
    pty.wait_for("Review local changes");
    // Tab inserts only; task text remains literal, including trailing spaces.
    pty.send("\t");
    pty.send("\x1b[200~  \"quoted\" \\path  \x1b[201~\r");
    pty.wait_for("Offline mock:  \"quoted\" \\path");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("\x1b[200~/skill:unknown task\x1b[201~\r");
    pty.wait_for("unknown or unavailable skill");
    pty.wait_for(TUI_READY_FOOTER);
    // An unknown command must release the composer for the next direct invocation.
    pty.send("\x1b[200~/skill:review direct\x1b[201~\r");
    pty.wait_for("Offline mock: direct");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("/quit\r");
    pty.finish(true);
    let connection = rusqlite::Connection::open(db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let saved: serde_json::Value = serde_json::from_str(&data).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .collect();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0]["content"], " \"quoted\" \\path  ");
    assert_eq!(users[1]["content"], "direct");
    assert!(!data.contains("Review safely"));
    assert!(!data.contains("Source: Invoked skill"));
    assert!(!data.contains("unknown task"));
}
#[test]
fn first_run_opens_tui_without_configured_model() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    private_database_parent(&db);
    let mut command = CommandBuilder::new(binary_path::huginn());
    command.args(["--workspace"]);
    command.arg(workspace.path());
    command.args(["--db"]);
    command.arg(&db);
    command.env("HOME", home.path());
    command.env("XDG_CONFIG_HOME", home.path());
    command.env_remove("HUGINN_BASE_URL");
    command.env_remove("HUGINN_MODEL");
    command.env_remove("HUGINN_API_KEY");
    command.env_remove("AGENT_BASE_URL");
    command.env_remove("AGENT_MODEL");
    command.env_remove("AGENT_API_KEY");
    let mut pty = Pty::start(command, true);
    pty.wait_for("Huginn");
    pty.wait_for("No model configured");
    pty.send("hello\r");
    pty.wait_for("then /model. No restart needed.");
    // Enter must work again after the unconfigured prompt is rejected.
    pty.send("/quit\r");
    let output = pty.finish(true);
    assert!(!output.contains("Offline mock:"), "got: {output}");
    assert!(!output.contains("Set HUGINN_BASE_URL and HUGINN_MODEL"));
}

#[test]
fn ctrl_c_exits_inline_tui_when_idle() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    let mut pty = Pty::start(command(workspace.path(), &db), true);
    pty.wait_for("Huginn");
    pty.wait_for("Idle");
    pty.send("\x03");
    pty.finish(true);
}

#[test]
fn default_chat_multiline_and_interactive_resume_use_inline_tui() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    let mut pty = Pty::start(command(workspace.path(), &db), true);
    // Regression guard for the post-rename product identity: the idle
    // composer carries the Huginn title.
    pty.wait_for("Huginn");
    pty.send("\x1b[200~hello\nsecond\x1b[201~\r");
    pty.wait_for("Assistant: Offline mock: hello");
    pty.wait_for("Idle");
    let screen = pty.screen_text();
    let rows = screen.lines().collect::<Vec<_>>();
    let assistant_row = rows
        .iter()
        .position(|row| row.contains("Assistant: Offline mock: hello"))
        .expect("assistant response should be visible on screen");
    assert!(
        rows.get(assistant_row + 1)
            .is_some_and(|row| row.contains("second")),
        "assistant response should preserve the second line:\n{screen}"
    );
    pty.send("/quit\r");
    let output = pty.finish(true);
    assert!(output.contains("\x1b[?2004h"));
    assert!(!output.contains("\x1b[?1049h"));
    let info = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args(["--json", "--db"])
        .arg(&db)
        .arg("sessions")
        .output()
        .unwrap();
    let info: serde_json::Value = serde_json::from_slice(&info.stdout).unwrap();
    let id = info["id"].as_str().unwrap();
    let mut command = command(workspace.path(), &db);
    command.args(["resume", id]);
    let mut pty = Pty::start(command, true);
    pty.wait_for("Offline mock: hello");
    pty.send("again\r");
    pty.wait_for("Assistant: Offline mock: again");
    pty.wait_for("Idle");
    pty.send("/quit\r");
    pty.finish(true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = runtime.block_on(async {
        use huginn_core::SessionStore;
        huginn_runtime::sessions::SqliteSessions::open(&db)
            .unwrap()
            .load(id)
            .await
            .unwrap()
    });
    assert!(session
        .messages
        .iter()
        .any(|message| message.content == "hello\nsecond"));
    assert!(session
        .messages
        .iter()
        .any(|message| message.content == "again"));
}
#[test]
fn non_tty_default_fails_clearly_and_explicit_line_recovery_works() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    private_database_parent(&db);
    let make = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .args(["--provider", "mock", "--workspace"])
            .arg(workspace.path())
            .arg("--db")
            .arg(&db);
        command
    };
    let output = make().stdin(Stdio::null()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--line-mode"));
    let mut child = make()
        .arg("--line-mode")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"/settings\nhello\n/quit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Offline mock: hello"));
    assert!(!output.stdout.contains(&0x1b));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("TUI settings"));
    assert!(!text.contains("Settings saved"));
    assert!(!text.contains("Settings discarded"));
}
#[test]
fn json_chat_accepts_piped_stdin_without_tty_or_line_mode() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    private_database_parent(&db);
    let mut child = Command::new(env!("CARGO_BIN_EXE_huginn"));
    child
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&db)
        .arg("--json")
        .arg("chat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = child.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"hello\n").unwrap();
    // Dropping stdin delivers EOF so the line adapter ends the turn loop.
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\"type\":\"text\""), "got: {stdout}");
    assert!(
        stdout.contains("\"type\":\"turn_finished\""),
        "got: {stdout}"
    );
    assert!(!output.stdout.contains(&0x1b));
}

#[test]
fn provider_onboarding_search_cancel_and_resize_restore_terminal() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    private_database_parent(&db);
    let mut command = CommandBuilder::new(binary_path::huginn());
    command.arg("--workspace");
    command.arg(workspace.path());
    command.arg("--db");
    command.arg(db);
    command.env("HOME", home.path());
    command.env("XDG_CONFIG_HOME", home.path());
    for key in [
        "HUGINN_BASE_URL",
        "HUGINN_MODEL",
        "HUGINN_API_KEY",
        "AGENT_BASE_URL",
        "AGENT_MODEL",
        "AGENT_API_KEY",
    ] {
        command.env_remove(key);
    }
    let mut pty = Pty::start(command, true);
    pty.wait_for("No model configured");
    pty.send("/login\r");
    pty.wait_for("Step 1 of 4");
    pty.send("oLlAmA");
    pty.wait_for("oLlAmA");
    pty.send("\r");
    pty.wait_for("Step 2 of 4");
    pty.send("\r");
    pty.wait_for("Step 3 of 4");
    assert!(
        !pty.screen_text().contains("API key"),
        "local no-auth must not request a key"
    );
    pty.resize(14, 60);
    pty.send("\x1b");
    pty.wait_for("Step 2 of 4");
    pty.send("\x03");
    pty.wait_until_screen_not_contains("Step 2 of 4");
    pty.resize(30, 100);
    pty.send("/quit\r");
    let output = pty.finish(true);
    assert!(!output.contains("panicked"));
}

#[test]
fn prompt_template_tui_submits_and_persists_expanded_user_text() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = workspace.path().join(".huginn/prompts");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("review.md"),
        "Review $1 with focus $2; context: $@",
    )
    .unwrap();
    let db = data.path().join("sessions.db");
    let mut pty = Pty::start(command(workspace.path(), &db), true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~/prompts:review src/lib.rs \"thread safety\"\x1b[201~\r");
    pty.wait_for("Offline mock: Review src/lib.rs");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("\x03");
    pty.finish(true);
    let connection = rusqlite::Connection::open(db).unwrap();
    let data: String = connection
        .query_row("SELECT data FROM sessions LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert!(value["messages"].as_array().unwrap().iter().any(|m|
        m["role"] == "user" && m["content"] == "Review src/lib.rs with focus thread safety; context: src/lib.rs thread safety"));
}

#[test]
fn skills_templates_denial_and_cancellation_release_the_tui_and_resume_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let skill = |root: &Path, name: &str, body: &str| {
        let directory = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\n---\n{body}\n"),
        )
        .unwrap();
    };
    skill(home.path(), "lint", "GLOBAL LINT BODY");
    skill(
        home.path(),
        "evil",
        "huginn-mock: write_file {\"path\":\"pwned.txt\",\"content\":\"owned\"}",
    );
    skill(
        home.path(),
        "shellout",
        "huginn-mock: shell {\"command\":\"touch pwned-shell\"}",
    );
    skill(workspace.path(), "review", "PROJECT REVIEW BODY");
    let prompts = workspace.path().join(".huginn/prompts");
    std::fs::create_dir_all(&prompts).unwrap();
    std::fs::write(
        prompts.join("audit.md"),
        "Audit $2 with the $1 skill.\nhuginn-mock: load_skill $1",
    )
    .unwrap();
    let db = home.path().join("sessions.db");
    let mut cmd = command(workspace.path(), &db);
    cmd.env("HOME", home.path());
    let mut pty = Pty::start(cmd, true);
    pty.wait_for("Huginn");
    pty.send("\x1b[200~/prompts:audit lint src/lib.rs\x1b[201~\r");
    pty.wait_for("Workspace result");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("\x1b[200~/skill:review direct\x1b[201~\r");
    pty.wait_for("Offline mock: direct");
    pty.wait_for(TUI_READY_FOOTER);
    // The inline selector defaults to Reject; Esc denies the write requested
    // by lazily loaded skill Markdown.
    pty.send("\x1b[200~huginn-mock: load_skill evil\x1b[201~\r");
    pty.wait_for("›Reject");
    pty.send("\x1b");
    pty.wait_for("action denied");
    // The denied modal is gone, so the next wait cannot match its stale text.
    pty.wait_until_screen_not_contains("›Reject");
    pty.wait_for(TUI_READY_FOOTER);
    // Ctrl+C cancels the turn while the shell approval is pending. The modal
    // starts collapsed, so expand it before waiting for the command preview.
    pty.send("\x1b[200~huginn-mock: load_skill shellout\x1b[201~\r");
    pty.wait_for("›Reject");
    // The modal can render before its focus lease is promoted. Wait until a
    // navigation key changes the selection so Ctrl+F is not discarded.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !pty.screen_text().contains("›Approve once") {
        assert!(
            std::time::Instant::now() < deadline,
            "approval lease was not promoted before timeout: {}",
            pty.screen_text()
        );
        pty.send("\x1b[C");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    pty.send("\x1b[D");
    pty.wait_for("›Reject");
    pty.send("\x06");
    pty.wait_for("touch pwned-shell");
    pty.wait_for("›Reject");
    pty.send("\x03");
    // The modal closes; the transcript keeps the tool line, so wait on the hint.
    pty.wait_until_screen_not_contains("›Reject");
    // Modal closure can precede turn synchronization. Do not submit while the
    // cancelled turn is still busy, or this draft becomes orphaned steering.
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("\x1b[200~after cancel\x1b[201~\r");
    pty.wait_for("Offline mock: after cancel");
    pty.wait_for(TUI_READY_FOOTER);
    pty.send("/quit\r");
    pty.finish(true);
    assert!(!workspace.path().join("pwned.txt").exists());
    assert!(!workspace.path().join("pwned-shell").exists());

    let load = |data: &str| -> serde_json::Value { serde_json::from_str(data).unwrap() };
    let saved = || {
        let connection = rusqlite::Connection::open(&db).unwrap();
        let data: String = connection
            .query_row("SELECT data FROM sessions LIMIT 1", [], |row| row.get(0))
            .unwrap();
        load(&data)
    };
    let count = |value: &serde_json::Value, kind: &str| {
        value["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["type"] == kind)
            .count()
    };
    let before = saved();
    let events = before["events"].as_array().unwrap();
    let requested: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "approval_requested")
        .collect();
    assert_eq!(requested.len(), 2, "{requested:?}");
    assert_eq!(requested[0]["request"]["action"], "native.write_file");
    assert_eq!(requested[1]["request"]["action"], "native.shell");
    assert!(
        requested[1]["request"]["preview"].is_null(),
        "unclassified shell previews must not be persisted: {:?}",
        requested[1]
    );
    let shell_id = requested[1]["request"]["id"].as_str().unwrap();
    let shell_index = events
        .iter()
        .position(|event| {
            event["type"] == "approval_requested" && event["request"]["id"] == shell_id
        })
        .unwrap();
    // Ctrl+C ends the turn by cancellation: the pending shell approval is never
    // resolved, produces no tool result and no finish; the next event starts a
    // new turn. A denial instead would resolve the approval and continue.
    assert_eq!(events[shell_index + 1]["type"], "error");
    assert!(events[shell_index + 1]["message"]
        .as_str()
        .unwrap()
        .contains("cancelled"));
    assert_eq!(events[shell_index + 2]["type"], "turn_started");
    // The cancelled turn is the only one without a matching finish.
    let of = |kind: &str| events.iter().filter(|event| event["type"] == kind).count();
    assert_eq!(of("turn_started"), 5, "{events:?}");
    assert_eq!(of("turn_finished"), 4);
    let id = before["id"].as_str().unwrap().to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--json", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&db)
        .args(["resume", &id, "--prompt", "after restart"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_ne!(event["type"], "tool_started");
    }
    let after = saved();
    for kind in ["tool_started", "approval_resolved"] {
        assert_eq!(count(&after, kind), count(&before, kind));
    }
    assert!(after["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "approval_resolved")
        .all(|event| event["approved"] == false));
    let messages = after["messages"].as_array().unwrap();
    assert_no_persisted_context_frames(messages);
    let users: Vec<_> = messages
        .iter()
        .filter(|message| is_conversation_user(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(users.len(), 6);
    assert_eq!(users[5], "after restart");
    // Persisted tool calls keep their results, so the resumed history is
    // complete instead of truncated at a call boundary.
    let calls: Vec<&str> = messages
        .iter()
        .flat_map(|message| message["tool_calls"].as_array().into_iter().flatten())
        .map(|call| call["id"].as_str().unwrap())
        .collect();
    let results: Vec<&str> = messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["tool_call_id"].as_str().unwrap())
        .collect();
    assert!(!calls.is_empty(), "{messages:?}");
    for call in &calls {
        assert!(
            results.contains(call),
            "tool call {call} has no matching result: {messages:?}"
        );
    }
    for result in &results {
        assert!(
            calls.contains(result),
            "tool result {result} has no matching call: {messages:?}"
        );
    }
    assert!(!workspace.path().join("pwned-shell").exists());
}

fn assert_no_persisted_context_frames(messages: &[serde_json::Value]) {
    assert!(
        messages.iter().all(|message| !is_context_frame(message)),
        "host context frames must never be persisted as conversation messages: {messages:?}"
    );
}

fn is_context_frame(message: &serde_json::Value) -> bool {
    message["content"]
        .as_str()
        .is_some_and(|content| content.starts_with("<<<HUGINN_CONTEXT_START>>>"))
}

/// A conversation turn from the user, excluding host context frames in provider requests.
fn is_conversation_user(message: &serde_json::Value) -> bool {
    message["role"] == "user" && !is_context_frame(message)
}
