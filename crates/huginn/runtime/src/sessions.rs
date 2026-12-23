use async_trait::async_trait;
use fs2::FileExt;
use huginn_core::{
    AgentError, CompactionFormatCompliance, CompactionTrigger, ContextCheckpointRecord, Result,
    Session, SessionInfo, SessionStore,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

/// Formats a canonical `sha256:<hex>` digest for checkpoint lineage verification (ADR-0025 D5).
pub fn sha256_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(7 + digest.len() * 2);
    encoded.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    encoded
}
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
/// Session persistence adapter for invocations that keep their session only in memory.
#[derive(Default)]
pub struct EphemeralSessions;

#[async_trait]
impl SessionStore for EphemeralSessions {
    async fn save(&self, _session: &Session) -> Result<()> {
        Ok(())
    }

    async fn create(&self, _session: &Session) -> Result<()> {
        Ok(())
    }

    async fn load(&self, _id: &str) -> Result<Session> {
        Err(AgentError::Session(
            "session persistence is disabled for this invocation".into(),
        ))
    }

    async fn list(&self) -> Result<Vec<SessionInfo>> {
        Err(AgentError::Session(
            "session persistence is disabled for this invocation".into(),
        ))
    }

    async fn create_with_checkpoints(
        &self,
        _session: &Session,
        _checkpoints: &[ContextCheckpointRecord],
    ) -> Result<()> {
        Err(AgentError::Session(
            "session persistence is disabled for this invocation".into(),
        ))
    }

    async fn list_checkpoints(&self, _session_id: &str) -> Result<Vec<ContextCheckpointRecord>> {
        Err(AgentError::Session(
            "session persistence is disabled for this invocation".into(),
        ))
    }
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
        if version > 5 {
            return Err(AgentError::Session(
                "session database is from a newer version".into(),
            ));
        }
        connection
            .execute_batch(
                "BEGIN IMMEDIATE; \
                 CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, data TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); \
                 CREATE TABLE IF NOT EXISTS session_checkpoints (\
                     session_id TEXT NOT NULL, \
                     seq INTEGER NOT NULL, \
                     checkpoint_id TEXT NOT NULL, \
                     parent_checkpoint_id TEXT, \
                     source_session_id TEXT NOT NULL, \
                     source_from INTEGER NOT NULL, \
                     source_through INTEGER NOT NULL, \
                     source_digest TEXT NOT NULL, \
                     covered_through INTEGER NOT NULL, \
                     summary TEXT NOT NULL, \
                     template_version INTEGER, \
                     format_compliance TEXT, \
                     trigger TEXT, \
                     strategy_id TEXT, \
                     strategy_version INTEGER, \
                     created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, \
                     PRIMARY KEY (session_id, checkpoint_id), \
                     UNIQUE (session_id, seq)\
                 );",
            )
            .map_err(db_error)?;
        // Additive v4 -> v5 migration: add nullable strategy_id/strategy_version columns if missing.
        {
            let mut stmt = connection
                .prepare("PRAGMA table_info(session_checkpoints)")
                .map_err(db_error)?;
            let columns: std::collections::BTreeSet<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(db_error)?
                .collect::<std::result::Result<_, _>>()
                .map_err(db_error)?;
            drop(stmt);
            if !columns.contains("strategy_id") {
                connection
                    .execute(
                        "ALTER TABLE session_checkpoints ADD COLUMN strategy_id TEXT",
                        [],
                    )
                    .map_err(db_error)?;
            }
            if !columns.contains("strategy_version") {
                connection
                    .execute(
                        "ALTER TABLE session_checkpoints ADD COLUMN strategy_version INTEGER",
                        [],
                    )
                    .map_err(db_error)?;
            }
        }
        connection
            .execute_batch("PRAGMA user_version=5; COMMIT;")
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

fn usize_to_i64(value: usize, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| AgentError::Session(format!("checkpoint {field} exceeds storage range")))
}

fn i64_to_usize(value: i64, field: &str) -> Result<usize> {
    usize::try_from(value)
        .map_err(|_| AgentError::Session(format!("stored checkpoint {field} is invalid")))
}

fn decode_checkpoint_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<ContextCheckpointRecord>> {
    let checkpoint_id: String = row.get(0)?;
    let parent_checkpoint_id: Option<String> = row.get(1)?;
    let source_session_id: String = row.get(2)?;
    let source_from: i64 = row.get(3)?;
    let source_through: i64 = row.get(4)?;
    let source_digest: String = row.get(5)?;
    let covered_through: i64 = row.get(6)?;
    let summary: String = row.get(7)?;
    let template_version: Option<i64> = row.get(8)?;
    let format_compliance: Option<String> = row.get(9)?;
    let trigger: Option<String> = row.get(10)?;
    let strategy_id: Option<String> = row.get(11)?;
    let strategy_version: Option<i64> = row.get(12)?;
    Ok((|| {
        let template_version = template_version
            .map(|value| {
                u32::try_from(value).map_err(|_| {
                    AgentError::Session("stored checkpoint template_version is invalid".into())
                })
            })
            .transpose()?;
        let format_compliance = format_compliance
            .as_deref()
            .map(|value| {
                CompactionFormatCompliance::from_storage(value).ok_or_else(|| {
                    AgentError::Session("stored checkpoint format_compliance is invalid".into())
                })
            })
            .transpose()?;
        let trigger = trigger
            .as_deref()
            .map(|value| {
                CompactionTrigger::from_storage(value).ok_or_else(|| {
                    AgentError::Session("stored checkpoint trigger is invalid".into())
                })
            })
            .transpose()?;
        let strategy_version = strategy_version
            .map(|value| {
                u32::try_from(value).map_err(|_| {
                    AgentError::Session("stored checkpoint strategy_version is invalid".into())
                })
            })
            .transpose()?;
        Ok(ContextCheckpointRecord {
            checkpoint_id,
            parent_checkpoint_id,
            source_session_id,
            source_from: i64_to_usize(source_from, "source_from")?,
            source_through: i64_to_usize(source_through, "source_through")?,
            source_digest,
            covered_through: i64_to_usize(covered_through, "covered_through")?,
            summary,
            template_version,
            format_compliance,
            trigger,
            strategy_id,
            strategy_version,
        })
    })())
}

fn insert_checkpoint_row(
    tx: &rusqlite::Transaction<'_>,
    session_id: &str,
    checkpoint: &ContextCheckpointRecord,
    allow_existing: bool,
) -> Result<()> {
    if !checkpoint.is_valid() {
        return Err(AgentError::Session(
            "checkpoint record failed lineage validation".into(),
        ));
    }
    if allow_existing {
        let existing = tx
            .query_row(
                "SELECT checkpoint_id, parent_checkpoint_id, source_session_id, \
                        source_from, source_through, source_digest, covered_through, \
                        summary, template_version, format_compliance, trigger, \
                        strategy_id, strategy_version \
                 FROM session_checkpoints \
                 WHERE session_id = ?1 AND checkpoint_id = ?2",
                params![session_id, checkpoint.checkpoint_id],
                decode_checkpoint_row,
            )
            .optional()
            .map_err(db_error)?
            .transpose()?;
        if let Some(existing) = existing {
            if existing.summary == checkpoint.summary
                && existing.covered_through == checkpoint.covered_through
                && existing.lineage() == checkpoint.lineage()
                && (checkpoint.template_version.is_none()
                    || existing.template_version == checkpoint.template_version)
                && (checkpoint.format_compliance.is_none()
                    || existing.format_compliance == checkpoint.format_compliance)
                && (checkpoint.trigger.is_none() || existing.trigger == checkpoint.trigger)
                && (checkpoint.strategy_id.is_none()
                    || existing.strategy_id == checkpoint.strategy_id)
                && (checkpoint.strategy_version.is_none()
                    || existing.strategy_version == checkpoint.strategy_version)
            {
                return Ok(());
            }
            return Err(AgentError::Session(
                "cannot overwrite existing checkpoint with different content".into(),
            ));
        }
    }
    let next_seq: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM session_checkpoints WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    tx.execute(
        "INSERT INTO session_checkpoints (\
            session_id, seq, checkpoint_id, parent_checkpoint_id, source_session_id, \
            source_from, source_through, source_digest, covered_through, summary, \
            template_version, format_compliance, trigger, strategy_id, strategy_version\
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            session_id,
            next_seq,
            checkpoint.checkpoint_id,
            checkpoint.parent_checkpoint_id,
            checkpoint.source_session_id,
            usize_to_i64(checkpoint.source_from, "source_from")?,
            usize_to_i64(checkpoint.source_through, "source_through")?,
            checkpoint.source_digest,
            usize_to_i64(checkpoint.covered_through, "covered_through")?,
            checkpoint.summary,
            checkpoint.template_version.map(i64::from),
            checkpoint
                .format_compliance
                .map(CompactionFormatCompliance::as_str),
            checkpoint.trigger.map(CompactionTrigger::as_str),
            checkpoint.strategy_id,
            checkpoint.strategy_version.map(i64::from),
        ],
    )
    .map_err(db_error)?;
    Ok(())
}

#[async_trait]
impl SessionStore for SqliteSessions {
    async fn save(&self, session: &Session) -> Result<()> {
        let persisted = session.for_persistence();
        let active_checkpoint = ContextCheckpointRecord::from_session_active(&persisted);
        let data = persisted.to_storage_json(
            active_checkpoint
                .as_ref()
                .map(|checkpoint| checkpoint.checkpoint_id.as_str()),
        )?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if let Some(checkpoint) = &active_checkpoint {
            insert_checkpoint_row(&tx, &persisted.id, checkpoint, true)?;
        }
        tx.execute(
            "INSERT INTO sessions(id,data) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data, updated_at=CURRENT_TIMESTAMP",
            params![persisted.id, data],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(())
    }

    async fn save_with_checkpoint(
        &self,
        session: &Session,
        checkpoint: &ContextCheckpointRecord,
    ) -> Result<()> {
        if !checkpoint.is_valid() {
            return Err(AgentError::Session(
                "checkpoint record failed lineage validation".into(),
            ));
        }
        let persisted = session.for_persistence();
        if !persisted.has_valid_summary_boundary()
            || persisted.summary.as_deref() != Some(checkpoint.summary.as_str())
            || persisted.summary_through != checkpoint.covered_through
            || persisted
                .context_checkpoint_lineage
                .as_ref()
                .and_then(|lineage| lineage.checkpoint_id.as_deref())
                != Some(checkpoint.checkpoint_id.as_str())
        {
            return Err(AgentError::Session(
                "session active checkpoint does not match checkpoint record".into(),
            ));
        }
        let data = persisted.to_storage_json(Some(&checkpoint.checkpoint_id))?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        insert_checkpoint_row(&tx, &persisted.id, checkpoint, false)?;
        tx.execute(
            "INSERT INTO sessions(id,data) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data, updated_at=CURRENT_TIMESTAMP",
            params![persisted.id, data],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(())
    }

    async fn create(&self, session: &Session) -> Result<()> {
        let persisted = session.for_persistence();
        let active_checkpoint = ContextCheckpointRecord::from_session_active(&persisted);
        let data = persisted.to_storage_json(
            active_checkpoint
                .as_ref()
                .map(|checkpoint| checkpoint.checkpoint_id.as_str()),
        )?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if let Some(checkpoint) = &active_checkpoint {
            insert_checkpoint_row(&tx, &persisted.id, checkpoint, true)?;
        }
        tx.execute(
            "INSERT INTO sessions(id,data) VALUES(?1,?2)",
            params![persisted.id, data],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(())
    }

    async fn create_with_checkpoints(
        &self,
        session: &Session,
        checkpoints: &[ContextCheckpointRecord],
    ) -> Result<()> {
        let persisted = session.for_persistence();
        let active_checkpoint = ContextCheckpointRecord::from_session_active(&persisted);
        let data = persisted.to_storage_json(
            active_checkpoint
                .as_ref()
                .map(|checkpoint| checkpoint.checkpoint_id.as_str()),
        )?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        for checkpoint in checkpoints {
            insert_checkpoint_row(&tx, &persisted.id, checkpoint, false)?;
        }
        if let Some(checkpoint) = &active_checkpoint {
            insert_checkpoint_row(&tx, &persisted.id, checkpoint, true)?;
        }
        tx.execute(
            "INSERT INTO sessions(id,data) VALUES(?1,?2)",
            params![persisted.id, data],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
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
        let (mut session, active_checkpoint_id) = Session::from_storage_json(&data)?;
        if let Some(checkpoint_id) = active_checkpoint_id {
            let checkpoint = connection
                .query_row(
                    "SELECT checkpoint_id, parent_checkpoint_id, source_session_id, \
                            source_from, source_through, source_digest, covered_through, \
                            summary, template_version, format_compliance, trigger, \
                            strategy_id, strategy_version \
                     FROM session_checkpoints \
                     WHERE session_id = ?1 AND checkpoint_id = ?2",
                    params![id, checkpoint_id],
                    decode_checkpoint_row,
                )
                .optional()
                .map_err(db_error)?
                .ok_or_else(|| {
                    AgentError::Session(
                        "active checkpoint pointer is missing from session_checkpoints".into(),
                    )
                })??;
            if !checkpoint.is_valid() {
                return Err(AgentError::Session(
                    "stored active checkpoint failed lineage validation".into(),
                ));
            }
            session.apply_active_checkpoint(&checkpoint);
        }
        drop(connection);
        if session.id != id || !session.has_valid_summary_boundary() {
            return Err(AgentError::Session(
                "invalid session history or summary boundary".into(),
            ));
        }
        Ok(session)
    }

    async fn list_checkpoints(&self, session_id: &str) -> Result<Vec<ContextCheckpointRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| AgentError::Session("database lock poisoned".into()))?;
        let mut statement = connection
            .prepare(
                "SELECT checkpoint_id, parent_checkpoint_id, source_session_id, \
                        source_from, source_through, source_digest, covered_through, \
                        summary, template_version, format_compliance, trigger, \
                        strategy_id, strategy_version \
                 FROM session_checkpoints \
                 WHERE session_id = ?1 \
                 ORDER BY seq ASC",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map([session_id], decode_checkpoint_row)
            .map_err(db_error)?;
        let mut checkpoints = Vec::new();
        for row in rows {
            checkpoints.push(row.map_err(db_error)??);
        }
        Ok(checkpoints)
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
                let (session, _) = Session::from_storage_json(&data)?;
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
