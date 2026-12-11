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
            "--experimental-wasm-tool is available only for chat, run or resume",
        ),
        (
            "--experimental-wasm-tool-hook",
            "--experimental-wasm-tool-hook is available only for chat, run or resume",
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
