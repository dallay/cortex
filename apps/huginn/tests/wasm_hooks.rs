#![cfg(feature = "experimental-wasm")]

use serde_json::{json, Value};
use std::process::Command;

#[path = "support/session_storage.rs"]
mod session_storage;
#[path = "../../../crates/huginn/runtime/tests/support/wasm_component.rs"]
mod wasm_component;

#[test]
fn invalid_selected_hook_fails_before_interactive_startup() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let database = home.path().join("sessions.db");
    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&database)
        .args([
            "--experimental-wasm-tool-hook",
            "missing.component.wasm",
            "chat",
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to load selected WASM tool hook component"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("interactive mode needs a terminal"),
        "{stderr}"
    );
    assert!(
        !database.exists(),
        "invalid components must fail before opening sessions"
    );
}

#[cfg(unix)]
#[test]
fn explicit_wasm_tool_hook_blocks_effect_before_approval() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("must-not-be-created");
    let database = home.path().join("sessions.db");
    session_storage::make_db_parent_private(&database);
    let component = wasm_component::hook_component();
    let prompt = format!(
        "huginn-mock: shell {}",
        json!({"command": format!("printf blocked > {}", marker.display())})
    );

    let output = Command::new(env!("CARGO_BIN_EXE_huginn"))
        .env("HOME", home.path())
        .args(["--provider", "mock", "--json", "--workspace"])
        .arg(workspace.path())
        .args(["--db"])
        .arg(&database)
        .args(["--experimental-wasm-tool-hook"])
        .arg(component)
        .args(["--allow", "native.shell", "run"])
        .arg(prompt)
        .output()
        .unwrap();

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
        .expect("the model's shell call must finish");
    assert_eq!(result["is_error"], true, "{result}");
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .contains("blocked by external WASM hook"),
        "{result}"
    );
    assert!(!events
        .iter()
        .any(|event| event["type"] == "approval_requested"));
    assert!(!marker.exists(), "a blocked tool must not execute");
}
