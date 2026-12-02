use async_trait::async_trait;
use fs2::FileExt;
use huginn_core::{AgentError, Result, Session, SessionInfo, SessionStore};
use rusqlite::{params, Connection, OpenFlags};
#[cfg(unix)]
use std::{fs::DirBuilder, os::unix::fs::PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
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
        let parent_uid = prepare_storage_parent(path, true, true)?;
        Self::open_prepared(path, parent_uid, true)
    }

    pub fn open_custom(path: &Path) -> Result<Self> {
        let parent_uid = prepare_storage_parent(path, false, true)?;
        Self::open_prepared(path, parent_uid, false)
    }

    pub fn open_managed(path: &Path, shared_parent: &Path) -> Result<Self> {
        let parent_uid = prepare_managed_parent(path, shared_parent)?;
        Self::open_prepared(path, parent_uid, true)
    }

    fn open_prepared(path: &Path, parent_uid: Option<u32>, harden_sidecars: bool) -> Result<Self> {
        let database_path = sqlite_database_path(path)?;
        let verified_parent_uid = prepare_storage_parent(&database_path, false, true)?;
        if verified_parent_uid != parent_uid {
            return Err(AgentError::Session(
                "session database parent ownership changed while opening".into(),
            ));
        }
        prepare_database_file(&database_path, parent_uid)?;
        for suffix in ["-wal", "-shm", "-journal"] {
            prepare_sidecar(
                &sqlite_sidecar_path(&database_path, suffix),
                parent_uid,
                harden_sidecars,
            )?;
        }
        let connection = Connection::open_with_flags(
            database_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db_error)?;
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

fn database_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn sqlite_database_path(path: &Path) -> Result<PathBuf> {
    let file_name = path
        .file_name()
        .ok_or_else(|| AgentError::Session("session database path has no file name".into()))?;
    Ok(fs::canonicalize(database_parent(path))?.join(file_name))
}

fn sqlite_sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

#[cfg(unix)]
fn prepare_storage_parent(path: &Path, create_missing: bool, private: bool) -> Result<Option<u32>> {
    let parent = database_parent(path);
    let expected_owner = current_uid();
    let (_, _) = ensure_directory(parent, Some(expected_owner), create_missing, false, private)?;
    Ok(Some(expected_owner))
}

#[cfg(not(unix))]
fn prepare_storage_parent(
    path: &Path,
    _create_missing: bool,
    _private: bool,
) -> Result<Option<u32>> {
    let _ = path;
    Err(AgentError::Session(
        "session storage permissions cannot be verified on this platform".into(),
    ))
}

#[cfg(unix)]
fn prepare_managed_parent(path: &Path, shared_parent: &Path) -> Result<Option<u32>> {
    let product_directory = database_parent(path);
    if product_directory.parent() != Some(shared_parent) {
        return Err(AgentError::Session(
            "managed session database is outside its product directory".into(),
        ));
    }

    let home_directory = shared_parent.parent().ok_or_else(|| {
        AgentError::Session("managed session directory has no home parent".into())
    })?;
    let home_metadata = fs::metadata(home_directory)?;
    if !home_metadata.is_dir() {
        return Err(AgentError::Session(
            "managed session directory parent is not a directory".into(),
        ));
    }
    let expected_owner = current_uid();
    validate_owner(unix_owner(&home_metadata), expected_owner, "home directory")?;
    let (_, shared_metadata) =
        ensure_directory(shared_parent, Some(expected_owner), true, false, false)?;
    let (_, product_metadata) =
        ensure_directory(product_directory, Some(expected_owner), true, true, true)?;
    let _ = (shared_metadata, product_metadata);
    Ok(Some(expected_owner))
}

#[cfg(not(unix))]
fn prepare_managed_parent(path: &Path, shared_parent: &Path) -> Result<Option<u32>> {
    let _ = (path, shared_parent);
    Err(AgentError::Session(
        "session storage permissions cannot be verified on this platform".into(),
    ))
}

#[cfg(unix)]
fn ensure_directory(
    path: &Path,
    expected_owner: Option<u32>,
    create_missing: bool,
    harden: bool,
    private: bool,
) -> Result<(File, std::fs::Metadata)> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let mut created = false;
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create_missing => {
            let containing_directory = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let containing_metadata = fs::metadata(containing_directory)?;
            if !containing_metadata.is_dir() {
                return Err(AgentError::Session(
                    "session directory parent is not a directory".into(),
                ));
            }
            if containing_metadata.mode() & 0o022 != 0 && containing_metadata.mode() & 0o1000 == 0 {
                return Err(AgentError::Session(
                    "session directory parent is writable by other users".into(),
                ));
            }
            let mut builder = DirBuilder::new();
            builder.mode(0o700);
            match builder.create(path) {
                Ok(()) => created = true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    }

    let (directory, mut metadata) = open_directory(path)?;
    let expected_owner = if created {
        let containing_directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let containing_metadata = fs::metadata(containing_directory)?;
        Some(expected_owner.unwrap_or_else(|| unix_owner(&containing_metadata)))
    } else {
        expected_owner
    };
    if let Some(expected_owner) = expected_owner {
        validate_owner(unix_owner(&metadata), expected_owner, "session directory")?;
    }

    if harden {
        directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        metadata = directory.metadata()?;
    }
    let unsafe_mode = if private {
        metadata.mode() & 0o077 != 0
    } else {
        metadata.mode() & 0o022 != 0
    };
    if unsafe_mode {
        return Err(AgentError::Session(format!(
            "session database parent has unsafe permissions: {:04o}",
            metadata.mode() & 0o7777
        )));
    }
    validate_directory_ancestry(path)?;
    Ok((directory, metadata))
}

#[cfg(unix)]
fn validate_directory_ancestry(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;

    let canonical_path = fs::canonicalize(path)?;
    for ancestor in canonical_path.ancestors().skip(1) {
        let metadata = fs::metadata(ancestor)?;
        if !metadata.is_dir() {
            return Err(AgentError::Session(
                "session database parent chain contains a non-directory".into(),
            ));
        }
        validate_directory_ancestor(metadata.uid(), metadata.mode(), current_uid())?;
    }
    Ok(())
}

#[cfg(unix)]
fn validate_directory_ancestor(owner: u32, mode: u32, expected_owner: u32) -> Result<()> {
    if owner != expected_owner && owner != 0 {
        return Err(AgentError::Session(
            "session database path ancestor is owned by another user".into(),
        ));
    }
    if mode & 0o022 != 0 && mode & 0o1000 == 0 {
        return Err(AgentError::Session(
            "session database parent chain is writable by other users".into(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn open_directory(path: &Path) -> Result<(File, std::fs::Metadata)> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let path_metadata = fs::symlink_metadata(path)?;
    if !path_metadata.file_type().is_dir() {
        return Err(AgentError::Session(
            "session database parent is not a regular directory".into(),
        ));
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir()
        || metadata.dev() != path_metadata.dev()
        || metadata.ino() != path_metadata.ino()
    {
        return Err(AgentError::Session(
            "session database parent changed while opening".into(),
        ));
    }
    Ok((directory, metadata))
}

#[cfg(unix)]
fn prepare_database_file(path: &Path, parent_uid: Option<u32>) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let path_metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(AgentError::Session(
                    "session database is not a regular file".into(),
                ));
            }
            Some(metadata)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(AgentError::Session(
            "session database is not a single-link regular file".into(),
        ));
    }
    if let Some(path_metadata) = path_metadata {
        if metadata.dev() != path_metadata.dev() || metadata.ino() != path_metadata.ino() {
            return Err(AgentError::Session(
                "session database changed while opening".into(),
            ));
        }
    }
    if let Some(parent_uid) = parent_uid {
        validate_owner(unix_owner(&metadata), parent_uid, "session database")?;
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn prepare_database_file(path: &Path, _parent_uid: Option<u32>) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => Err(AgentError::Session(
            "session database is not a regular file".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn prepare_sidecar(path: &Path, parent_uid: Option<u32>, harden: bool) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let path_metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !path_metadata.file_type().is_file() || path_metadata.nlink() != 1 {
        return Err(AgentError::Session(
            "SQLite sidecar is not a single-link regular file".into(),
        ));
    }
    if let Some(parent_uid) = parent_uid {
        validate_owner(unix_owner(&path_metadata), parent_uid, "SQLite sidecar")?;
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.dev() != path_metadata.dev()
        || metadata.ino() != path_metadata.ino()
    {
        return Err(AgentError::Session(
            "SQLite sidecar changed while opening".into(),
        ));
    }
    if let Some(parent_uid) = parent_uid {
        validate_owner(unix_owner(&metadata), parent_uid, "SQLite sidecar")?;
    }
    if harden {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    } else if metadata.mode() & 0o077 != 0 {
        return Err(AgentError::Session(
            "SQLite sidecar has unsafe permissions".into(),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn prepare_sidecar(path: &Path, _parent_uid: Option<u32>, _harden: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => Err(AgentError::Session(
            "SQLite sidecar is not a regular file".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn unix_owner(metadata: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;

    metadata.uid()
}

#[cfg(unix)]
fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(unix)]
fn validate_owner(actual: u32, expected: u32, artifact: &str) -> Result<()> {
    if actual != expected {
        return Err(AgentError::Session(format!(
            "{artifact} ownership does not match the current user"
        )));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod unix_permission_tests {
    use super::{current_uid, validate_directory_ancestor, validate_owner};
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn current_uid_matches_owner_of_test_fixture() {
        let directory = tempfile::tempdir().unwrap();

        assert_eq!(current_uid(), directory.path().metadata().unwrap().uid());
    }

    #[test]
    fn owner_mismatch_is_rejected() {
        let error = validate_owner(10, 11, "synthetic database").unwrap_err();

        assert!(error.to_string().contains("ownership"));
    }

    #[test]
    fn attacker_owned_sticky_ancestor_is_rejected() {
        let current_uid = current_uid();
        let other_uid = if current_uid == 1 { 2 } else { 1 };

        let error = validate_directory_ancestor(other_uid, 0o1777, current_uid).unwrap_err();

        assert!(error.to_string().contains("owned by another user"));
    }

    #[test]
    fn root_owned_sticky_ancestor_is_allowed() {
        assert!(validate_directory_ancestor(0, 0o1777, 501).is_ok());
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
