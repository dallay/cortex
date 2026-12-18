//! Codex OAuth account store and inference provider support.

mod listener;
mod oauth;
pub mod provider;
#[cfg(test)]
mod tests;

pub use provider::{codex_provider_id, default_codex_models, CodexProvider};

#[derive(Clone)]
pub struct CodexRuntimeCredentials {
    pub access_token: String,
    pub account_id: Option<String>,
}

use std::{
    collections::HashSet,
    fs,
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rook_core::codex_accounts::{
    codex_redirect_uri, CodexAccount, CodexAccountError as Error, CodexAccountMetadata,
    CodexAccounts, CodexAccountsPort, CodexAttempt, CodexCallback, CodexLogin,
    CodexLoginStatus as Status, CODEX_CALLBACK_PORT,
};
use rook_core::KeyManager;
use shared_kernel::RequestId;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};

const MAX_ACCOUNTS: usize = 32;
const MAX_CONCURRENT_DISCONNECTS: usize = 4;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const CREDENTIALS: &str = "tokens.encrypted";
const METADATA: &str = "metadata.json";
const MAX_ENCRYPTED_BYTES: u64 = 128 * 1024;
const MAX_METADATA_BYTES: u64 = 8 * 1024;

pub struct CodexProfileStore {
    inner: Arc<Inner>,
}

struct Inner {
    client: oauth::Client,
    key_manager: Arc<dyn KeyManager>,
    root: PathBuf,
    callback_addr: SocketAddr,
    _root_lock: fs::File,
    state: Mutex<State>,
    refresh_lock: Mutex<()>,
    on_change: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    login_timeout: Duration,
}

struct State {
    accounts: Vec<CodexAccount>,
    attempt: Option<CodexAttempt>,
    pending: Option<oauth::Pending>,
    reauth_account_id: Option<String>,
    task: Option<tokio::task::JoinHandle<()>>,
    listener: Option<tokio::task::JoinHandle<()>>,
    committing: bool,
    disconnecting: HashSet<String>,
    closing: bool,
}

impl CodexProfileStore {
    pub fn open(
        client_id: &str,
        root: &Path,
        key_manager: Arc<dyn KeyManager>,
    ) -> anyhow::Result<Self> {
        Self::open_with_client(
            oauth::Client::new(client_id)?,
            SocketAddr::from(([127, 0, 0, 1], CODEX_CALLBACK_PORT)),
            root,
            key_manager,
        )
    }

    fn open_with_client(
        client: oauth::Client,
        callback_addr: SocketAddr,
        root: &Path,
        key_manager: Arc<dyn KeyManager>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            root.is_absolute()
                && !root
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Codex state directory path must be absolute and normalized"
        );
        let info = root.symlink_metadata()?;
        anyhow::ensure!(
            info.is_dir() && info.permissions().mode() & 0o077 == 0,
            "Codex state directory must be private and not a symlink"
        );
        let canonical_base = root.canonicalize()?;
        let root = canonical_base.join("rook-codex-oauth-v1");
        anyhow::ensure!(
            root.starts_with(&canonical_base),
            "Codex state directory must stay within its base directory"
        );
        create_private_directory(&root)?;
        let lock_path = root.join("instance.lock");
        anyhow::ensure!(
            lock_path.starts_with(&root),
            "Codex lock file must stay within the state directory"
        );
        let root_lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock_path)
            .or_else(|error| {
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
                validate_private_file(&lock_path, 0)?;
                fs::OpenOptions::new().write(true).open(lock_path)
            })?;
        fs2::FileExt::try_lock_exclusive(&root_lock)?;
        let accounts = load_profiles(&root, key_manager.as_ref())?;
        Ok(Self {
            inner: Arc::new(Inner {
                client,
                key_manager,
                root,
                callback_addr,
                _root_lock: root_lock,
                state: Mutex::new(State {
                    accounts,
                    attempt: None,
                    pending: None,
                    reauth_account_id: None,
                    task: None,
                    listener: None,
                    committing: false,
                    disconnecting: HashSet::new(),
                    closing: false,
                }),
                refresh_lock: Mutex::new(()),
                on_change: std::sync::Mutex::new(None),
                login_timeout: LOGIN_TIMEOUT,
            }),
        })
    }

    pub fn set_on_change(&self, callback: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.inner.on_change.lock() {
            *guard = Some(callback);
        }
    }

    pub async fn valid_credentials(&self, id: &str) -> anyhow::Result<CodexRuntimeCredentials> {
        anyhow::ensure!(valid_id(id), "invalid Codex profile ID");
        let existing_account = {
            let state = self.inner.state.lock().await;
            anyhow::ensure!(!state.closing, "Codex profile store is closing");
            state
                .accounts
                .iter()
                .find(|account| account.id == id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Codex account not found"))?
        };

        let root = self.inner.root.clone();
        let profile_id = id.to_owned();
        let ciphertext =
            tokio::task::spawn_blocking(move || read_account_ciphertext(&root, &profile_id))
                .await
                .map_err(|_| anyhow::anyhow!("Codex credential read cancelled"))??;
        let plaintext = self
            .inner
            .key_manager
            .decrypt(&ciphertext)
            .map_err(|_| anyhow::anyhow!("failed to decrypt Codex credentials"))?;
        let stored =
            oauth::parse_serialized_tokens(&plaintext, existing_account.metadata.linked_at)?;

        let now = chrono::Utc::now().timestamp();
        let needs_refresh = stored
            .metadata
            .expires_at
            .is_some_and(|exp| exp <= now + 60);

        if !needs_refresh {
            return Ok(CodexRuntimeCredentials {
                access_token: stored.access_token,
                account_id: stored
                    .metadata
                    .account_id
                    .or(existing_account.metadata.account_id),
            });
        }

        let Some(refresh_token) = stored.refresh_token else {
            return Ok(CodexRuntimeCredentials {
                access_token: stored.access_token,
                account_id: stored
                    .metadata
                    .account_id
                    .or(existing_account.metadata.account_id),
            });
        };

        let _refresh_guard = self.inner.refresh_lock.lock().await;
        // Re-check disk after acquiring the refresh lock in case another task refreshed first.
        let root_recheck = self.inner.root.clone();
        let id_recheck = id.to_owned();
        let latest_ciphertext = tokio::task::spawn_blocking(move || {
            read_account_ciphertext(&root_recheck, &id_recheck)
        })
        .await
        .map_err(|_| anyhow::anyhow!("Codex credential read cancelled"))??;
        let latest_plaintext = self
            .inner
            .key_manager
            .decrypt(&latest_ciphertext)
            .map_err(|_| anyhow::anyhow!("failed to decrypt Codex credentials"))?;
        let latest =
            oauth::parse_serialized_tokens(&latest_plaintext, existing_account.metadata.linked_at)?;
        let now_after_lock = chrono::Utc::now().timestamp();
        if !latest
            .metadata
            .expires_at
            .is_some_and(|exp| exp <= now_after_lock + 60)
        {
            return Ok(CodexRuntimeCredentials {
                access_token: latest.access_token,
                account_id: latest
                    .metadata
                    .account_id
                    .or(existing_account.metadata.account_id),
            });
        }

        let exchange = self.inner.client.refresh(&refresh_token).await?;
        let refreshed_tokens = oauth::parse_serialized_tokens(
            &exchange.serialized_tokens,
            existing_account.metadata.linked_at,
        )?;
        let mut merged_metadata = existing_account.metadata.clone();
        if exchange.metadata.email.is_some() {
            merged_metadata.email = exchange.metadata.email;
        }
        if exchange.metadata.name.is_some() {
            merged_metadata.name = exchange.metadata.name;
        }
        if exchange.metadata.plan_type.is_some() {
            merged_metadata.plan_type = exchange.metadata.plan_type;
        }
        if exchange.metadata.account_id.is_some() {
            merged_metadata.account_id = exchange.metadata.account_id;
        }
        if exchange.metadata.expires_at.is_some() {
            merged_metadata.expires_at = exchange.metadata.expires_at;
        }

        let new_ciphertext = self
            .inner
            .key_manager
            .encrypt(&exchange.serialized_tokens)
            .map_err(|_| anyhow::anyhow!("failed to encrypt refreshed Codex credentials"))?;
        let root_write = self.inner.root.clone();
        let id_write = id.to_owned();
        let meta_write = merged_metadata.clone();
        tokio::task::spawn_blocking(move || {
            update_account(&root_write, &id_write, &new_ciphertext, &meta_write)
        })
        .await
        .map_err(|_| anyhow::anyhow!("Codex credential update cancelled"))??;

        let mut state = self.inner.state.lock().await;
        if let Some(account) = state.accounts.iter_mut().find(|a| a.id == id) {
            account.metadata = merged_metadata.clone();
        }
        drop(state);

        Ok(CodexRuntimeCredentials {
            access_token: refreshed_tokens.access_token,
            account_id: merged_metadata.account_id,
        })
    }

    pub async fn build_providers(self: &Arc<Self>) -> Vec<Arc<dyn rook_core::ProviderPort>> {
        let accounts = {
            let state = self.inner.state.lock().await;
            if state.closing {
                return Vec::new();
            }
            state.accounts.clone()
        };
        let mut providers = Vec::with_capacity(accounts.len());
        for account in accounts {
            match CodexProvider::new(Arc::clone(self), account.id) {
                Ok(provider) => {
                    providers.push(Arc::new(provider) as Arc<dyn rook_core::ProviderPort>)
                }
                Err(error) => {
                    tracing::warn!(error = %error, "failed to construct Codex provider");
                }
            }
        }
        providers
    }
}

fn notify_change(inner: &Inner) {
    let cb = inner.on_change.lock().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb();
    }
}

fn read_account_ciphertext(root: &Path, id: &str) -> anyhow::Result<String> {
    anyhow::ensure!(valid_id(id), "invalid Codex profile ID");
    // The profile ID is validated as a UUID-shaped path component before joining the private root.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let path = root.join(id).join(CREDENTIALS);
    validate_private_file(&path, MAX_ENCRYPTED_BYTES)?;
    // Validated private credentials file inside the owner-private Codex profile directory.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    Ok(fs::read_to_string(path)?)
}

fn update_account(
    root: &Path,
    id: &str,
    ciphertext: &str,
    metadata: &CodexAccountMetadata,
) -> anyhow::Result<()> {
    use std::io::Write;
    anyhow::ensure!(
        ciphertext.len() as u64 <= MAX_ENCRYPTED_BYTES,
        "Codex ciphertext exceeds limit"
    );
    let metadata_bytes = serde_json::to_vec(metadata)?;
    anyhow::ensure!(
        metadata_bytes.len() as u64 <= MAX_METADATA_BYTES,
        "Codex metadata exceeds limit"
    );
    anyhow::ensure!(valid_id(id), "invalid Codex profile ID");
    // The profile ID is validated as a UUID-shaped path component before joining the private root.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let profile = root.join(id);
    let meta = profile.symlink_metadata()?;
    anyhow::ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "invalid Codex profile directory"
    );

    let meta_tmp = profile.join("metadata.refresh.tmp");
    let _ = fs::remove_file(&meta_tmp);
    let mut meta_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&meta_tmp)?;
    meta_file.write_all(&metadata_bytes)?;
    meta_file.sync_all()?;
    fs::rename(&meta_tmp, profile.join(METADATA))?;

    let tok_tmp = profile.join("tokens.refresh.tmp");
    let _ = fs::remove_file(&tok_tmp);
    let mut tok_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tok_tmp)?;
    tok_file.write_all(ciphertext.as_bytes())?;
    tok_file.sync_all()?;
    fs::rename(&tok_tmp, profile.join(CREDENTIALS))?;

    // Validated profile directory opened only to sync after atomic token/metadata rename.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let _ = fs::File::open(&profile).and_then(|f| f.sync_all());
    Ok(())
}

fn create_private_directory(path: &Path) -> std::io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = path.symlink_metadata()?;
            if metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0 {
                Ok(())
            } else {
                Err(std::io::Error::other("invalid Codex profile directory"))
            }
        }
        Err(error) => Err(error),
    }
}

fn load_profiles(root: &Path, key_manager: &dyn KeyManager) -> anyhow::Result<Vec<CodexAccount>> {
    let mut accounts = vec![];
    // Operator-configured state root is canonicalized and owner-private before enumeration.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    for file in fs::read_dir(root)? {
        let file = file?;
        let id = file.file_name();
        let Some(id) = id.to_str().filter(|id| valid_id(id)) else {
            continue;
        };
        let profile = file.path();
        anyhow::ensure!(
            file.file_type()?.is_dir()
                && profile.symlink_metadata()?.permissions().mode() & 0o077 == 0,
            "invalid Codex profile directory"
        );
        let credentials_path = profile.join(CREDENTIALS);
        match validate_private_file(&credentials_path, MAX_ENCRYPTED_BYTES) {
            Ok(()) => {
                let metadata = load_profile_metadata(&profile, &credentials_path, key_manager)?;
                accounts.push(CodexAccount {
                    id: id.to_owned(),
                    metadata,
                });
                anyhow::ensure!(
                    accounts.len() <= MAX_ACCOUNTS,
                    "Codex account limit exceeded"
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::remove_dir_all(profile)?
            }
            Err(error) => return Err(error.into()),
        }
    }
    accounts.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(accounts)
}

fn load_profile_metadata(
    profile: &Path,
    credentials_path: &Path,
    key_manager: &dyn KeyManager,
) -> anyhow::Result<CodexAccountMetadata> {
    let metadata_path = profile.join(METADATA);
    match validate_private_file(&metadata_path, MAX_METADATA_BYTES) {
        Ok(()) => {
            use std::io::Read as _;
            // Validated private metadata.json inside the owner-private Codex profile directory.
            // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
            // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
            let file = fs::File::open(&metadata_path)?;
            let mut bytes = Vec::new();
            file.take(MAX_METADATA_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 <= MAX_METADATA_BYTES {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    if let Ok(metadata) = serde_json::from_str::<CodexAccountMetadata>(text) {
                        return Ok(metadata);
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let linked_at = credentials_path
        .symlink_metadata()
        .ok()
        .and_then(|info| info.modified().ok())
        .and_then(|mtime| mtime.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok());

    // Validated private tokens.encrypted read only for legacy metadata backfill at startup.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let Ok(ciphertext) = fs::read_to_string(credentials_path) else {
        return Ok(CodexAccountMetadata {
            linked_at,
            ..Default::default()
        });
    };
    let Ok(plaintext) = key_manager.decrypt(&ciphertext) else {
        return Ok(CodexAccountMetadata {
            linked_at,
            ..Default::default()
        });
    };
    Ok(oauth::extract_metadata_from_serialized_tokens(
        &plaintext, linked_at,
    ))
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn validate_private_file(path: &Path, max_len: u64) -> std::io::Result<()> {
    let info = path.symlink_metadata()?;
    if !info.is_file() || info.permissions().mode() & 0o077 != 0 || info.len() > max_len {
        return Err(std::io::Error::other("invalid Codex state file"));
    }
    Ok(())
}

fn save_account(
    root: &Path,
    id: &str,
    ciphertext: &str,
    metadata: &CodexAccountMetadata,
) -> anyhow::Result<()> {
    use std::io::Write;
    anyhow::ensure!(
        ciphertext.len() as u64 <= MAX_ENCRYPTED_BYTES,
        "Codex ciphertext exceeds limit"
    );
    let metadata_bytes = serde_json::to_vec(metadata)?;
    anyhow::ensure!(
        metadata_bytes.len() as u64 <= MAX_METADATA_BYTES,
        "Codex metadata exceeds limit"
    );
    anyhow::ensure!(valid_id(id), "invalid Codex profile ID");
    // The profile ID is validated as a UUID-shaped path component before joining the private root.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let profile = root.join(id);
    // The joined profile path is confined to the private root by the validated profile ID.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    fs::DirBuilder::new().mode(0o700).create(&profile)?;
    let write = || -> std::io::Result<()> {
        let mut meta_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(profile.join("metadata.tmp"))?;
        meta_file.write_all(&metadata_bytes)?;
        meta_file.sync_all()?;
        fs::rename(profile.join("metadata.tmp"), profile.join(METADATA))?;

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(profile.join("tokens.tmp"))?;
        file.write_all(ciphertext.as_bytes())?;
        file.sync_all()?;
        fs::rename(profile.join("tokens.tmp"), profile.join(CREDENTIALS))?;
        Ok(())
    };
    if let Err(error) = write() {
        if fs::remove_dir_all(profile).is_err() {
            tracing::warn!("could not remove incomplete Codex account directory");
        }
        return Err(error.into());
    }

    let sync_directories = || -> std::io::Result<()> {
        // The profile ID is a generated UUID v4 and validated before any profile path is joined.
        // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
        // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        fs::File::open(&profile)?.sync_all()?;
        // Operator-configured state root is canonicalized and owner-private before directory sync.
        // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
        // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        fs::File::open(root)?.sync_all()
    };
    let _commit = finish_save_commit(sync_directories());
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveCommit {
    Durable,
    CommittedWithSyncWarning,
}

fn finish_save_commit(sync: std::io::Result<()>) -> SaveCommit {
    match sync {
        Ok(()) => SaveCommit::Durable,
        Err(_) => {
            tracing::warn!(
                failure_stage = "persistence_sync",
                "Codex account was committed but its directory sync failed"
            );
            SaveCommit::CommittedWithSyncWarning
        }
    }
}

fn remove_account(root: &Path, id: &str) -> Result<(), RemoveError> {
    if !valid_id(id) {
        return Err(RemoveError::Failed);
    }
    // The account ID is validated and the root is private and canonicalized before joining.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let profile = root.join(id);
    let info = profile.symlink_metadata().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RemoveError::NotFound
        } else {
            RemoveError::Failed
        }
    })?;
    if !info.is_dir() || info.permissions().mode() & 0o077 != 0 {
        return Err(RemoveError::Failed);
    }
    // The profile path is derived from a validated ID inside the owner-private root.
    // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    fs::remove_dir_all(&profile)?;
    let sync_root = || -> std::io::Result<()> {
        // The canonical owner-private root is opened only to sync its directory entry.
        // Evidence: docs/security/semgrep-path-exceptions.md#codex-profile-store
        // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        fs::File::open(root)?.sync_all()
    };
    sync_root().map_err(|_| RemoveError::RemovedButUnsynced)
}

#[derive(Debug)]
enum RemoveError {
    NotFound,
    Failed,
    RemovedButUnsynced,
}

impl From<std::io::Error> for RemoveError {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::Failed
        }
    }
}

fn finish_disconnect(
    state: &mut State,
    id: &str,
    removal: Result<(), RemoveError>,
) -> Result<(), Error> {
    state.disconnecting.remove(id);
    tracing::debug!(
        active_disconnects = state.disconnecting.len(),
        "Codex account disconnect completed"
    );
    match removal {
        Ok(()) => {
            state.accounts.retain(|account| account.id != id);
            Ok(())
        }
        Err(RemoveError::NotFound) => {
            state.accounts.retain(|account| account.id != id);
            Err(Error::NotFound)
        }
        Err(RemoveError::RemovedButUnsynced) => {
            state.accounts.retain(|account| account.id != id);
            tracing::warn!(
                failure_stage = "disconnect_sync",
                "Codex account was removed but the profile root could not be synced"
            );
            Err(Error::Unavailable)
        }
        Err(RemoveError::Failed) => Err(Error::Unavailable),
    }
}

#[derive(Clone, Copy)]
enum FailureStage {
    Exchange,
    Encryption,
    IdentityMismatch,
    Persistence,
}

fn same_chatgpt_identity(
    existing: &CodexAccountMetadata,
    replacement: &CodexAccountMetadata,
) -> bool {
    matches!(
        (
            existing.account_id.as_deref(),
            replacement.account_id.as_deref()
        ),
        (Some(existing_id), Some(replacement_id)) if existing_id == replacement_id
    )
}

impl FailureStage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Exchange => "exchange",
            Self::Encryption => "encryption",
            Self::IdentityMismatch => "identity_mismatch",
            Self::Persistence => "persistence",
        }
    }
}

fn record_failure(state: &mut State, id: &str, stage: FailureStage) {
    if state.active(id) {
        tracing::warn!(
            failure_stage = stage.as_str(),
            "Codex account linking failed"
        );
        state.finish(Status::Failed);
    }
}

impl State {
    fn finish(&mut self, status: Status) {
        self.pending = None;
        self.reauth_account_id = None;
        if let Some(attempt) = &mut self.attempt {
            attempt.status = status;
        }
    }

    fn active(&self, id: &str) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.id == id && attempt.status == Status::Pending)
    }

    fn stop_task(&mut self) {
        if !self.committing {
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    async fn stop_listener(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
            let _ = listener.await;
        }
    }
}

impl CodexProfileStore {
    fn from_inner(inner: Arc<Inner>) -> Self {
        Self { inner }
    }

    async fn handle_callback(
        &self,
        oauth_state: &str,
        response: CodexCallback,
        stop_listener: bool,
    ) -> Result<(), Error> {
        let mut state = self.inner.state.lock().await;
        let Some(pending) = state
            .pending
            .take_if(|pending| pending.matches(oauth_state))
        else {
            return Err(Error::NotFound);
        };
        state.stop_task();
        if stop_listener {
            state.stop_listener().await;
        }
        match response {
            CodexCallback::Denied => state.finish(Status::Cancelled),
            CodexCallback::Failed => state.finish(Status::Failed),
            CodexCallback::Code(code) => {
                let id = state.attempt.as_ref().expect("active attempt").id.clone();
                let reauth_account_id = state.reauth_account_id.clone();
                let inner = self.inner.clone();
                state.task = Some(tokio::spawn(async move {
                    let exchange = match inner
                        .client
                        .exchange(&pending.redirect_uri, &pending.verifier, &code)
                        .await
                    {
                        Ok(exchange) => exchange,
                        Err(_) => {
                            let mut state = inner.state.lock().await;
                            record_failure(&mut state, &id, FailureStage::Exchange);
                            return;
                        }
                    };
                    let ciphertext = match inner.key_manager.encrypt(&exchange.serialized_tokens) {
                        Ok(ciphertext) => ciphertext,
                        Err(_) => {
                            let mut state = inner.state.lock().await;
                            record_failure(&mut state, &id, FailureStage::Encryption);
                            return;
                        }
                    };
                    let metadata = exchange.metadata;

                    let mut state = inner.state.lock().await;
                    if !state.active(&id) || state.closing {
                        return;
                    }
                    let metadata = if let Some(account_id) = &reauth_account_id {
                        let Some(existing) = state
                            .accounts
                            .iter()
                            .find(|account| account.id == *account_id)
                        else {
                            record_failure(&mut state, &id, FailureStage::Persistence);
                            return;
                        };
                        if !same_chatgpt_identity(&existing.metadata, &metadata) {
                            record_failure(&mut state, &id, FailureStage::IdentityMismatch);
                            return;
                        }
                        let mut merged = metadata;
                        merged.email = merged.email.or_else(|| existing.metadata.email.clone());
                        merged.name = merged.name.or_else(|| existing.metadata.name.clone());
                        merged.plan_type = merged
                            .plan_type
                            .or_else(|| existing.metadata.plan_type.clone());
                        merged.account_id = merged
                            .account_id
                            .or_else(|| existing.metadata.account_id.clone());
                        merged.linked_at = existing.metadata.linked_at.or(merged.linked_at);
                        merged
                    } else {
                        metadata
                    };
                    state.committing = true;
                    drop(state);

                    let root = inner.root.clone();
                    let profile_id = reauth_account_id.clone().unwrap_or_else(|| id.clone());
                    let replacing = reauth_account_id.is_some();
                    let metadata_to_save = metadata.clone();
                    let persisted = tokio::task::spawn_blocking(move || {
                        if replacing {
                            update_account(&root, &profile_id, &ciphertext, &metadata_to_save)
                        } else {
                            save_account(&root, &profile_id, &ciphertext, &metadata_to_save)
                        }
                    })
                    .await
                    .is_ok_and(|result| result.is_ok());

                    let mut state = inner.state.lock().await;
                    state.committing = false;
                    let linked = if persisted && state.active(&id) {
                        if let Some(account_id) = &reauth_account_id {
                            if let Some(account) = state
                                .accounts
                                .iter_mut()
                                .find(|account| account.id == *account_id)
                            {
                                account.metadata = metadata.clone();
                                true
                            } else {
                                false
                            }
                        } else {
                            state.accounts.push(CodexAccount {
                                id: id.clone(),
                                metadata,
                            });
                            true
                        }
                    } else {
                        false
                    };
                    if linked {
                        state.finish(Status::Linked);
                    } else {
                        record_failure(&mut state, &id, FailureStage::Persistence);
                    }
                    drop(state);
                    if linked {
                        notify_change(&inner);
                    }
                }));
            }
        }
        Ok(())
    }
}

impl CodexProfileStore {
    async fn start_for(&self, reauth_account_id: Option<&str>) -> Result<CodexLogin, Error> {
        let mut state = self.inner.state.lock().await;
        if state.closing {
            return Err(Error::Unavailable);
        }
        if state.committing {
            return Err(Error::Busy);
        }
        if state
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.status == Status::Pending)
        {
            return Err(Error::Busy);
        }
        if let Some(id) = reauth_account_id {
            if !valid_id(id) || !state.accounts.iter().any(|account| account.id == id) {
                return Err(Error::NotFound);
            }
            if state.disconnecting.contains(id) {
                return Err(Error::Busy);
            }
        } else if state.accounts.len() >= MAX_ACCOUNTS {
            return Err(Error::Capacity);
        }
        state.stop_listener().await;
        let listener = TcpListener::bind(self.inner.callback_addr)
            .await
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AddrInUse {
                    Error::CallbackBusy
                } else {
                    Error::Unavailable
                }
            })?;
        let port = listener
            .local_addr()
            .map_err(|_| Error::Unavailable)?
            .port();
        let redirect_uri = codex_redirect_uri(port);
        let id = RequestId::new().to_string();
        let (auth_url, pending) = self
            .inner
            .client
            .authorize(&redirect_uri, self.inner.login_timeout);
        let deadline = pending.deadline;
        state.pending = Some(pending);
        state.reauth_account_id = reauth_account_id.map(str::to_owned);
        state.attempt = Some(CodexAttempt {
            id: id.clone(),
            status: Status::Pending,
        });
        state.listener = Some(listener::spawn(Arc::downgrade(&self.inner), listener));
        let inner = Arc::downgrade(&self.inner);
        let pending_id = id.clone();
        state.task = Some(tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(inner) = inner.upgrade() {
                let mut state = inner.state.lock().await;
                if state.pending.is_some() && state.active(&pending_id) {
                    state.finish(Status::Expired);
                    state.stop_listener().await;
                }
            }
        }));
        Ok(CodexLogin { id, auth_url })
    }

    async fn disconnect_with<F>(&self, id: &str, remove: F) -> Result<(), Error>
    where
        F: FnOnce(PathBuf, String) -> Result<(), RemoveError> + Send + 'static,
    {
        let mut state = self.inner.state.lock().await;
        if state.closing {
            return Err(Error::Unavailable);
        }
        if !valid_id(id) || !state.accounts.iter().any(|account| account.id == id) {
            return Err(Error::NotFound);
        }
        if state.reauth_account_id.as_deref() == Some(id) {
            return Err(Error::Busy);
        }
        if state.disconnecting.contains(id)
            || state.disconnecting.len() >= MAX_CONCURRENT_DISCONNECTS
        {
            return Err(Error::Busy);
        }
        state.disconnecting.insert(id.to_owned());
        tracing::debug!(
            active_disconnects = state.disconnecting.len(),
            "Starting Codex account disconnect"
        );
        drop(state);

        let root = self.inner.root.clone();
        let profile_id = id.to_owned();
        let inner = self.inner.clone();
        let (response, result) = oneshot::channel();
        tokio::spawn(async move {
            let removal_root = root.clone();
            let removal_id = profile_id.clone();
            let removal = tokio::task::spawn_blocking(move || remove(removal_root, removal_id))
                .await
                .unwrap_or(Err(RemoveError::Failed));
            let mut state = inner.state.lock().await;
            let result = finish_disconnect(&mut state, &profile_id, removal);
            let removed = result.is_ok();
            drop(state);
            if removed {
                notify_change(&inner);
            }
            let _ = response.send(result);
        });
        result.await.unwrap_or(Err(Error::Unavailable))
    }
}

#[async_trait::async_trait]
impl CodexAccountsPort for CodexProfileStore {
    async fn list(&self) -> Result<CodexAccounts, Error> {
        let state = self.inner.state.lock().await;
        Ok(CodexAccounts {
            enabled: !state.closing,
            accounts: state.accounts.clone(),
            attempt: state.attempt.clone(),
        })
    }

    async fn start(&self) -> Result<CodexLogin, Error> {
        self.start_for(None).await
    }

    async fn reauthenticate(&self, id: &str) -> Result<CodexLogin, Error> {
        self.start_for(Some(id)).await
    }

    async fn callback(&self, oauth_state: &str, response: CodexCallback) -> Result<(), Error> {
        self.handle_callback(oauth_state, response, true).await
    }

    async fn cancel(&self, id: &str) -> Result<(), Error> {
        let mut state = self.inner.state.lock().await;
        if state.committing {
            return Err(Error::Busy);
        }
        if !state.active(id) {
            return Err(Error::NotFound);
        }
        state.stop_task();
        state.finish(Status::Cancelled);
        state.stop_listener().await;
        Ok(())
    }

    async fn disconnect(&self, id: &str) -> Result<(), Error> {
        self.disconnect_with(id, |root, profile_id| remove_account(&root, &profile_id))
            .await
    }

    async fn shutdown(&self) {
        let mut state = self.inner.state.lock().await;
        state.closing = true;
        let wait_for_commit = state.committing;
        let task = state.task.take();
        let listener = state.listener.take();
        if !wait_for_commit
            && state
                .attempt
                .as_ref()
                .is_some_and(|attempt| attempt.status == Status::Pending)
        {
            state.finish(Status::Cancelled);
        }
        drop(state);
        if let Some(listener) = listener {
            listener.abort();
            let _ = listener.await;
        }
        if let Some(task) = task {
            if !wait_for_commit {
                task.abort();
            }
            let _ = task.await;
        }
    }
}
