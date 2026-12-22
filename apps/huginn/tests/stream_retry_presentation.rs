//! A retryable mid-stream failure must not present the same assistant text twice.
//!
//! The TUI owns a screen buffer and rolls the partial answer back. A plain sink cannot
//! unprint bytes, so the loop's plain presentation holds each attempt's text until that
//! attempt survives. This drives the real binary against a provider that truncates the
//! first attempt after one delta and completes the retry.

#![cfg(unix)]

use huginn_core::connections::*;
use std::{
    io,
    os::unix::fs::PermissionsExt,
    process::{Output, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::process::Command;

const PARTIAL: &str = "HALF-ANSWER";
const COMPLETE: &str = "complete-answer";

fn command(root: &std::path::Path) -> Command {
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
        .expect("temporary session database directory must be private");
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .arg("--config")
        .arg(root.join("config.toml"))
        .arg("--workspace")
        .arg(root)
        .arg("--db")
        .arg(root.join("sessions.db"));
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
    command
}

async fn seed(root: &std::path::Path, endpoint: String) {
    std::fs::write(root.join("config.toml"), "").unwrap();
    let store =
        huginn_runtime::connections::SqliteConnections::open(&root.join("sessions.providers.db"))
            .unwrap();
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
                provider: "ollama".into(),
                endpoint: Some(endpoint),
                model: "test-candidate".into(),
                requires_secret: false,
                allow_loopback_http: true,
                reasoning_effort: None,
            },
            mode: SecretMode::Secure,
            secret: None,
        },
    );
    store.save(0, &metadata).await.unwrap();
}

/// Serves the provider surface. The first inference request stops after one text delta
/// with neither a finish reason nor a terminator: the canonical truncated body.
async fn provider() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    use axum::{
        extract::State,
        response::{IntoResponse, Response},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;

    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let router = Router::new()
        .route(
            "/api/tags",
            get(|| async { Json(json!({"models":[{"name":"test-candidate"}]})) }),
        )
        .route(
            "/api/show",
            post(|| async { Json(json!({"capabilities":["completion", "tools"]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(|State(counter): State<Arc<AtomicUsize>>| async move {
                let attempt = counter.fetch_add(1, Ordering::SeqCst);
                let body = if attempt == 0 {
                    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{PARTIAL}\"}}}}]}}\n\n")
                } else {
                    format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{COMPLETE}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                    )
                };
                (
                    [("content-type", "text/event-stream")],
                    body,
                )
                    .into_response() as Response
            }),
        )
        .with_state(counter);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (endpoint, attempts, task)
}

async fn wait_output(child: &mut tokio::process::Child) -> io::Result<Output> {
    use tokio::io::AsyncReadExt;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let completed = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(
            child.wait(),
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err)
        )
    })
    .await;
    match completed {
        Ok(result) => {
            let (status, _, _) = result?;
            Ok(Output {
                status,
                stdout: out,
                stderr: err,
            })
        }
        Err(_) => {
            child.start_kill()?;
            child.wait().await?;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "huginn subprocess timed out; killed and reaped",
            ))
        }
    }
}

async fn run(root: &std::path::Path, endpoint: String) -> Output {
    seed(root, endpoint).await;
    let mut child = command(root)
        .args(["run", "hello"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_output(&mut child).await.unwrap()
}

#[tokio::test]
async fn a_truncated_attempt_is_recovered_without_printing_its_partial_answer() {
    let root = tempfile::tempdir().unwrap();
    let (endpoint, attempts, server) = provider().await;

    let output = run(root.path(), endpoint).await;
    server.abort();

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "the retry must recover the turn: {stderr}"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "the truncated attempt must be repeated exactly once"
    );
    assert!(
        !stdout.contains(PARTIAL),
        "the discarded attempt reached the terminal: {stdout:?}"
    );
    assert_eq!(
        stdout.matches(COMPLETE).count(),
        1,
        "the recovered answer must be presented exactly once: {stdout:?}"
    );
    assert!(
        stderr.contains("discarded") && stderr.contains("attempt 1"),
        "the discarded partial answer must be explained: {stderr:?}"
    );
}
