use std::collections::{HashMap, HashSet};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rook_core::ports::{
    ComboAliasRepositoryError, ComboAliasRepositoryPort, ComboRepositoryError, ComboRepositoryPort,
};
use rook_core::{Combo, ComboAlias, ComboStep, ComboStrategy};
use rusqlite::{params, Connection, ErrorCode, OptionalExtension};
use shared_kernel::{ComboId, ConnectionId, ModelId, ProviderId};

const COMBO_ID_CHUNK_SIZE: usize = 400;

pub struct ComboSqliteRepository {
    conn: Mutex<Connection>,
    #[cfg(test)]
    query_count: AtomicUsize,
}

impl ComboSqliteRepository {
    pub fn new(db_path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let mut conn = Connection::open(&db_path)?;
        db_migration::connection::configure_connection(&conn)?;
        if db_path.as_ref().to_str() == Some(":memory:") {
            db_migration::run_on_connection(&mut conn)?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            #[cfg(test)]
            query_count: AtomicUsize::new(0),
        })
    }

    fn record_query(&self) {
        #[cfg(test)]
        self.query_count.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn reset_query_count(&self) {
        self.query_count.store(0, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn query_count(&self) -> usize {
        self.query_count.load(Ordering::SeqCst)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, ComboRepositoryError> {
        self.conn
            .lock()
            .map_err(|_| ComboRepositoryError::Database("sqlite mutex poisoned".to_string()))
    }

    fn lock_alias(&self) -> Result<MutexGuard<'_, Connection>, ComboAliasRepositoryError> {
        self.conn
            .lock()
            .map_err(|_| ComboAliasRepositoryError::Database("sqlite mutex poisoned".to_string()))
    }
}

#[async_trait]
impl ComboRepositoryPort for ComboSqliteRepository {
    async fn list(&self) -> Result<Vec<Combo>, ComboRepositoryError> {
        let conn = self.lock()?;
        self.record_query();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, strategy, created_at, updated_at
                 FROM combos
                 ORDER BY created_at DESC",
            )
            .map_err(db_error)?;

        let combo_rows = stmt.query_map([], read_combo_row).map_err(db_error)?;

        let mut combos = Vec::new();
        for combo_row in combo_rows {
            combos.push(parse_combo_row(combo_row.map_err(db_error)?)?);
        }

        if combos.is_empty() {
            return Ok(combos);
        }

        self.record_query();
        let mut steps_stmt = conn
            .prepare(
                "SELECT combo_id, provider_id, model, connection_id, priority
                 FROM combo_steps
                 ORDER BY combo_id ASC, step_order ASC",
            )
            .map_err(db_error)?;

        let step_rows = steps_stmt
            .query_map([], read_combo_step_with_combo_id_row)
            .map_err(db_error)?;

        let mut steps_by_combo: HashMap<ComboId, Vec<ComboStep>> =
            HashMap::with_capacity(combos.len());
        for step_row in step_rows {
            let (combo_id, step) = parse_combo_step_with_combo_id(step_row.map_err(db_error)?)?;
            steps_by_combo.entry(combo_id).or_default().push(step);
        }

        for combo in &mut combos {
            combo.steps = steps_by_combo.remove(&combo.id).unwrap_or_default();
        }

        Ok(combos)
    }

    async fn find(&self, id: &ComboId) -> Result<Option<Combo>, ComboRepositoryError> {
        let conn = self.lock()?;
        self.record_query();
        let combo_row = conn
            .query_row(
                "SELECT id, name, strategy, created_at, updated_at
                 FROM combos
                 WHERE id = ?1",
                params![id.to_string()],
                read_combo_row,
            )
            .optional()
            .map_err(db_error)?;

        match combo_row {
            Some(raw) => {
                let mut combo = parse_combo_row(raw)?;
                self.record_query();
                combo.steps = load_steps(&conn, &combo.id)?;
                Ok(Some(combo))
            }
            None => Ok(None),
        }
    }

    async fn find_many(&self, ids: &[ComboId]) -> Result<Vec<Combo>, ComboRepositoryError> {
        let mut seen = HashSet::with_capacity(ids.len());
        let unique_ids: Vec<ComboId> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self.lock()?;
        let mut combos = Vec::with_capacity(unique_ids.len());

        for chunk in unique_ids.chunks(COMBO_ID_CHUNK_SIZE) {
            let id_strings: Vec<String> = chunk.iter().map(ToString::to_string).collect();
            let placeholders = sql_placeholders(id_strings.len());

            self.record_query();
            let combos_sql = format!(
                "SELECT id, name, strategy, created_at, updated_at
                 FROM combos
                 WHERE id IN ({placeholders})"
            );
            let mut stmt = conn.prepare(&combos_sql).map_err(db_error)?;
            let combo_rows = stmt
                .query_map(rusqlite::params_from_iter(id_strings), read_combo_row)
                .map_err(db_error)?;

            let mut chunk_combos = Vec::with_capacity(chunk.len());
            for combo_row in combo_rows {
                chunk_combos.push(parse_combo_row(combo_row.map_err(db_error)?)?);
            }

            if chunk_combos.is_empty() {
                continue;
            }

            let found_id_strings: Vec<String> =
                chunk_combos.iter().map(|c| c.id.to_string()).collect();
            let step_placeholders = sql_placeholders(found_id_strings.len());

            self.record_query();
            let steps_sql = format!(
                "SELECT combo_id, provider_id, model, connection_id, priority
                 FROM combo_steps
                 WHERE combo_id IN ({step_placeholders})
                 ORDER BY combo_id ASC, step_order ASC"
            );
            let mut steps_stmt = conn.prepare(&steps_sql).map_err(db_error)?;
            let step_rows = steps_stmt
                .query_map(
                    rusqlite::params_from_iter(found_id_strings),
                    read_combo_step_with_combo_id_row,
                )
                .map_err(db_error)?;

            let mut steps_by_combo: HashMap<ComboId, Vec<ComboStep>> =
                HashMap::with_capacity(chunk_combos.len());
            for step_row in step_rows {
                let (combo_id, step) = parse_combo_step_with_combo_id(step_row.map_err(db_error)?)?;
                steps_by_combo.entry(combo_id).or_default().push(step);
            }

            for combo in &mut chunk_combos {
                combo.steps = steps_by_combo.remove(&combo.id).unwrap_or_default();
            }

            combos.extend(chunk_combos);
        }

        Ok(combos)
    }

    async fn find_by_name(&self, name: &str) -> Result<Option<Combo>, ComboRepositoryError> {
        let conn = self.lock()?;
        self.record_query();
        let combo_row = conn
            .query_row(
                "SELECT id, name, strategy, created_at, updated_at
                 FROM combos
                 WHERE name = ?1 COLLATE NOCASE",
                params![name],
                read_combo_row,
            )
            .optional()
            .map_err(db_error)?;

        match combo_row {
            Some(raw) => {
                let mut combo = parse_combo_row(raw)?;
                self.record_query();
                combo.steps = load_steps(&conn, &combo.id)?;
                Ok(Some(combo))
            }
            None => Ok(None),
        }
    }

    async fn create(&self, combo: &Combo) -> Result<(), ComboRepositoryError> {
        // Validate before persisting
        combo.validate().map_err(ComboRepositoryError::Validation)?;

        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(db_error)?;

        // Check for duplicate name
        let exists = tx
            .query_row(
                "SELECT 1 FROM combos WHERE name = ?1 COLLATE NOCASE",
                params![combo.name],
                |_| Ok(()),
            )
            .optional()
            .map_err(db_error)?
            .is_some();

        if exists {
            return Err(ComboRepositoryError::DuplicateName(combo.name.clone()));
        }

        // Insert combo
        tx.execute(
            "INSERT INTO combos (id, name, strategy, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                combo.id.to_string(),
                combo.name,
                strategy_to_string(combo.strategy),
                combo.created_at.to_rfc3339(),
                combo.updated_at.to_rfc3339(),
            ],
        )
        .map_err(db_error)?;

        // Insert steps
        for (idx, step) in combo.steps.iter().enumerate() {
            tx.execute(
                "INSERT INTO combo_steps (combo_id, step_order, provider_id, model, connection_id, priority)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    combo.id.to_string(),
                    idx as i64,
                    step.provider_id.as_str(),
                    step.model.as_str(),
                    step.connection_id.as_ref().map(|id| id.to_string()),
                    step.priority,
                ],
            )
                .map_err(|e| {
                    if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) {
                        ComboRepositoryError::Validation(
                            rook_core::ComboValidationError::DuplicatePriority {
                                priority: step.priority,
                            },
                        )
                    } else {
                        db_error(e)
                    }
                })?;
        }

        tx.commit().map_err(db_error)
    }

    async fn update(&self, combo: &Combo) -> Result<(), ComboRepositoryError> {
        // Validate before persisting
        combo.validate().map_err(ComboRepositoryError::Validation)?;

        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(db_error)?;

        // Check if combo exists
        let exists = tx
            .query_row(
                "SELECT 1 FROM combos WHERE id = ?1",
                params![combo.id.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(db_error)?
            .is_some();

        if !exists {
            return Err(ComboRepositoryError::NotFound(combo.id));
        }

        // Check for duplicate name (excluding current combo)
        let name_conflict = tx
            .query_row(
                "SELECT 1 FROM combos WHERE name = ?1 COLLATE NOCASE AND id != ?2",
                params![combo.name, combo.id.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(db_error)?
            .is_some();

        if name_conflict {
            return Err(ComboRepositoryError::DuplicateName(combo.name.clone()));
        }

        // Update combo
        tx.execute(
            "UPDATE combos SET name = ?1, strategy = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                combo.name,
                strategy_to_string(combo.strategy),
                combo.updated_at.to_rfc3339(),
                combo.id.to_string(),
            ],
        )
        .map_err(db_error)?;

        // Delete old steps
        tx.execute(
            "DELETE FROM combo_steps WHERE combo_id = ?1",
            params![combo.id.to_string()],
        )
        .map_err(db_error)?;

        // Insert new steps
        for (idx, step) in combo.steps.iter().enumerate() {
            tx.execute(
                "INSERT INTO combo_steps (combo_id, step_order, provider_id, model, connection_id, priority)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    combo.id.to_string(),
                    idx as i64,
                    step.provider_id.as_str(),
                    step.model.as_str(),
                    step.connection_id.as_ref().map(|id| id.to_string()),
                    step.priority,
                ],
            )
                .map_err(|e| {
                    if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) {
                        ComboRepositoryError::Validation(
                            rook_core::ComboValidationError::DuplicatePriority {
                                priority: step.priority,
                            },
                        )
                    } else {
                        db_error(e)
                    }
                })?;
        }

        tx.commit().map_err(db_error)
    }

    async fn delete(&self, id: &ComboId) -> Result<(), ComboRepositoryError> {
        let conn = self.lock()?;
        let rows = conn
            .execute("DELETE FROM combos WHERE id = ?1", params![id.to_string()])
            .map_err(db_error)?;

        if rows == 0 {
            return Err(ComboRepositoryError::NotFound(*id));
        }

        Ok(())
    }
}

#[async_trait]
impl ComboAliasRepositoryPort for ComboSqliteRepository {
    async fn find_by_alias(
        &self,
        alias: &ModelId,
    ) -> Result<Option<ComboAlias>, ComboAliasRepositoryError> {
        let conn = self.lock_alias()?;
        let row = conn
            .query_row(
                "SELECT alias, combo_id, created_at FROM combo_aliases WHERE alias = ?1",
                params![alias.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(combo_alias_db_error)?;

        match row {
            Some((alias_str, combo_id_str, created_at_str)) => {
                let combo_id = ComboId::parse_str(&combo_id_str).map_err(|e| {
                    ComboAliasRepositoryError::Database(format!("invalid combo id: {e}"))
                })?;
                let created_at = parse_datetime(&created_at_str).map_err(|e| match e {
                    ComboRepositoryError::Database(msg) => ComboAliasRepositoryError::Database(msg),
                    _ => ComboAliasRepositoryError::Database("invalid datetime".to_string()),
                })?;
                Ok(Some(ComboAlias {
                    alias: ModelId::new(alias_str),
                    combo_id,
                    created_at,
                }))
            }
            None => Ok(None),
        }
    }

    async fn list(&self) -> Result<Vec<ComboAlias>, ComboAliasRepositoryError> {
        let conn = self.lock_alias()?;
        let mut stmt = conn
            .prepare("SELECT alias, combo_id, created_at FROM combo_aliases ORDER BY alias ASC")
            .map_err(combo_alias_db_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(combo_alias_db_error)?;

        let mut out = Vec::new();
        for r in rows {
            let (alias_str, combo_id_str, created_at_str) = r.map_err(combo_alias_db_error)?;
            let combo_id = ComboId::parse_str(&combo_id_str).map_err(|e| {
                ComboAliasRepositoryError::Database(format!("invalid combo id: {e}"))
            })?;
            let created_at = parse_datetime(&created_at_str).map_err(|e| match e {
                ComboRepositoryError::Database(msg) => ComboAliasRepositoryError::Database(msg),
                _ => ComboAliasRepositoryError::Database("invalid datetime".to_string()),
            })?;
            out.push(ComboAlias {
                alias: ModelId::new(alias_str),
                combo_id,
                created_at,
            });
        }
        Ok(out)
    }

    async fn create(&self, alias: ComboAlias) -> Result<(), ComboAliasRepositoryError> {
        ComboAlias::validate_alias_format(alias.alias.as_str())
            .map_err(ComboAliasRepositoryError::InvalidAlias)?;

        let conn = self.lock_alias()?;
        let exists = conn
            .query_row(
                "SELECT 1 FROM combos WHERE id = ?1",
                params![alias.combo_id.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(combo_alias_db_error)?
            .is_some();
        if !exists {
            return Err(ComboAliasRepositoryError::ComboNotFound(alias.combo_id));
        }

        let created = alias.created_at.to_rfc3339();
        let result = conn.execute(
            "INSERT INTO combo_aliases (alias, combo_id, created_at) VALUES (?1, ?2, ?3)",
            params![alias.alias.as_str(), alias.combo_id.to_string(), created],
        );
        match result {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
            {
                Err(ComboAliasRepositoryError::ComboNotFound(alias.combo_id))
            }
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY =>
            {
                Err(ComboAliasRepositoryError::AlreadyExists(
                    alias.alias.clone(),
                ))
            }
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_CHECK =>
            {
                Err(ComboAliasRepositoryError::InvalidAlias(format!(
                    "alias '{}' violates storage constraints",
                    alias.alias
                )))
            }
            Err(e) => Err(combo_alias_db_error(e)),
        }
    }

    async fn delete(&self, alias: &ModelId) -> Result<bool, ComboAliasRepositoryError> {
        let conn = self.lock_alias()?;
        let rows = conn
            .execute(
                "DELETE FROM combo_aliases WHERE alias = ?1",
                params![alias.as_str()],
            )
            .map_err(combo_alias_db_error)?;
        Ok(rows > 0)
    }
}

// Helper functions

type RawComboRow = (String, String, String, String, String);
type RawComboStepWithIdRow = (String, String, String, Option<String>, u8);

fn read_combo_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawComboRow> {
    Ok((
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
        row.get::<_, String>(3)?,
        row.get::<_, String>(4)?,
    ))
}

fn parse_combo_row(
    (id_str, name, strategy_str, created_at_str, updated_at_str): RawComboRow,
) -> Result<Combo, ComboRepositoryError> {
    let id = ComboId::parse_str(&id_str)
        .map_err(|e| ComboRepositoryError::Database(format!("invalid combo id: {e}")))?;
    let strategy = parse_strategy(&strategy_str)?;
    let created_at = parse_datetime(&created_at_str)?;
    let updated_at = parse_datetime(&updated_at_str)?;

    Ok(Combo {
        id,
        name,
        strategy,
        steps: Vec::new(),
        created_at,
        updated_at,
    })
}

fn read_combo_step_with_combo_id_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<RawComboStepWithIdRow> {
    Ok((
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
        row.get::<_, Option<String>>(3)?,
        row.get::<_, u8>(4)?,
    ))
}

fn parse_combo_step_with_combo_id(
    (combo_id_str, provider_id_str, model_str, connection_id_str, priority): RawComboStepWithIdRow,
) -> Result<(ComboId, ComboStep), ComboRepositoryError> {
    let combo_id = ComboId::parse_str(&combo_id_str)
        .map_err(|e| ComboRepositoryError::Database(format!("invalid combo id: {e}")))?;
    let connection_id =
        match connection_id_str {
            Some(id_str) => Some(ConnectionId::parse_str(&id_str).map_err(|e| {
                ComboRepositoryError::Database(format!("invalid connection id: {e}"))
            })?),
            None => None,
        };

    Ok((
        combo_id,
        ComboStep {
            provider_id: ProviderId::new(provider_id_str),
            model: ModelId::new(model_str),
            connection_id,
            priority,
        },
    ))
}

fn sql_placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn load_steps(
    conn: &Connection,
    combo_id: &ComboId,
) -> Result<Vec<ComboStep>, ComboRepositoryError> {
    let mut stmt = conn
        .prepare(
            "SELECT provider_id, model, connection_id, priority
             FROM combo_steps
             WHERE combo_id = ?1
             ORDER BY step_order ASC",
        )
        .map_err(db_error)?;

    let step_rows = stmt
        .query_map(params![combo_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, u8>(3)?,
            ))
        })
        .map_err(db_error)?;

    let mut steps = Vec::new();
    for step_row in step_rows {
        let (provider_id_str, model_str, connection_id_str, priority) =
            step_row.map_err(db_error)?;

        let connection_id = match connection_id_str {
            Some(id_str) => Some(ConnectionId::parse_str(&id_str).map_err(|e| {
                ComboRepositoryError::Database(format!("invalid connection id: {e}"))
            })?),
            None => None,
        };

        steps.push(ComboStep {
            provider_id: ProviderId::new(provider_id_str),
            model: ModelId::new(model_str),
            connection_id,
            priority,
        });
    }

    Ok(steps)
}

fn parse_strategy(s: &str) -> Result<ComboStrategy, ComboRepositoryError> {
    match s {
        "priority" => Ok(ComboStrategy::Priority),
        _ => Err(ComboRepositoryError::Database(format!(
            "unknown strategy: {s}"
        ))),
    }
}

fn strategy_to_string(strategy: ComboStrategy) -> &'static str {
    match strategy {
        ComboStrategy::Priority => "priority",
    }
}

fn parse_datetime(s: &str) -> Result<DateTime<Utc>, ComboRepositoryError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ComboRepositoryError::Database(format!("invalid datetime: {e}")))
}

fn db_error(e: rusqlite::Error) -> ComboRepositoryError {
    ComboRepositoryError::Database(e.to_string())
}

fn combo_alias_db_error(e: rusqlite::Error) -> ComboAliasRepositoryError {
    ComboAliasRepositoryError::Database(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    async fn setup_test_repo() -> (ComboSqliteRepository, NamedTempFile) {
        let temp_file = NamedTempFile::new().expect("create temp db");
        let repo = ComboSqliteRepository::new(temp_file.path()).expect("create repo");

        // Run migration to create tables
        let conn = repo.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS combos (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                strategy TEXT NOT NULL,
                weights TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_combos_name ON combos(name COLLATE NOCASE);

            CREATE TABLE IF NOT EXISTS combo_steps (
                combo_id TEXT NOT NULL,
                step_order INTEGER NOT NULL,
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                connection_id TEXT,
                priority INTEGER NOT NULL,
                PRIMARY KEY (combo_id, step_order),
                FOREIGN KEY (combo_id) REFERENCES combos(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_combo_steps_combo_id ON combo_steps(combo_id);
            "#,
        )
        .expect("run migration");
        drop(conn);

        (repo, temp_file)
    }

    fn create_test_combo(name: &str, steps: Vec<ComboStep>) -> Combo {
        Combo::new(name.to_string(), ComboStrategy::Priority, steps)
    }

    #[tokio::test]
    async fn create_and_find_combo() {
        let (repo, _temp) = setup_test_repo().await;

        let combo = create_test_combo(
            "test-combo",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");

        let found = ComboRepositoryPort::find(&repo, &combo.id)
            .await
            .expect("find combo");
        assert!(found.is_some());
        let found = found.unwrap();
        assert_eq!(found.name, "test-combo");
        assert_eq!(found.steps.len(), 1);
        assert_eq!(found.steps[0].priority, 1);
    }

    #[tokio::test]
    async fn create_and_find_combo_preserves_connection_id() {
        let (repo, _temp) = setup_test_repo().await;
        let connection_id = shared_kernel::ConnectionId::new();
        let combo = create_test_combo(
            "connection-bound",
            vec![ComboStep {
                provider_id: ProviderId::new("openai-primary"),
                model: ModelId::new("gpt-4o"),
                connection_id: Some(connection_id),
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");
        let found = ComboRepositoryPort::find(&repo, &combo.id)
            .await
            .expect("find combo")
            .expect("combo exists");

        assert_eq!(found.steps[0].connection_id, Some(connection_id));
        assert_eq!(
            found.steps[0].provider_id,
            ProviderId::new("openai-primary")
        );
    }

    #[tokio::test]
    async fn find_by_name_case_insensitive() {
        let (repo, _temp) = setup_test_repo().await;

        let combo = create_test_combo(
            "Test-Combo",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");

        let found = ComboRepositoryPort::find_by_name(&repo, "test-combo")
            .await
            .expect("find by name");
        assert!(found.is_some());
        assert_eq!(found.unwrap().name, "Test-Combo");
    }

    #[tokio::test]
    async fn create_rejects_duplicate_name() {
        let (repo, _temp) = setup_test_repo().await;

        let combo1 = create_test_combo(
            "duplicate",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        let combo2 = create_test_combo(
            "Duplicate",
            vec![ComboStep {
                provider_id: ProviderId::new("anthropic"),
                model: ModelId::new("claude-opus-4"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo1)
            .await
            .expect("create first combo");
        let result = ComboRepositoryPort::create(&repo, &combo2).await;
        assert!(matches!(
            result,
            Err(ComboRepositoryError::DuplicateName(_))
        ));
    }

    #[tokio::test]
    async fn update_combo_replaces_steps() {
        let (repo, _temp) = setup_test_repo().await;

        let mut combo = create_test_combo(
            "test",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");

        // Update with new steps
        combo.steps = vec![
            ComboStep {
                provider_id: ProviderId::new("anthropic"),
                model: ModelId::new("claude-opus-4"),
                connection_id: None,
                priority: 1,
            },
            ComboStep {
                provider_id: ProviderId::new("ollama"),
                model: ModelId::new("llama3.1:70b"),
                connection_id: None,
                priority: 2,
            },
        ];

        ComboRepositoryPort::update(&repo, &combo)
            .await
            .expect("update combo");

        let found = ComboRepositoryPort::find(&repo, &combo.id)
            .await
            .expect("find combo")
            .unwrap();
        assert_eq!(found.steps.len(), 2);
        assert_eq!(found.steps[0].provider_id, ProviderId::new("anthropic"));
        assert_eq!(found.steps[1].provider_id, ProviderId::new("ollama"));
    }

    #[tokio::test]
    async fn delete_combo_cascades_to_steps() {
        let (repo, _temp) = setup_test_repo().await;

        let combo = create_test_combo(
            "test",
            vec![
                ComboStep {
                    provider_id: ProviderId::new("openai"),
                    model: ModelId::new("gpt-4o"),
                    connection_id: None,
                    priority: 1,
                },
                ComboStep {
                    provider_id: ProviderId::new("anthropic"),
                    model: ModelId::new("claude-opus-4"),
                    connection_id: None,
                    priority: 2,
                },
            ],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");
        ComboRepositoryPort::delete(&repo, &combo.id)
            .await
            .expect("delete combo");

        let found = ComboRepositoryPort::find(&repo, &combo.id)
            .await
            .expect("find after delete");
        assert!(found.is_none());
    }

    #[tokio::test]
    async fn delete_nonexistent_combo_returns_not_found() {
        let (repo, _temp) = setup_test_repo().await;
        let result = ComboRepositoryPort::delete(&repo, &ComboId::new()).await;
        assert!(matches!(result, Err(ComboRepositoryError::NotFound(_))));
    }

    #[tokio::test]
    async fn list_returns_combos_ordered_by_created_at_desc() {
        let (repo, _temp) = setup_test_repo().await;

        let combo1 = create_test_combo(
            "first",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        let combo2 = create_test_combo(
            "second",
            vec![ComboStep {
                provider_id: ProviderId::new("anthropic"),
                model: ModelId::new("claude-opus-4"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo1)
            .await
            .expect("create first");
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
        ComboRepositoryPort::create(&repo, &combo2)
            .await
            .expect("create second");

        let list = ComboRepositoryPort::list(&repo).await.expect("list combos");
        assert_eq!(list.len(), 2);
        // Most recent first
        assert_eq!(list[0].name, "second");
        assert_eq!(list[1].name, "first");
    }

    #[tokio::test]
    async fn create_rejects_invalid_combo() {
        let (repo, _temp) = setup_test_repo().await;

        let combo = create_test_combo("", vec![]); // Empty name and empty steps

        let result = ComboRepositoryPort::create(&repo, &combo).await;
        assert!(matches!(result, Err(ComboRepositoryError::Validation(_))));
    }

    #[tokio::test]
    async fn update_rejects_invalid_combo() {
        let (repo, _temp) = setup_test_repo().await;

        let mut combo = create_test_combo(
            "valid",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        ComboRepositoryPort::create(&repo, &combo)
            .await
            .expect("create combo");

        // Make it invalid
        combo.steps = vec![];

        let result = ComboRepositoryPort::update(&repo, &combo).await;
        assert!(matches!(result, Err(ComboRepositoryError::Validation(_))));
    }

    #[tokio::test]
    async fn update_nonexistent_combo_returns_not_found() {
        let (repo, _temp) = setup_test_repo().await;

        let combo = create_test_combo(
            "test",
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );

        let result = ComboRepositoryPort::update(&repo, &combo).await;
        assert!(matches!(result, Err(ComboRepositoryError::NotFound(_))));
    }

    #[tokio::test]
    async fn list_executes_two_queries_and_preserves_order_and_zero_step_combos() {
        let (repo, _temp) = setup_test_repo().await;

        let base_time = Utc::now();
        let zero_step_id = ComboId::new();

        // Insert a zero-step combo directly to ensure list handles zero-step rows
        {
            let conn = repo.conn.lock().unwrap();
            let ts = (base_time - chrono::Duration::seconds(10)).to_rfc3339();
            conn.execute(
                "INSERT INTO combos (id, name, strategy, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![zero_step_id.to_string(), "zero-steps", "priority", ts, ts],
            )
            .expect("insert zero-step combo");
        }

        // Seed 15 combos with 3 steps each and deterministic ascending created_at
        for idx in 0..15usize {
            let mut combo = create_test_combo(
                &format!("combo-{idx:02}"),
                vec![
                    ComboStep {
                        provider_id: ProviderId::new("openai"),
                        model: ModelId::new(format!("model-a-{idx}")),
                        connection_id: None,
                        priority: 1,
                    },
                    ComboStep {
                        provider_id: ProviderId::new("anthropic"),
                        model: ModelId::new(format!("model-b-{idx}")),
                        connection_id: None,
                        priority: 2,
                    },
                    ComboStep {
                        provider_id: ProviderId::new("gemini"),
                        model: ModelId::new(format!("model-c-{idx}")),
                        connection_id: None,
                        priority: 3,
                    },
                ],
            );
            let ts = base_time + chrono::Duration::seconds(idx as i64);
            combo.created_at = ts;
            combo.updated_at = ts;
            ComboRepositoryPort::create(&repo, &combo)
                .await
                .expect("create combo");
        }

        repo.reset_query_count();
        let listed = ComboRepositoryPort::list(&repo).await.expect("list combos");

        assert_eq!(
            repo.query_count(),
            2,
            "ComboSqliteRepository::list must execute exactly 2 SQLite queries regardless of combo count"
        );
        assert_eq!(listed.len(), 16);
        // Most recent first (created_at DESC)
        assert_eq!(listed[0].name, "combo-14");
        assert_eq!(listed[14].name, "combo-00");
        assert_eq!(listed[15].name, "zero-steps");
        assert!(listed[15].steps.is_empty());

        // Verify step_order ASC is preserved for every combo
        for combo in &listed[..15] {
            assert_eq!(combo.steps.len(), 3);
            assert_eq!(combo.steps[0].priority, 1);
            assert_eq!(combo.steps[1].priority, 2);
            assert_eq!(combo.steps[2].priority, 3);
            assert_eq!(combo.steps[0].provider_id, ProviderId::new("openai"));
            assert_eq!(combo.steps[1].provider_id, ProviderId::new("anthropic"));
            assert_eq!(combo.steps[2].provider_id, ProviderId::new("gemini"));
        }
    }

    #[tokio::test]
    async fn find_many_chunks_at_400_ids_preserves_steps_and_ignores_missing() {
        let (repo, _temp) = setup_test_repo().await;

        // Empty input executes zero queries
        repo.reset_query_count();
        let empty = ComboRepositoryPort::find_many(&repo, &[])
            .await
            .expect("empty find_many");
        assert!(empty.is_empty());
        assert_eq!(repo.query_count(), 0);

        // Insert 405 combos directly in a single transaction for fast test setup
        let mut all_ids = Vec::with_capacity(405);
        {
            let mut conn = repo.conn.lock().unwrap();
            let tx = conn.transaction().expect("begin tx");
            let now = Utc::now().to_rfc3339();
            for idx in 0..405usize {
                let id = ComboId::new();
                all_ids.push(id);
                tx.execute(
                    "INSERT INTO combos (id, name, strategy, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id.to_string(),
                        format!("bulk-{idx:03}"),
                        "priority",
                        now,
                        now
                    ],
                )
                .expect("insert combo");
                for step_order in 0..2i64 {
                    tx.execute(
                        "INSERT INTO combo_steps (combo_id, step_order, provider_id, model, connection_id, priority)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            id.to_string(),
                            step_order,
                            if step_order == 0 { "openai" } else { "anthropic" },
                            format!("model-{step_order}"),
                            Option::<String>::None,
                            (step_order + 1) as u8,
                        ],
                    )
                    .expect("insert step");
                }
            }
            tx.commit().expect("commit tx");
        }

        // Single chunk with missing ID and duplicate ID -> 2 queries
        let subset_ids = vec![all_ids[0], all_ids[1], ComboId::new(), all_ids[0]];
        repo.reset_query_count();
        let subset = ComboRepositoryPort::find_many(&repo, &subset_ids)
            .await
            .expect("subset find_many");
        assert_eq!(repo.query_count(), 2);
        assert_eq!(subset.len(), 2);
        for combo in &subset {
            assert_eq!(combo.steps.len(), 2);
            assert_eq!(combo.steps[0].priority, 1);
            assert_eq!(combo.steps[1].priority, 2);
        }

        // 405 unique IDs + 2 missing IDs = 407 unique IDs -> 2 chunks -> 4 queries
        let mut multi_chunk_ids = all_ids.clone();
        multi_chunk_ids.push(ComboId::new());
        multi_chunk_ids.push(ComboId::new());
        repo.reset_query_count();
        let found = ComboRepositoryPort::find_many(&repo, &multi_chunk_ids)
            .await
            .expect("multi-chunk find_many");
        assert_eq!(
            repo.query_count(),
            4,
            "407 unique IDs must execute 2 queries per 400-ID chunk (4 total)"
        );
        assert_eq!(found.len(), 405);
        assert!(found.iter().all(|c| c.steps.len() == 2));
    }
}
