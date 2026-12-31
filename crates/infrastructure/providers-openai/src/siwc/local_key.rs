//! Dedicated local key material for guided connect (ADR-0002 D5).
//!
//! The guided `rook auth siwc connect` flow keeps its registrations in its
//! own owner-only directory (by default `~/.cortex/rook/siwc-connect`), never
//! in the ordinary Rook configuration, dotenv or ambient environment. The
//! store key is derived (by the caller, with the existing AES-256-GCM key
//! manager) from a random passphrase and salt held in one fixed private file
//! of that directory:
//!
//! - every open takes an exclusive, no-follow `connect.lock` first, so a
//!   concurrent first use cannot race the creation;
//! - an existing key file is read with the store's no-follow, owner-only,
//!   bounded reader and parsed strictly; anything else (empty, truncated,
//!   shared, symlinked) fails closed and is never regenerated;
//! - a missing key is created only when no SIWC state exists yet: the
//!   material is written to an exclusive temporary file, fsynced, then
//!   published with a no-replace hard link and a directory fsync, so a crash
//!   leaves either no key (and no state) or a complete key;
//! - a missing key beside existing state fails closed: regenerating it
//!   would silently orphan those registrations.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

use super::store::{private_dir_ok, read_private, sync_dir, ROOT_NAME};

/// Fixed key file name inside the dedicated directory.
pub const KEY_FILE: &str = "local-key";
const LOCK_FILE: &str = "connect.lock";
const KEY_HEADER: &str = "rook-siwc-connect-key/1";
const MAX_KEY_BYTES: u64 = 256;
const PASSPHRASE_BYTES: usize = 32;
const SALT_BYTES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Create the directory and key on first use (the `connect` command).
    CreateIfMissing,
    /// Never create anything (status and reconciliation commands).
    ExistingOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocalKeyError {
    #[error("the guided connect directory must be an owner-only (0700) directory, not a symlink")]
    NotPrivate,
    #[error("another guided connect command is using this computer's local store; retry when it finishes")]
    Busy,
    #[error(
        "the guided connect key file is invalid, shared or a symlink; it was left unchanged \
         (it is never regenerated: recover it, or move the whole directory aside deliberately)"
    )]
    Corrupt,
    #[error(
        "the guided connect key file is missing while local registrations exist; refusing to \
         create a new key that could not decrypt them"
    )]
    MissingWithState,
    #[error("no guided connect store exists on this computer yet")]
    NotInitialized,
    #[error("the guided connect directory could not be prepared")]
    Io,
}

/// Passphrase and salt for the dedicated store key. Never printed.
pub struct KeyMaterial {
    pub passphrase: String,
    pub salt: String,
}

impl std::fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyMaterial([REDACTED])")
    }
}

/// The opened dedicated directory. Holding it keeps the exclusive lock.
pub struct ConnectHome {
    path: PathBuf,
    _lock: fs::File,
}

impl Drop for ConnectHome {
    fn drop(&mut self) {
        // A concurrent fork may temporarily hold a duplicate descriptor before
        // exec closes it. Release this guard's lock rather than waiting for the
        // last inherited descriptor to close.
        let _ = fs2::FileExt::unlock(&self._lock);
    }
}

impl std::fmt::Debug for ConnectHome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectHome").finish_non_exhaustive()
    }
}

fn random_b64(bytes: usize) -> String {
    let mut buffer = vec![0_u8; bytes];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut buffer)
        .expect("system CSPRNG unavailable");
    URL_SAFE_NO_PAD.encode(buffer)
}

fn exists_no_follow(path: &Path) -> Result<bool, LocalKeyError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(LocalKeyError::Io),
    }
}

fn parse_material(bytes: &[u8]) -> Option<KeyMaterial> {
    let text = std::str::from_utf8(bytes).ok()?;
    let body = text.strip_suffix('\n')?;
    let mut lines = body.split('\n');
    let (Some(header), Some(passphrase), Some(salt), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return None;
    };
    let decodes_to = |value: &str, n: usize| {
        URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|decoded| decoded.len() == n)
    };
    (header == KEY_HEADER
        && decodes_to(passphrase, PASSPHRASE_BYTES)
        && decodes_to(salt, SALT_BYTES))
    .then(|| KeyMaterial {
        passphrase: passphrase.to_owned(),
        salt: salt.to_owned(),
    })
}

impl ConnectHome {
    /// Open the dedicated directory, take its lock and load (or, in
    /// `CreateIfMissing` mode and only with no prior state, create) the key.
    pub fn open(path: &Path, mode: OpenMode) -> Result<(Self, KeyMaterial), LocalKeyError> {
        if !exists_no_follow(path)? {
            if mode == OpenMode::ExistingOnly {
                return Err(LocalKeyError::NotInitialized);
            }
            // Missing ancestors are created owner-only too; existing ones
            // are left untouched.
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .map_err(|_| LocalKeyError::Io)?;
        }
        if !private_dir_ok(path).map_err(|_| LocalKeyError::Io)? {
            return Err(LocalKeyError::NotPrivate);
        }
        let path = path.canonicalize().map_err(|_| LocalKeyError::Io)?;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(mode == OpenMode::CreateIfMissing)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path.join(LOCK_FILE))
            .map_err(|error| {
                if mode == OpenMode::ExistingOnly && error.kind() == std::io::ErrorKind::NotFound {
                    LocalKeyError::NotInitialized
                } else {
                    LocalKeyError::NotPrivate
                }
            })?;
        let info = lock.metadata().map_err(|_| LocalKeyError::Io)?;
        if !info.is_file() || info.permissions().mode() & 0o077 != 0 {
            return Err(LocalKeyError::NotPrivate);
        }
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| LocalKeyError::Busy)?;
        let home = Self { path, _lock: lock };
        let material = home.load_or_create(mode)?;
        Ok((home, material))
    }

    /// The dedicated directory (base of the SIWC store).
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load_or_create(&self, mode: OpenMode) -> Result<KeyMaterial, LocalKeyError> {
        let key = self.path.join(KEY_FILE);
        if exists_no_follow(&key)? {
            let bytes = read_private(&key, MAX_KEY_BYTES).map_err(|_| LocalKeyError::Corrupt)?;
            return parse_material(&bytes).ok_or(LocalKeyError::Corrupt);
        }
        if exists_no_follow(&self.path.join(ROOT_NAME))? {
            return Err(LocalKeyError::MissingWithState);
        }
        if mode == OpenMode::ExistingOnly {
            return Err(LocalKeyError::NotInitialized);
        }
        let material = KeyMaterial {
            passphrase: random_b64(PASSPHRASE_BYTES),
            salt: random_b64(SALT_BYTES),
        };
        self.publish(&material).map_err(|_| LocalKeyError::Io)?;
        Ok(material)
    }

    /// Write, fsync and publish without ever replacing an existing key.
    fn publish(&self, material: &KeyMaterial) -> std::io::Result<()> {
        let key = self.path.join(KEY_FILE);
        let tmp = self.path.join(format!("{KEY_FILE}.tmp"));
        // Only a crash before publication leaves a temporary file; the lock
        // guarantees no concurrent writer owns it.
        match fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let written = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&tmp)?;
            file.write_all(
                format!("{KEY_HEADER}\n{}\n{}\n", material.passphrase, material.salt).as_bytes(),
            )?;
            file.sync_all()?;
            fs::hard_link(&tmp, &key)
        })();
        let _ = fs::remove_file(&tmp);
        written?;
        sync_dir(&self.path)
    }
}

#[cfg(test)]
mod inherited_lock_tests {
    use super::*;

    #[test]
    fn lock_releases_when_owner_drops_even_if_handle_is_duplicated() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("guided");
        let (owner, material) = ConnectHome::open(&path, OpenMode::CreateIfMissing).unwrap();
        // A duplicate models the open file description inherited by fork.
        let inherited = owner._lock.try_clone().unwrap();
        assert_eq!(
            ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap_err(),
            LocalKeyError::Busy
        );
        drop(owner);
        let (next, reread) = ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap();
        assert!(material.passphrase == reread.passphrase);
        assert!(material.salt == reread.salt);
        drop(inherited);
        assert_eq!(
            ConnectHome::open(&path, OpenMode::ExistingOnly).unwrap_err(),
            LocalKeyError::Busy
        );
        drop(next);
        assert!(ConnectHome::open(&path, OpenMode::ExistingOnly).is_ok());
    }
}
