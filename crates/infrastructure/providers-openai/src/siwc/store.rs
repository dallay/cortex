//! Encrypted, owner-only SIWC state: one installation host ID and one sealed
//! record per registration.
//!
//! Layout under the operator-configured private base directory:
//! `rook-siwc-v1/{instance.lock, host-id, registrations/<uuid>.json}`.
//!
//! - Credentials, issuer, subject, client ID, email and the owning
//!   registration ID are sealed with the runtime `KeyManager`; only
//!   non-secret metadata (label, state, model slugs, timestamps) is stored
//!   beside the ciphertext. Binding the registration ID inside the sealed
//!   payload makes swapped or copied record files fail to load.
//! - Every load is validated (binding, identity, state/credential
//!   consistency, bounds, cross-record uniqueness); any violation fails
//!   closed for the whole store.
//! - State files are opened with `O_NOFOLLOW` and checked through the opened
//!   descriptor; temporary files are created exclusively.
//! - Token refresh is journaled: the record is persisted as `refreshing`
//!   before the upstream call. A crash or persistence failure after upstream
//!   rotation therefore loads as `reauthorization_required`, never as the
//!   stale tokens.
//! - Disconnect persists a revocation tombstone before revoking, and any
//!   cleanup failure leaves a credential-free tombstone in memory.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use rook_core::siwc::{
    is_valid_model_slug, normalize_label, HostId, RegistrationId, SiwcBundle, SiwcBundleError,
    SiwcConnectionState, SiwcCredentials, SiwcModel, MAX_SIWC_MODELS,
};
use rook_core::KeyManager;
use serde::{Deserialize, Serialize};

use super::oauth::ReturningIdentity;

pub(super) const ROOT_NAME: &str = "rook-siwc-v1";
const HOST_ID_FILE: &str = "host-id";
const LOCK_FILE: &str = "instance.lock";
const REGISTRATIONS_DIR: &str = "registrations";
const RECORD_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 256 * 1024;
const MAX_HOST_ID_BYTES: u64 = 128;
const MAX_REGISTRATIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("SIWC registration not found")]
    NotFound,
    #[error("SIWC registration already exists")]
    Exists,
    #[error("SIWC credentials do not match the registration identity")]
    IdentityMismatch,
    #[error("SIWC registration is not in a state that allows this operation")]
    Invalid,
    #[error("SIWC registration is busy")]
    Busy,
    #[error("SIWC registration limit reached")]
    Limit,
    #[error("SIWC state could not be persisted")]
    Io,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("this runtime has no SIWC host ID; run `rook auth siwc host-id` on it first")]
    HostIdMissing,
    #[error("{0}")]
    Bundle(SiwcBundleError),
    #[error("this SIWC registration already exists on the runtime")]
    Exists,
    #[error("the SIWC registration could not be stored")]
    Store,
}

/// Immutable identity of a registration (sealed at rest).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiwcIdentity {
    pub issuer: String,
    pub account_sub: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Last verified ID token, kept (sealed) as the returning-login hint even
    /// after usable tokens are dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token_hint: Option<String>,
}

impl std::fmt::Debug for SiwcIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiwcIdentity")
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

impl SiwcIdentity {
    fn of(credentials: &SiwcCredentials) -> Self {
        Self {
            issuer: credentials.issuer.clone(),
            account_sub: credentials.account_sub.clone(),
            client_id: credentials.client_id.clone(),
            email: credentials.email.clone(),
            id_token_hint: credentials.id_token.clone(),
        }
    }

    fn matches(&self, credentials: &SiwcCredentials) -> bool {
        self.same_account(&Self::of(credentials))
    }

    fn same_account(&self, other: &Self) -> bool {
        self.issuer == other.issuer
            && self.account_sub == other.account_sub
            && self.client_id == other.client_id
    }

    /// Refresh non-identity fields from newly verified credentials.
    fn absorb(&mut self, credentials: &SiwcCredentials) {
        self.email.clone_from(&credentials.email);
        if credentials.id_token.is_some() {
            self.id_token_hint.clone_from(&credentials.id_token);
        }
    }
}

/// Non-secret registration metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRegistration {
    pub id: RegistrationId,
    pub label: String,
    pub email: Option<String>,
    pub state: SiwcConnectionState,
    pub models: Vec<SiwcModel>,
    pub linked_at: i64,
    pub models_discovered_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    /// Authenticated binding to the record's file name.
    registration_id: RegistrationId,
    identity: SiwcIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credentials: Option<SiwcCredentials>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    label: String,
    state: SiwcConnectionState,
    linked_at: i64,
    #[serde(default)]
    models: Vec<SiwcModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    models_discovered_at: Option<i64>,
    sealed: String,
}

/// Opaque, process-local version of a registration's credentials. It changes
/// whenever the credentials do, so an upstream rejection can be applied only
/// to the credentials it was obtained with (no token is ever compared or
/// handed out for that purpose).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CredentialGeneration(u64);

#[derive(Clone)]
struct Entry {
    label: String,
    state: SiwcConnectionState,
    linked_at: i64,
    models: Vec<SiwcModel>,
    models_discovered_at: Option<i64>,
    identity: SiwcIdentity,
    credentials: Option<SiwcCredentials>,
    /// Not persisted: reloaded entries get a fresh generation.
    generation: CredentialGeneration,
}

impl Entry {
    /// Drop every usable token; dispatch stops immediately.
    fn tombstone(&mut self, state: SiwcConnectionState) {
        self.credentials = None;
        self.state = state;
    }
}

/// States in which a record must carry usable credentials.
const fn holds_credentials(state: SiwcConnectionState) -> bool {
    matches!(
        state,
        SiwcConnectionState::Ready
            | SiwcConnectionState::Refreshing
            | SiwcConnectionState::Disabled
            | SiwcConnectionState::TransferPending
            | SiwcConnectionState::TemporarilyUnavailable
    )
}

/// Owner-only SIWC state for one Rook process.
pub struct SiwcStore {
    root: PathBuf,
    key_manager: Arc<dyn KeyManager>,
    entries: Mutex<BTreeMap<RegistrationId, Entry>>,
    writer: Mutex<()>,
    generations: std::sync::atomic::AtomicU64,
    host_id_lock: Mutex<()>,
    _lock: fs::File,
    /// Test seam: runs synchronously before every record write.
    #[cfg(test)]
    pub(crate) before_persist: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for SiwcStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiwcStore").finish_non_exhaustive()
    }
}

pub(super) fn private_dir_ok(path: &Path) -> std::io::Result<bool> {
    let info = path.symlink_metadata()?;
    Ok(info.is_dir() && info.permissions().mode() & 0o077 == 0)
}

fn ensure_private_dir(path: &Path) -> anyhow::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::ensure!(
                private_dir_ok(path)?,
                "SIWC state directory must be owner-only"
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Open an existing private regular file without following symlinks, and
/// validate it through the opened descriptor.
fn open_private_file(path: &Path, max: u64) -> std::io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.permissions().mode() & 0o077 != 0 || info.len() > max {
        return Err(std::io::Error::other("invalid SIWC state file"));
    }
    Ok(file)
}

pub(super) fn read_private(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_private_file(path, max)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::other("SIWC state file too large"));
    }
    Ok(bytes)
}

pub(super) fn sync_dir(dir: &Path) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(dir)?
        .sync_all()
}

/// Create `dir/<name>.tmp` exclusively (never through a symlink) with
/// owner-only permissions and the given contents.
fn write_temp(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let tmp = dir.join(format!("{name}.tmp"));
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(tmp)
}

/// Replace `dir/name` atomically with owner-only contents.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = write_temp(dir, name, bytes)?;
    fs::rename(&tmp, dir.join(name))?;
    sync_dir(dir)
}

fn validate_models(models: &[SiwcModel]) -> bool {
    models.len() <= MAX_SIWC_MODELS
        && models.iter().all(|model| {
            is_valid_model_slug(&model.slug)
                && model
                    .display_name
                    .as_deref()
                    .is_none_or(|name| normalize_label(name).as_deref() == Some(name))
        })
}

impl SiwcStore {
    /// Open (or create) the SIWC state under an owner-only base directory and
    /// take the exclusive per-directory process lock.
    pub fn open(base: &Path, key_manager: Arc<dyn KeyManager>) -> anyhow::Result<Self> {
        Self::open_layout(base, key_manager, true)
    }

    /// Open an initialized store without creating or repairing its layout.
    /// Existing-only commands must not initialize interrupted local state.
    pub fn open_existing(base: &Path, key_manager: Arc<dyn KeyManager>) -> anyhow::Result<Self> {
        Self::open_layout(base, key_manager, false)
    }

    fn open_layout(
        base: &Path,
        key_manager: Arc<dyn KeyManager>,
        create: bool,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            private_dir_ok(base)?,
            "SIWC state directory must be an owner-only (0700) directory, not a symlink"
        );
        let root = base.canonicalize()?.join(ROOT_NAME);
        if create {
            ensure_private_dir(&root)?;
        } else {
            anyhow::ensure!(
                private_dir_ok(&root)?,
                "SIWC store is not an initialized private directory"
            );
        }
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(create)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.join(LOCK_FILE))
            .map_err(|_| anyhow::anyhow!("SIWC lock file is invalid or a symlink"))?;
        let info = lock.metadata()?;
        anyhow::ensure!(
            info.is_file() && info.permissions().mode() & 0o077 == 0,
            "SIWC lock file must be an owner-only regular file"
        );
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| {
            anyhow::anyhow!(
                "SIWC state directory is in use by another Rook process; stop that process \
                 for offline maintenance and retry (the lock is never bypassed)"
            )
        })?;
        let registrations = root.join(REGISTRATIONS_DIR);
        if create {
            ensure_private_dir(&registrations)?;
        } else {
            anyhow::ensure!(
                private_dir_ok(&registrations)?,
                "SIWC registration directory is not initialized and private"
            );
        }
        let store = Self {
            root,
            key_manager,
            entries: Mutex::new(BTreeMap::new()),
            writer: Mutex::new(()),
            generations: std::sync::atomic::AtomicU64::new(0),
            host_id_lock: Mutex::new(()),
            _lock: lock,
            #[cfg(test)]
            before_persist: Mutex::new(None),
        };
        let loaded = store.load_all()?;
        *store.lock() = loaded;
        Ok(store)
    }

    fn next_generation(&self) -> CredentialGeneration {
        CredentialGeneration(
            self.generations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Serializes every mutation (including its disk I/O). The in-memory
    /// map lock is only ever held briefly and never across disk I/O, so
    /// reads on async workers cannot wait behind a slow write.
    fn writer(&self) -> MutexGuard<'_, ()> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<RegistrationId, Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn registrations_dir(&self) -> PathBuf {
        self.root.join(REGISTRATIONS_DIR)
    }

    fn record_name(id: &RegistrationId) -> String {
        // `id` is a validated canonical UUID: the name cannot traverse.
        format!("{}.json", id.as_str())
    }

    fn load_all(&self) -> anyhow::Result<BTreeMap<RegistrationId, Entry>> {
        let mut entries: BTreeMap<RegistrationId, Entry> = BTreeMap::new();
        for item in fs::read_dir(self.registrations_dir())? {
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.ends_with(".tmp") {
                continue;
            }
            let id = name
                .strip_suffix(".json")
                .and_then(|raw| RegistrationId::parse(raw).ok())
                .ok_or_else(|| anyhow::anyhow!("unexpected file in SIWC registration directory"))?;
            // Open the record by the canonical name rebuilt from the parsed
            // ID (never the raw directory entry path); `load_entry` still
            // refuses symlinks, shared files and oversized records.
            let path = self.registrations_dir().join(Self::record_name(&id));
            let entry = self
                .load_entry(&id, &path)
                .map_err(|reason| anyhow::anyhow!("SIWC registration record rejected: {reason}"))?;
            anyhow::ensure!(
                !entries
                    .values()
                    .any(|other| other.identity.same_account(&entry.identity)),
                "SIWC registration records share one account identity"
            );
            entries.insert(id, entry);
            anyhow::ensure!(
                entries.len() <= MAX_REGISTRATIONS,
                "SIWC registration limit exceeded"
            );
        }
        Ok(entries)
    }

    fn load_entry(&self, id: &RegistrationId, path: &Path) -> Result<Entry, &'static str> {
        let bytes =
            read_private(path, MAX_RECORD_BYTES).map_err(|_| "unreadable or not private")?;
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| "malformed")?;
        if record.version != RECORD_VERSION {
            return Err("unsupported version");
        }
        if normalize_label(&record.label).as_deref() != Some(record.label.as_str()) {
            return Err("invalid label");
        }
        if !validate_models(&record.models) {
            return Err("invalid model list");
        }
        let plaintext = self
            .key_manager
            .decrypt(&record.sealed)
            .map_err(|_| "cannot be decrypted")?;
        let sealed: Sealed =
            serde_json::from_str(&plaintext).map_err(|_| "malformed sealed data")?;
        if &sealed.registration_id != id {
            return Err("bound to another registration");
        }
        let mut entry = Entry {
            label: record.label,
            state: record.state,
            linked_at: record.linked_at,
            models: record.models,
            models_discovered_at: record.models_discovered_at,
            identity: sealed.identity,
            credentials: sealed.credentials,
            generation: self.next_generation(),
        };
        if let Some(credentials) = &entry.credentials {
            if !entry.identity.matches(credentials) || credentials.validate().is_err() {
                return Err("identity does not match credentials");
            }
        }
        match entry.state {
            SiwcConnectionState::NotConfigured | SiwcConnectionState::AuthorizationRequired => {
                return Err("invalid state");
            }
            // A refresh was in flight: the upstream may have rotated tokens.
            SiwcConnectionState::Refreshing => {
                entry.tombstone(SiwcConnectionState::ReauthorizationRequired);
            }
            SiwcConnectionState::ReauthorizationRequired
            | SiwcConnectionState::Disconnected
            | SiwcConnectionState::RevocationUnconfirmed => entry.credentials = None,
            state if holds_credentials(state) && entry.credentials.is_none() => {
                return Err("state requires credentials");
            }
            _ => {}
        }
        Ok(entry)
    }

    fn persist(&self, id: &RegistrationId, entry: &Entry) -> Result<(), StoreError> {
        #[cfg(test)]
        {
            let hook = self
                .before_persist
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            if let Some(hook) = hook {
                hook();
            }
        }
        let sealed = serde_json::to_string(&Sealed {
            registration_id: id.clone(),
            identity: entry.identity.clone(),
            credentials: entry.credentials.clone(),
        })
        .map_err(|_| StoreError::Io)?;
        let record = Record {
            version: RECORD_VERSION,
            label: entry.label.clone(),
            state: entry.state,
            linked_at: entry.linked_at,
            models: entry.models.clone(),
            models_discovered_at: entry.models_discovered_at,
            sealed: self
                .key_manager
                .encrypt(&sealed)
                .map_err(|_| StoreError::Io)?,
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| StoreError::Io)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(StoreError::Invalid);
        }
        write_atomic(&self.registrations_dir(), &Self::record_name(id), &bytes)
            .map_err(|_| StoreError::Io)
    }

    /// The installation host ID, if one has been created. A symlinked,
    /// shared or malformed `host-id` file is never trusted.
    pub fn host_id(&self) -> Option<HostId> {
        let bytes = read_private(&self.root.join(HOST_ID_FILE), MAX_HOST_ID_BYTES).ok()?;
        HostId::parse(std::str::from_utf8(&bytes).ok()?.trim()).ok()
    }

    /// Return the host ID, creating it exactly once if absent.
    pub fn ensure_host_id(&self) -> anyhow::Result<HostId> {
        let _serialized = self
            .host_id_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = self.host_id() {
            return Ok(existing);
        }
        // Any existing entry that is not a valid host ID (empty, corrupt,
        // shared or a symlink) blocks: it may be an identity already used, so
        // it is never replaced or deleted. Recovery is an explicit operator
        // decision (see docs/rook/deployment.md).
        anyhow::ensure!(
            self.root.join(HOST_ID_FILE).symlink_metadata().is_err(),
            "SIWC host-id file exists but is invalid; refusing to replace it \
             (operator recovery required)"
        );
        let created = HostId::generate();
        self.publish_host_id(&created)?;
        Ok(created)
    }

    /// Create `host-id` in the canonical owner-private root without ever
    /// replacing an existing entry: `O_CREAT|O_EXCL` (atomic no-replace) with
    /// `O_NOFOLLOW`, mode 0600, then the file and directory are fsynced. The
    /// name is a fixed constant; nothing caller-supplied is joined. A crash
    /// between create and write leaves an invalid file, which then blocks
    /// (fail closed) until an operator resolves it.
    fn publish_host_id(&self, id: &HostId) -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.root.join(HOST_ID_FILE))?;
        file.write_all(id.as_str().as_bytes())?;
        file.sync_all()?;
        sync_dir(&self.root)
    }

    pub fn registrations(&self) -> Vec<StoredRegistration> {
        self.lock()
            .iter()
            .map(|(id, entry)| view(id, entry))
            .collect()
    }

    pub fn registration(&self, id: &RegistrationId) -> Option<StoredRegistration> {
        self.lock().get(id).map(|entry| view(id, entry))
    }

    /// Credentials usable for dispatch (only in dispatchable states).
    pub fn credentials(&self, id: &RegistrationId) -> Option<SiwcCredentials> {
        self.lock()
            .get(id)
            .filter(|entry| entry.state.dispatchable())
            .and_then(|entry| entry.credentials.clone())
    }

    pub fn identity(&self, id: &RegistrationId) -> Option<SiwcIdentity> {
        self.lock().get(id).map(|entry| entry.identity.clone())
    }

    /// The identity a returning sign-in for `id` must reproduce.
    pub fn returning_identity(&self, id: &RegistrationId) -> Option<ReturningIdentity> {
        self.identity(id).map(|identity| ReturningIdentity {
            client_id: identity.client_id,
            issuer: identity.issuer,
            account_sub: identity.account_sub,
            id_token_hint: identity.id_token_hint,
        })
    }

    /// Add a new registration in the `ready` state.
    pub fn insert(
        &self,
        id: &RegistrationId,
        label: &str,
        credentials: SiwcCredentials,
    ) -> Result<(), StoreError> {
        credentials.validate().map_err(|_| StoreError::Invalid)?;
        let label = normalize_label(label).ok_or(StoreError::Invalid)?;
        let _writer = self.writer();
        {
            let entries = self.lock();
            if entries.contains_key(id)
                || entries
                    .values()
                    .any(|entry| entry.identity.matches(&credentials))
            {
                return Err(StoreError::Exists);
            }
            if entries.len() >= MAX_REGISTRATIONS {
                return Err(StoreError::Limit);
            }
        }
        let entry = Entry {
            label,
            state: SiwcConnectionState::Ready,
            linked_at: chrono::Utc::now().timestamp(),
            models: Vec::new(),
            models_discovered_at: None,
            identity: SiwcIdentity::of(&credentials),
            credentials: Some(credentials),
            generation: self.next_generation(),
        };
        self.persist(id, &entry)?;
        self.lock().insert(id.clone(), entry);
        Ok(())
    }

    /// Apply `change` to a copy and commit it only if it persists.
    fn update<T>(
        &self,
        id: &RegistrationId,
        change: impl FnOnce(&mut Entry) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let _writer = self.writer();
        let current = self.lock().get(id).cloned().ok_or(StoreError::NotFound)?;
        let mut next = current.clone();
        let output = change(&mut next)?;
        if next.credentials != current.credentials {
            next.generation = self.next_generation();
        }
        self.persist(id, &next)?;
        self.lock().insert(id.clone(), next);
        Ok(output)
    }

    /// Apply `change` in memory first (dispatch observes it immediately),
    /// then persist the result. `change` reports whether anything changed;
    /// an unchanged entry is not written.
    fn apply_then_persist<T>(
        &self,
        id: &RegistrationId,
        change: impl FnOnce(&mut Entry) -> Result<(T, bool), StoreError>,
    ) -> Result<T, StoreError> {
        let _writer = self.writer();
        let (output, snapshot) = {
            let mut entries = self.lock();
            let entry = entries.get_mut(id).ok_or(StoreError::NotFound)?;
            let (output, changed) = change(entry)?;
            (output, changed.then(|| entry.clone()))
        };
        if let Some(snapshot) = snapshot {
            self.persist(id, &snapshot)?;
        }
        Ok(output)
    }

    /// Invalidate dispatch in memory first, then persist best-effort.
    fn invalidate(
        &self,
        id: &RegistrationId,
        state: SiwcConnectionState,
    ) -> Result<(), StoreError> {
        self.apply_then_persist(id, |entry| {
            entry.tombstone(state);
            entry.generation = self.next_generation();
            Ok(((), true))
        })
    }

    /// Credentials usable for dispatch, with their generation.
    pub fn dispatch_credentials(
        &self,
        id: &RegistrationId,
    ) -> Option<(SiwcCredentials, CredentialGeneration)> {
        self.lock()
            .get(id)
            .filter(|entry| entry.state.dispatchable())
            .and_then(|entry| Some((entry.credentials.clone()?, entry.generation)))
    }

    /// The upstream rejected the access token of `generation`. Require a
    /// returning sign-in only if those are still the registration's
    /// credentials and it is still `ready`: a newer refresh or sign-in, or an
    /// administrative, transfer or revocation state, is never overwritten.
    /// Returns whether the registration was invalidated.
    pub fn reject_credentials(
        &self,
        id: &RegistrationId,
        generation: CredentialGeneration,
    ) -> Result<bool, StoreError> {
        self.apply_then_persist(id, |entry| {
            if entry.state != SiwcConnectionState::Ready || entry.generation != generation {
                return Ok((false, false));
            }
            entry.tombstone(SiwcConnectionState::ReauthorizationRequired);
            entry.generation = self.next_generation();
            Ok((true, true))
        })
    }

    /// Persist rotated tokens outside the refresh journal (e.g. tests,
    /// import reconciliation); the identity must not change.
    pub fn replace_credentials(
        &self,
        id: &RegistrationId,
        credentials: SiwcCredentials,
    ) -> Result<(), StoreError> {
        credentials.validate().map_err(|_| StoreError::Invalid)?;
        self.update(id, |entry| {
            if !entry.identity.matches(&credentials) {
                return Err(StoreError::IdentityMismatch);
            }
            if entry.credentials.is_none() {
                return Err(StoreError::Invalid);
            }
            entry.identity.absorb(&credentials);
            entry.credentials = Some(credentials);
            Ok(())
        })
    }

    /// Journal a refresh. Returns the current credentials to refresh with.
    /// If the journal cannot be written, nothing may be sent upstream.
    pub fn begin_refresh(&self, id: &RegistrationId) -> Result<SiwcCredentials, StoreError> {
        self.update(id, |entry| match (entry.state, &entry.credentials) {
            (SiwcConnectionState::Refreshing, _) => Err(StoreError::Busy),
            (SiwcConnectionState::Ready, Some(credentials)) => {
                let current = credentials.clone();
                entry.state = SiwcConnectionState::Refreshing;
                Ok(current)
            }
            _ => Err(StoreError::Invalid),
        })
    }

    /// Commit rotated tokens. On any failure the registration is
    /// invalidated in memory (and the on-disk journal reloads as
    /// `reauthorization_required`).
    pub fn complete_refresh(
        &self,
        id: &RegistrationId,
        credentials: SiwcCredentials,
    ) -> Result<(), StoreError> {
        let result = credentials
            .validate()
            .map_err(|_| StoreError::Invalid)
            .and_then(|()| {
                self.update(id, |entry| {
                    if entry.state != SiwcConnectionState::Refreshing {
                        return Err(StoreError::Invalid);
                    }
                    if !entry.identity.matches(&credentials) {
                        return Err(StoreError::IdentityMismatch);
                    }
                    entry.identity.absorb(&credentials);
                    entry.credentials = Some(credentials);
                    entry.state = SiwcConnectionState::Ready;
                    Ok(())
                })
            });
        if let Err(error) = result {
            if error != StoreError::NotFound {
                let _ = self.invalidate(id, SiwcConnectionState::ReauthorizationRequired);
            }
            return Err(error);
        }
        Ok(())
    }

    /// The refresh request was certainly not processed upstream: keep the
    /// existing tokens.
    pub fn abort_refresh(&self, id: &RegistrationId) -> Result<(), StoreError> {
        // On failure the journal stays `refreshing` on disk, which reloads
        // fail-closed as `reauthorization_required`.
        self.apply_then_persist(id, |entry| {
            if entry.state != SiwcConnectionState::Refreshing {
                return Err(StoreError::Invalid);
            }
            entry.state = SiwcConnectionState::Ready;
            Ok(((), true))
        })
    }

    /// Drop every usable token and require a returning sign-in.
    pub fn require_reauthorization(&self, id: &RegistrationId) -> Result<(), StoreError> {
        self.invalidate(id, SiwcConnectionState::ReauthorizationRequired)
    }

    /// Complete a returning sign-in: same issuer, subject and issued client.
    pub fn reauthorize(
        &self,
        id: &RegistrationId,
        credentials: SiwcCredentials,
    ) -> Result<(), StoreError> {
        credentials.validate().map_err(|_| StoreError::Invalid)?;
        self.update(id, |entry| {
            if !entry.identity.matches(&credentials) {
                return Err(StoreError::IdentityMismatch);
            }
            if !matches!(
                entry.state,
                SiwcConnectionState::Ready
                    | SiwcConnectionState::ReauthorizationRequired
                    | SiwcConnectionState::TemporarilyUnavailable
            ) {
                return Err(StoreError::Invalid);
            }
            entry.identity.absorb(&credentials);
            entry.credentials = Some(credentials);
            entry.state = SiwcConnectionState::Ready;
            Ok(())
        })
    }

    /// Administrative state changes. Both the current and the target state
    /// must be administrative (`ready`, `disabled`,
    /// `temporarily_unavailable`). Every other state is owned by its own
    /// journal: `refreshing` by the refresh, `transfer_pending` by the
    /// explicit transfer reconciliation (the destination may hold the
    /// session) and the revocation tombstones by disconnect, so none of them
    /// can be entered or left from here.
    pub fn set_state(
        &self,
        id: &RegistrationId,
        state: SiwcConnectionState,
    ) -> Result<(), StoreError> {
        const fn administrative(state: SiwcConnectionState) -> bool {
            matches!(
                state,
                SiwcConnectionState::Ready
                    | SiwcConnectionState::Disabled
                    | SiwcConnectionState::TemporarilyUnavailable
            )
        }
        if !administrative(state) {
            return Err(StoreError::Invalid);
        }
        self.update(id, |entry| {
            if entry.credentials.is_none() || !administrative(entry.state) {
                return Err(StoreError::Invalid);
            }
            entry.state = state;
            Ok(())
        })
    }

    pub fn set_models(
        &self,
        id: &RegistrationId,
        models: Vec<SiwcModel>,
    ) -> Result<(), StoreError> {
        if !validate_models(&models) {
            return Err(StoreError::Invalid);
        }
        self.update(id, |entry| {
            entry.models = models;
            entry.models_discovered_at = Some(chrono::Utc::now().timestamp());
            Ok(())
        })
    }

    /// Publish a catalog discovered with the credentials of `generation`,
    /// only if the registration is still `ready` with those credentials: a
    /// refresh, re-sign-in, administrative change, transfer or disconnect
    /// queued meanwhile makes the catalog stale (`Busy`; nothing applied).
    pub fn set_discovered_models(
        &self,
        id: &RegistrationId,
        models: Vec<SiwcModel>,
        generation: CredentialGeneration,
    ) -> Result<(), StoreError> {
        if !validate_models(&models) {
            return Err(StoreError::Invalid);
        }
        self.update(id, |entry| {
            if entry.state != SiwcConnectionState::Ready || entry.generation != generation {
                return Err(StoreError::Busy);
            }
            entry.models = models;
            entry.models_discovered_at = Some(chrono::Utc::now().timestamp());
            Ok(())
        })
    }

    /// Stop dispatch and persist a revocation tombstone that still holds the
    /// refresh token needed for revocation. Returns that token's credentials,
    /// if any remain. A confirmed tombstone stays disconnected on cleanup retries.
    ///
    /// Dispatch stops in memory first. If the tombstone cannot be persisted
    /// the error is returned and no credentials are handed out, so nothing
    /// is revoked upstream; the in-memory tombstone keeps the credentials
    /// for a retry once storage recovers while this process is running.
    /// If rename succeeded before directory fsync failed, a restart may
    /// load either the previous record or the new tombstone (which discards
    /// locally held credentials). Durability and upstream revocation are
    /// unconfirmed; never report either as successful on this error.
    pub fn begin_disconnect(
        &self,
        id: &RegistrationId,
    ) -> Result<Option<SiwcCredentials>, StoreError> {
        self.apply_then_persist(id, |entry| {
            if entry.state != SiwcConnectionState::Disconnected {
                entry.state = SiwcConnectionState::RevocationUnconfirmed;
            }
            Ok((entry.credentials.clone(), true))
        })
    }

    /// Remove the record after a revocation attempt. If removal fails, a
    /// credential-free tombstone stays in memory and is persisted if possible.
    pub fn finish_disconnect(
        &self,
        id: &RegistrationId,
        confirmed: bool,
    ) -> Result<(), StoreError> {
        let _writer = self.writer();
        if !self.lock().contains_key(id) {
            return Err(StoreError::NotFound);
        }
        let dir = self.registrations_dir();
        let removed = match fs::remove_file(dir.join(Self::record_name(id))) {
            Ok(()) => sync_dir(&dir),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        if removed.is_ok() {
            self.lock().remove(id);
            return Ok(());
        }
        let snapshot = {
            let mut entries = self.lock();
            let entry = entries.get_mut(id).ok_or(StoreError::NotFound)?;
            entry.tombstone(if confirmed {
                SiwcConnectionState::Disconnected
            } else {
                SiwcConnectionState::RevocationUnconfirmed
            });
            entry.generation = self.next_generation();
            entry.clone()
        };
        let _ = self.persist(id, &snapshot);
        Err(StoreError::Io)
    }

    /// Delete a registration's record without revocation (used after a
    /// confirmed transfer, where the destination owns the session).
    pub fn remove(&self, id: &RegistrationId) -> Result<(), StoreError> {
        // No revocation follows, so an unpersisted tombstone is acceptable:
        // the record file is deleted next (or a tombstone is retried there).
        match self.begin_disconnect(id) {
            Ok(_) | Err(StoreError::Io) => {}
            Err(error) => return Err(error),
        }
        self.finish_disconnect(id, false)
    }

    /// Journal a transfer: `ready` -> `transfer_pending` (no dispatch, no
    /// refresh) and return the bundle to send. Nothing may be sent if the
    /// journal cannot be written.
    pub fn begin_transfer(&self, id: &RegistrationId) -> Result<SiwcBundle, StoreError> {
        self.update(id, |entry| match (entry.state, &entry.credentials) {
            (SiwcConnectionState::Ready, Some(credentials)) => {
                let bundle = SiwcBundle::new(id.clone(), entry.label.clone(), credentials.clone());
                entry.state = SiwcConnectionState::TransferPending;
                Ok(bundle)
            }
            (SiwcConnectionState::Refreshing, _) => Err(StoreError::Busy),
            _ => Err(StoreError::Invalid),
        })
    }

    /// Record a confirmed transfer outcome. `imported` removes the local
    /// copy without revocation; otherwise the registration returns to `ready`.
    pub fn finish_transfer(&self, id: &RegistrationId, imported: bool) -> Result<(), StoreError> {
        if self
            .registration(id)
            .is_none_or(|registration| registration.state != SiwcConnectionState::TransferPending)
        {
            return Err(StoreError::Invalid);
        }
        if imported {
            self.remove(id)
        } else {
            self.update(id, |entry| {
                entry.state = SiwcConnectionState::Ready;
                Ok(())
            })
        }
    }

    /// Import a transferred registration. Requires this runtime's own,
    /// pre-existing host ID and never modifies it.
    pub fn import(&self, raw: &str) -> Result<RegistrationId, ImportError> {
        if self.host_id().is_none() {
            return Err(ImportError::HostIdMissing);
        }
        let bundle = SiwcBundle::from_json(raw).map_err(ImportError::Bundle)?;
        match self.insert(&bundle.registration_id, &bundle.label, bundle.credentials) {
            Ok(()) => Ok(bundle.registration_id),
            Err(StoreError::Exists) => Err(ImportError::Exists),
            Err(StoreError::Invalid) => {
                Err(ImportError::Bundle(SiwcBundleError::InvalidCredentials))
            }
            Err(_) => Err(ImportError::Store),
        }
    }

    /// Identities already present (used to reject duplicate sign-ins early).
    pub fn has_account(&self, credentials: &SiwcCredentials) -> bool {
        self.lock()
            .values()
            .any(|entry| entry.identity.matches(credentials))
    }
}

fn view(id: &RegistrationId, entry: &Entry) -> StoredRegistration {
    StoredRegistration {
        id: id.clone(),
        label: entry.label.clone(),
        email: entry.identity.email.clone(),
        state: entry.state,
        models: entry.models.clone(),
        linked_at: entry.linked_at,
        models_discovered_at: entry.models_discovered_at,
    }
}
