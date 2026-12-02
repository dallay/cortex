#![cfg(feature = "experimental-wasm")]

use serde_json::Value;
use std::process::{Command, Stdio};

#[path = "support/session_storage.rs"]
mod session_storage;
#[path = "../../../crates/huginn/runtime/tests/support/wasm_component.rs"]
mod wasm_component;

fn component_command(
    home: &std::path::Path,
    workspace: &std::path::Path,
    db: &std::path::Path,
    component: &std::path::Path,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_huginn"));
    command
        .env("HOME", home)
        .args(["--provider", "mock", "--json", "--workspace"])
        .arg(workspace)
        .arg("--db")
        .arg(db)
        .arg("--experimental-wasm-tool")
        .arg(component);
    command
}

fn assert_tool_result(output: &std::process::Output, expected: &str) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = events
        .iter()
        .find(|event| event["type"] == "tool_finished")
        .expect("external tool result");
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["output"], expected);
    assert!(!events
        .iter()
        .any(|event| event["type"] == "approval_requested"));
}

#[test]
fn explicit_wasm_tool_load_failure_precedes_interactive_startup() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(home.path().join("sessions.db"))
        .args(["--experimental-wasm-tool", "missing.component.wasm", "chat"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to load selected WASM tool component"),
        "component loading must fail before interactive terminal setup: {stderr}"
    );
}

#[test]
fn external_tool_loading_rejects_an_importing_component_before_interaction() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let component = wasm_component::component();
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(home.path().join("sessions.db"))
        .arg("--experimental-wasm-tool")
        .arg(component)
        .arg("chat")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot import host interfaces"), "{stderr}");
    assert!(
        !stderr.contains("interactive mode needs a terminal"),
        "{stderr}"
    );
}

#[test]
fn duplicate_names_across_selected_components_fail_before_interaction() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let component = wasm_component::tool_component();
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(home.path().join("sessions.db"))
        .arg("--experimental-wasm-tool")
        .arg(&component)
        .arg("--experimental-wasm-tool")
        .arg(component)
        .arg("chat")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("name collision"), "{stderr}");
    assert!(
        !stderr.contains("interactive mode needs a terminal"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn selected_component_tools_are_available_in_chat_run_and_resume() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let database = home.path().join("sessions.db");
    session_storage::make_db_parent_private(&database);
    let component = wasm_component::tool_component();

    let mut run = component_command(home.path(), workspace.path(), &database, &component);
    run.args(["run", r#"huginn-mock: uppercase {"value":"first"}"#]);
    let run = run.output().unwrap();
    assert_tool_result(&run, "FIRST");

    let mut sessions = Command::new(env!("CARGO_BIN_EXE_huginn"));
    sessions
        .env("HOME", home.path())
        .args(["--provider", "mock", "--json", "--workspace"])
        .arg(workspace.path())
        .arg("--db")
        .arg(&database)
        .arg("sessions");
    let sessions: Value = serde_json::from_slice(&sessions.output().unwrap().stdout).unwrap();
    let session_id = sessions["id"].as_str().unwrap();

    let mut resume = component_command(home.path(), workspace.path(), &database, &component);
    resume.args([
        "resume",
        session_id,
        "--prompt",
        r#"huginn-mock: echo {"value":"resumed"}"#,
    ]);
    let resume = resume.output().unwrap();
    assert_tool_result(&resume, "resumed");

    let mut chat = component_command(home.path(), workspace.path(), &database, &component);
    chat.args(["--line-mode", "chat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut chat = chat.spawn().unwrap();
    std::io::Write::write_all(
        &mut chat.stdin.take().unwrap(),
        b"huginn-mock: uppercase {\"value\":\"chat\"}\n/quit\n",
    )
    .unwrap();
    let chat = chat.wait_with_output().unwrap();
    assert_tool_result(&chat, "CHAT");
}
