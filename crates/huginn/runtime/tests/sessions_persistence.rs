#[path = "support/session_storage.rs"]
mod session_storage;

use huginn_core::{ContextCheckpointLineage, Message, Role, Session, SessionStore};
use huginn_runtime::sessions::SqliteSessions;

fn private_tempdir() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temporary session directory");
    session_storage::make_db_parent_private(&directory.path().join("sessions.db"));
    directory
}

#[cfg(unix)]
#[tokio::test]
async fn reopened_store_recovers_all_events_beyond_the_ui_retention_limit() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let workspace = directory
        .path()
        .canonicalize()
        .expect("canonical workspace");
    let mut session = Session::new(workspace);
    for index in 0..300 {
        session.events.push(huginn_core::Event::Error {
            turn: huginn_core::TurnId::UNKNOWN,
            message: format!("event-{index}"),
        });
    }

    let store = SqliteSessions::open(&database).expect("open session store");
    store
        .save(&session)
        .await
        .expect("persist full event history");
    drop(store);

    let reopened = SqliteSessions::open(&database).expect("reopen session store");
    let recovered = reopened
        .load(&session.id)
        .await
        .expect("recover full session");
    assert_eq!(recovered.events.len(), 300);
    assert!(matches!(
        recovered.events.first(),
        Some(huginn_core::Event::Error { message, .. }) if message == "event-0"
    ));
    assert!(matches!(
        recovered.events.last(),
        Some(huginn_core::Event::Error { message, .. }) if message == "event-299"
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn approval_history_omits_sensitive_resources_and_previews_but_preserves_runtime_and_public_data(
) {
    use huginn_core::{ApprovalRequest, ApprovalResource, Event};

    let directory = private_tempdir();
    let sensitive_path = directory.path().join(".npmrc");
    let public_path = directory.path().join("folder\\name/README.md");
    let sensitive_preview = "--- a/.npmrc\n+sensitive-content-marker";
    let public_preview = "--- a/README.md\n+Public documentation";
    let mut session = Session::new(directory.path().to_path_buf());
    session.events = vec![
        Event::ApprovalRequested {
            step: huginn_core::StepId::UNKNOWN,
            request: ApprovalRequest {
                id: "sensitive".into(),
                action: "native.read".into(),
                preview: sensitive_preview.into(),
                resource: Some(ApprovalResource {
                    canonical_path: sensitive_path.clone(),
                    sensitive: true,
                    workspace_identity: None,
                }),
                provenance: None,
            },
        },
        Event::ApprovalRequested {
            step: huginn_core::StepId::UNKNOWN,
            request: ApprovalRequest {
                id: "public".into(),
                action: "native.read".into(),
                preview: public_preview.into(),
                resource: Some(ApprovalResource {
                    canonical_path: public_path.clone(),
                    sensitive: false,
                    workspace_identity: Some(huginn_core::WorkspaceIdentity { volume: 4, file: 9 }),
                }),
                provenance: None,
            },
        },
    ];

    let encoded_session = serde_json::to_string(&session).expect("serialize session history");
    let persisted_session: serde_json::Value =
        serde_json::from_str(&encoded_session).expect("parse persisted session history");
    assert!(
        !encoded_session.contains(sensitive_path.to_str().unwrap()),
        "sensitive canonical path must not appear in serialized session history"
    );
    assert!(
        !encoded_session.contains("sensitive-content-marker"),
        "sensitive preview contents must not appear in serialized session history"
    );
    assert!(!encoded_session.contains("--- a/.npmrc"));
    assert_eq!(
        persisted_session["events"][1]["request"]["resource"]["canonical_path"],
        serde_json::to_value(&public_path).expect("serialize public resource path")
    );
    assert_eq!(
        persisted_session["events"][1]["request"]["preview"],
        public_preview
    );
    assert!(persisted_session["events"][1]["request"]["resource"]
        .get("workspace_identity")
        .is_none());
    assert!(matches!(
        &session.events[0],
        Event::ApprovalRequested { request, .. }
            if request.preview == sensitive_preview
                && request.resource.as_ref().is_some_and(|resource|
                    resource.canonical_path == sensitive_path
                        && resource.sensitive)
    ));

    let database = directory.path().join("sessions.db");
    let store = SqliteSessions::open(&database).expect("open session store");
    store.save(&session).await.expect("persist session history");
    let recovered = store.load(&session.id).await.expect("load session history");
    assert!(matches!(
        &recovered.events[0],
        Event::ApprovalRequested { request, .. }
            if request.resource.is_none() && request.preview.is_empty()
    ));
    assert!(matches!(
        &recovered.events[1],
        Event::ApprovalRequested { request, .. }
            if request.preview == public_preview
                && request.resource.as_ref().is_some_and(|resource|
                    resource.canonical_path == public_path
                        && !resource.sensitive
                        && resource.workspace_identity.is_none())
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn legacy_approval_without_resource_retains_preview_in_memory_but_does_not_persist_it() {
    use huginn_core::{Event, StepId};

    let secret_preview = "legacy secret preview: legacy-history-marker";
    let legacy_event = serde_json::from_str::<Event>(&format!(
        r#"{{"type":"approval_requested","step":0,"request":{{"id":"legacy","action":"native.read","preview":{}}}}}"#,
        serde_json::to_string(secret_preview).unwrap()
    ))
        .expect("deserialize legacy approval event");

    assert!(matches!(
        &legacy_event,
        Event::ApprovalRequested { request, .. }
            if request.resource.is_none() && request.preview == secret_preview
    ));
    let directory = private_tempdir();
    let mut session = Session::new(directory.path().to_path_buf());
    session.events.push(legacy_event);
    let database = directory.path().join("sessions.db");
    let store = SqliteSessions::open(&database).expect("open session store");
    store.save(&session).await.expect("persist legacy session");
    let encoded_session = serde_json::to_string(&session).expect("serialize session history");
    let persisted_session: serde_json::Value =
        serde_json::from_str(&encoded_session).expect("parse persisted session history");
    assert!(
        persisted_session["events"][0]["request"]
            .get("preview")
            .is_none(),
        "an unclassified legacy preview must not be serialized into history"
    );
    let recovered = store.load(&session.id).await.expect("load legacy session");
    assert!(matches!(
        &recovered.events[0],
        Event::ApprovalRequested { step: StepId::UNKNOWN, request }
            if request.resource.is_none() && request.preview.is_empty()
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn reopened_store_preserves_error_turn_identity_and_legacy_unknown() {
    use huginn_core::{Event, TurnId};

    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let mut session = Session::new(directory.path().to_path_buf());
    session.events = vec![
        serde_json::from_str::<Event>(r#"{"type":"error","message":"legacy"}"#).unwrap(),
        Event::Error {
            turn: TurnId(42),
            message: "current".into(),
        },
    ];
    let store = SqliteSessions::open(&database).unwrap();
    store.save(&session).await.unwrap();
    drop(store);
    let reopened = SqliteSessions::open(&database).unwrap();
    let loaded = reopened.load(&session.id).await.unwrap();
    assert!(
        matches!(&loaded.events[0], Event::Error { turn: TurnId::UNKNOWN, message } if message == "legacy")
    );
    assert!(
        matches!(&loaded.events[1], Event::Error { turn: TurnId(42), message } if message == "current")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reopened_store_loads_the_latest_confirmed_session_snapshot() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let workspace = directory
        .path()
        .canonicalize()
        .expect("canonical workspace");
    let mut session = Session::new(workspace);
    let first_store = SqliteSessions::open(&database).expect("open first store");
    first_store
        .save(&session)
        .await
        .expect("persist initial session");

    session.messages.push(Message {
        role: Role::User,
        content: "confirmed prompt".into(),
        tool_call_id: None,
        tool_calls: vec![],
        images: vec![],
    });
    first_store
        .save(&session)
        .await
        .expect("persist latest session");
    drop(first_store);

    let reopened = SqliteSessions::open(&database).expect("reopen database");
    let recovered = reopened
        .load(&session.id)
        .await
        .expect("load confirmed session");
    let expected = serde_json::to_value(&session).expect("serialize expected snapshot");
    let actual = serde_json::to_value(&recovered).expect("serialize loaded snapshot");
    assert_eq!(actual, expected);
}

#[cfg(unix)]
#[tokio::test]
async fn create_inserts_without_overwriting_an_existing_session() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let store = SqliteSessions::open(&database).unwrap();
    let mut original = Session::new(directory.path().join("original"));
    original.parent_id = Some(Session::new(directory.path().join("parent")).id);
    original.forked_at_turn = Some(7);
    store.create(&original).await.unwrap();

    let mut duplicate = Session::new(directory.path().join("replacement"));
    duplicate.id = original.id.clone();
    assert!(store.create(&duplicate).await.is_err());

    let loaded = store.load(&original.id).await.unwrap();
    assert_eq!(loaded.workspace, original.workspace);
    drop(store);

    let reopened = SqliteSessions::open(&database).unwrap();
    let recovered = reopened.load(&original.id).await.unwrap();
    assert_eq!(recovered.parent_id, original.parent_id);
    assert_eq!(recovered.forked_at_turn, original.forked_at_turn);
}

#[cfg(unix)]
#[tokio::test]
async fn version_one_database_migrates_and_loads_sessions_without_branch_metadata() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let legacy = Session::new(directory.path().to_path_buf());
    let legacy_data = serde_json::to_string(&legacy).unwrap();
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); PRAGMA user_version=1;",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO sessions(id, data) VALUES (?1, ?2)",
            rusqlite::params![legacy.id, legacy_data],
        )
        .unwrap();
    drop(connection);

    let store = SqliteSessions::open(&database).unwrap();
    let migrated = store.load(&legacy.id).await.unwrap();
    assert_eq!(migrated.parent_id, None);
    assert_eq!(migrated.forked_at_turn, None);
    drop(store);

    let connection = rusqlite::Connection::open(&database).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);
}

#[cfg(unix)]
#[tokio::test]
async fn version_one_and_two_records_rewrite_legacy_summaries_as_unprovenanced_checkpoints() {
    for version in [1, 2] {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let session_id = Session::new(directory.path().to_path_buf()).id;
        let legacy_data = serde_json::json!({
            "id": session_id.clone(),
            "workspace": directory.path().to_string_lossy(),
            "messages": [
                {"role": "user", "content": "covered"},
                {"role": "user", "content": "current"}
            ],
            "events": [],
            "summary": "legacy summary",
            "summary_through": 1,
            "interrupted": false
        })
        .to_string();
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);",
            )
            .unwrap();
        connection
            .pragma_update(None, "user_version", version)
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions(id, data) VALUES (?1, ?2)",
                rusqlite::params![session_id, legacy_data],
            )
            .unwrap();
        drop(connection);

        let store = SqliteSessions::open(&database).unwrap();
        let loaded = store.load(&session_id).await.unwrap();
        assert_eq!(loaded.summary.as_deref(), Some("legacy summary"));
        assert_eq!(loaded.summary_through, 1);
        store.save(&loaded).await.unwrap();
        drop(store);

        let connection = rusqlite::Connection::open(&database).unwrap();
        let persisted: String = connection
            .query_row(
                "SELECT data FROM sessions WHERE id=?1",
                [&session_id],
                |row| row.get(0),
            )
            .unwrap();
        let persisted: serde_json::Value = serde_json::from_str(&persisted).unwrap();
        assert_eq!(persisted["context_checkpoint"]["summary"], "legacy summary");
        assert_eq!(persisted["context_checkpoint"]["covered_through"], 1);
        assert!(persisted.get("summary").is_none());
        assert!(persisted.get("summary_through").is_none());
        for field in [
            "checkpoint_id",
            "parent_checkpoint_id",
            "source_session_id",
            "source_from",
            "source_through",
            "source_digest",
        ] {
            assert!(persisted["context_checkpoint"].get(field).is_none());
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn load_rejects_checkpoint_lineage_that_disagrees_with_its_exclusive_boundary() {
    let directory = private_tempdir();
    let mut session = Session::new(directory.path().to_path_buf());
    session.messages = vec![
        Message::text(Role::User, "covered"),
        Message::text(Role::User, "current"),
    ];
    session.summary = Some("summary".into());
    session.summary_through = 1;
    session.context_checkpoint_lineage = Some(ContextCheckpointLineage {
        checkpoint_id: Some("checkpoint-1".into()),
        parent_checkpoint_id: None,
        source_session_id: Some(session.id.clone()),
        source_from: Some(0),
        source_through: Some(1),
        source_digest: Some(format!("sha256:{}", "0".repeat(64))),
    });
    let database = directory.path().join("sessions.db");
    let store = SqliteSessions::open(&database).unwrap();
    store.save(&session).await.unwrap();
    drop(store);

    let connection = rusqlite::Connection::open(&database).unwrap();
    let data: String = connection
        .query_row(
            "SELECT data FROM sessions WHERE id=?1",
            [&session.id],
            |row| row.get(0),
        )
        .unwrap();
    let mut data: serde_json::Value = serde_json::from_str(&data).unwrap();
    data["context_checkpoint"]["source_through"] = serde_json::json!(2);
    connection
        .execute(
            "UPDATE sessions SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&data).unwrap(), session.id.clone()],
        )
        .unwrap();
    drop(connection);

    let store = SqliteSessions::open(&database).unwrap();
    assert!(store.load(&session.id).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn version_three_round_trips_the_single_active_checkpoint_and_its_lineage() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let mut session = Session::new(directory.path().to_path_buf());
    session.messages = vec![
        Message::text(Role::User, "covered"),
        Message::text(Role::User, "current"),
    ];
    session.summary = Some("active summary".into());
    session.summary_through = 1;
    session.context_checkpoint_lineage = Some(ContextCheckpointLineage {
        checkpoint_id: Some("checkpoint-current".into()),
        parent_checkpoint_id: Some("checkpoint-parent".into()),
        source_session_id: Some(session.id.clone()),
        source_from: Some(0),
        source_through: Some(1),
        source_digest: Some(format!("sha256:{}", "a".repeat(64))),
    });
    let store = SqliteSessions::open(&database).unwrap();
    store.save(&session).await.unwrap();
    let recovered = store.load(&session.id).await.unwrap();
    assert_eq!(recovered.summary.as_deref(), Some("active summary"));
    assert_eq!(recovered.summary_through, 1);
    assert_eq!(
        recovered.context_checkpoint_lineage,
        session.context_checkpoint_lineage
    );

    let connection = rusqlite::Connection::open(&database).unwrap();
    let data: String = connection
        .query_row(
            "SELECT data FROM sessions WHERE id=?1",
            [&session.id],
            |row| row.get(0),
        )
        .unwrap();
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["context_checkpoint"]["covered_through"], 1);
    assert_eq!(
        data["context_checkpoint"]["parent_checkpoint_id"],
        "checkpoint-parent"
    );
    assert!(data.get("summary").is_none());
    assert!(data.get("summary_through").is_none());
}

#[cfg(unix)]
#[test]
fn future_session_database_versions_are_rejected() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection.pragma_update(None, "user_version", 4).unwrap();
    drop(connection);

    let error = SqliteSessions::open(&database).err().unwrap();
    assert!(error.to_string().contains("newer version"));
}

#[cfg(unix)]
#[test]
fn negative_session_database_versions_are_rejected() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection.pragma_update(None, "user_version", -1).unwrap();
    drop(connection);

    let error = SqliteSessions::open(&database).err().unwrap();
    assert!(error.to_string().contains("invalid version"));
}

#[cfg(unix)]
mod private_permission_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[tokio::test]
    async fn existing_database_is_hardened_to_owner_only() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        std::fs::write(&database, b"").unwrap();
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o644)).unwrap();

        let store = SqliteSessions::open(&database).unwrap();
        let mut session = Session::new(directory.path().to_path_buf());
        session.messages.push(Message {
            role: Role::User,
            content: "synthetic-session-marker".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: vec![],
        });
        store.save(&session).await.unwrap();

        assert_eq!(mode(&database), 0o600);
    }

    #[test]
    fn newly_created_database_directory_is_private() {
        let directory = private_tempdir();
        let data_directory = directory.path().join("huginn");
        let database = data_directory.join("sessions.db");

        let _store = SqliteSessions::open(&database).unwrap();

        assert_eq!(mode(&data_directory), 0o700);
        assert_eq!(mode(&database), 0o600);
    }

    #[test]
    fn managed_directory_is_private_without_chmodding_its_shared_parent() {
        let directory = private_tempdir();
        let shared_directory = directory.path().join(".cortex");
        std::fs::create_dir(&shared_directory).unwrap();
        std::fs::set_permissions(&shared_directory, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let data_directory = shared_directory.join("huginn");
        let database = data_directory.join("sessions.db");

        let _store = SqliteSessions::open_managed(&database, &shared_directory).unwrap();

        assert_eq!(mode(&shared_directory), 0o755);
        assert_eq!(mode(&data_directory), 0o700);
        assert_eq!(mode(&database), 0o600);
    }

    #[test]
    fn exposed_parent_is_rejected_without_changing_shared_directory() {
        let directory = private_tempdir();
        let shared_directory = directory.path().join("shared");
        std::fs::create_dir(&shared_directory).unwrap();
        std::fs::set_permissions(&shared_directory, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let database = shared_directory.join("sessions.db");

        assert!(SqliteSessions::open(&database).is_err());
        assert_eq!(mode(&shared_directory), 0o755);
        assert!(!database.exists());
    }

    #[test]
    fn custom_database_rejects_non_private_parent_without_changing_it() {
        let directory = private_tempdir();
        let custom_directory = directory.path().join("custom");
        std::fs::create_dir(&custom_directory).unwrap();
        std::fs::set_permissions(&custom_directory, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let database = custom_directory.join("sessions.db");

        assert!(SqliteSessions::open_custom(&database).is_err());
        assert_eq!(mode(&custom_directory), 0o755);
        assert!(!database.exists());
    }

    #[test]
    fn custom_database_rejects_private_parent_beneath_exposed_ancestor() {
        let directory = private_tempdir();
        let exposed_ancestor = directory.path().join("shared");
        std::fs::create_dir(&exposed_ancestor).unwrap();
        std::fs::set_permissions(&exposed_ancestor, std::fs::Permissions::from_mode(0o777))
            .unwrap();
        let private_directory = exposed_ancestor.join("huginn");
        std::fs::create_dir(&private_directory).unwrap();
        std::fs::set_permissions(&private_directory, std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let database = private_directory.join("sessions.db");

        assert!(SqliteSessions::open_custom(&database).is_err());
        assert_eq!(mode(&exposed_ancestor), 0o777);
        assert_eq!(mode(&private_directory), 0o700);
        assert!(!database.exists());
    }

    #[test]
    fn database_symlink_is_rejected() {
        let directory = private_tempdir();
        let target = directory.path().join("target.db");
        drop(SqliteSessions::open(&target).unwrap());
        let database = directory.path().join("sessions.db");
        symlink(&target, &database).unwrap();

        assert!(SqliteSessions::open(&database).is_err());
        assert_eq!(mode(&target), 0o600);
    }

    #[test]
    fn non_regular_database_is_rejected() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        std::fs::create_dir(&database).unwrap();

        assert!(SqliteSessions::open(&database).is_err());
        assert!(std::fs::symlink_metadata(&database)
            .unwrap()
            .file_type()
            .is_dir());
    }

    #[test]
    fn sidecar_symlink_is_rejected_without_changing_its_target() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .unwrap();
        connection
            .execute_batch("CREATE TABLE synthetic (value TEXT NOT NULL);")
            .unwrap();
        drop(connection);

        let target = directory.path().join("sidecar-target");
        std::fs::write(&target, b"synthetic target").unwrap();
        let wal = database.with_file_name("sessions.db-wal");
        symlink(&target, &wal).unwrap();

        assert!(SqliteSessions::open(&database).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"synthetic target");
        assert!(std::fs::symlink_metadata(&wal)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn existing_wal_and_shm_sidecars_are_hardened() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .unwrap();
        connection
            .execute_batch(
                "CREATE TABLE synthetic (value TEXT NOT NULL); INSERT INTO synthetic VALUES ('marker');",
            )
            .unwrap();
        let wal = database.with_file_name("sessions.db-wal");
        let shm = database.with_file_name("sessions.db-shm");
        assert!(wal.exists());
        assert!(shm.exists());
        std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o644)).unwrap();

        let _store = SqliteSessions::open(&database).unwrap();

        assert_eq!(mode(&wal), 0o600);
        assert_eq!(mode(&shm), 0o600);
    }
}

#[cfg(not(unix))]
#[test]
fn session_store_fails_closed_when_native_permissions_cannot_be_verified() {
    let directory = private_tempdir();
    let database = directory.path().join("sessions.db");

    let error = SqliteSessions::open(&database).err().unwrap();

    assert!(error
        .to_string()
        .contains("session storage permissions cannot be verified"));
}

#[cfg(not(unix))]
#[test]
fn all_session_store_open_methods_fail_closed_without_creating_artifacts() {
    let directory = private_tempdir();

    let open_parent = directory.path().join("open");
    let open_database = open_parent.join("sessions.db");
    let open_error = SqliteSessions::open(&open_database).err().unwrap();
    assert!(open_error
        .to_string()
        .contains("session storage permissions cannot be verified"));
    assert!(!open_parent.exists());
    assert!(!open_database.exists());

    let custom_parent = directory.path().join("custom");
    let custom_database = custom_parent.join("sessions.db");
    let custom_error = SqliteSessions::open_custom(&custom_database).err().unwrap();
    assert!(custom_error
        .to_string()
        .contains("session storage permissions cannot be verified"));
    assert!(!custom_parent.exists());
    assert!(!custom_database.exists());

    let shared_parent = directory.path().join("shared");
    let managed_parent = shared_parent.join("huginn");
    let managed_database = managed_parent.join("sessions.db");
    let managed_error = SqliteSessions::open_managed(&managed_database, &shared_parent)
        .err()
        .unwrap();
    assert!(managed_error
        .to_string()
        .contains("session storage permissions cannot be verified"));
    assert!(!shared_parent.exists());
    assert!(!managed_parent.exists());
    assert!(!managed_database.exists());
}
