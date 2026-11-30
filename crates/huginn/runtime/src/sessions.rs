use async_trait::async_trait;
use fs2::FileExt;
use huginn_core::{AgentError, Result, Session, SessionInfo, SessionStore};
use rusqlite::{params, Connection};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub struct SqliteSessions {
    connection: Mutex<Connection>,
}
/// Cross-process advisory lock held for the duration of a conversation.
/// It is released by the operating system even if the process crashes.
pub struct SessionLease {
    _file: File,
}
impl Drop for SessionLease {
    fn drop(&mut self) {
        // Closing only this descriptor is insufficient when a concurrent
        // fork inherited it before exec. Unlock the shared file description
        // explicitly so a child cannot extend the conversation's lease.
        let _ = FileExt::unlock(&self._file);
    }
}
impl SqliteSessions {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let _ = options.open(path)?;
        let connection = Connection::open(path).map_err(db_error)?;
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(db_error)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(db_error)?;
        if version < 0 {
            return Err(AgentError::Session(
                "session database has an invalid version".into(),
            ));
        }
        if version > 2 {
            return Err(AgentError::Session(
                "session database is from a newer version".into(),
            ));
        }
        connection.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); PRAGMA user_version=2; COMMIT;")
            .map_err(db_error)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }
    pub fn lease(&self, id: &str) -> Result<SessionLease> {
        // Normalise the ID to the canonical hyphenated lower-case form so the
        // same lockfile is shared with the legacy binary regardless of input
        // casing or stripped dashes, and so the path is a single, well-known
        // filename. `Uuid::parse_str` accepts all valid UUID spellings; we
        // then re-emit the canonical string before computing the lock path.
        let uuid = uuid::Uuid::parse_str(id)
            .map_err(|_| AgentError::Session("invalid session id".into()))?;
        // The shared lock filename is the only synchronization point; old
        // binaries understand it and new binaries keep acquiring it. We
        // intentionally do not probe parallel filenames because the legacy
        // binary would not honour them and could race.
        let path = legacy_session_lock_path(&uuid);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(path)?;
        file.try_lock_exclusive().map_err(|error| {
            if error.kind() == std::io::ErrorKind::WouldBlock {
                AgentError::Session("session is in use by another process".into())
            } else {
                AgentError::Io(error)
            }
        })?;
        Ok(SessionLease { _file: file })
    }
}
/// Shared lock filename used by both `cortex-agent` and Huginn binaries to
/// preserve mutual exclusion across the rename. On Unix `O_NOFOLLOW` prevents
/// following a symlink.
fn legacy_session_lock_path(uuid: &uuid::Uuid) -> PathBuf {
    let filename = format!("cortex-agent-session-{}.lock", uuid.as_hyphenated());
    #[cfg(unix)]
    {
        Path::new("/tmp").join(filename)
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join(filename)
    }
}
fn db_error(error: rusqlite::Error) -> AgentError {
    AgentError::Session(error.to_string())
}
#[async_trait]
impl SessionStore for SqliteSessions {
    async fn save(&self, session: &Session) -> Result<()> {
        let persisted = session.for_persistence();
        let data = serde_json::to_string(&persisted)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        connection.execute("INSERT INTO sessions(id,data) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data, updated_at=CURRENT_TIMESTAMP", params![session.id,data]).map_err(db_error)?;
        drop(connection);
        Ok(())
    }
    async fn create(&self, session: &Session) -> Result<()> {
        let persisted = session.for_persistence();
        let data = serde_json::to_string(&persisted)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        connection
            .execute(
                "INSERT INTO sessions(id,data) VALUES(?1,?2)",
                params![session.id, data],
            )
            .map_err(db_error)?;
        drop(connection);
        Ok(())
    }
    async fn load(&self, id: &str) -> Result<Session> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let data: String = connection
            .query_row("SELECT data FROM sessions WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        drop(connection);
        let session: Session = serde_json::from_str(&data)?;
        if session.id != id
            || session.summary_through > session.messages.len()
            || (session.summary_through > 0 && session.summary.is_none())
            || session
                .messages
                .get(session.summary_through)
                .is_some_and(|m| m.role != huginn_core::Role::User)
        {
            return Err(AgentError::Session(
                "invalid session history or summary boundary".into(),
            ));
        }
        Ok(session)
    }
    async fn list(&self) -> Result<Vec<SessionInfo>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let mut statement = connection
            .prepare("SELECT data FROM sessions ORDER BY updated_at DESC,id")
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_error)?;
        let data = rows
            .collect::<std::result::Result<Vec<String>, _>>()
            .map_err(db_error)?;
        drop(statement);
        drop(connection);
        data.into_iter()
            .map(|data| {
                let session: Session = serde_json::from_str(&data)?;
                Ok(SessionInfo {
                    id: session.id,
                    workspace: session.workspace,
                    interrupted: session.interrupted,
                    parent_id: session.parent_id,
                    forked_at_turn: session.forked_at_turn,
                })
            })
            .collect()
    }
}
