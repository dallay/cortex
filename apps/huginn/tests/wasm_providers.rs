use huginn_core::connections::{ConnectionRecord, ConnectionSettings, ConnectionStore, SecretMode};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    path::Path,
    process::{Command, Stdio},
};

#[cfg(feature = "experimental-wasm")]
#[path = "../../../crates/huginn/runtime/tests/support/wasm_component.rs"]
mod wasm_component;
#[cfg(feature = "experimental-wasm")]
use huginn_core::SessionStore;

async fn seed_selected_provider(root: &Path, endpoint: String) {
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
                provider: "fixture-provider".into(),
                endpoint: Some(endpoint),
                model: "fixture-model".into(),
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

fn private_data_directory() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[cfg(feature = "experimental-wasm")]
#[test]
fn provider_component_is_loaded_before_chat_run_and_resume_interaction() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let data = private_data_directory();
    let database = data.path().join("sessions.db");

    for command in [
        vec!["chat"],
        vec!["run", "prompt"],
        vec!["resume", "missing-session", "--prompt", "prompt"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
            .env("HOME", home.path())
            .args(["--workspace"])
            .arg(workspace.path())
            .args(["--db"])
            .arg(&database)
            .args([
                "--experimental-wasm-provider",
                "missing-provider.component.wasm",
            ])
            .args(command)
            .output()
            .unwrap();

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "unexpected success: {stderr}");
        assert!(
            stderr.contains("failed to load selected WASM provider component"),
            "provider loading must precede command interaction: {stderr}"
        );
        assert!(
            !stderr.contains("interactive mode needs a terminal"),
            "{stderr}"
        );
        assert!(
            !database.exists(),
            "invalid providers must fail before opening sessions"
        );
    }
}

#[cfg(feature = "experimental-wasm")]
#[test]
fn provider_cli_help_discloses_guest_visible_conversation_data() {
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .arg("--help")
        .output()
        .unwrap();

    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("--experimental-wasm-provider"), "{help}");
    let normalized_help = help
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    for disclosed_data in [
        "conversation messages",
        "images",
        "tool definitions and results",
        "provider responses",
        "endpoint",
        "credentials",
        "workspace path",
        "authorization state",
        "host capabilities",
    ] {
        assert!(
            normalized_help.contains(disclosed_data),
            "CLI help must disclose guest-visible {disclosed_data}: {help}"
        );
    }
    assert!(
        normalized_help.contains("do not receive"),
        "CLI help must say which data the guest does not receive: {help}"
    );
}

#[cfg(not(feature = "experimental-wasm"))]
#[test]
fn provider_component_option_is_unavailable_without_experimental_feature() {
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args([
            "--experimental-wasm-provider",
            "provider.component.wasm",
            "chat",
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unexpected argument"), "{stderr}");
    assert!(stderr.contains("--experimental-wasm-provider"), "{stderr}");
}

#[cfg(feature = "experimental-wasm")]
#[test]
fn provider_component_option_is_rejected_for_auth_login_before_loading() {
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .args([
            "--experimental-wasm-provider",
            "missing-provider.component.wasm",
            "auth",
            "login",
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--experimental-wasm-provider is available only for chat, run, resume or rpc"),
        "the unsupported command must be rejected before attempting to load the missing component: {stderr}"
    );
    assert!(
        !stderr.contains("failed to load selected WASM provider component"),
        "the component must not be loaded for auth login: {stderr}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn persisted_external_provider_is_not_loaded_without_explicit_component() {
    let root = tempfile::tempdir().unwrap();
    let data = private_data_directory();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    seed_selected_provider(data.path(), endpoint).await;

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"))
        .stdin(Stdio::null())
        .env("HOME", root.path())
        .args(["--workspace"])
        .arg(&workspace)
        .args(["--db"])
        .arg(data.path().join("sessions.db"))
        .args(["--json", "run", "prompt"])
        .output()
        .await
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("persisted provider component is not loaded"),
        "{stderr}"
    );
    assert!(
        stderr.contains("--experimental-wasm-provider <path>"),
        "{stderr}"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "an unavailable persisted provider must not receive inference"
    );
}

#[cfg(feature = "experimental-wasm")]
#[cfg(unix)]
#[tokio::test]
async fn explicit_component_restores_persisted_provider_for_run_and_resume() {
    use axum::{routing::post, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let root = tempfile::tempdir().unwrap();
    let data = private_data_directory();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(root.path().join("config.toml"), "timeout_secs = 30\n").unwrap();

    let requests = Arc::new(AtomicUsize::new(0));
    let capture = requests.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let capture = capture.clone();
            async move {
                capture.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"chunk\":true}\n\n",
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    seed_selected_provider(data.path(), endpoint).await;
    let component = wasm_component::provider_component_variant("stream-basic");
    let database = data.path().join("sessions.db");
    let common = || {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"));
        command
            .stdin(Stdio::null())
            .env("HOME", root.path())
            .args(["--config"])
            .arg(root.path().join("config.toml"))
            .args(["--workspace"])
            .arg(&workspace)
            .args(["--db"])
            .arg(&database)
            .args(["--experimental-wasm-provider"])
            .arg(&component)
            .arg("--json");
        command
    };

    let run = common().args(["run", "hello"]).output().await.unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("fixture response"));

    let session_store = huginn_runtime::sessions::SqliteSessions::open(&database).unwrap();
    let session = huginn_core::Session::new(workspace.canonicalize().unwrap());
    session_store.create(&session).await.unwrap();
    let resumed = common()
        .args(["resume", &session.id, "--prompt", "continue"])
        .output()
        .await
        .unwrap();
    server.abort();

    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("fixture response"));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "experimental-wasm")]
#[cfg(unix)]
#[tokio::test]
async fn explicit_static_configuration_wins_over_persisted_external_provider() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir().unwrap();
    let data = private_data_directory();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "allow_loopback_http = true\n",
    )
    .unwrap();
    let dynamic_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    dynamic_listener.set_nonblocking(true).unwrap();
    seed_selected_provider(
        data.path(),
        format!("http://{}", dynamic_listener.local_addr().unwrap()),
    )
    .await;

    let requests = Arc::new(Mutex::new(Vec::<(Option<String>, Value)>::new()));
    let capture = requests.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let capture = capture.clone();
            async move {
                capture.lock().unwrap().push((
                    headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                    body,
                ));
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"choices\":[{\"delta\":{\"content\":\"static response\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let static_endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let component = wasm_component::provider_component_variant("stream-basic");

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_huginn"))
        .stdin(Stdio::null())
        .env("HOME", root.path())
        .env("HUGINN_API_KEY", "static-test-key")
        .env_remove("HUGINN_BASE_URL")
        .env_remove("HUGINN_MODEL")
        .args(["--config"])
        .arg(root.path().join("config.toml"))
        .args(["--workspace"])
        .arg(&workspace)
        .args(["--db"])
        .arg(data.path().join("sessions.db"))
        .args(["--provider", "openai", "--base-url"])
        .arg(&static_endpoint)
        .args(["--model", "static-model", "--experimental-wasm-provider"])
        .arg(&component)
        .args(["--json", "run", "prompt"])
        .output()
        .await
        .unwrap();
    server.abort();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("static response"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].0.as_deref(), Some("Bearer static-test-key"));
    assert_eq!(captured[0].1["model"], "static-model");
    drop(captured);
    assert_eq!(
        dynamic_listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "persisted external selection must not override explicit static configuration"
    );
}
