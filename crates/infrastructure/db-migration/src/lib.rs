//! Database migration runner powered by Refinery.

use std::collections::HashMap;

mod embedded {
    use refinery::embed_migrations;
    embed_migrations!("src/migrations");
}

pub mod connection;

pub use embedded::migrations;

/// Build the migration runner with the configured migration table name.
fn build_runner() -> refinery::Runner {
    let mut r = embedded::migrations::runner();
    r.set_migration_table_name("_migrations");
    r
}

/// Run all pending migrations on the given database path.
pub fn run_migrations(db_path: &str) -> anyhow::Result<usize> {
    create_database_parent_directory(db_path)?;
    let mut conn = rusqlite::Connection::open(db_path)?;
    conn.busy_timeout(std::time::Duration::from_millis(
        connection::BUSY_TIMEOUT_MS as u64,
    ))?;
    run_on_connection(&mut conn)
}

/// Run all pending migrations on an existing open connection.
///
/// This function is idempotent — if migrations were already applied (e.g., by
/// another connection sharing the same in-memory database via `cache=shared`),
/// this returns 0 without error.
pub fn run_on_connection(conn: &mut rusqlite::Connection) -> anyhow::Result<usize> {
    validate_migration_history(conn)?;
    let runner = build_runner();

    // A new database has no migration table yet. Refinery reports that expected
    // condition as an error; other errors must not be masked as an empty schema.
    let applied = match runner.get_applied_migrations(conn) {
        Ok(applied) => applied,
        Err(error) if is_missing_migration_table(&error) => Vec::new(),
        Err(error) => return Err(error.into()),
    };

    // If migrations are already fully applied, skip.
    let all_migrations_runner = embedded::migrations::runner();
    let all_migrations = all_migrations_runner.get_migrations();
    if !applied.is_empty() && applied.len() >= all_migrations.len() {
        tracing::debug!("database schema is current");
        return Ok(0);
    }

    // Run pending migrations. If another connection already created tables in a
    // shared in-memory DB, treat "already exists" errors as non-fatal.
    let report = match runner.run(conn) {
        Ok(report) => report,
        Err(e) => {
            // If the error mentions "already exists", another connection won the race.
            // Re-check applied migrations to confirm the schema is current.
            let err_msg = e.to_string();
            if err_msg.contains("already exists") {
                let applied_after = runner.get_applied_migrations(conn)?;
                if !applied_after.is_empty() {
                    tracing::debug!(
                        count = applied_after.len(),
                        "migrations already applied by another connection"
                    );
                    return Ok(0);
                }
            }
            return Err(e.into());
        }
    };

    let count = report.applied_migrations().len();
    if count > 0 {
        tracing::info!(count, "migrations applied at startup");
    } else {
        tracing::debug!("database schema is current");
    }
    Ok(count)
}

fn create_database_parent_directory(db_path: &str) -> anyhow::Result<()> {
    // Operator-configured SQLite db_path at startup; creates parent directory before migration.
    // Evidence: docs/security/semgrep-path-exceptions.md#rook-db-dir
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let db = std::path::Path::new(db_path);
    let Some(parent) = db.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return Ok(());
    };

    std::fs::create_dir_all(parent).map_err(|error| {
        anyhow::anyhow!(
            "failed to create database directory {}: {error}",
            parent.display()
        )
    })
}

fn is_missing_migration_table(error: &refinery::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(sqlite_error) = cause.downcast_ref::<rusqlite::Error>() {
            return matches!(
                sqlite_error,
                rusqlite::Error::SqliteFailure(_, Some(message))
                    if message == "no such table: _migrations"
            );
        }
        source = cause.source();
    }
    false
}

fn validate_migration_history(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    let expected_checksums = embedded_migration_checksums()?;
    let has_migration_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_migrations')",
        [],
        |row| row.get(0),
    )?;
    if !has_migration_table {
        return Ok(());
    }

    let mut statement =
        conn.prepare("SELECT version, CAST(checksum AS TEXT) FROM _migrations ORDER BY version")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, i32>(0)?, row.get::<_, Option<String>>(1)?))
    })?;
    for row in rows {
        let (version, checksum) = row?;
        let Some(checksum) = checksum else {
            anyhow::bail!("missing checksum for migration version {version} in _migrations");
        };
        let checksum = checksum.parse::<u64>().map_err(|_| {
            anyhow::anyhow!("invalid checksum for migration version {version} in _migrations")
        })?;
        let Some(expected_checksum) = expected_checksums.get(&version) else {
            anyhow::bail!("unknown migration version {version} in _migrations");
        };
        if checksum != *expected_checksum {
            anyhow::bail!("invalid checksum for migration version {version} in _migrations");
        }
    }

    Ok(())
}

fn embedded_migration_checksums() -> anyhow::Result<HashMap<i32, u64>> {
    build_runner()
        .get_migrations()
        .iter()
        .map(|migration| {
            let serialized = serde_json::to_value(migration)?;
            let checksum = serialized
                .get("checksum")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "embedded migration {} has no numeric checksum",
                        migration.version()
                    )
                })?;
            Ok((migration.version(), checksum))
        })
        .collect()
}

/// Migration runner for CLI use cases.
pub struct MigrationRunner {
    db_path: String,
}

impl MigrationRunner {
    pub fn new(db_path: impl Into<String>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }

    pub fn status(&self) -> anyhow::Result<MigrationStatus> {
        let mut conn = rusqlite::Connection::open(&self.db_path)?;
        conn.busy_timeout(std::time::Duration::from_millis(
            connection::BUSY_TIMEOUT_MS as u64,
        ))?;

        validate_migration_history(&conn)?;
        let runner = build_runner();

        let applied = runner.get_applied_migrations(&mut conn)?;

        Ok(MigrationStatus {
            current_version: applied.last().map(|m| m.version()),
            applied: applied
                .iter()
                .map(|m| AppliedMigration {
                    version: m.version(),
                    name: m.name().to_string(),
                })
                .collect(),
        })
    }

    pub fn run(&self) -> anyhow::Result<usize> {
        create_database_parent_directory(&self.db_path)?;
        let mut conn = rusqlite::Connection::open(&self.db_path)?;
        conn.busy_timeout(std::time::Duration::from_millis(
            connection::BUSY_TIMEOUT_MS as u64,
        ))?;

        run_on_connection(&mut conn)
    }
}

#[derive(Debug, Clone)]
pub struct MigrationStatus {
    pub current_version: Option<i32>,
    pub applied: Vec<AppliedMigration>,
}

#[derive(Debug, Clone)]
pub struct AppliedMigration {
    pub version: i32,
    pub name: String,
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn fresh_database_runs_embedded_migrations() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        assert!(run_on_connection(&mut conn).is_ok());
        let applied = build_runner().get_applied_migrations(&mut conn).unwrap();
        assert_eq!(
            applied.len(),
            embedded::migrations::runner().get_migrations().len()
        );
    }

    #[test]
    fn database_with_applied_migrations_is_idempotent() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        let applied = run_on_connection(&mut conn).unwrap();
        assert!(applied > 0);
        assert_eq!(run_on_connection(&mut conn).unwrap(), 0);
    }

    #[test]
    fn invalid_migration_checksum_returns_error_without_mutating_history() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        run_on_connection(&mut conn).expect("initial schema migrations apply");
        let valid_checksum: u64 = conn
            .query_row(
                "SELECT checksum FROM _migrations WHERE version = 0",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("initial checksum is readable")
            .parse()
            .expect("initial checksum is numeric");
        conn.execute(
            "UPDATE _migrations SET checksum = 'invalid' WHERE version = 0",
            [],
        )
        .expect("test fixture checksum is corrupted");

        let error = run_on_connection(&mut conn)
            .expect_err("invalid stored checksum must fail without panicking")
            .to_string();
        assert!(error.contains("invalid checksum for migration version 0"));

        let checksum: String = conn
            .query_row(
                "SELECT checksum FROM _migrations WHERE version = 0",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("checksum remains readable");
        assert_eq!(checksum, "invalid");

        let wrong_checksum = valid_checksum.wrapping_add(1).to_string();
        conn.execute(
            "UPDATE _migrations SET checksum = ?1 WHERE version = 0",
            [&wrong_checksum],
        )
        .expect("test fixture gets a different numeric checksum");
        let mismatch = run_on_connection(&mut conn)
            .expect_err("mismatched numeric checksums must fail")
            .to_string();
        assert!(
            mismatch.contains("checksum") || mismatch.contains("version"),
            "unexpected migration checksum error: {mismatch}"
        );
        let stored_checksum: String = conn
            .query_row(
                "SELECT checksum FROM _migrations WHERE version = 0",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("mismatched numeric checksum remains readable");
        assert_eq!(stored_checksum, wrong_checksum);
    }

    #[test]
    fn migration_runner_methods_return_errors_for_invalid_checksum() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("rook.sqlite");
        let runner = MigrationRunner::new(db_path.to_string_lossy().into_owned());
        runner.run().expect("initial migrations apply");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE _migrations SET checksum = 'invalid' WHERE version = 0",
            [],
        )
        .unwrap();
        drop(conn);

        let status_error = runner
            .status()
            .expect_err("status rejects invalid migration history")
            .to_string();
        assert!(status_error.contains("invalid checksum for migration version 0"));

        let run_error = runner
            .run()
            .expect_err("migrate rejects invalid migration history")
            .to_string();
        assert!(run_error.contains("invalid checksum for migration version 0"));
    }

    #[test]
    fn migration_runner_reports_status_after_applying_migrations() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("rook.sqlite");
        let runner = MigrationRunner::new(db_path.to_string_lossy().into_owned());

        let applied_count = runner.run().unwrap();
        let status = runner.status().unwrap();

        assert_eq!(status.applied.len(), applied_count);
        assert!(status.current_version.is_some());
        assert_eq!(
            status.current_version,
            status.applied.last().map(|m| m.version)
        );
    }

    #[test]
    fn run_migrations_applies_and_then_skips_current_schema() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("rook.sqlite");
        let db_path = db_path.to_string_lossy().into_owned();

        let first_run = run_migrations(&db_path).unwrap();
        let second_run = run_migrations(&db_path).unwrap();

        assert!(first_run > 0);
        assert_eq!(second_run, 0);
    }

    #[test]
    fn run_migrations_creates_missing_parent_directories() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("rook").join("state.sqlite");

        run_migrations(db_path.to_str().unwrap()).expect("fresh database path is created");

        assert!(db_path.is_file());
    }

    #[test]
    fn migration_runner_creates_missing_parent_directories() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("rook").join("state.sqlite");
        let runner = MigrationRunner::new(db_path.to_string_lossy().into_owned());

        runner.run().expect("fresh database path is created");

        assert!(db_path.is_file());
    }

    #[test]
    fn v17_equality_first_indexes_apply_on_fresh_and_existing_databases() {
        let expected_indexes = [
            "idx_usage_history_provider_timestamp",
            "idx_usage_history_api_key_id_timestamp",
            "idx_usage_history_connection_id_timestamp",
            "idx_usage_history_connection_id_status_timestamp",
            "idx_usage_history_status_timestamp",
        ];

        // Fresh database
        let mut fresh = rusqlite::Connection::open_in_memory().unwrap();
        run_on_connection(&mut fresh).expect("fresh migrations apply");
        for index_name in expected_indexes {
            let exists: bool = fresh
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1)",
                    [index_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "expected index {index_name} on fresh database");
        }

        // Existing database upgraded from V16 to V17
        let mut existing = rusqlite::Connection::open_in_memory().unwrap();
        build_runner()
            .set_target(refinery::Target::Version(16))
            .run(&mut existing)
            .expect("migrations up to V16 apply");
        for index_name in expected_indexes {
            let exists: bool = existing
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1)",
                    [index_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!exists, "index {index_name} should not exist before V17");
        }

        let applied = run_on_connection(&mut existing).expect("upgrade to V17 applies");
        assert!(applied >= 1, "expected at least V17 to be applied");
        for index_name in expected_indexes {
            let exists: bool = existing
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1)",
                    [index_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "expected index {index_name} after V17 upgrade");
        }
    }
}
