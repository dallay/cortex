// audit-sqlite — SQLite-backed implementation of AuditPort

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rook_core::{
    ApiKeyId, AuditEntry, AuditPort, ConnectionQuotaRollup, CostBreakdown, Pagination,
    QuotaObservation, QuotaObservationQuery, QuotaObservationRecorderPort, QuotaRollup,
    QuotaTrendPointRollup, QuotaWindowRollup, RequestStatus, UsageEntry, UsageFilters,
    UsageRecorderPort, UsageSummary,
};
use rusqlite::{params, Connection};
use shared_kernel::{ConnectionId, CortexError, CortexResult, ModelId, ProviderId, RequestId};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{mpsc, Mutex};

const QUOTA_OBSERVATION_QUEUE_CAPACITY: usize = 1024;

/// SQLite-backed audit log.
///
/// Schema:
///   CREATE TABLE audit (
///     id          INTEGER PRIMARY KEY AUTOINCREMENT,
///     request_id  TEXT NOT NULL,
///     provider    TEXT NOT NULL,
///     model       TEXT NOT NULL,
///     status      TEXT NOT NULL,
///     prompt_tokens      INTEGER,
///     completion_tokens  INTEGER,
///     total_tokens       INTEGER,
///     estimated_cost_usd REAL,
///     latency_ms  INTEGER NOT NULL,
///     timestamp   TEXT NOT NULL,
///     combo_id TEXT,
///     combo_step_index INTEGER,
///     connection_id TEXT,
///     provider_runtime_id TEXT
///   );
pub struct SqliteAudit {
    conn: Arc<StdMutex<Connection>>,
}

impl SqliteAudit {
    pub fn new(db_path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let conn = Connection::open(db_path)?;
        db_migration::connection::configure_connection(&conn)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS audit (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                request_id  TEXT NOT NULL,
                provider    TEXT NOT NULL,
                model       TEXT NOT NULL,
                status      TEXT NOT NULL,
                prompt_tokens      INTEGER,
                completion_tokens  INTEGER,
                total_tokens       INTEGER,
                estimated_cost_usd REAL,
                latency_ms  INTEGER NOT NULL,
                timestamp   TEXT NOT NULL,
                combo_id TEXT,
                combo_step_index INTEGER,
                connection_id TEXT,
                provider_runtime_id TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_audit_request_id ON audit(request_id);
            CREATE INDEX IF NOT EXISTS idx_audit_provider ON audit(provider);
            CREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit(timestamp);",
        )?;
        Ok(Self {
            conn: Arc::new(StdMutex::new(conn)),
        })
    }
}

#[async_trait]
impl AuditPort for SqliteAudit {
    async fn record(&self, entry: AuditEntry) -> CortexResult<()> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let status_str = match entry.status {
                RequestStatus::Success => "success",
                RequestStatus::Failure => "failure",
                RequestStatus::RateLimited => "rate_limited",
                RequestStatus::Timeout => "timeout",
            };

            let (prompt_tokens, completion_tokens, total_tokens, estimated_cost) = entry
                .usage
                .map(|u| {
                    (
                        u.prompt_tokens,
                        u.completion_tokens,
                        u.total_tokens,
                        u.estimated_cost_usd,
                    )
                })
                .unwrap_or((0, 0, 0, None));

            let conn = connection
                .lock()
                .map_err(|_| CortexError::provider("sqlite audit mutex poisoned"))?;
            conn.execute(
                "INSERT INTO audit
                 (request_id, provider, model, status,
                  prompt_tokens, completion_tokens, total_tokens, estimated_cost_usd,
                  latency_ms, timestamp, combo_id, combo_step_index,
                  connection_id, provider_runtime_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    entry.request_id.to_string(),
                    entry.provider.to_string(),
                    entry.model.to_string(),
                    status_str,
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    estimated_cost,
                    entry.latency_ms as i64,
                    entry.timestamp.to_rfc3339(),
                    entry.combo_id.map(|id| id.to_string()),
                    entry.combo_step_index.map(|index| index as i64),
                    entry.connection_id.map(|id| id.to_string()),
                    entry.provider_runtime_id.map(|id| id.to_string()),
                ],
            )
            .map_err(|e| CortexError::provider(format!("sqlite insert failed: {e}")))?;

            Ok(())
        })
        .await
        .map_err(|error| CortexError::provider(format!("sqlite audit task failed: {error}")))?
    }
}

/// SQLite-backed usage history repository.
pub struct SqliteUsageRepository {
    conn: Arc<Mutex<Connection>>,
    quota_observation_sender: StdMutex<Option<mpsc::Sender<Vec<QuotaObservation>>>>,
    quota_observation_worker: StdMutex<Option<std::thread::JoinHandle<usize>>>,
    shutdown_lock: Mutex<()>,
}

impl SqliteUsageRepository {
    pub fn new(db_path: &Path) -> CortexResult<Self> {
        let conn = Connection::open(db_path)
            .map_err(|e| CortexError::provider(format!("sqlite open failed: {e}")))?;
        // Schema (usage_history table and indexes) is managed by db-migration/V2__usage_history.sql.
        // Calling code must run run_startup_migrations() before using the repository.
        db_migration::connection::configure_connection(&conn)
            .map_err(|e| CortexError::provider(format!("sqlite pragma setup failed: {e}")))?;
        let worker_conn = Connection::open(db_path)
            .map_err(|e| CortexError::provider(format!("sqlite quota worker open failed: {e}")))?;
        db_migration::connection::configure_connection(&worker_conn).map_err(|e| {
            CortexError::provider(format!("sqlite quota worker pragma setup failed: {e}"))
        })?;
        let (quota_observation_sender, receiver) = mpsc::channel(QUOTA_OBSERVATION_QUEUE_CAPACITY);
        let quota_observation_worker = std::thread::Builder::new()
            .name("quota-observation-writer".to_string())
            .spawn(move || quota_observation_worker(worker_conn, receiver))
            .map_err(|e| CortexError::provider(format!("sqlite quota worker spawn failed: {e}")))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            quota_observation_sender: StdMutex::new(Some(quota_observation_sender)),
            quota_observation_worker: StdMutex::new(Some(quota_observation_worker)),
            shutdown_lock: Mutex::new(()),
        })
    }

    pub async fn delete_older_than(&self, retention_days: u32) -> CortexResult<u64> {
        let mut total_deleted: u64 = 0;

        loop {
            // Hold the shared connection only for one batch. Quota preflight reads
            // can acquire it between retention transactions.
            let connection = Arc::clone(&self.conn);
            let deleted = tokio::task::spawn_blocking(move || -> CortexResult<usize> {
                let conn = connection.blocking_lock();
                let cutoff = format!("datetime('now', '-' || {} || ' days')", retention_days);
                let batch: Vec<i64> = conn
                    .prepare(&format!(
                        "SELECT rowid FROM usage_history WHERE timestamp < {cutoff} LIMIT 1000"
                    ))
                    .map_err(|e| CortexError::provider(format!("sqlite prepare failed: {e}")))?
                    .query_map([], |row| row.get::<_, i64>(0))
                    .map_err(|e| CortexError::provider(format!("sqlite select failed: {e}")))?
                    .filter_map(|row| row.ok())
                    .collect();

                if batch.is_empty() {
                    return Ok(0);
                }

                let tx = conn.unchecked_transaction().map_err(|e| {
                    CortexError::provider(format!("sqlite transaction failed: {e}"))
                })?;
                let placeholders = batch.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                let deleted = tx
                    .execute(
                        &format!("DELETE FROM usage_history WHERE rowid IN ({placeholders})"),
                        rusqlite::params_from_iter(batch.iter()),
                    )
                    .map_err(|e| CortexError::provider(format!("sqlite delete failed: {e}")))?;
                tx.commit()
                    .map_err(|e| CortexError::provider(format!("sqlite commit failed: {e}")))?;
                Ok(deleted)
            })
            .await
            .map_err(|error| {
                CortexError::provider(format!("sqlite usage retention task failed: {error}"))
            })??;

            if deleted == 0 {
                break;
            }

            total_deleted += deleted as u64;
            if deleted < 1000 {
                break;
            }
        }

        Ok(total_deleted)
    }

    /// Delete only expired upstream quota observations; local usage is untouched.
    ///
    /// Batched like [`Self::delete_older_than`]: SELECT rowid batches of 1000
    /// deleted inside a transaction per batch, so a large expired backlog
    /// never holds a single long write transaction.
    pub async fn delete_quota_observations_older_than(
        &self,
        retention_days: u32,
    ) -> CortexResult<u64> {
        let mut total_deleted: u64 = 0;

        loop {
            // Release the shared connection after each committed batch so a
            // latest-observation read can run between retention transactions.
            let connection = Arc::clone(&self.conn);
            let deleted = tokio::task::spawn_blocking(move || -> CortexResult<usize> {
                let conn = connection.blocking_lock();
                let cutoff = format!("datetime('now', '-' || {} || ' days')", retention_days);
                let batch: Vec<i64> = conn
                    .prepare(&format!(
                        "SELECT rowid FROM provider_quota_observations
                         WHERE datetime(observed_at) < {cutoff} LIMIT 1000"
                    ))
                    .map_err(|e| CortexError::provider(format!("sqlite prepare failed: {e}")))?
                    .query_map([], |row| row.get::<_, i64>(0))
                    .map_err(|e| CortexError::provider(format!("sqlite select failed: {e}")))?
                    .filter_map(|row| row.ok())
                    .collect();

                if batch.is_empty() {
                    return Ok(0);
                }

                let tx = conn.unchecked_transaction().map_err(|e| {
                    CortexError::provider(format!("sqlite transaction failed: {e}"))
                })?;
                let placeholders = batch.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                tx.execute(
                    &format!(
                        "DELETE FROM provider_quota_observation_latest
                         WHERE observation_id IN ({placeholders})"
                    ),
                    rusqlite::params_from_iter(batch.iter()),
                )
                .map_err(|e| {
                    CortexError::provider(format!("sqlite quota latest retention failed: {e}"))
                })?;
                let deleted = tx
                    .execute(
                        &format!(
                            "DELETE FROM provider_quota_observations WHERE rowid IN ({placeholders})"
                        ),
                        rusqlite::params_from_iter(batch.iter()),
                    )
                    .map_err(|e| {
                        CortexError::provider(format!("sqlite quota retention failed: {e}"))
                    })?;
                tx.commit()
                    .map_err(|e| CortexError::provider(format!("sqlite commit failed: {e}")))?;
                Ok(deleted)
            })
            .await
            .map_err(|error| {
                CortexError::provider(format!("sqlite quota retention task failed: {error}"))
            })??;

            if deleted == 0 {
                break;
            }

            total_deleted += deleted as u64;
            if deleted < 1000 {
                break;
            }
        }

        Ok(total_deleted)
    }
}

#[async_trait]
impl QuotaObservationRecorderPort for SqliteUsageRepository {
    async fn record_observation(&self, observation: QuotaObservation) -> CortexResult<()> {
        self.record_observations(vec![observation]).await?;
        Ok(())
    }

    async fn record_observations(&self, observations: Vec<QuotaObservation>) -> CortexResult<()> {
        if observations.is_empty() {
            return Ok(());
        }
        let sender = self
            .quota_observation_sender
            .lock()
            .expect("quota sender mutex poisoned");
        if let Some(sender) = sender.as_ref() {
            enqueue_quota_observation_batch(sender, observations);
        } else {
            // Explicit shutdown has closed the recorder; preserve provider success semantics.
            metrics::counter!("quota_observation_dropped_total").increment(1);
            tracing::warn!("dropping quota observation batch because writer is shutting down");
        }
        Ok(())
    }

    async fn list_observations(
        &self,
        provider: Option<ProviderId>,
    ) -> CortexResult<Vec<QuotaObservation>> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = connection.blocking_lock();
            let mut stmt = conn
                .prepare(
                    "SELECT provider_kind, provider_runtime_id, connection_id, metric, source,
                            scope, window, quota_limit, remaining, reset_at,
                            reset_after_milliseconds, observed_at
                     FROM provider_quota_observations
                     WHERE (?1 IS NULL OR provider_runtime_id = ?1)
                     ORDER BY observed_at DESC, id DESC",
                )
                .map_err(|e| {
                    CortexError::provider(format!("sqlite quota list prepare failed: {e}"))
                })?;
            let rows = stmt
                .query_map(
                    [provider.map(|id| id.to_string())],
                    map_quota_observation_row,
                )
                .map_err(|e| CortexError::provider(format!("sqlite quota list failed: {e}")))?;
            rows.map(|row| {
                row.map_err(|e| CortexError::provider(format!("sqlite quota row failed: {e}")))
            })
            .collect()
        })
        .await
        .map_err(|error| CortexError::provider(format!("sqlite quota list task failed: {error}")))?
    }

    /// Read the newest observation of each series from the series index.
    ///
    /// The query walks the ordered series prefix instead of ranking or limiting
    /// raw historical rows, so older observations for a chatty series cannot
    /// crowd out a different series.
    async fn latest_observations(
        &self,
        query: &QuotaObservationQuery,
    ) -> CortexResult<Vec<QuotaObservation>> {
        let connection = Arc::clone(&self.conn);
        let query = query.clone();
        tokio::task::spawn_blocking(move || {
            let conn = connection.blocking_lock();
            let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
            let mut sql = String::from(
                "SELECT observation.provider_kind, observation.provider_runtime_id,
                        observation.connection_id, observation.metric, observation.source,
                        observation.scope, observation.window, observation.quota_limit,
                        observation.remaining, observation.reset_at,
                        observation.reset_after_milliseconds, observation.observed_at
                 FROM provider_quota_observation_latest AS latest
                 JOIN provider_quota_observations AS observation
                   ON observation.id = latest.observation_id",
            );
            let mut filters: Vec<String> = Vec::new();

            if !query.connection_ids.is_empty() {
                let placeholders = vec!["?"; query.connection_ids.len()].join(",");
                filters.push(format!("latest.connection_id IN ({placeholders})"));
                for connection_id in &query.connection_ids {
                    params.push(Box::new(connection_id.to_string()));
                }
            }
            if let Some(provider) = &query.provider {
                filters.push("latest.provider_runtime_id = ?".to_string());
                params.push(Box::new(provider.to_string()));
            }
            if let Some(metric) = &query.metric {
                filters.push("latest.metric = ?".to_string());
                params.push(Box::new(metric.clone()));
            }
            if let Some(source) = &query.source {
                filters.push("latest.source = ?".to_string());
                params.push(Box::new(source.clone()));
            }

            if !filters.is_empty() {
                sql.push_str(" WHERE ");
                sql.push_str(&filters.join(" AND "));
            }
            sql.push_str(" ORDER BY observation.observed_at DESC, observation.id DESC LIMIT ?");
            params.push(Box::new(query.clamped_limit() as i64));

            let mut stmt = conn.prepare(&sql).map_err(|e| {
                CortexError::provider(format!("sqlite quota latest prepare failed: {e}"))
            })?;
            let rows = stmt
                .query_map(
                    rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
                    map_quota_observation_row,
                )
                .map_err(|e| CortexError::provider(format!("sqlite quota latest failed: {e}")))?;
            rows.map(|row| {
                row.map_err(|e| CortexError::provider(format!("sqlite quota row failed: {e}")))
            })
            .collect()
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite quota latest task failed: {error}"))
        })?
    }
}

impl SqliteUsageRepository {
    /// Closes the quota writer, drains all accepted batches, and joins its thread.
    ///
    /// Call this during application shutdown, after stopping producers. Dropping the
    /// repository without explicit shutdown detaches the worker rather than blocking
    /// whichever thread releases the final repository reference.
    pub async fn shutdown(&self) -> CortexResult<()> {
        let _shutdown_guard = self.shutdown_lock.lock().await;
        self.quota_observation_sender
            .lock()
            .expect("quota sender mutex poisoned")
            .take();
        let worker = self
            .quota_observation_worker
            .lock()
            .expect("quota worker mutex poisoned")
            .take();
        if let Some(worker) = worker {
            let failed_batches = tokio::task::spawn_blocking(move || worker.join())
                .await
                .map_err(|error| {
                    CortexError::provider(format!("quota writer shutdown task failed: {error}"))
                })?
                .map_err(|_| CortexError::provider("quota observation writer thread panicked"))?;
            if failed_batches > 0 {
                tracing::error!(
                    failed_batches,
                    "quota observation worker exited with write failures"
                );
            }
        }
        Ok(())
    }
}

/// Map one `provider_quota_observations` row into the domain model.
fn map_quota_observation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<QuotaObservation> {
    let provider_id: String = row.get(0)?;
    // Legacy rows may still carry pre-migration spellings; the descriptor
    // alias map resolves them so no stored observation is dropped.
    let provider_id = rook_core::descriptor_for(&provider_id)
        .ok_or_else(|| {
            rusqlite::Error::InvalidColumnType(
                0,
                "provider_kind".to_string(),
                rusqlite::types::Type::Text,
            )
        })?
        .id
        .to_string();
    let connection_id: Option<String> = row.get(2)?;
    let connection_id = connection_id
        .map(|id| {
            ConnectionId::parse_str(&id).map_err(|_| {
                rusqlite::Error::InvalidColumnType(
                    2,
                    "connection_id".to_string(),
                    rusqlite::types::Type::Text,
                )
            })
        })
        .transpose()?;
    let reset_at: Option<String> = row.get(9)?;
    let reset_at = reset_at
        .map(|value| {
            DateTime::parse_from_rfc3339(&value)
                .map(|date| date.with_timezone(&Utc))
                .map_err(|_| {
                    rusqlite::Error::InvalidColumnType(
                        9,
                        "reset_at".to_string(),
                        rusqlite::types::Type::Text,
                    )
                })
        })
        .transpose()?;
    let observed_at: String = row.get(11)?;
    let observed_at = DateTime::parse_from_rfc3339(&observed_at)
        .map(|date| date.with_timezone(&Utc))
        .map_err(|_| {
            rusqlite::Error::InvalidColumnType(
                11,
                "observed_at".to_string(),
                rusqlite::types::Type::Text,
            )
        })?;
    let reset_after_milliseconds: Option<i64> = row.get(10)?;
    Ok(QuotaObservation {
        provider_id,
        provider: ProviderId::new(row.get::<_, String>(1)?),
        connection_id,
        metric: row.get(3)?,
        source: row.get(4)?,
        scope: row.get(5)?,
        window: row.get(6)?,
        limit: row.get(7)?,
        remaining: row.get(8)?,
        reset_at,
        reset_after_milliseconds: reset_after_milliseconds
            .map(|value| {
                u64::try_from(value).map_err(|_| {
                    rusqlite::Error::InvalidColumnType(
                        10,
                        "reset_after_milliseconds".to_string(),
                        rusqlite::types::Type::Integer,
                    )
                })
            })
            .transpose()?,
        observed_at,
    })
}

fn enqueue_quota_observation_batch(
    sender: &mpsc::Sender<Vec<QuotaObservation>>,
    observations: Vec<QuotaObservation>,
) -> bool {
    // Intentionally nonblocking: on a full/closed queue, the whole response batch is
    // dropped rather than delaying or changing the provider response.
    match sender.try_send(observations) {
        Ok(()) => true,
        Err(error) => {
            metrics::counter!("quota_observation_dropped_total").increment(1);
            tracing::warn!(%error, "dropping quota observation batch because writer queue is unavailable");
            false
        }
    }
}

fn quota_observation_worker(
    conn: Connection,
    mut receiver: mpsc::Receiver<Vec<QuotaObservation>>,
) -> usize {
    let mut failed_batches = 0;
    while let Some(first_batch) = receiver.blocking_recv() {
        // Keep each provider response as its own transaction. A malformed/failed
        // batch cannot roll back unrelated observations queued behind it.
        if let Err(error) = persist_quota_observations(&conn, &first_batch) {
            failed_batches += 1;
            metrics::counter!("quota_observation_write_failed_total").increment(1);
            tracing::warn!(%error, count = first_batch.len(), "failed to persist quota observation batch");
        }
    }
    failed_batches
}

fn persist_quota_observations(
    conn: &Connection,
    observations: &[QuotaObservation],
) -> CortexResult<()> {
    if observations.is_empty() {
        return Ok(());
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| CortexError::provider(format!("sqlite quota transaction failed: {e}")))?;
    for observation in observations {
        let reset_after_milliseconds = observation
            .reset_after_milliseconds
            .map(i64::try_from)
            .transpose()
            .map_err(|e| CortexError::provider(format!("invalid quota reset duration: {e}")))?;
        tx.execute(
            "INSERT INTO provider_quota_observations (
                provider_kind, provider_runtime_id, connection_id, metric, source,
                scope, window, quota_limit, remaining, reset_at,
                reset_after_milliseconds, observed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                observation.provider_id.as_str(),
                observation.provider.to_string(),
                observation.connection_id.map(|id| id.to_string()),
                observation.metric,
                observation.source,
                observation.scope,
                observation.window,
                observation.limit,
                observation.remaining,
                observation.reset_at.map(|value| value.to_rfc3339()),
                reset_after_milliseconds,
                observation.observed_at.to_rfc3339(),
            ],
        )
        .map_err(|e| CortexError::provider(format!("sqlite quota insert failed: {e}")))?;
        let observation_id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM provider_quota_observation_latest
             WHERE connection_id IS ?1 AND metric = ?2 AND scope IS ?3
               AND window IS ?4 AND source = ?5 AND provider_runtime_id = ?6
               AND EXISTS (
                   SELECT 1 FROM provider_quota_observations AS previous
                   WHERE previous.id = provider_quota_observation_latest.observation_id
                     AND (previous.observed_at < ?7
                          OR (previous.observed_at = ?7 AND previous.id < ?8))
               )",
            params![
                observation.connection_id.map(|id| id.to_string()),
                observation.metric,
                observation.scope,
                observation.window,
                observation.source,
                observation.provider.to_string(),
                observation.observed_at.to_rfc3339(),
                observation_id,
            ],
        )
        .map_err(|e| CortexError::provider(format!("sqlite quota latest delete failed: {e}")))?;
        tx.execute(
            "INSERT INTO provider_quota_observation_latest (
                connection_id, metric, scope, window, source, provider_runtime_id, observation_id
             )
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
             WHERE NOT EXISTS (
                 SELECT 1 FROM provider_quota_observation_latest AS latest
                 WHERE latest.connection_id IS ?1 AND latest.metric = ?2
                   AND latest.scope IS ?3 AND latest.window IS ?4
                   AND latest.source = ?5 AND latest.provider_runtime_id = ?6
             )",
            params![
                observation.connection_id.map(|id| id.to_string()),
                observation.metric,
                observation.scope,
                observation.window,
                observation.source,
                observation.provider.to_string(),
                observation_id,
            ],
        )
        .map_err(|e| CortexError::provider(format!("sqlite quota latest insert failed: {e}")))?;
    }
    tx.commit()
        .map_err(|e| CortexError::provider(format!("sqlite quota commit failed: {e}")))?;
    Ok(())
}

#[async_trait]
impl UsageRecorderPort for SqliteUsageRepository {
    async fn record(&self, entry: UsageEntry) -> CortexResult<()> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = connection.blocking_lock();
            conn.execute(
                "INSERT INTO usage_history (
                    request_id, provider, model, status, requested_tier, api_key_id, connection_id,
                    tokens_prompt, tokens_completion, tokens_cache_read, tokens_cache_creation,
                    tokens_reasoning, ttft_ms, latency_ms, cost_usd, timestamp
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    entry.request_id.to_string(),
                    entry.provider.to_string(),
                    entry.model.to_string(),
                    status_to_str(entry.status),
                    entry.requested_tier,
                    entry.api_key_id.map(|id| id.to_string()),
                    entry.connection_id.map(|id| id.to_string()),
                    entry.tokens_prompt.map(|value| value as i64),
                    entry.tokens_completion.map(|value| value as i64),
                    entry.tokens_cache_read.map(|value| value as i64),
                    entry.tokens_cache_creation.map(|value| value as i64),
                    entry.tokens_reasoning.map(|value| value as i64),
                    entry.ttft_ms.map(|value| value as i64),
                    entry.latency_ms as i64,
                    entry.cost_usd,
                    entry.timestamp.to_rfc3339(),
                ],
            )
            .map_err(|e| CortexError::provider(format!("sqlite usage insert failed: {e}")))?;
            Ok(())
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite usage insert task failed: {error}"))
        })?
    }

    async fn list(
        &self,
        filters: UsageFilters,
        pagination: Pagination,
    ) -> CortexResult<Vec<UsageEntry>> {
        let connection = Arc::clone(&self.conn);
        let pagination = pagination.clamped();
        tokio::task::spawn_blocking(move || {
            let (sql, params) = build_usage_list_query(&filters, pagination);
            let conn = connection.blocking_lock();
            let mut stmt = conn.prepare(&sql).map_err(|e| {
                CortexError::provider(format!("sqlite usage list prepare failed: {e}"))
            })?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(&params), row_to_usage_entry)
                .map_err(|e| CortexError::provider(format!("sqlite usage list failed: {e}")))?;

            let mut entries = Vec::new();
            for row in rows {
                entries.push(
                    row.map_err(|e| {
                        CortexError::provider(format!("sqlite usage row failed: {e}"))
                    })?,
                );
            }
            Ok(entries)
        })
        .await
        .map_err(|error| CortexError::provider(format!("sqlite usage list task failed: {error}")))?
    }

    async fn count(&self, filters: UsageFilters) -> CortexResult<u64> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let (sql, params) = build_usage_count_query(&filters);
            let conn = connection.blocking_lock();
            let count: i64 = conn
                .query_row(&sql, rusqlite::params_from_iter(&params), |row| row.get(0))
                .map_err(|e| CortexError::provider(format!("sqlite usage count failed: {e}")))?;
            Ok(count as u64)
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite usage count task failed: {error}"))
        })?
    }

    async fn summary(&self, filters: UsageFilters) -> CortexResult<UsageSummary> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let (sql, params) = build_usage_summary_query(&filters);
            let conn = connection.blocking_lock();
            conn.query_row(&sql, rusqlite::params_from_iter(&params), |row| {
                Ok(UsageSummary {
                    total_requests: row.get::<_, i64>(0)? as u64,
                    total_prompt_tokens: row.get::<_, i64>(1)? as u64,
                    total_completion_tokens: row.get::<_, i64>(2)? as u64,
                    total_cache_read_tokens: row.get::<_, i64>(3)? as u64,
                    total_cache_creation_tokens: row.get::<_, i64>(4)? as u64,
                    total_reasoning_tokens: row.get::<_, i64>(5)? as u64,
                    avg_ttft_ms: row.get(6)?,
                    avg_latency_ms: row.get(7)?,
                })
            })
            .map_err(|e| CortexError::provider(format!("sqlite usage summary failed: {e}")))
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite usage summary task failed: {error}"))
        })?
    }

    async fn cost_breakdown(&self, filters: UsageFilters) -> CortexResult<CostBreakdown> {
        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = connection.blocking_lock();
            let (total_cost_usd, known_cost_entries, unknown_cost_entries) =
                query_cost_completeness(&conn, &filters)?;
            let by_provider =
                query_cost_group(&conn, &filters, CostGroupColumn::Provider, ProviderId::new)?;
            let by_model = query_cost_group(&conn, &filters, CostGroupColumn::Model, ModelId::new)?;
            let by_api_key =
                query_cost_group(&conn, &filters, CostGroupColumn::ApiKeyId, ApiKeyId::new)?;
            Ok(CostBreakdown {
                total_cost_usd,
                known_cost_entries,
                unknown_cost_entries,
                by_provider,
                by_model,
                by_api_key,
            })
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite usage cost breakdown task failed: {error}"))
        })?
    }

    async fn quota_rollup(
        &self,
        connection_ids: &[ConnectionId],
        generated_at: DateTime<Utc>,
    ) -> CortexResult<QuotaRollup> {
        if connection_ids.is_empty() {
            return Ok(QuotaRollup::default());
        }

        let mut unique_ids = Vec::with_capacity(connection_ids.len());
        let mut seen = std::collections::HashSet::with_capacity(connection_ids.len());
        for &id in connection_ids {
            if seen.insert(id) {
                unique_ids.push(id);
            }
        }

        let connection = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let conn = connection.blocking_lock();
            query_quota_rollup_sync(&conn, &unique_ids, generated_at)
        })
        .await
        .map_err(|error| {
            CortexError::provider(format!("sqlite quota rollup task failed: {error}"))
        })?
    }
}

fn build_quota_rollup_sql(connection_count: usize) -> String {
    let mut sql = String::from(
        "SELECT
            connection_id,
            COUNT(*),
            SUM(CASE WHEN status = 'rate_limited' THEN 1 ELSE 0 END),
            COALESCE(SUM(tokens_prompt), 0),
            COALESCE(SUM(tokens_completion), 0),
            COALESCE(SUM(tokens_cache_read), 0),
            COALESCE(SUM(tokens_cache_creation), 0),
            COALESCE(SUM(tokens_reasoning), 0),
            COALESCE(SUM(cost_usd), 0.0),
            COUNT(cost_usd),
            COUNT(*) - COUNT(cost_usd),
            SUM(CASE WHEN timestamp >= ?1 THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?1 AND status = 'rate_limited' THEN 1 ELSE 0 END),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN tokens_prompt ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN tokens_completion ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN tokens_cache_read ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN tokens_cache_creation ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN tokens_reasoning ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?1 THEN cost_usd ELSE 0.0 END), 0.0),
            SUM(CASE WHEN timestamp >= ?1 AND cost_usd IS NOT NULL THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?1 AND cost_usd IS NULL THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?2 THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?2 AND status = 'rate_limited' THEN 1 ELSE 0 END),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN tokens_prompt ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN tokens_completion ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN tokens_cache_read ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN tokens_cache_creation ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN tokens_reasoning ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?2 THEN cost_usd ELSE 0.0 END), 0.0),
            SUM(CASE WHEN timestamp >= ?2 AND cost_usd IS NOT NULL THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?2 AND cost_usd IS NULL THEN 1 ELSE 0 END)",
    );

    for i in 0..7 {
        let s = 3 + 2 * i;
        let e = 4 + 2 * i;
        sql.push_str(&format!(
            ",
            SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} AND status = 'rate_limited' THEN 1 ELSE 0 END),
            COALESCE(SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} THEN
                COALESCE(tokens_prompt, 0)
                + COALESCE(tokens_completion, 0)
                + COALESCE(tokens_cache_read, 0)
                + COALESCE(tokens_cache_creation, 0)
                + COALESCE(tokens_reasoning, 0)
            ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} THEN cost_usd ELSE 0.0 END), 0.0),
            SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} AND cost_usd IS NOT NULL THEN 1 ELSE 0 END),
            SUM(CASE WHEN timestamp >= ?{s} AND timestamp <= ?{e} AND cost_usd IS NULL THEN 1 ELSE 0 END)"
        ));
    }

    let placeholders = (0..connection_count)
        .map(|i| format!("?{}", 17 + i))
        .collect::<Vec<_>>()
        .join(", ");
    sql.push_str(&format!(
        "
         FROM usage_history
         WHERE connection_id IN ({placeholders})
           AND timestamp >= ''
         GROUP BY connection_id"
    ));

    sql
}

fn build_quota_rollup_params(
    connection_ids: &[ConnectionId],
    generated_at: DateTime<Utc>,
) -> (Vec<String>, Vec<String>) {
    let mut params = Vec::with_capacity(16 + connection_ids.len());
    params.push((generated_at - chrono::Duration::hours(24)).to_rfc3339());
    params.push((generated_at - chrono::Duration::days(7)).to_rfc3339());

    let mut day_labels = Vec::with_capacity(7);
    for days_ago in (0..7).rev() {
        let day = (generated_at - chrono::Duration::days(days_ago)).date_naive();
        day_labels.push(day.format("%Y-%m-%d").to_string());
        let start = day.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
        let end = (day + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc();
        params.push(start.to_rfc3339());
        params.push(end.to_rfc3339());
    }

    for id in connection_ids {
        params.push(id.to_string());
    }

    (params, day_labels)
}

fn read_window_rollup(
    row: &rusqlite::Row<'_>,
    offset: usize,
) -> rusqlite::Result<QuotaWindowRollup> {
    Ok(QuotaWindowRollup {
        requests: row.get::<_, i64>(offset)? as u64,
        rate_limited_requests: row.get::<_, i64>(offset + 1)? as u64,
        prompt_tokens: row.get::<_, i64>(offset + 2)? as u64,
        completion_tokens: row.get::<_, i64>(offset + 3)? as u64,
        cache_read_tokens: row.get::<_, i64>(offset + 4)? as u64,
        cache_creation_tokens: row.get::<_, i64>(offset + 5)? as u64,
        reasoning_tokens: row.get::<_, i64>(offset + 6)? as u64,
        cost_usd: row.get::<_, f64>(offset + 7)?,
        known_cost_entries: row.get::<_, i64>(offset + 8)? as u64,
        unknown_cost_entries: row.get::<_, i64>(offset + 9)? as u64,
        usage_available: true,
        rate_limit_available: true,
        cost_available: true,
    })
}

fn query_quota_rollup_sync(
    conn: &Connection,
    connection_ids: &[ConnectionId],
    generated_at: DateTime<Utc>,
) -> CortexResult<QuotaRollup> {
    let sql = build_quota_rollup_sql(connection_ids.len());
    let (params, day_labels) = build_quota_rollup_params(connection_ids, generated_at);

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CortexError::provider(format!("sqlite quota rollup prepare failed: {e}")))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            let connection_id_str = row.get::<_, String>(0)?;
            let connection_id = ConnectionId::parse_str(&connection_id_str).map_err(|_| {
                rusqlite::Error::InvalidParameterName(format!(
                    "invalid connection_id in quota rollup: {connection_id_str}"
                ))
            })?;
            let all_time = read_window_rollup(row, 1)?;
            let last_24h = read_window_rollup(row, 11)?;
            let last_7d = read_window_rollup(row, 21)?;
            let mut trend = Vec::with_capacity(7);
            for (i, date) in day_labels.iter().enumerate() {
                let base = 31 + i * 6;
                trend.push(QuotaTrendPointRollup {
                    date: date.clone(),
                    requests: row.get::<_, i64>(base)? as u64,
                    rate_limited_requests: row.get::<_, i64>(base + 1)? as u64,
                    total_tokens: row.get::<_, i64>(base + 2)? as u64,
                    cost_usd: row.get::<_, f64>(base + 3)?,
                    known_cost_entries: row.get::<_, i64>(base + 4)? as u64,
                    unknown_cost_entries: row.get::<_, i64>(base + 5)? as u64,
                    usage_available: true,
                    rate_limit_available: true,
                    cost_available: true,
                });
            }
            Ok((
                connection_id,
                ConnectionQuotaRollup {
                    all_time,
                    last_24h,
                    last_7d,
                    trend,
                },
            ))
        })
        .map_err(|e| CortexError::provider(format!("sqlite quota rollup failed: {e}")))?;

    let mut by_connection = HashMap::with_capacity(connection_ids.len());
    for row in rows {
        let (connection_id, rollup) =
            row.map_err(|e| CortexError::provider(format!("sqlite quota rollup row failed: {e}")))?;
        by_connection.insert(connection_id, rollup);
    }

    Ok(QuotaRollup { by_connection })
}

#[derive(Debug, Clone, Copy)]
enum CostGroupColumn {
    Provider,
    Model,
    ApiKeyId,
}

impl CostGroupColumn {
    const fn as_sql_column(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Model => "model",
            Self::ApiKeyId => "api_key_id",
        }
    }

    const fn is_not_null_predicate(self) -> &'static str {
        match self {
            Self::Provider => "provider IS NOT NULL",
            Self::Model => "model IS NOT NULL",
            Self::ApiKeyId => "api_key_id IS NOT NULL",
        }
    }
}

fn build_usage_where_clause(
    filters: &UsageFilters,
    extra_predicate: Option<&'static str>,
) -> (String, Vec<rusqlite::types::Value>) {
    let mut predicates: Vec<&'static str> = Vec::with_capacity(8);
    let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(9);

    if let Some(provider) = &filters.provider {
        predicates.push("provider = ?");
        params.push(rusqlite::types::Value::Text(provider.to_string()));
    }
    if let Some(model) = &filters.model {
        predicates.push("model = ?");
        params.push(rusqlite::types::Value::Text(model.to_string()));
    }
    if let Some(api_key_id) = &filters.api_key_id {
        predicates.push("api_key_id = ?");
        params.push(rusqlite::types::Value::Text(api_key_id.to_string()));
    }
    if let Some(connection_id) = &filters.connection_id {
        predicates.push("connection_id = ?");
        params.push(rusqlite::types::Value::Text(connection_id.to_string()));
    }
    if let Some(start) = filters.start {
        predicates.push("timestamp >= ?");
        params.push(rusqlite::types::Value::Text(start.to_rfc3339()));
    }
    if let Some(end) = filters.end {
        predicates.push("timestamp <= ?");
        params.push(rusqlite::types::Value::Text(end.to_rfc3339()));
    }
    if let Some(status) = filters.status {
        predicates.push("status = ?");
        params.push(rusqlite::types::Value::Text(
            status_to_str(status).to_string(),
        ));
    }
    if let Some(extra) = extra_predicate {
        predicates.push(extra);
    }

    let where_sql = if predicates.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", predicates.join(" AND "))
    };
    (where_sql, params)
}

fn build_usage_list_query(
    filters: &UsageFilters,
    pagination: Pagination,
) -> (String, Vec<rusqlite::types::Value>) {
    let (where_sql, mut params) = build_usage_where_clause(filters, None);
    let sql = format!(
        "SELECT request_id, provider, model, status, requested_tier, api_key_id, connection_id,
                tokens_prompt, tokens_completion, tokens_cache_read, tokens_cache_creation,
                tokens_reasoning, ttft_ms, latency_ms, cost_usd, timestamp
         FROM usage_history{where_sql}
         ORDER BY timestamp DESC
         LIMIT ? OFFSET ?"
    );
    params.push(rusqlite::types::Value::Integer(pagination.limit as i64));
    params.push(rusqlite::types::Value::Integer(pagination.offset as i64));
    (sql, params)
}

fn build_usage_count_query(filters: &UsageFilters) -> (String, Vec<rusqlite::types::Value>) {
    let (where_sql, params) = build_usage_where_clause(filters, None);
    let sql = format!("SELECT COUNT(*) FROM usage_history{where_sql}");
    (sql, params)
}

fn build_usage_summary_query(filters: &UsageFilters) -> (String, Vec<rusqlite::types::Value>) {
    let (where_sql, params) = build_usage_where_clause(filters, None);
    let sql = format!(
        "SELECT COUNT(*) AS total_requests,
                COALESCE(SUM(tokens_prompt), 0) AS total_prompt_tokens,
                COALESCE(SUM(tokens_completion), 0) AS total_completion_tokens,
                COALESCE(SUM(tokens_cache_read), 0) AS total_cache_read_tokens,
                COALESCE(SUM(tokens_cache_creation), 0) AS total_cache_creation_tokens,
                COALESCE(SUM(tokens_reasoning), 0) AS total_reasoning_tokens,
                AVG(ttft_ms) AS avg_ttft_ms,
                COALESCE(AVG(latency_ms), 0) AS avg_latency_ms
         FROM usage_history{where_sql}"
    );
    (sql, params)
}

fn build_cost_completeness_query(filters: &UsageFilters) -> (String, Vec<rusqlite::types::Value>) {
    let (where_sql, params) = build_usage_where_clause(filters, None);
    let sql = format!(
        "SELECT COALESCE(SUM(cost_usd), 0), COUNT(cost_usd), COUNT(*) - COUNT(cost_usd)
         FROM usage_history{where_sql}"
    );
    (sql, params)
}

fn build_cost_group_query(
    filters: &UsageFilters,
    column: CostGroupColumn,
) -> (String, Vec<rusqlite::types::Value>) {
    let (where_sql, params) =
        build_usage_where_clause(filters, Some(column.is_not_null_predicate()));
    let col = column.as_sql_column();
    let sql = format!(
        "SELECT {col}, COALESCE(SUM(cost_usd), 0) FROM usage_history{where_sql} GROUP BY {col}"
    );
    (sql, params)
}

fn status_to_str(status: RequestStatus) -> &'static str {
    match status {
        RequestStatus::Success => "success",
        RequestStatus::Failure => "failure",
        RequestStatus::RateLimited => "rate_limited",
        RequestStatus::Timeout => "timeout",
    }
}

fn status_from_str(status: &str) -> rusqlite::Result<RequestStatus> {
    match status {
        "success" => Ok(RequestStatus::Success),
        "failure" => Ok(RequestStatus::Failure),
        "rate_limited" => Ok(RequestStatus::RateLimited),
        "timeout" => Ok(RequestStatus::Timeout),
        _ => Err(rusqlite::Error::InvalidParameterName(format!(
            "invalid usage status: {status}"
        ))),
    }
}

fn optional_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    row.get::<_, Option<i64>>(index)
        .map(|value| value.map(|value| value as u64))
}

fn row_to_usage_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<UsageEntry> {
    let request_id =
        RequestId(row.get::<_, String>(0)?.parse().map_err(|_| {
            rusqlite::Error::InvalidParameterName("invalid request_id".to_string())
        })?);
    let connection_id = row
        .get::<_, Option<String>>(6)?
        .map(|id| {
            ConnectionId::parse_str(&id).map_err(|_| {
                rusqlite::Error::InvalidParameterName("invalid connection_id".to_string())
            })
        })
        .transpose()?;
    let timestamp = chrono::DateTime::parse_from_rfc3339(&row.get::<_, String>(15)?)
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .map_err(|_| rusqlite::Error::InvalidParameterName("invalid timestamp".to_string()))?;

    Ok(UsageEntry {
        request_id,
        provider: ProviderId::new(row.get::<_, String>(1)?),
        model: ModelId::new(row.get::<_, String>(2)?),
        status: status_from_str(&row.get::<_, String>(3)?)?,
        requested_tier: row.get(4)?,
        api_key_id: row.get::<_, Option<String>>(5)?.map(ApiKeyId::new),
        connection_id,
        tokens_prompt: optional_u64(row, 7)?,
        tokens_completion: optional_u64(row, 8)?,
        tokens_cache_read: optional_u64(row, 9)?,
        tokens_cache_creation: optional_u64(row, 10)?,
        tokens_reasoning: optional_u64(row, 11)?,
        ttft_ms: optional_u64(row, 12)?,
        latency_ms: row.get::<_, i64>(13)? as u64,
        cost_usd: row.get(14)?,
        timestamp,
    })
}

fn query_cost_completeness(
    conn: &Connection,
    filters: &UsageFilters,
) -> CortexResult<(f64, u64, u64)> {
    let (sql, params) = build_cost_completeness_query(filters);
    conn.query_row(&sql, rusqlite::params_from_iter(&params), |row| {
        Ok((
            row.get(0)?,
            row.get::<_, i64>(1)? as u64,
            row.get::<_, i64>(2)? as u64,
        ))
    })
    .map_err(|e| CortexError::provider(format!("sqlite usage cost completeness failed: {e}")))
}

fn query_cost_group<K, F>(
    conn: &Connection,
    filters: &UsageFilters,
    column: CostGroupColumn,
    key: F,
) -> CortexResult<HashMap<K, f64>>
where
    K: Eq + std::hash::Hash,
    F: Fn(String) -> K,
{
    let (sql, params) = build_cost_group_query(filters, column);
    let mut stmt = conn.prepare(&sql).map_err(|e| {
        CortexError::provider(format!("sqlite usage cost group prepare failed: {e}"))
    })?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(&params), |row| {
            Ok((key(row.get::<_, String>(0)?), row.get::<_, f64>(1)?))
        })
        .map_err(|e| CortexError::provider(format!("sqlite usage cost group failed: {e}")))?;

    let mut groups = HashMap::new();
    for row in rows {
        let (group_key, cost) =
            row.map_err(|e| CortexError::provider(format!("sqlite usage cost row failed: {e}")))?;
        groups.insert(group_key, cost);
    }
    Ok(groups)
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
    }

    fn usage_repo() -> (tempfile::TempDir, SqliteUsageRepository) {
        let directory = tempfile::tempdir().expect("temporary test directory");
        let db_path = directory.path().join("audit.db");
        let db_path_str = db_path.to_string_lossy().into_owned();
        db_migration::run_migrations(&db_path_str).expect("migrations");
        let repo = SqliteUsageRepository::new(&db_path).expect("usage repo");
        (directory, repo)
    }

    async fn wait_for_quota_rows(repo: &SqliteUsageRepository, expected: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let count = repo
                .list_observations(None)
                .await
                .expect("list quota observations")
                .len();
            if count >= expected {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "quota writer did not drain"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn timestamp(day: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, day, 12, 0, 0)
            .single()
            .expect("timestamp")
    }

    fn assert_float_eq(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < f64::EPSILON * 10.0);
    }

    fn entry(provider: &str, model: &str, day: u32, cost_usd: Option<f64>) -> UsageEntry {
        UsageEntry {
            request_id: RequestId::new(),
            provider: ProviderId::new(provider),
            model: ModelId::new(model),
            status: RequestStatus::Success,
            requested_tier: Some("premium".to_string()),
            api_key_id: Some(ApiKeyId::new("key_123")),
            connection_id: Some(ConnectionId::new()),
            tokens_prompt: Some(100),
            tokens_completion: Some(50),
            tokens_cache_read: Some(25),
            tokens_cache_creation: Some(10),
            tokens_reasoning: Some(5),
            ttft_ms: Some(150),
            latency_ms: 400,
            cost_usd,
            timestamp: timestamp(day),
        }
    }

    #[test]
    fn usage_record_and_list_round_trips_complete_records() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let saved = entry("openai", "gpt-4o", 1, Some(0.0123));
            let request_id = saved.request_id.clone();
            let connection_id = saved.connection_id;

            repo.record(saved).await.expect("record");

            let rows = repo
                .list(UsageFilters::default(), Pagination::default())
                .await
                .expect("list");
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert_eq!(row.request_id, request_id);
            assert_eq!(row.provider, ProviderId::new("openai"));
            assert_eq!(row.model, ModelId::new("gpt-4o"));
            assert_eq!(row.status, RequestStatus::Success);
            assert_eq!(row.requested_tier.as_deref(), Some("premium"));
            assert_eq!(
                row.api_key_id.as_ref().map(ApiKeyId::as_str),
                Some("key_123")
            );
            assert_eq!(row.connection_id, connection_id);
            assert_eq!(row.tokens_prompt, Some(100));
            assert_eq!(row.tokens_completion, Some(50));
            assert_eq!(row.tokens_cache_read, Some(25));
            assert_eq!(row.tokens_cache_creation, Some(10));
            assert_eq!(row.tokens_reasoning, Some(5));
            assert_eq!(row.ttft_ms, Some(150));
            assert_eq!(row.latency_ms, 400);
            assert_eq!(row.cost_usd, Some(0.0123));
            assert_eq!(row.timestamp, timestamp(1));
        });
    }

    #[test]
    fn usage_record_preserves_null_optional_token_fields() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let mut saved = entry("ollama", "llama3", 1, Some(0.001));
            saved.requested_tier = None;
            saved.api_key_id = None;
            saved.connection_id = None;
            saved.tokens_cache_read = None;
            saved.tokens_cache_creation = None;
            saved.tokens_reasoning = None;
            saved.ttft_ms = None;

            repo.record(saved).await.expect("record");
            let rows = repo
                .list(UsageFilters::default(), Pagination::default())
                .await
                .expect("list");

            assert_eq!(rows[0].requested_tier, None);
            assert_eq!(rows[0].api_key_id, None);
            assert_eq!(rows[0].connection_id, None);
            assert_eq!(rows[0].tokens_cache_read, None);
            assert_eq!(rows[0].tokens_cache_creation, None);
            assert_eq!(rows[0].tokens_reasoning, None);
            assert_eq!(rows[0].ttft_ms, None);
        });
    }

    #[test]
    fn usage_list_orders_by_timestamp_desc_and_paginates() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            for day in 1..=5 {
                repo.record(entry("openai", "gpt-4o", day, Some(day as f64)))
                    .await
                    .expect("record");
            }

            let rows = repo
                .list(
                    UsageFilters::default(),
                    Pagination {
                        offset: 1,
                        limit: 2,
                    },
                )
                .await
                .expect("list");

            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].timestamp, timestamp(4));
            assert_eq!(rows[1].timestamp, timestamp(3));
        });
    }

    #[test]
    fn usage_count_and_summary_apply_filters() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let mut openai = entry("openai", "gpt-4o", 1, Some(0.10));
            openai.tokens_prompt = Some(200);
            openai.tokens_completion = Some(80);
            openai.tokens_cache_read = Some(30);
            openai.tokens_cache_creation = Some(20);
            openai.tokens_reasoning = Some(10);
            openai.ttft_ms = Some(100);
            openai.latency_ms = 300;
            repo.record(openai).await.expect("openai 1");

            let mut second = entry("openai", "gpt-4o-mini", 2, Some(0.20));
            second.tokens_prompt = Some(300);
            second.tokens_completion = Some(120);
            second.ttft_ms = Some(200);
            second.latency_ms = 500;
            repo.record(second).await.expect("openai 2");

            repo.record(entry("anthropic", "claude", 3, Some(0.30)))
                .await
                .expect("anthropic");

            let filters = UsageFilters {
                provider: Some(ProviderId::new("openai")),
                start: Some(timestamp(1)),
                end: Some(timestamp(2)),
                ..UsageFilters::default()
            };

            assert_eq!(repo.count(filters.clone()).await.expect("count"), 2);
            let UsageSummary {
                total_requests,
                total_prompt_tokens,
                total_completion_tokens,
                total_cache_read_tokens,
                total_cache_creation_tokens,
                total_reasoning_tokens,
                avg_ttft_ms,
                avg_latency_ms,
            } = repo.summary(filters).await.expect("summary");

            assert_eq!(total_requests, 2);
            assert_eq!(total_prompt_tokens, 500);
            assert_eq!(total_completion_tokens, 200);
            assert_eq!(total_cache_read_tokens, 55);
            assert_eq!(total_cache_creation_tokens, 30);
            assert_eq!(total_reasoning_tokens, 15);
            assert_eq!(avg_ttft_ms, Some(150.0));
            assert_eq!(avg_latency_ms, 400.0);
        });
    }

    #[test]
    fn usage_cost_breakdown_groups_by_provider_model_and_api_key() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let mut first = entry("openai", "gpt-4o", 1, Some(0.10));
            first.api_key_id = Some(ApiKeyId::new("key_a"));
            repo.record(first).await.expect("first");

            let mut second = entry("openai", "gpt-4o", 2, Some(0.20));
            second.api_key_id = Some(ApiKeyId::new("key_a"));
            repo.record(second).await.expect("second");

            let mut third = entry("anthropic", "claude", 3, Some(0.30));
            third.api_key_id = Some(ApiKeyId::new("key_b"));
            repo.record(third).await.expect("third");

            let mut unknown_cost = entry("openai", "gpt-4o-mini", 4, None);
            unknown_cost.api_key_id = None;
            repo.record(unknown_cost).await.expect("unknown cost");

            let CostBreakdown {
                total_cost_usd,
                known_cost_entries,
                unknown_cost_entries,
                by_provider,
                by_model,
                by_api_key,
            } = repo
                .cost_breakdown(UsageFilters::default())
                .await
                .expect("cost");

            assert_eq!(total_cost_usd, 0.60);
            assert_eq!(known_cost_entries, 3);
            assert_eq!(unknown_cost_entries, 1);
            assert_float_eq(
                *by_provider.get(&ProviderId::new("openai")).expect("openai"),
                0.30,
            );
            assert_float_eq(
                *by_provider
                    .get(&ProviderId::new("anthropic"))
                    .expect("anthropic"),
                0.30,
            );
            assert_float_eq(
                *by_model.get(&ModelId::new("gpt-4o")).expect("gpt-4o"),
                0.30,
            );
            assert_float_eq(
                *by_model.get(&ModelId::new("claude")).expect("claude"),
                0.30,
            );
            assert_float_eq(
                *by_api_key.get(&ApiKeyId::new("key_a")).expect("key_a"),
                0.30,
            );
            assert_float_eq(
                *by_api_key.get(&ApiKeyId::new("key_b")).expect("key_b"),
                0.30,
            );
            assert!(!by_api_key.contains_key(&ApiKeyId::new("")));
        });
    }

    #[test]
    fn cost_breakdown_completeness_respects_connection_and_time_filters() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let first_connection = ConnectionId::new();
            let second_connection = ConnectionId::new();

            let mut known_zero = entry("openai", "gpt-4o", 1, Some(0.0));
            known_zero.connection_id = Some(first_connection);
            repo.record(known_zero).await.expect("known zero");

            let mut unknown = entry("openai", "gpt-4o", 2, None);
            unknown.connection_id = Some(first_connection);
            repo.record(unknown).await.expect("unknown");

            let mut outside_connection = entry("openai", "gpt-4o", 3, Some(0.5));
            outside_connection.connection_id = Some(second_connection);
            repo.record(outside_connection)
                .await
                .expect("outside connection");

            let filtered = repo
                .cost_breakdown(UsageFilters {
                    connection_id: Some(first_connection),
                    start: Some(timestamp(1)),
                    end: Some(timestamp(2)),
                    ..UsageFilters::default()
                })
                .await
                .expect("filtered cost");
            assert_eq!(filtered.total_cost_usd, 0.0);
            assert_eq!(filtered.known_cost_entries, 1);
            assert_eq!(filtered.unknown_cost_entries, 1);

            let empty = repo
                .cost_breakdown(UsageFilters {
                    start: Some(timestamp(5)),
                    ..UsageFilters::default()
                })
                .await
                .expect("empty cost");
            assert_eq!(empty.total_cost_usd, 0.0);
            assert_eq!(empty.known_cost_entries, 0);
            assert_eq!(empty.unknown_cost_entries, 0);
        });
    }

    #[test]
    fn usage_delete_older_than_removes_expired_rows() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let mut expired = entry("openai", "gpt-4o", 1, Some(0.10));
            expired.timestamp = Utc::now() - Duration::days(120);
            repo.record(expired).await.expect("expired");

            let mut retained = entry("openai", "gpt-4o", 2, Some(0.20));
            retained.timestamp = Utc::now() - Duration::days(30);
            repo.record(retained).await.expect("retained");

            let deleted = repo.delete_older_than(90).await.expect("delete");
            assert_eq!(deleted, 1);
            assert_eq!(repo.count(UsageFilters::default()).await.expect("count"), 1);
        });
    }

    #[test]
    fn usage_filters_cover_empty_single_and_combined_predicates() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let conn_a = ConnectionId::new();
            let conn_b = ConnectionId::new();

            let mut e1 = entry("openai", "gpt-4o", 1, Some(0.10));
            e1.api_key_id = Some(ApiKeyId::new("key_a"));
            e1.connection_id = Some(conn_a);
            e1.status = RequestStatus::Success;
            repo.record(e1).await.expect("e1");

            let mut e2 = entry("openai", "gpt-4o-mini", 2, Some(0.20));
            e2.api_key_id = Some(ApiKeyId::new("key_a"));
            e2.connection_id = Some(conn_a);
            e2.status = RequestStatus::RateLimited;
            repo.record(e2).await.expect("e2");

            let mut e3 = entry("anthropic", "claude-3-5-sonnet", 3, Some(0.30));
            e3.api_key_id = Some(ApiKeyId::new("key_b"));
            e3.connection_id = Some(conn_b);
            e3.status = RequestStatus::Failure;
            repo.record(e3).await.expect("e3");

            let mut e4 = entry("anthropic", "claude-3-5-haiku", 4, None);
            e4.api_key_id = None;
            e4.connection_id = None;
            e4.status = RequestStatus::Timeout;
            repo.record(e4).await.expect("e4");

            // Empty filters
            assert_eq!(repo.count(UsageFilters::default()).await.unwrap(), 4);
            assert_eq!(
                repo.list(UsageFilters::default(), Pagination::default())
                    .await
                    .unwrap()
                    .len(),
                4
            );
            assert_eq!(
                repo.summary(UsageFilters::default())
                    .await
                    .unwrap()
                    .total_requests,
                4
            );
            let unfiltered_cost = repo.cost_breakdown(UsageFilters::default()).await.unwrap();
            assert_float_eq(unfiltered_cost.total_cost_usd, 0.60);
            assert_eq!(unfiltered_cost.known_cost_entries, 3);
            assert_eq!(unfiltered_cost.unknown_cost_entries, 1);
            assert_eq!(unfiltered_cost.by_api_key.len(), 2);

            // Single filters
            assert_eq!(
                repo.count(UsageFilters {
                    provider: Some(ProviderId::new("openai")),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                2
            );
            assert_eq!(
                repo.count(UsageFilters {
                    model: Some(ModelId::new("claude-3-5-sonnet")),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                1
            );
            assert_eq!(
                repo.count(UsageFilters {
                    api_key_id: Some(ApiKeyId::new("key_a")),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                2
            );
            assert_eq!(
                repo.count(UsageFilters {
                    connection_id: Some(conn_b),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                1
            );
            assert_eq!(
                repo.count(UsageFilters {
                    start: Some(timestamp(3)),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                2
            );
            assert_eq!(
                repo.count(UsageFilters {
                    end: Some(timestamp(2)),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                2
            );
            assert_eq!(
                repo.count(UsageFilters {
                    status: Some(RequestStatus::RateLimited),
                    ..UsageFilters::default()
                })
                .await
                .unwrap(),
                1
            );

            // Combined filters: connection_id + status + timestamp
            let combined = UsageFilters {
                connection_id: Some(conn_a),
                status: Some(RequestStatus::RateLimited),
                start: Some(timestamp(1)),
                end: Some(timestamp(3)),
                ..UsageFilters::default()
            };
            assert_eq!(repo.count(combined.clone()).await.unwrap(), 1);
            let combined_list = repo
                .list(combined.clone(), Pagination::default())
                .await
                .unwrap();
            assert_eq!(combined_list.len(), 1);
            assert_eq!(combined_list[0].model, ModelId::new("gpt-4o-mini"));
            let combined_summary = repo.summary(combined.clone()).await.unwrap();
            assert_eq!(combined_summary.total_requests, 1);
            let combined_cost = repo.cost_breakdown(combined).await.unwrap();
            assert_float_eq(combined_cost.total_cost_usd, 0.20);
            assert_eq!(combined_cost.known_cost_entries, 1);
            assert_eq!(combined_cost.unknown_cost_entries, 0);
            assert_float_eq(
                *combined_cost
                    .by_provider
                    .get(&ProviderId::new("openai"))
                    .unwrap(),
                0.20,
            );

            // All seven filters combined
            let all_seven = UsageFilters {
                provider: Some(ProviderId::new("openai")),
                model: Some(ModelId::new("gpt-4o")),
                api_key_id: Some(ApiKeyId::new("key_a")),
                connection_id: Some(conn_a),
                start: Some(timestamp(1)),
                end: Some(timestamp(1)),
                status: Some(RequestStatus::Success),
            };
            assert_eq!(repo.count(all_seven.clone()).await.unwrap(), 1);
            assert_eq!(
                repo.list(
                    all_seven,
                    Pagination {
                        offset: 0,
                        limit: 10
                    }
                )
                .await
                .unwrap()
                .len(),
                1
            );

            // Pagination ordering, zero limit, and upper-bound clamping
            let zero_limit = repo
                .list(
                    UsageFilters {
                        provider: Some(ProviderId::new("openai")),
                        ..UsageFilters::default()
                    },
                    Pagination {
                        offset: 0,
                        limit: 0,
                    },
                )
                .await
                .unwrap();
            assert!(zero_limit.is_empty());

            let paged = repo
                .list(
                    UsageFilters {
                        provider: Some(ProviderId::new("openai")),
                        ..UsageFilters::default()
                    },
                    Pagination {
                        offset: 0,
                        limit: 1,
                    },
                )
                .await
                .unwrap();
            assert_eq!(paged.len(), 1);
            assert_eq!(paged[0].timestamp, timestamp(2));

            let (_, clamped_params) = build_usage_list_query(
                &UsageFilters::default(),
                Pagination {
                    offset: 3,
                    limit: Pagination::MAX_LIMIT + 100,
                }
                .clamped(),
            );
            assert_eq!(
                clamped_params,
                vec![
                    rusqlite::types::Value::Integer(Pagination::MAX_LIMIT as i64),
                    rusqlite::types::Value::Integer(3),
                ]
            );
        });
    }

    fn explain_query_plan(
        conn: &Connection,
        sql: &str,
        params: &[rusqlite::types::Value],
    ) -> Vec<String> {
        let explain_sql = format!("EXPLAIN QUERY PLAN {sql}");
        let mut stmt = conn
            .prepare(&explain_sql)
            .unwrap_or_else(|e| panic!("failed to prepare EXPLAIN QUERY PLAN for `{sql}`: {e}"));
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(3)
            })
            .unwrap_or_else(|e| panic!("failed to run EXPLAIN QUERY PLAN for `{sql}`: {e}"));
        rows.map(|row| row.expect("explain row")).collect()
    }

    fn assert_uses_index_search(
        conn: &Connection,
        label: &str,
        sql: &str,
        params: &[rusqlite::types::Value],
        expected_index: Option<&str>,
    ) {
        assert!(
            !sql.contains("IS NULL OR"),
            "{label}: SQL must not use catch-all nullable OR predicates:\n{sql}"
        );
        let plan = explain_query_plan(conn, sql, params);
        let joined = plan.join(" | ");
        assert!(
            !joined.contains("SCAN usage_history"),
            "{label}: expected index SEARCH, got full table SCAN:\nSQL: {sql}\nPLAN: {joined}"
        );
        assert!(
            joined.contains("SEARCH usage_history USING"),
            "{label}: expected `SEARCH usage_history USING`, got:\nSQL: {sql}\nPLAN: {joined}"
        );
        if let Some(index_name) = expected_index {
            assert!(
                joined.contains(index_name),
                "{label}: expected index `{index_name}` in query plan, got:\nSQL: {sql}\nPLAN: {joined}"
            );
        }
    }

    #[test]
    fn usage_filtered_queries_use_index_search_in_explain_query_plan() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let conn_a = ConnectionId::new();
            let conn_b = ConnectionId::new();

            // Seed representative rows across providers, models, keys, connections, statuses, days.
            for day in 1..=10 {
                let mut row_a = entry("openai", "gpt-4o", day, Some(0.05));
                row_a.api_key_id = Some(ApiKeyId::new("key_a"));
                row_a.connection_id = Some(conn_a);
                row_a.status = if day % 3 == 0 {
                    RequestStatus::RateLimited
                } else {
                    RequestStatus::Success
                };
                repo.record(row_a).await.expect("seed a");

                let mut row_b = entry("anthropic", "claude-3-5-sonnet", day, Some(0.08));
                row_b.api_key_id = Some(ApiKeyId::new("key_b"));
                row_b.connection_id = Some(conn_b);
                row_b.status = if day % 4 == 0 {
                    RequestStatus::Failure
                } else {
                    RequestStatus::Success
                };
                repo.record(row_b).await.expect("seed b");
            }

            // Unfiltered cost group queries must emit valid `WHERE {column} IS NOT NULL` SQL.
            let (unfiltered_group_sql, unfiltered_group_params) =
                build_cost_group_query(&UsageFilters::default(), CostGroupColumn::ApiKeyId);
            assert!(unfiltered_group_sql.contains("WHERE api_key_id IS NOT NULL"));
            assert!(unfiltered_group_params.is_empty());

            let conn = repo.conn.lock().await;
            let pagination = Pagination::default().clamped();

            let cases: Vec<(&str, UsageFilters, Option<&str>)> = vec![
                (
                    "timestamp window",
                    UsageFilters {
                        start: Some(timestamp(2)),
                        end: Some(timestamp(5)),
                        ..UsageFilters::default()
                    },
                    None,
                ),
                (
                    "provider + timestamp",
                    UsageFilters {
                        provider: Some(ProviderId::new("openai")),
                        start: Some(timestamp(2)),
                        end: Some(timestamp(5)),
                        ..UsageFilters::default()
                    },
                    Some("idx_usage_history_provider_timestamp"),
                ),
                (
                    "api_key_id + timestamp",
                    UsageFilters {
                        api_key_id: Some(ApiKeyId::new("key_a")),
                        start: Some(timestamp(2)),
                        end: Some(timestamp(5)),
                        ..UsageFilters::default()
                    },
                    Some("idx_usage_history_api_key_id_timestamp"),
                ),
                (
                    "connection_id + timestamp",
                    UsageFilters {
                        connection_id: Some(conn_a),
                        start: Some(timestamp(2)),
                        end: Some(timestamp(5)),
                        ..UsageFilters::default()
                    },
                    Some("idx_usage_history_connection_id_timestamp"),
                ),
                (
                    "connection_id + status + timestamp",
                    UsageFilters {
                        connection_id: Some(conn_a),
                        status: Some(RequestStatus::RateLimited),
                        start: Some(timestamp(2)),
                        end: Some(timestamp(8)),
                        ..UsageFilters::default()
                    },
                    Some("idx_usage_history_connection_id_status_timestamp"),
                ),
                (
                    "status + timestamp",
                    UsageFilters {
                        status: Some(RequestStatus::RateLimited),
                        start: Some(timestamp(2)),
                        end: Some(timestamp(8)),
                        ..UsageFilters::default()
                    },
                    Some("idx_usage_history_status_timestamp"),
                ),
                (
                    "single provider",
                    UsageFilters {
                        provider: Some(ProviderId::new("openai")),
                        ..UsageFilters::default()
                    },
                    None,
                ),
                (
                    "single model",
                    UsageFilters {
                        model: Some(ModelId::new("gpt-4o")),
                        ..UsageFilters::default()
                    },
                    None,
                ),
                (
                    "single api_key_id",
                    UsageFilters {
                        api_key_id: Some(ApiKeyId::new("key_a")),
                        ..UsageFilters::default()
                    },
                    None,
                ),
                (
                    "single connection_id",
                    UsageFilters {
                        connection_id: Some(conn_a),
                        ..UsageFilters::default()
                    },
                    None,
                ),
                (
                    "single status",
                    UsageFilters {
                        status: Some(RequestStatus::RateLimited),
                        ..UsageFilters::default()
                    },
                    None,
                ),
            ];

            for (name, filters, expected_index) in &cases {
                let (sql, params) = build_usage_list_query(filters, pagination);
                assert_uses_index_search(
                    &conn,
                    &format!("list({name})"),
                    &sql,
                    &params,
                    *expected_index,
                );

                let (sql, params) = build_usage_count_query(filters);
                assert_uses_index_search(
                    &conn,
                    &format!("count({name})"),
                    &sql,
                    &params,
                    *expected_index,
                );

                let (sql, params) = build_usage_summary_query(filters);
                assert_uses_index_search(
                    &conn,
                    &format!("summary({name})"),
                    &sql,
                    &params,
                    *expected_index,
                );

                let (sql, params) = build_cost_completeness_query(filters);
                assert_uses_index_search(
                    &conn,
                    &format!("cost_completeness({name})"),
                    &sql,
                    &params,
                    *expected_index,
                );

                for column in [
                    CostGroupColumn::Provider,
                    CostGroupColumn::Model,
                    CostGroupColumn::ApiKeyId,
                ] {
                    let (sql, params) = build_cost_group_query(filters, column);
                    assert_uses_index_search(
                        &conn,
                        &format!("cost_group({name}, {:?})", column),
                        &sql,
                        &params,
                        *expected_index,
                    );
                }
            }
        });
    }

    fn quota_observation(provider: &str, connection_id: Option<ConnectionId>) -> QuotaObservation {
        QuotaObservation {
            provider_id: "openai".to_string(),
            provider: ProviderId::new(provider),
            connection_id,
            metric: "requests".to_string(),
            source: "x-ratelimit-remaining-requests".to_string(),
            scope: Some("project".to_string()),
            window: Some("1m".to_string()),
            limit: Some(100.0),
            remaining: Some(73.0),
            reset_at: Some(timestamp(3)),
            // 7.66 seconds as reported by fractional-duration headers such as Groq's.
            reset_after_milliseconds: Some(7_660),
            observed_at: timestamp(2),
        }
    }

    #[test]
    fn quota_rows_canonicalize_aliases_and_case_variants() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            for stored in ["ollamacloud", "OLLAMA-CLOUD"] {
                let mut observation = quota_observation(stored, None);
                observation.provider_id = stored.to_string();
                repo.record_observations(vec![observation]).await.unwrap();
            }
            repo.shutdown().await.unwrap();
            let rows = repo.list_observations(None).await.unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|row| row.provider_id == "ollama-cloud"));
        });
    }

    #[test]
    fn shutdown_drains_accepted_quota_batches_before_returning() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let observation = quota_observation("openai-runtime", None);
            repo.record_observations(vec![observation.clone()])
                .await
                .expect("enqueue quota batch");

            repo.shutdown().await.expect("shutdown quota writer");

            let rows = repo.list_observations(None).await.expect("list quota");
            assert_eq!(rows, vec![observation]);
            assert!(repo.quota_observation_sender.lock().unwrap().is_none());
            assert!(repo.quota_observation_worker.lock().unwrap().is_none());
        });
    }

    #[test]
    fn quota_observation_round_trips_values_nulls_and_runtime_identity() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();
            let mut expected = quota_observation("openai-runtime-a", Some(connection));
            expected.scope = None;
            expected.remaining = None;
            let second = quota_observation("openai-runtime-b", None);
            repo.record_observations(vec![expected.clone(), second.clone()])
                .await
                .expect("record response batch");

            wait_for_quota_rows(&repo, 2).await;

            let rows = repo.list_observations(None).await.expect("list quota");
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1], expected);
            assert_eq!(rows[1].provider, ProviderId::new("openai-runtime-a"));
            assert_eq!(rows[1].connection_id, Some(connection));
            assert_eq!(rows[1].scope, None);
            assert_eq!(rows[1].remaining, None);
            assert_eq!(rows[1].reset_at, Some(timestamp(3)));
            assert_eq!(rows[1].reset_after_milliseconds, Some(7_660));

            let filtered = repo
                .list_observations(Some(ProviderId::new("openai-runtime-b")))
                .await
                .expect("filter runtime");
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].provider, ProviderId::new("openai-runtime-b"));
            assert_eq!(
                repo.count(UsageFilters::default())
                    .await
                    .expect("usage count"),
                0,
                "upstream quota capture must not create local usage history"
            );
        });
    }

    #[test]
    fn latest_observations_skips_old_rows_before_applying_series_limit() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let chatty_connection = ConnectionId::new();
            let other_connection = ConnectionId::new();
            let mut observations = Vec::new();

            for day in 1..=8 {
                let mut old = quota_observation("openai-runtime", Some(chatty_connection));
                old.observed_at = timestamp(day);
                old.remaining = Some(day as f64);
                observations.push(old);
            }
            let mut newest = quota_observation("openai-runtime", Some(chatty_connection));
            newest.observed_at = timestamp(9);
            newest.remaining = Some(0.0);
            observations.push(newest);
            let mut other = quota_observation("openai-runtime", Some(other_connection));
            other.observed_at = timestamp(2);
            other.remaining = Some(12.0);
            observations.push(other);

            repo.record_observations(observations)
                .await
                .expect("record quota history");
            wait_for_quota_rows(&repo, 10).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery {
                    connection_ids: vec![chatty_connection, other_connection],
                    limit: 2,
                    ..Default::default()
                })
                .await
                .expect("bounded latest series");
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().any(|row| {
                row.connection_id == Some(chatty_connection) && row.remaining == Some(0.0)
            }));
            assert!(rows.iter().any(|row| {
                row.connection_id == Some(other_connection) && row.remaining == Some(12.0)
            }));
        });
    }

    #[test]
    fn aliased_provider_ids_are_canonicalized_when_reading_observations() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();

            let mut legacy = quota_observation("legacy-runtime", Some(connection));
            legacy.provider_id = "ollamacloud".to_string();
            repo.record_observations(vec![legacy])
                .await
                .expect("record legacy observation");
            wait_for_quota_rows(&repo, 1).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![connection]))
                .await
                .expect("latest quota observations");
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].provider_id, "ollama-cloud",
                "an aliased stored spelling must resolve to the canonical descriptor id"
            );
        });
    }

    #[test]
    fn latest_observations_returns_the_newest_series_per_connection() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let first = ConnectionId::new();
            let second = ConnectionId::new();

            let mut older = quota_observation("openai-runtime", Some(first));
            older.observed_at = timestamp(1);
            older.remaining = Some(0.0);
            let mut newer = quota_observation("openai-runtime", Some(first));
            newer.observed_at = timestamp(5);
            newer.remaining = Some(11.0);
            let other_connection = quota_observation("openai-runtime", Some(second));

            repo.record_observations(vec![older, newer, other_connection])
                .await
                .expect("record quota batch");
            wait_for_quota_rows(&repo, 3).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![first]))
                .await
                .expect("latest quota observations");
            assert_eq!(rows.len(), 1, "one series per connection is enough");
            assert_eq!(rows[0].remaining, Some(11.0));
            assert_eq!(rows[0].observed_at, timestamp(5));
            assert_eq!(rows[0].connection_id, Some(first));

            let other_rows = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![second]))
                .await
                .expect("latest quota observations");
            assert_eq!(other_rows.len(), 1);
            assert_eq!(other_rows[0].connection_id, Some(second));
            assert_eq!(other_rows[0].remaining, Some(73.0));

            let unknown_connection = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![
                    ConnectionId::new(),
                ]))
                .await
                .expect("latest quota observations");
            assert!(
                unknown_connection.is_empty(),
                "a connection without evidence yields no rows"
            );
        });
    }

    #[test]
    fn latest_observations_keeps_each_runtime_series_independent() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();
            let mut openai = quota_observation("openai-runtime", Some(connection));
            openai.observed_at = timestamp(2);
            openai.remaining = Some(0.0);
            let mut anthropic = quota_observation("anthropic-runtime", Some(connection));
            anthropic.observed_at = timestamp(3);
            anthropic.remaining = Some(50.0);

            repo.record_observations(vec![openai, anthropic])
                .await
                .expect("record observations for both runtimes");
            wait_for_quota_rows(&repo, 2).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery {
                    connection_ids: vec![connection],
                    provider: Some(ProviderId::new("openai-runtime")),
                    ..Default::default()
                })
                .await
                .expect("read the requested runtime series");

            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].provider, ProviderId::new("openai-runtime"));
            assert_eq!(rows[0].remaining, Some(0.0));
            assert_eq!(rows[0].observed_at, timestamp(2));
        });
    }

    #[test]
    fn late_older_observation_does_not_replace_latest_series_row() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();
            let mut newer = quota_observation("openai-runtime", Some(connection));
            newer.observed_at = timestamp(8);
            newer.remaining = Some(8.0);
            repo.record_observations(vec![newer])
                .await
                .expect("record newer");
            wait_for_quota_rows(&repo, 1).await;

            let mut late_older = quota_observation("openai-runtime", Some(connection));
            late_older.observed_at = timestamp(3);
            late_older.remaining = Some(3.0);
            repo.record_observations(vec![late_older])
                .await
                .expect("record late older observation");
            wait_for_quota_rows(&repo, 2).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![connection]))
                .await
                .expect("read latest series row");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].remaining, Some(8.0));
            assert_eq!(rows[0].observed_at, timestamp(8));
        });
    }

    #[test]
    fn retention_removes_latest_series_entry_before_expiring_its_observation() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();
            let mut expired_latest = quota_observation("openai-runtime", Some(connection));
            expired_latest.observed_at = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap();
            repo.record_observations(vec![expired_latest])
                .await
                .expect("record expired observation");
            wait_for_quota_rows(&repo, 1).await;

            assert_eq!(
                repo.delete_quota_observations_older_than(1).await.unwrap(),
                1
            );
            let rows = repo
                .latest_observations(&QuotaObservationQuery::for_connections(vec![connection]))
                .await
                .expect("read after retention");
            assert!(
                rows.is_empty(),
                "retention must remove its latest-series entry"
            );
        });
    }

    #[test]
    fn latest_observations_filters_by_provider_metric_and_source() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let connection = ConnectionId::new();
            let mut openai = quota_observation("openai-runtime", Some(connection));
            openai.source = "response_headers".to_string();
            let mut anthropic = quota_observation("anthropic-runtime", Some(connection));
            anthropic.source = "response_headers".to_string();

            repo.record_observations(vec![openai, anthropic])
                .await
                .expect("record quota batch");
            wait_for_quota_rows(&repo, 2).await;

            let rows = repo
                .latest_observations(&QuotaObservationQuery {
                    connection_ids: vec![connection],
                    provider: Some(ProviderId::new("openai-runtime")),
                    metric: Some("requests".to_string()),
                    source: Some("response_headers".to_string()),
                    limit: 10,
                })
                .await
                .expect("latest quota observations");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].provider, ProviderId::new("openai-runtime"));
        });
    }

    #[test]
    fn quota_observation_queue_drops_whole_batch_when_full() {
        let (sender, mut receiver) = mpsc::channel(1);
        let accepted = vec![quota_observation("first", None)];
        let dropped = vec![
            quota_observation("second-a", None),
            quota_observation("second-b", None),
        ];

        assert!(enqueue_quota_observation_batch(&sender, accepted.clone()));
        assert!(!enqueue_quota_observation_batch(&sender, dropped));
        assert_eq!(receiver.try_recv().expect("accepted batch"), accepted);
        assert!(receiver.try_recv().is_err());

        drop(receiver);
        assert!(!enqueue_quota_observation_batch(
            &sender,
            vec![quota_observation("closed", None)]
        ));
    }

    #[test]
    fn quota_writer_failure_does_not_block_later_batches() {
        let file = tempfile::NamedTempFile::new().expect("temporary database");
        let db_path = file.path().to_string_lossy().to_string();
        db_migration::run_migrations(&db_path).expect("migrations");
        let worker_conn = Connection::open(file.path()).expect("worker connection");
        let inspect_conn = Connection::open(file.path()).expect("inspection connection");
        let (sender, receiver) = mpsc::channel(4);
        let worker = std::thread::spawn(move || quota_observation_worker(worker_conn, receiver));

        let mut invalid = quota_observation("invalid", None);
        invalid.reset_after_milliseconds = Some(u64::MAX);
        sender
            .try_send(vec![invalid])
            .expect("enqueue invalid batch");
        sender
            .try_send(vec![quota_observation("valid", None)])
            .expect("enqueue valid batch");
        drop(sender);

        assert_eq!(worker.join().expect("worker exits"), 1);
        let count: i64 = inspect_conn
            .query_row(
                "SELECT COUNT(*) FROM provider_quota_observations",
                [],
                |row| row.get(0),
            )
            .expect("count persisted observations");
        assert_eq!(count, 1, "valid batch persists after failed batch");
        let provider: String = inspect_conn
            .query_row(
                "SELECT provider_runtime_id FROM provider_quota_observations",
                [],
                |row| row.get(0),
            )
            .expect("valid provider was persisted");
        assert_eq!(provider, "valid");
    }

    #[test]
    fn v6_migration_adds_isolated_quota_storage() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            let conn = repo.conn.lock().await;
            let table_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                     WHERE type = 'table' AND name = 'provider_quota_observations'",
                    [],
                    |row| row.get(0),
                )
                .expect("quota table exists");
            let usage_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                     WHERE type = 'table' AND name = 'usage_history'",
                    [],
                    |row| row.get(0),
                )
                .expect("usage table exists");
            assert_eq!(table_count, 1);
            assert_eq!(usage_count, 1);
        });
    }

    #[test]
    fn quota_retention_deletes_only_expired_quota_rows() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            repo.record_observation(quota_observation("openai", None))
                .await
                .expect("old quota");
            let mut recent_quota = quota_observation("openai", None);
            recent_quota.observed_at = Utc::now();
            repo.record_observation(recent_quota)
                .await
                .expect("recent quota");
            wait_for_quota_rows(&repo, 2).await;

            let mut old_usage = entry("openai", "gpt-4o", 1, Some(0.1));
            old_usage.timestamp = Utc::now() - Duration::days(120);
            repo.record(old_usage).await.expect("old usage");

            assert_eq!(
                repo.delete_quota_observations_older_than(90).await.unwrap(),
                1
            );
            assert_eq!(repo.list_observations(None).await.unwrap().len(), 1);
            assert_eq!(repo.count(UsageFilters::default()).await.unwrap(), 1);
        });
    }

    #[test]
    fn quota_retention_batches_large_expired_backlog_without_touching_usage() {
        runtime().block_on(async {
            let (_db_dir, repo) = usage_repo();
            // 2500 expired rows force at least three 1000-row batches.
            let mut quota_rows = Vec::with_capacity(2510);
            for _ in 0..2500 {
                let mut expired = quota_observation("openai", None);
                expired.observed_at = Utc::now() - Duration::days(120);
                quota_rows.push(expired);
            }
            // Recent rows must survive retention.
            for _ in 0..10 {
                let mut recent = quota_observation("openai", None);
                recent.observed_at = Utc::now();
                quota_rows.push(recent);
            }
            // Seed a large fixture directly in one transaction; asynchronous enqueue is
            // covered by the round-trip test above, while this test targets retention.
            let conn = repo.conn.lock().await;
            persist_quota_observations(&conn, &quota_rows).expect("seed quota rows");
            drop(conn);
            // Seed usage_history on both sides of the cutoff; retention must not touch it.
            let mut old_usage = entry("openai", "gpt-4o", 1, Some(0.1));
            old_usage.timestamp = Utc::now() - Duration::days(120);
            repo.record(old_usage).await.expect("old usage");
            let mut fresh_usage = entry("openai", "gpt-4o", 2, Some(0.2));
            fresh_usage.timestamp = Utc::now();
            repo.record(fresh_usage).await.expect("fresh usage");

            let deleted = repo
                .delete_quota_observations_older_than(90)
                .await
                .expect("batched quota retention");
            assert_eq!(deleted, 2500);
            assert_eq!(repo.list_observations(None).await.unwrap().len(), 10);
            assert_eq!(repo.count(UsageFilters::default()).await.unwrap(), 2);
        });
    }

    #[test]
    fn quota_rollup_query_plan_uses_composite_connection_timestamp_index() {
        let (_directory, repo) = usage_repo();
        let generated_at = Utc
            .with_ymd_and_hms(2026, 6, 15, 14, 30, 0)
            .single()
            .unwrap();
        let ids = vec![
            ConnectionId::new(),
            ConnectionId::new(),
            ConnectionId::new(),
        ];
        let sql = format!("EXPLAIN QUERY PLAN {}", build_quota_rollup_sql(ids.len()));
        let (params, _) = build_quota_rollup_params(&ids, generated_at);

        runtime().block_on(async {
            let conn = repo.conn.lock().await;
            let mut stmt = conn.prepare(&sql).expect("prepare explain query plan");
            let plan_lines: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    row.get::<_, String>(3)
                })
                .expect("execute explain query plan")
                .collect::<Result<Vec<_>, _>>()
                .expect("read plan rows");
            let plan = plan_lines.join("\n");
            assert!(
                plan.contains("USING INDEX idx_usage_history_connection_id_timestamp"),
                "expected composite index lookup in query plan, got:\n{plan}"
            );
            assert!(
                !plan.contains("SCAN usage_history"),
                "query plan must not perform a full table scan, got:\n{plan}"
            );
        });
    }

    #[test]
    fn quota_rollup_returns_empty_for_empty_connection_list() {
        let (_directory, repo) = usage_repo();
        let generated_at = Utc
            .with_ymd_and_hms(2026, 6, 15, 14, 30, 0)
            .single()
            .unwrap();
        runtime().block_on(async {
            let rollup = repo
                .quota_rollup(&[], generated_at)
                .await
                .expect("empty rollup");
            assert!(rollup.by_connection.is_empty());
        });
    }

    #[test]
    fn quota_rollup_matches_legacy_per_window_queries_across_connections() {
        let (_directory, repo) = usage_repo();
        let generated_at = Utc
            .with_ymd_and_hms(2026, 6, 15, 14, 30, 0)
            .single()
            .unwrap();
        let conn_a = ConnectionId::new();
        let conn_b = ConnectionId::new();
        let conn_empty = ConnectionId::new();
        let conn_other = ConnectionId::new();

        runtime().block_on(async {
            let mut rows = vec![
                // > 30 days ago: all_time only
                {
                    let mut e = entry("openai", "gpt-4o", 1, Some(1.50));
                    e.connection_id = Some(conn_a);
                    e.timestamp = generated_at - Duration::days(35);
                    e
                },
                // 3 days ago: all_time + last_7d + trend[3], rate_limited, unknown cost
                {
                    let mut e = entry("openai", "gpt-4o", 1, None);
                    e.connection_id = Some(conn_a);
                    e.status = RequestStatus::RateLimited;
                    e.tokens_prompt = Some(200);
                    e.tokens_completion = Some(80);
                    e.tokens_cache_read = None;
                    e.tokens_cache_creation = None;
                    e.tokens_reasoning = Some(20);
                    e.timestamp = generated_at - Duration::days(3);
                    e
                },
                // 6 hours ago: all_time + last_7d + last_24h + trend[6], known cost
                {
                    let mut e = entry("openai", "gpt-4o", 1, Some(0.25));
                    e.connection_id = Some(conn_a);
                    e.status = RequestStatus::Success;
                    e.timestamp = generated_at - Duration::hours(6);
                    e
                },
                // conn_b: 2 hours ago, rate_limited, known cost
                {
                    let mut e = entry("anthropic", "claude-3-7-sonnet", 1, Some(0.75));
                    e.connection_id = Some(conn_b);
                    e.status = RequestStatus::RateLimited;
                    e.timestamp = generated_at - Duration::hours(2);
                    e
                },
                // Unrequested connection: must not leak into rollup
                {
                    let mut e = entry("openai", "gpt-4o", 1, Some(9.99));
                    e.connection_id = Some(conn_other);
                    e.timestamp = generated_at - Duration::hours(1);
                    e
                },
            ];
            for row in rows.drain(..) {
                repo.record(row).await.expect("record usage");
            }

            let requested = vec![conn_a, conn_b, conn_empty, conn_a];
            let rollup = repo
                .quota_rollup(&requested, generated_at)
                .await
                .expect("batched quota rollup");

            assert!(!rollup.by_connection.contains_key(&conn_other));
            assert!(!rollup.by_connection.contains_key(&conn_empty));
            assert_eq!(rollup.by_connection.len(), 2);

            let last_24h_start = generated_at - Duration::hours(24);
            let last_7d_start = generated_at - Duration::days(7);

            for &conn_id in &[conn_a, conn_b] {
                let actual = rollup
                    .by_connection
                    .get(&conn_id)
                    .expect("connection rollup");
                for (window_rollup, start, end) in [
                    (&actual.all_time, None, None),
                    (&actual.last_24h, Some(last_24h_start), None),
                    (&actual.last_7d, Some(last_7d_start), None),
                ] {
                    let filters = UsageFilters {
                        connection_id: Some(conn_id),
                        start,
                        end,
                        ..UsageFilters::default()
                    };
                    let summary = repo.summary(filters.clone()).await.unwrap();
                    let limited = repo
                        .count(UsageFilters {
                            status: Some(RequestStatus::RateLimited),
                            ..filters.clone()
                        })
                        .await
                        .unwrap();
                    let cost = repo.cost_breakdown(filters).await.unwrap();

                    assert_eq!(window_rollup.requests, summary.total_requests);
                    assert_eq!(window_rollup.rate_limited_requests, limited);
                    assert_eq!(window_rollup.prompt_tokens, summary.total_prompt_tokens);
                    assert_eq!(
                        window_rollup.completion_tokens,
                        summary.total_completion_tokens
                    );
                    assert_eq!(
                        window_rollup.cache_read_tokens,
                        summary.total_cache_read_tokens
                    );
                    assert_eq!(
                        window_rollup.cache_creation_tokens,
                        summary.total_cache_creation_tokens
                    );
                    assert_eq!(
                        window_rollup.reasoning_tokens,
                        summary.total_reasoning_tokens
                    );
                    assert_float_eq(window_rollup.cost_usd, cost.total_cost_usd);
                    assert_eq!(window_rollup.known_cost_entries, cost.known_cost_entries);
                    assert_eq!(
                        window_rollup.unknown_cost_entries,
                        cost.unknown_cost_entries
                    );
                }

                assert_eq!(actual.trend.len(), 7);
                for (index, days_ago) in (0..7).rev().enumerate() {
                    let day = (generated_at - Duration::days(days_ago)).date_naive();
                    let start = day.and_hms_opt(0, 0, 0).unwrap().and_utc();
                    let end = (day + Duration::days(1))
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc();
                    let filters = UsageFilters {
                        connection_id: Some(conn_id),
                        start: Some(start),
                        end: Some(end),
                        ..UsageFilters::default()
                    };
                    let summary = repo.summary(filters.clone()).await.unwrap();
                    let limited = repo
                        .count(UsageFilters {
                            status: Some(RequestStatus::RateLimited),
                            ..filters.clone()
                        })
                        .await
                        .unwrap();
                    let cost = repo.cost_breakdown(filters).await.unwrap();
                    let point = &actual.trend[index];
                    let expected_tokens = summary.total_prompt_tokens
                        + summary.total_completion_tokens
                        + summary.total_cache_read_tokens
                        + summary.total_cache_creation_tokens
                        + summary.total_reasoning_tokens;
                    assert_eq!(point.date, day.format("%Y-%m-%d").to_string());
                    assert_eq!(point.requests, summary.total_requests);
                    assert_eq!(point.rate_limited_requests, limited);
                    assert_eq!(point.total_tokens, expected_tokens);
                    assert_float_eq(point.cost_usd, cost.total_cost_usd);
                    assert_eq!(point.known_cost_entries, cost.known_cost_entries);
                    assert_eq!(point.unknown_cost_entries, cost.unknown_cost_entries);
                }
            }
        });
    }

    #[test]
    #[ignore = "benchmark: run with `cargo test -p audit-sqlite --release quota_rollup_benchmark_10_connections_50k_rows -- --ignored --nocapture`"]
    fn quota_rollup_benchmark_10_connections_50k_rows() {
        let (_directory, repo) = usage_repo();
        let generated_at = Utc
            .with_ymd_and_hms(2026, 6, 15, 14, 30, 0)
            .single()
            .unwrap();
        let connection_ids: Vec<ConnectionId> = (0..10).map(|_| ConnectionId::new()).collect();
        let total_rows = 50_000usize;
        let iterations = 15usize;

        runtime().block_on(async {
            // Seed 50,000 rows evenly across 10 connections over 30 days in a single transaction.
            {
                let conn = repo.conn.lock().await;
                let tx = conn.unchecked_transaction().expect("begin seed tx");
                {
                    let mut stmt = tx
                        .prepare(
                            "INSERT INTO usage_history (
                                request_id, provider, model, status, requested_tier, api_key_id,
                                connection_id, tokens_prompt, tokens_completion, tokens_cache_read,
                                tokens_cache_creation, tokens_reasoning, ttft_ms, latency_ms,
                                cost_usd, timestamp
                            ) VALUES (?1, ?2, ?3, ?4, 'standard', 'key_bench', ?5, 120, 60, 10, 5, 0, 50, 200, ?6, ?7)",
                        )
                        .expect("prepare seed insert");
                    for i in 0..total_rows {
                        let conn_id = connection_ids[i % connection_ids.len()].to_string();
                        let provider = if i % 2 == 0 { "openai" } else { "anthropic" };
                        let model = if i % 2 == 0 { "gpt-4o" } else { "claude-3-7-sonnet" };
                        let status = if i % 20 == 0 { "rate_limited" } else { "success" };
                        let cost: Option<f64> = if i % 10 == 0 { None } else { Some(0.015) };
                        let minutes_ago = (i as i64 * 30 * 24 * 60) / total_rows as i64;
                        let ts = (generated_at - Duration::minutes(minutes_ago)).to_rfc3339();
                        stmt.execute(params![
                            format!("req-{i}"),
                            provider,
                            model,
                            status,
                            conn_id,
                            cost,
                            ts,
                        ])
                        .expect("insert seed row");
                    }
                }
                tx.commit().expect("commit seed tx");
            }

            // BEFORE: drop V17 composite index and run the legacy 72-queries-per-connection loop.
            {
                let conn = repo.conn.lock().await;
                conn.execute("DROP INDEX idx_usage_history_connection_id_timestamp", [])
                    .expect("drop composite index for baseline");
            }

            let last_24h_start = generated_at - Duration::hours(24);
            let last_7d_start = generated_at - Duration::days(7);
            let mut before_latencies_ms = Vec::with_capacity(iterations);
            let mut before_queries_per_poll = 0usize;

            for iter in 0..iterations {
                type WindowBounds = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);
                let start_time = std::time::Instant::now();
                let mut queries = 0usize;
                for &conn_id in &connection_ids {
                    let mut windows: Vec<WindowBounds> = vec![
                        (None, None),
                        (Some(last_24h_start), None),
                        (Some(last_7d_start), None),
                    ];
                    for days_ago in (0..7).rev() {
                        let day = (generated_at - Duration::days(days_ago)).date_naive();
                        let s = day.and_hms_opt(0, 0, 0).unwrap().and_utc();
                        let e = (day + Duration::days(1))
                            .and_hms_opt(0, 0, 0)
                            .unwrap()
                            .and_utc();
                        windows.push((Some(s), Some(e)));
                    }
                    for (start, end) in windows {
                        let filters = UsageFilters {
                            connection_id: Some(conn_id),
                            start,
                            end,
                            ..UsageFilters::default()
                        };
                        let _ = repo.summary(filters.clone()).await.unwrap();
                        queries += 1;
                        let _ = repo
                            .count(UsageFilters {
                                status: Some(RequestStatus::RateLimited),
                                ..filters.clone()
                            })
                            .await
                            .unwrap();
                        queries += 1;
                        let _ = repo.count(filters.clone()).await.unwrap();
                        queries += 1;
                        let _ = repo.cost_breakdown(filters).await.unwrap();
                        queries += 4; // cost_breakdown executes 4 SQLite queries
                    }
                    // 2 extra rate-limit ratio counts per connection
                    let rl_filters = UsageFilters {
                        connection_id: Some(conn_id),
                        start: Some(last_7d_start),
                        ..UsageFilters::default()
                    };
                    let _ = repo.count(rl_filters.clone()).await.unwrap();
                    queries += 1;
                    let _ = repo
                        .count(UsageFilters {
                            status: Some(RequestStatus::RateLimited),
                            ..rl_filters
                        })
                        .await
                        .unwrap();
                    queries += 1;
                }
                if iter == 0 {
                    before_queries_per_poll = queries;
                }
                before_latencies_ms.push(start_time.elapsed().as_secs_f64() * 1000.0);
            }

            // AFTER: recreate V17 composite index and run the single batched quota_rollup query.
            let plan_text = {
                let conn = repo.conn.lock().await;
                conn.execute(
                    "CREATE INDEX IF NOT EXISTS idx_usage_history_connection_id_timestamp
                     ON usage_history (connection_id, timestamp)",
                    [],
                )
                .expect("recreate composite index");
                let explain_sql = format!(
                    "EXPLAIN QUERY PLAN {}",
                    build_quota_rollup_sql(connection_ids.len())
                );
                let (params, _) = build_quota_rollup_params(&connection_ids, generated_at);
                let mut stmt = conn.prepare(&explain_sql).unwrap();
                stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
                .join("\n")
            };

            let mut after_latencies_ms = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                let start_time = std::time::Instant::now();
                let rollup = repo
                    .quota_rollup(&connection_ids, generated_at)
                    .await
                    .expect("batched rollup");
                assert_eq!(rollup.by_connection.len(), connection_ids.len());
                after_latencies_ms.push(start_time.elapsed().as_secs_f64() * 1000.0);
            }

            before_latencies_ms.sort_by(f64::total_cmp);
            after_latencies_ms.sort_by(f64::total_cmp);
            let p50 = |v: &[f64]| v[v.len() / 2];
            let p95 = |v: &[f64]| v[((v.len() as f64 * 0.95).ceil() as usize).saturating_sub(1).min(v.len() - 1)];

            let before_p50 = p50(&before_latencies_ms);
            let before_p95 = p95(&before_latencies_ms);
            let after_p50 = p50(&after_latencies_ms);
            let after_p95 = p95(&after_latencies_ms);

            println!("=== Quota Rollup Benchmark (10 connections, 50,000 usage_history rows, {iterations} iterations) ===");
            println!("BEFORE (legacy loops, no composite index): queries={before_queries_per_poll}/poll, p50={before_p50:.2}ms, p95={before_p95:.2}ms");
            println!("AFTER  (batched rollup + V17 index):       queries=1/poll, p50={after_p50:.2}ms, p95={after_p95:.2}ms");
            println!("Speedup: p50={:.1}x, p95={:.1}x", before_p50 / after_p50, before_p95 / after_p95);
            println!("EXPLAIN QUERY PLAN:\n{plan_text}");

            assert_eq!(before_queries_per_poll, 720);
            assert!(
                after_p95 < before_p95,
                "expected batched p95 ({after_p95:.2}ms) < legacy p95 ({before_p95:.2}ms)"
            );
        });
    }
}

#[cfg(test)]
mod audit_record_tests {
    use super::*;
    use rook_core::{AuditEntry, ModelId, RequestStatus, TokenUsage};
    use shared_kernel::{ComboId, ProviderId, RequestId};

    const CONNECTION_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
    }

    fn audit_store() -> (tempfile::TempDir, std::path::PathBuf, SqliteAudit) {
        let directory = tempfile::tempdir().expect("temporary test directory");
        let db_path = directory.path().join("audit.db");
        let store = SqliteAudit::new(&db_path).expect("audit store");
        (directory, db_path, store)
    }

    fn fixed_timestamp() -> DateTime<Utc> {
        "2026-06-01T11:00:00+00:00"
            .parse::<DateTime<Utc>>()
            .expect("fixed timestamp")
    }

    fn entry(status: RequestStatus, usage: Option<TokenUsage>) -> AuditEntry {
        AuditEntry {
            request_id: RequestId::new(),
            provider: ProviderId::new("openai-primary"),
            model: ModelId::new("gpt-4o"),
            status,
            usage,
            latency_ms: 42,
            timestamp: fixed_timestamp(),
            combo_id: None,
            combo_step_index: None,
            connection_id: None,
            provider_runtime_id: None,
        }
    }

    fn token_usage() -> TokenUsage {
        TokenUsage {
            prompt_tokens: 11,
            completion_tokens: 7,
            total_tokens: 18,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            reasoning_tokens: None,
            estimated_cost_usd: Some(0.25),
        }
    }

    fn stored_row(
        db_path: &std::path::Path,
    ) -> rusqlite::Result<(String, i64, i64, i64, Option<f64>)> {
        let conn = Connection::open(db_path)?;
        conn.query_row(
            "SELECT status, prompt_tokens, completion_tokens, total_tokens, estimated_cost_usd
             FROM audit ORDER BY id LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<f64>>(4)?,
                ))
            },
        )
    }

    #[test]
    fn record_persists_token_usage_columns() {
        runtime().block_on(async {
            let (_directory, db_path, store) = audit_store();
            store
                .record(entry(RequestStatus::Success, Some(token_usage())))
                .await
                .expect("record audit entry");

            let (status, prompt, completion, total, cost) =
                stored_row(&db_path).expect("read stored audit row");
            assert_eq!(status, "success");
            assert_eq!(prompt, 11);
            assert_eq!(completion, 7);
            assert_eq!(total, 18);
            assert_eq!(cost, Some(0.25));
        });
    }

    #[test]
    fn record_defaults_token_columns_when_usage_is_absent() {
        runtime().block_on(async {
            let (_directory, db_path, store) = audit_store();
            store
                .record(entry(RequestStatus::Failure, None))
                .await
                .expect("record audit entry");

            let (status, prompt, completion, total, cost) =
                stored_row(&db_path).expect("read stored audit row");
            assert_eq!(status, "failure");
            assert_eq!(prompt, 0);
            assert_eq!(completion, 0);
            assert_eq!(total, 0);
            assert_eq!(cost, None);
        });
    }

    #[test]
    fn record_maps_every_request_status_to_its_stored_string() {
        runtime().block_on(async {
            for (status, expected) in [
                (RequestStatus::Success, "success"),
                (RequestStatus::Failure, "failure"),
                (RequestStatus::RateLimited, "rate_limited"),
                (RequestStatus::Timeout, "timeout"),
            ] {
                let (_directory, db_path, store) = audit_store();
                store
                    .record(entry(status, None))
                    .await
                    .expect("record audit entry");
                let (stored, _, _, _, _) = stored_row(&db_path).expect("read stored audit row");
                assert_eq!(stored, expected);
            }
        });
    }

    #[test]
    fn record_persists_combo_and_connection_context() {
        runtime().block_on(async {
            let (_directory, db_path, store) = audit_store();
            let mut entry = entry(RequestStatus::Success, None);
            entry.combo_id = Some(ComboId::new());
            entry.combo_step_index = Some(2);
            entry.connection_id =
                Some(ConnectionId::parse_str(CONNECTION_ID).expect("connection id"));
            entry.provider_runtime_id = Some(ProviderId::new("openai-primary"));
            let combo_id = entry.combo_id.expect("combo id").to_string();
            store.record(entry).await.expect("record audit entry");

            let conn = Connection::open(&db_path).expect("open audit database");
            let (stored_combo, step, connection, runtime_id): (
                Option<String>,
                Option<i64>,
                Option<String>,
                Option<String>,
            ) = conn
                .query_row(
                    "SELECT combo_id, combo_step_index, connection_id, provider_runtime_id
                     FROM audit ORDER BY id LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .expect("read stored audit row");
            assert_eq!(stored_combo.as_deref(), Some(combo_id.as_str()));
            assert_eq!(step, Some(2));
            assert_eq!(connection.as_deref(), Some(CONNECTION_ID));
            assert_eq!(runtime_id.as_deref(), Some("openai-primary"));
        });
    }

    #[test]
    fn new_is_idempotent_for_an_existing_audit_table() {
        let (_directory, db_path, _store) = audit_store();
        let reopened = SqliteAudit::new(&db_path).expect("reopen audit store");
        runtime().block_on(async {
            reopened
                .record(entry(RequestStatus::Success, None))
                .await
                .expect("record audit entry");
        });
        let (status, _, _, _, _) = stored_row(&db_path).expect("read stored audit row");
        assert_eq!(status, "success");
    }
}

#[cfg(test)]
mod quota_row_mapping_tests {
    use super::*;
    use rusqlite::types::{Type, Value};

    const STORED_COLUMNS: &str =
        "provider_kind, provider_runtime_id, connection_id, metric, source, \
         scope, window, quota_limit, remaining, reset_at, reset_after_milliseconds, observed_at";

    const BOUND_COLUMNS: &str = "?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12";

    const CONNECTION_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

    /// One row of `provider_quota_observations`, mirroring the stored schema.
    struct Fixture {
        provider_kind: String,
        provider_runtime_id: String,
        connection_id: Option<String>,
        metric: String,
        source: String,
        scope: Option<String>,
        window: Option<String>,
        limit: Option<f64>,
        remaining: Option<f64>,
        reset_at: Option<String>,
        reset_after_milliseconds: Option<i64>,
        observed_at: String,
    }

    fn base_fixture() -> Fixture {
        Fixture {
            provider_kind: "openai".to_string(),
            provider_runtime_id: "openai-primary".to_string(),
            connection_id: Some(CONNECTION_ID.to_string()),
            metric: "requests".to_string(),
            source: "headers".to_string(),
            scope: Some("account".to_string()),
            window: Some("daily".to_string()),
            limit: Some(100.0),
            remaining: Some(42.5),
            reset_at: Some("2026-06-01T12:00:00+00:00".to_string()),
            reset_after_milliseconds: Some(60_000),
            observed_at: "2026-06-01T11:00:00+00:00".to_string(),
        }
    }

    fn migrated_connection() -> (tempfile::TempDir, Connection) {
        let directory = tempfile::tempdir().expect("temporary test directory");
        let db_path = directory.path().join("audit.db");
        let db_path_str = db_path.to_string_lossy().into_owned();
        db_migration::run_migrations(&db_path_str).expect("migrations");
        let conn = Connection::open(&db_path).expect("open migrated database");
        (directory, conn)
    }

    fn insert(conn: &Connection, fixture: &Fixture) {
        conn.execute(
            "INSERT INTO provider_quota_observations (
                provider_kind, provider_runtime_id, connection_id, metric, source,
                scope, window, quota_limit, remaining, reset_at,
                reset_after_milliseconds, observed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                fixture.provider_kind,
                fixture.provider_runtime_id,
                fixture.connection_id,
                fixture.metric,
                fixture.source,
                fixture.scope,
                fixture.window,
                fixture.limit,
                fixture.remaining,
                fixture.reset_at,
                fixture.reset_after_milliseconds,
                fixture.observed_at,
            ],
        )
        .expect("insert quota observation");
    }

    fn map_stored_row(conn: &Connection) -> rusqlite::Result<QuotaObservation> {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {STORED_COLUMNS} FROM provider_quota_observations ORDER BY id LIMIT 1"
            ))
            .expect("prepare stored quota observation select");
        stmt.query_row([], map_quota_observation_row)
    }

    fn map_bound_row(conn: &Connection, values: &[Value]) -> rusqlite::Result<QuotaObservation> {
        let mut stmt = conn
            .prepare(&format!("SELECT {BOUND_COLUMNS}"))
            .expect("prepare bound quota observation select");
        stmt.query_row(
            rusqlite::params_from_iter(values.iter()),
            map_quota_observation_row,
        )
    }

    fn bound_values(fixture: &Fixture) -> Vec<Value> {
        vec![
            Value::Text(fixture.provider_kind.clone()),
            Value::Text(fixture.provider_runtime_id.clone()),
            match &fixture.connection_id {
                Some(id) => Value::Text(id.clone()),
                None => Value::Null,
            },
            Value::Text(fixture.metric.clone()),
            Value::Text(fixture.source.clone()),
            match &fixture.scope {
                Some(scope) => Value::Text(scope.clone()),
                None => Value::Null,
            },
            match &fixture.window {
                Some(window) => Value::Text(window.clone()),
                None => Value::Null,
            },
            match fixture.limit {
                Some(limit) => Value::Real(limit),
                None => Value::Null,
            },
            match fixture.remaining {
                Some(remaining) => Value::Real(remaining),
                None => Value::Null,
            },
            match &fixture.reset_at {
                Some(reset_at) => Value::Text(reset_at.clone()),
                None => Value::Null,
            },
            match fixture.reset_after_milliseconds {
                Some(milliseconds) => Value::Integer(milliseconds),
                None => Value::Null,
            },
            Value::Text(fixture.observed_at.clone()),
        ]
    }

    fn expect_invalid_column_type(
        result: rusqlite::Result<QuotaObservation>,
        expected_index: usize,
        expected_name: &str,
        expected_type: Type,
    ) {
        match result {
            Err(rusqlite::Error::InvalidColumnType(index, name, column_type)) => {
                assert_eq!(index, expected_index);
                assert_eq!(name, expected_name);
                assert_eq!(column_type, expected_type);
            }
            Err(other) => panic!("expected InvalidColumnType, got {other:?}"),
            Ok(observation) => panic!("expected a mapping error, got {observation:?}"),
        }
    }

    #[test]
    fn map_quota_observation_row_reads_every_column() {
        let (_directory, conn) = migrated_connection();
        insert(&conn, &base_fixture());

        let observation = map_stored_row(&conn).expect("map quota observation");
        assert_eq!(observation.provider_id, "openai");
        assert_eq!(observation.provider, ProviderId::new("openai-primary"));
        assert_eq!(
            observation.connection_id,
            Some(ConnectionId::parse_str(CONNECTION_ID).expect("valid connection id"))
        );
        assert_eq!(observation.metric, "requests");
        assert_eq!(observation.source, "headers");
        assert_eq!(observation.scope.as_deref(), Some("account"));
        assert_eq!(observation.window.as_deref(), Some("daily"));
        assert_eq!(observation.limit, Some(100.0));
        assert_eq!(observation.remaining, Some(42.5));
        assert_eq!(
            observation.reset_at,
            Some(
                DateTime::parse_from_rfc3339("2026-06-01T12:00:00+00:00")
                    .expect("valid reset timestamp")
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(observation.reset_after_milliseconds, Some(60_000));
        assert_eq!(
            observation.observed_at,
            DateTime::parse_from_rfc3339("2026-06-01T11:00:00+00:00")
                .expect("valid observed timestamp")
                .with_timezone(&Utc)
        );
    }

    #[test]
    fn map_quota_observation_row_maps_null_optional_columns_to_none() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.connection_id = None;
        fixture.scope = None;
        fixture.window = None;
        fixture.limit = None;
        fixture.remaining = None;
        fixture.reset_at = None;
        fixture.reset_after_milliseconds = None;
        insert(&conn, &fixture);

        let observation = map_stored_row(&conn).expect("map quota observation");
        assert!(observation.connection_id.is_none());
        assert!(observation.scope.is_none());
        assert!(observation.window.is_none());
        assert!(observation.limit.is_none());
        assert!(observation.remaining.is_none());
        assert!(observation.reset_at.is_none());
        assert!(observation.reset_after_milliseconds.is_none());
        assert_eq!(observation.metric, "requests");
        assert_eq!(observation.provider_id, "openai");
    }

    #[test]
    fn map_quota_observation_row_resolves_legacy_provider_spellings() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.provider_kind = "azureopenai".to_string();
        insert(&conn, &fixture);

        let observation = map_stored_row(&conn).expect("map quota observation");
        assert_eq!(observation.provider_id, "azure-openai");
    }

    #[test]
    fn map_quota_observation_row_rejects_an_unknown_provider() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.provider_kind = "not-a-provider".to_string();

        expect_invalid_column_type(
            map_bound_row(&conn, &bound_values(&fixture)),
            0,
            "provider_kind",
            Type::Text,
        );
    }

    #[test]
    fn map_quota_observation_row_rejects_a_malformed_connection_id() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.connection_id = Some("not-a-uuid".to_string());

        expect_invalid_column_type(
            map_bound_row(&conn, &bound_values(&fixture)),
            2,
            "connection_id",
            Type::Text,
        );
    }

    #[test]
    fn map_quota_observation_row_rejects_a_malformed_reset_at() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.reset_at = Some("not-a-timestamp".to_string());

        expect_invalid_column_type(
            map_bound_row(&conn, &bound_values(&fixture)),
            9,
            "reset_at",
            Type::Text,
        );
    }

    #[test]
    fn map_quota_observation_row_rejects_a_malformed_observed_at() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.observed_at = "not-a-timestamp".to_string();

        expect_invalid_column_type(
            map_bound_row(&conn, &bound_values(&fixture)),
            11,
            "observed_at",
            Type::Text,
        );
    }

    #[test]
    fn map_quota_observation_row_rejects_a_negative_reset_duration() {
        let (_directory, conn) = migrated_connection();
        let mut fixture = base_fixture();
        fixture.reset_after_milliseconds = Some(-1);

        expect_invalid_column_type(
            map_bound_row(&conn, &bound_values(&fixture)),
            10,
            "reset_after_milliseconds",
            Type::Integer,
        );
    }
}

#[cfg(test)]
mod connection_configuration_tests {
    use super::*;

    #[test]
    fn sqlite_audit_enables_wal_and_busy_timeout_on_file_backed_db() {
        let directory = tempfile::tempdir().expect("tempdir");
        let db_path = directory.path().join("audit-wal.db");
        let audit = SqliteAudit::new(&db_path).expect("sqlite audit");

        let conn = audit.conn.lock().expect("audit mutex");
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal_mode");
        assert_eq!(journal_mode.to_lowercase(), "wal");

        let busy_timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .expect("busy_timeout");
        assert_eq!(
            busy_timeout,
            db_migration::connection::BUSY_TIMEOUT_MS as i64
        );
    }

    #[test]
    fn sqlite_audit_supports_in_memory_db() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let audit = SqliteAudit::new(":memory:").expect("in-memory sqlite audit");

        let journal_mode: String = audit
            .conn
            .lock()
            .expect("audit mutex")
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal_mode");
        assert_eq!(journal_mode.to_lowercase(), "memory");

        rt.block_on(async {
            audit
                .record(AuditEntry {
                    request_id: RequestId::new(),
                    provider: ProviderId::new("openai"),
                    model: ModelId::new("gpt-4o"),
                    status: RequestStatus::Success,
                    usage: None,
                    latency_ms: 10,
                    timestamp: Utc::now(),
                    combo_id: None,
                    combo_step_index: None,
                    connection_id: None,
                    provider_runtime_id: None,
                })
                .await
                .expect("record on in-memory db");
        });
    }

    #[test]
    fn sqlite_usage_repository_enables_wal_and_busy_timeout_on_file_backed_db() {
        let directory = tempfile::tempdir().expect("tempdir");
        let db_path = directory.path().join("usage-wal.db");
        let db_path_str = db_path.to_string_lossy().into_owned();
        db_migration::run_migrations(&db_path_str).expect("migrations");

        // Force delete journal mode before opening SqliteUsageRepository so the test proves
        // SqliteUsageRepository::new itself enables WAL mode via configure_connection.
        {
            let conn = Connection::open(&db_path).expect("open db");
            conn.execute_batch("PRAGMA journal_mode = DELETE;")
                .expect("reset journal_mode to delete");
        }

        let repo = SqliteUsageRepository::new(&db_path).expect("usage repo");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let conn = repo.conn.lock().await;
            let journal_mode: String = conn
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .expect("journal_mode");
            assert_eq!(journal_mode.to_lowercase(), "wal");

            let busy_timeout: i64 = conn
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .expect("busy_timeout");
            assert_eq!(
                busy_timeout,
                db_migration::connection::BUSY_TIMEOUT_MS as i64
            );
            drop(conn);
            repo.shutdown().await.expect("shutdown");
        });
    }
}
