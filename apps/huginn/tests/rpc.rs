#[cfg(unix)]
use huginn_runtime::sessions::SqliteSessions;
#[cfg(unix)]
use rusqlite::{Connection, TransactionBehavior};
#[cfg(unix)]
use std::{path::Path, process::Stdio};
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[cfg(unix)]
fn make_db_parent_private(db: &Path) {
    let parent = db.parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_does_not_acknowledge_a_session_before_persisting_it() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("sessions.db");
    make_db_parent_private(&db);
    SqliteSessions::open(&db).unwrap();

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
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    input
        .write_all(b"{\"id\":1,\"command\":\"unknown\"}\n")
        .await
        .unwrap();
    input.flush().await.unwrap();

    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut line),
    )
    .await
    .expect("RPC should respond after startup")
    .unwrap();
    let response: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(response["id"], 1);
    assert_eq!(response["error"]["code"], "unknown_command");

    let mut lock_connection = Connection::open(&db).unwrap();
    let transaction = lock_connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    input
        .write_all(b"{\"id\":2,\"command\":\"prompt\",\"prompt\":\"persist me\"}\n")
        .await
        .unwrap();
    input.flush().await.unwrap();
    line.clear();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            reader.read_line(&mut line)
        )
        .await
        .is_err(),
        "RPC acknowledged the session before the database accepted it: {line}"
    );

    transaction.rollback().unwrap();
    drop(lock_connection);
    line.clear();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut line),
    )
    .await
    .expect("RPC should acknowledge after the session is persisted")
    .unwrap();
    let response: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(response["type"], "response");
    assert_eq!(response["id"], 2);
    let session_id = response["session_id"].as_str().unwrap();
    let connection = Connection::open(&db).unwrap();
    let persisted_sessions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(persisted_sessions, 1);
    drop(connection);

    input
        .write_all(b"{\"id\":3,\"command\":\"close\"}\n")
        .await
        .unwrap();
    input.flush().await.unwrap();
    drop(input);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_exits_after_output_failure_while_waiting_for_the_next_request() {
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
    drop(child.stdout.take().unwrap());

    input
        .write_all(b"{\"id\":1,\"command\":\"unknown\"}\n")
        .await
        .unwrap();
    input.flush().await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
        .await
        .expect("RPC should observe the broken output pipe while idle")
        .unwrap();

    assert!(!status.success());
}
