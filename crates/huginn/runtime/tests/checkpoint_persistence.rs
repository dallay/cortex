#[cfg(unix)]
#[path = "support/session_storage.rs"]
mod session_storage;

#[cfg(unix)]
mod v4_checkpoint_tests {
    use super::session_storage;
    use huginn_core::{
        CompactionFormatCompliance, CompactionTrigger, ContextCheckpointLineage,
        ContextCheckpointRecord, Message, Role, Session, SessionStore,
    };
    use huginn_runtime::sessions::SqliteSessions;

    fn private_tempdir() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temporary session directory");
        session_storage::make_db_parent_private(&directory.path().join("sessions.db"));
        directory
    }

    fn make_checkpoint(
        session_id: &str,
        id: &str,
        parent: Option<&str>,
        from: usize,
        through: usize,
        summary: &str,
    ) -> ContextCheckpointRecord {
        ContextCheckpointRecord {
            checkpoint_id: id.into(),
            parent_checkpoint_id: parent.map(str::to_owned),
            source_session_id: session_id.into(),
            source_from: from,
            source_through: through,
            source_digest: format!("sha256:{}", "a".repeat(64)),
            covered_through: through,
            summary: summary.into(),
            template_version: Some(1),
            format_compliance: Some(CompactionFormatCompliance::Structured),
            trigger: Some(CompactionTrigger::Auto),
            strategy_id: Some("huginn.default-compaction".into()),
            strategy_version: Some(1),
        }
    }

    #[tokio::test]
    async fn save_with_checkpoint_persists_append_only_chain_without_duplicating_body_in_session_json(
    ) {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let store = SqliteSessions::open(&database).unwrap();

        let mut session = Session::new(directory.path().to_path_buf());
        session.messages = vec![
            Message::text(Role::User, "t1"),
            Message::text(Role::Assistant, "r1"),
            Message::text(Role::User, "t2"),
            Message::text(Role::Assistant, "r2"),
            Message::text(Role::User, "t3"),
        ];

        let cp1 = make_checkpoint(&session.id, "cp-1", None, 0, 2, "summary 1");
        session.summary = Some(cp1.summary.clone());
        session.summary_through = cp1.covered_through;
        session.context_checkpoint_lineage = Some(cp1.lineage());
        store.save_with_checkpoint(&session, &cp1).await.unwrap();

        let cp2 = make_checkpoint(&session.id, "cp-2", Some("cp-1"), 2, 4, "summary 2");
        session.summary = Some(cp2.summary.clone());
        session.summary_through = cp2.covered_through;
        session.context_checkpoint_lineage = Some(cp2.lineage());
        store.save_with_checkpoint(&session, &cp2).await.unwrap();

        // Active session hydrates cp2 from session_checkpoints.
        let loaded = store.load(&session.id).await.unwrap();
        assert_eq!(loaded.summary.as_deref(), Some("summary 2"));
        assert_eq!(loaded.summary_through, 4);
        assert_eq!(loaded.context_checkpoint_lineage, Some(cp2.lineage()));

        // Append-only chain preserves both cp1 and cp2 in order.
        let chain = store.list_checkpoints(&session.id).await.unwrap();
        assert_eq!(chain, vec![cp1, cp2]);

        // Single source of truth: sessions.data stores only active_checkpoint_id, no body copy.
        let connection = rusqlite::Connection::open(&database).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);

        let raw: String = connection
            .query_row(
                "SELECT data FROM sessions WHERE id=?1",
                [&session.id],
                |row| row.get(0),
            )
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["active_checkpoint_id"], "cp-2");
        assert!(json.get("context_checkpoint").is_none());
        assert!(json.get("summary").is_none());
        assert!(json.get("summary_through").is_none());
    }

    #[tokio::test]
    async fn duplicate_checkpoint_id_rolls_back_session_update_atomically() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let store = SqliteSessions::open(&database).unwrap();

        let mut session = Session::new(directory.path().to_path_buf());
        session.messages = vec![
            Message::text(Role::User, "t1"),
            Message::text(Role::Assistant, "r1"),
            Message::text(Role::User, "t2"),
        ];
        let cp1 = make_checkpoint(&session.id, "cp-dup", None, 0, 2, "original summary");
        session.summary = Some(cp1.summary.clone());
        session.summary_through = 2;
        session.context_checkpoint_lineage = Some(cp1.lineage());
        store.save_with_checkpoint(&session, &cp1).await.unwrap();

        // Attempt to reuse cp-dup with a mutated session.
        let mut mutated = session.clone();
        mutated.messages.push(Message::text(Role::Assistant, "r2"));
        let dup = make_checkpoint(&session.id, "cp-dup", None, 0, 2, "mutated summary");
        mutated.summary = Some(dup.summary.clone());
        assert!(store.save_with_checkpoint(&mutated, &dup).await.is_err());

        // Original session and checkpoint remain untouched.
        let loaded = store.load(&session.id).await.unwrap();
        assert_eq!(loaded.messages.len(), 3);
        assert_eq!(loaded.summary.as_deref(), Some("original summary"));
        assert_eq!(store.list_checkpoints(&session.id).await.unwrap().len(), 1);

        // `save` with identical checkpoint content succeeds; mutating summary under same ID fails.
        store.save(&loaded).await.unwrap();
        let mut tampered_save = loaded.clone();
        tampered_save.summary = Some("silently mutated summary".into());
        let error = store.save(&tampered_save).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot overwrite existing checkpoint"),
            "{error}"
        );
        assert_eq!(
            store.load(&session.id).await.unwrap().summary.as_deref(),
            Some("original summary")
        );
    }

    #[tokio::test]
    async fn load_fails_closed_when_active_checkpoint_row_is_missing() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let store = SqliteSessions::open(&database).unwrap();

        let mut session = Session::new(directory.path().to_path_buf());
        session.messages = vec![
            Message::text(Role::User, "t1"),
            Message::text(Role::Assistant, "r1"),
            Message::text(Role::User, "t2"),
        ];
        let cp1 = make_checkpoint(&session.id, "cp-1", None, 0, 2, "summary 1");
        session.summary = Some(cp1.summary.clone());
        session.summary_through = 2;
        session.context_checkpoint_lineage = Some(cp1.lineage());
        store.save_with_checkpoint(&session, &cp1).await.unwrap();
        drop(store);

        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute(
                "DELETE FROM session_checkpoints WHERE checkpoint_id = 'cp-1'",
                [],
            )
            .unwrap();
        drop(connection);

        let reopened = SqliteSessions::open(&database).unwrap();
        assert!(reopened.load(&session.id).await.is_err());
    }

    #[tokio::test]
    async fn version_three_database_migrates_to_v4_and_preserves_existing_inline_checkpoint() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let session_id = Session::new(directory.path().to_path_buf()).id;
        let v3_json = serde_json::json!({
            "id": session_id,
            "workspace": directory.path().to_string_lossy(),
            "messages": [
                {"role": "user", "content": "t1"},
                {"role": "assistant", "content": "r1"},
                {"role": "user", "content": "t2"}
            ],
            "events": [],
            "context_checkpoint": {
                "checkpoint_id": "cp-v3",
                "source_session_id": session_id,
                "source_from": 0,
                "source_through": 2,
                "source_digest": format!("sha256:{}", "b".repeat(64)),
                "summary": "v3 summary",
                "covered_through": 2
            },
            "interrupted": false,
            "turn_seq": 1
        })
        .to_string();

        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); PRAGMA user_version=3;",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions(id, data) VALUES (?1, ?2)",
                rusqlite::params![session_id, v3_json],
            )
            .unwrap();
        drop(connection);

        let store = SqliteSessions::open(&database).unwrap();
        let loaded = store.load(&session_id).await.unwrap();
        assert_eq!(loaded.summary.as_deref(), Some("v3 summary"));
        assert_eq!(loaded.summary_through, 2);
        assert_eq!(
            loaded.context_checkpoint_lineage,
            Some(ContextCheckpointLineage {
                checkpoint_id: Some("cp-v3".into()),
                parent_checkpoint_id: None,
                source_session_id: Some(session_id.clone()),
                source_from: Some(0),
                source_through: Some(2),
                source_digest: Some(format!("sha256:{}", "b".repeat(64))),
            })
        );

        // Next save migrates this row cleanly into session_checkpoints + active_checkpoint_id.
        store.save(&loaded).await.unwrap();
        let chain = store.list_checkpoints(&session_id).await.unwrap();
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].checkpoint_id, "cp-v3");
    }

    #[test]
    fn version_six_database_is_rejected() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection.pragma_update(None, "user_version", 6).unwrap();
        drop(connection);

        let error = SqliteSessions::open(&database).err().unwrap();
        assert!(error.to_string().contains("newer version"));
    }

    #[tokio::test]
    async fn version_four_database_migrates_to_v5_and_preserves_existing_checkpoints() {
        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let session_id = Session::new(directory.path().to_path_buf()).id;
        let v4_session_json = serde_json::json!({
            "id": session_id,
            "workspace": directory.path().to_string_lossy(),
            "messages": [
                {"role": "user", "content": "t1"},
                {"role": "assistant", "content": "r1"},
                {"role": "user", "content": "t2"}
            ],
            "events": [],
            "active_checkpoint_id": "cp-v4",
            "interrupted": false,
            "turn_seq": 1
        })
        .to_string();

        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); \
                 CREATE TABLE session_checkpoints (\
                     session_id TEXT NOT NULL, seq INTEGER NOT NULL, checkpoint_id TEXT NOT NULL, \
                     parent_checkpoint_id TEXT, source_session_id TEXT NOT NULL, source_from INTEGER NOT NULL, \
                     source_through INTEGER NOT NULL, source_digest TEXT NOT NULL, covered_through INTEGER NOT NULL, \
                     summary TEXT NOT NULL, template_version INTEGER, format_compliance TEXT, trigger TEXT, \
                     created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (session_id, checkpoint_id), UNIQUE (session_id, seq)\
                 ); \
                 PRAGMA user_version=4;",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions(id, data) VALUES (?1, ?2)",
                rusqlite::params![session_id, v4_session_json],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO session_checkpoints (\
                     session_id, seq, checkpoint_id, source_session_id, source_from, source_through, \
                     source_digest, covered_through, summary, template_version, format_compliance, trigger\
                 ) VALUES (?1, 1, 'cp-v4', ?1, 0, 2, ?2, 2, 'v4 summary', 1, 'structured', 'auto')",
                rusqlite::params![session_id, format!("sha256:{}", "c".repeat(64))],
            )
            .unwrap();
        drop(connection);

        let store = SqliteSessions::open(&database).unwrap();
        let loaded = store.load(&session_id).await.unwrap();
        assert_eq!(loaded.summary.as_deref(), Some("v4 summary"));
        let chain = store.list_checkpoints(&session_id).await.unwrap();
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].checkpoint_id, "cp-v4");
        assert_eq!(chain[0].strategy_id, None);
        assert_eq!(chain[0].strategy_version, None);
    }

    #[tokio::test]
    async fn historical_branch_before_multiple_compactions_verifies_digest_and_selects_latest_valid_checkpoint(
    ) {
        use huginn_core::{canonical_checkpoint_source_bytes, Event, TurnId};
        use huginn_runtime::sessions::sha256_digest;

        let directory = private_tempdir();
        let database = directory.path().join("sessions.db");
        let store = SqliteSessions::open(&database).unwrap();

        let mut source = Session::new(directory.path().to_path_buf());
        source.messages = vec![
            Message::text(Role::User, "turn 1"),
            Message::text(Role::Assistant, "reply 1"),
            Message::text(Role::User, "turn 2"),
            Message::text(Role::Assistant, "reply 2"),
            Message::text(Role::User, "turn 3"),
            Message::text(Role::Assistant, "reply 3"),
        ];
        source.turn_seq = 3;

        // Checkpoint 1 covers turn 1 [0..2), persisted with canonical v4 digest.
        let cp1_digest = sha256_digest(
            &canonical_checkpoint_source_bytes(None, 1, &source.messages[0..2]).unwrap(),
        );
        let cp1 = ContextCheckpointRecord {
            checkpoint_id: "cp-1".into(),
            parent_checkpoint_id: None,
            source_session_id: source.id.clone(),
            source_from: 0,
            source_through: 2,
            source_digest: cp1_digest,
            covered_through: 2,
            summary: "summary through turn 1".into(),
            template_version: Some(1),
            format_compliance: Some(CompactionFormatCompliance::Structured),
            trigger: Some(CompactionTrigger::Auto),
            strategy_id: Some("huginn.default-compaction".into()),
            strategy_version: Some(1),
        };
        source.apply_active_checkpoint(&cp1);
        source.events = vec![
            Event::TurnStarted {
                session_id: source.id.clone(),
                turn: TurnId(1),
            },
            Event::TurnFinished { turn: TurnId(1) },
            Event::Compacted {
                through: 2,
                checkpoint_id: Some("cp-1".into()),
                trigger: Some(CompactionTrigger::Auto),
            },
        ];
        store.save_with_checkpoint(&source, &cp1).await.unwrap();

        // Checkpoint 2 covers turn 2 [2..4), chained to cp-1.
        let cp2_digest = sha256_digest(
            &canonical_checkpoint_source_bytes(Some("cp-1"), 1, &source.messages[2..4]).unwrap(),
        );
        let cp2 = ContextCheckpointRecord {
            checkpoint_id: "cp-2".into(),
            parent_checkpoint_id: Some("cp-1".into()),
            source_session_id: source.id.clone(),
            source_from: 2,
            source_through: 4,
            source_digest: cp2_digest,
            covered_through: 4,
            summary: "summary through turn 2".into(),
            template_version: Some(1),
            format_compliance: Some(CompactionFormatCompliance::Structured),
            trigger: Some(CompactionTrigger::Auto),
            strategy_id: Some("huginn.default-compaction".into()),
            strategy_version: Some(1),
        };
        source.apply_active_checkpoint(&cp2);
        source.events.extend([
            Event::TurnStarted {
                session_id: source.id.clone(),
                turn: TurnId(2),
            },
            Event::TurnFinished { turn: TurnId(2) },
            Event::Compacted {
                through: 4,
                checkpoint_id: Some("cp-2".into()),
                trigger: Some(CompactionTrigger::Auto),
            },
            Event::TurnStarted {
                session_id: source.id.clone(),
                turn: TurnId(3),
            },
            Event::TurnFinished { turn: TurnId(3) },
        ]);
        store.save_with_checkpoint(&source, &cp2).await.unwrap();

        // Branch at turn 1 (before cp-2 and its Event::Compacted after event_end!).
        let loaded_source = store.load(&source.id).await.unwrap();
        let source_checkpoints = store.list_checkpoints(&source.id).await.unwrap();
        assert_eq!(source_checkpoints.len(), 2);

        let (branch, copied) = loaded_source
            .fork_completed_turn_with_checkpoints(1, &source_checkpoints, sha256_digest)
            .unwrap();
        assert_eq!(copied, vec![cp1.clone()]);
        assert_eq!(branch.summary.as_deref(), Some("summary through turn 1"));
        assert_eq!(branch.summary_through, 2);
        assert_eq!(branch.context_checkpoint_lineage, Some(cp1.lineage()));

        store
            .create_with_checkpoints(&branch, &copied)
            .await
            .unwrap();
        let recovered_branch = store.load(&branch.id).await.unwrap();
        assert_eq!(
            recovered_branch.summary.as_deref(),
            Some("summary through turn 1")
        );
        assert_eq!(
            store.list_checkpoints(&branch.id).await.unwrap(),
            vec![cp1.clone()]
        );

        // Tampered source_digest fails closed during branching.
        let mut tampered = source_checkpoints.clone();
        tampered[0].source_digest = format!("sha256:{}", "f".repeat(64));
        assert!(loaded_source
            .fork_completed_turn_with_checkpoints(1, &tampered, sha256_digest)
            .is_err());
    }

    #[test]
    fn event_compacted_is_backward_compatible_with_legacy_json() {
        use huginn_core::Event;

        let legacy: Event = serde_json::from_str(r#"{"type":"compacted","through":4}"#).unwrap();
        assert!(matches!(
            legacy,
            Event::Compacted {
                through: 4,
                checkpoint_id: None,
                trigger: None,
            }
        ));
        let serialized_legacy = serde_json::to_value(&legacy).unwrap();
        assert!(serialized_legacy.get("checkpoint_id").is_none());
        assert!(serialized_legacy.get("trigger").is_none());

        let enriched = Event::Compacted {
            through: 6,
            checkpoint_id: Some("cp-6".into()),
            trigger: Some(CompactionTrigger::Overflow),
        };
        let encoded = serde_json::to_string(&enriched).unwrap();
        let decoded: Event = serde_json::from_str(&encoded).unwrap();
        assert!(matches!(
            decoded,
            Event::Compacted {
                through: 6,
                checkpoint_id: Some(ref id),
                trigger: Some(CompactionTrigger::Overflow),
            } if id == "cp-6"
        ));
    }
}
