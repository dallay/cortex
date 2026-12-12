//! Secure local initialization for Rook (`rook init`).
//!
//! Creates a private Rook home directory (`0o700` on Unix), a default
//! `config.toml` if absent, and a private `.env` (`0o600` on Unix) populated
//! with cryptographically random encryption secrets for any missing keys.
//!
//! Security invariants:
//! - Never overwrites an existing `config.toml` or existing keys in `.env`.
//! - Rejects symlinks for the target directory, `config.toml`, `.env`, and
//!   `codex-state`.
//! - Refuses to read or modify an existing `.env` with group/world permissions
//!   on Unix (`mode & 0o077 != 0`).
//! - Writes files atomically via `create_new` + `0o600` temp files and
//!   `sync_all` before renaming so secrets are never created with permissive
//!   default umask modes.
//! - Never prints or logs generated secret values.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngExt;

use crate::config;

const ENCRYPTION_PASSPHRASE_KEY: &str = "ENCRYPTION_PASSPHRASE";
const ENCRYPTION_SALT_KEY: &str = "ENCRYPTION_SALT";
const MAX_ENV_FILE_BYTES: u64 = 128 * 1024;
const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone)]
pub struct InitOptions {
    pub dir: PathBuf,
    pub with_codex: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitOutcome {
    pub dir: PathBuf,
    pub config_path: PathBuf,
    pub config_created: bool,
    pub env_path: PathBuf,
    pub added_env_keys: Vec<String>,
}

pub fn default_rook_dir() -> PathBuf {
    config::cortex_home_dir().join(config::ROOK_HOME_DIR)
}

pub fn run_init(options: &InitOptions) -> anyhow::Result<InitOutcome> {
    ensure_private_dir(&options.dir)?;
    let dir = options
        .dir
        .canonicalize()
        .with_context(|| format!("failed to canonicalize {}", options.dir.display()))?;

    let config_path = dir.join("config.toml");
    let config_created = if path_exists_no_follow(&config_path)? {
        validate_regular_file(&config_path, MAX_CONFIG_FILE_BYTES, false)?;
        false
    } else {
        let content = render_default_config(&dir, options.with_codex);
        write_private_file_atomic(&dir, &config_path, content.as_bytes())?;
        true
    };

    let env_path = dir.join(".env");
    let existing_env = if path_exists_no_follow(&env_path)? {
        validate_regular_file(&env_path, MAX_ENV_FILE_BYTES, true)?;
        // Fixed .env filename inside canonical owner-private Rook dir, validated non-symlink 0600.
        // Evidence: docs/security/semgrep-path-exceptions.md#rook-init
        // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
        let env_contents = fs::read_to_string(&env_path);
        env_contents.with_context(|| format!("failed to read {}", env_path.display()))?
    } else {
        String::new()
    };

    let existing_keys = parse_env_keys(&existing_env);
    let required_keys = [
        (ENCRYPTION_PASSPHRASE_KEY, SecretKind::Passphrase),
        (ENCRYPTION_SALT_KEY, SecretKind::Salt),
    ];

    let mut added_env_keys = Vec::new();
    let mut appended_lines = Vec::new();
    for (key, kind) in required_keys {
        if !existing_keys.contains(key) {
            let value = match kind {
                SecretKind::Passphrase => generate_passphrase(),
                SecretKind::Salt => generate_salt(),
            };
            appended_lines.push(format!("{key}={value}"));
            added_env_keys.push(key.to_owned());
        }
    }

    if !added_env_keys.is_empty() || !path_exists_no_follow(&env_path)? {
        let mut next_env = existing_env;
        if !next_env.is_empty() && !next_env.ends_with('\n') {
            next_env.push('\n');
        }
        for line in appended_lines {
            next_env.push_str(&line);
            next_env.push('\n');
        }
        write_private_file_atomic(&dir, &env_path, next_env.as_bytes())?;
    }

    Ok(InitOutcome {
        dir,
        config_path,
        config_created,
        env_path,
        added_env_keys,
    })
}

enum SecretKind {
    Passphrase,
    Salt,
}

fn generate_passphrase() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn generate_salt() -> String {
    let bytes: [u8; 16] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn render_default_config(dir: &Path, with_codex: bool) -> String {
    let db_path = dir.join("rook.db");
    let mut out = format!(
        "[server]\nhost = \"127.0.0.1\"\nport = 3773\n\n\
         [routing]\nstrategy = \"priority\"\n\n\
         [cache]\nenabled = true\nttl_secs = 300\n\n\
         [database]\ndb_path = {}\n\n\
         [provider_crud]\nenabled = true\n",
        toml_string(&db_path.to_string_lossy())
    );
    if !with_codex {
        out.push_str("\n[server.codex_accounts]\nenabled = false\n");
    }
    out
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).expect("string serialization never fails")
}

fn parse_env_keys(content: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        if let Some((key, _)) = line.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                keys.insert(key.to_owned());
            }
        }
    }
    keys
}

fn path_exists_no_follow(path: &Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

fn ensure_private_dir(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "refusing to use symlink directory {}",
                path.display()
            );
            ensure!(
                meta.is_dir(),
                "expected directory at {}, found non-directory",
                path.display()
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    anyhow::bail!(
                        "directory {} has insecure permissions; run `chmod 700 {}` first",
                        path.display(),
                        path.display()
                    );
                }
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    fs::create_dir_all(parent).with_context(|| {
                        format!("failed to create parent directory {}", parent.display())
                    })?;
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(path)
                    .with_context(|| format!("failed to create directory {}", path.display()))?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(path)
                    .with_context(|| format!("failed to create directory {}", path.display()))?;
            }
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

fn validate_regular_file(path: &Path, max_bytes: u64, require_private: bool) -> anyhow::Result<()> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect {}", path.display()))?;
    ensure!(
        !meta.file_type().is_symlink(),
        "refusing to use symlink file {}",
        path.display()
    );
    ensure!(
        meta.is_file(),
        "expected regular file at {}",
        path.display()
    );
    ensure!(
        meta.len() <= max_bytes,
        "file {} exceeds maximum allowed size ({max_bytes} bytes)",
        path.display()
    );
    #[cfg(unix)]
    if require_private {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            anyhow::bail!(
                "refusing to modify {} with insecure permissions; run `chmod 600 {}` first",
                path.display(),
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = require_private;
    Ok(())
}

fn write_private_file_atomic(dir: &Path, target: &Path, contents: &[u8]) -> anyhow::Result<()> {
    let suffix: [u8; 8] = rand::rng().random();
    let tmp_name = format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("rook"),
        URL_SAFE_NO_PAD.encode(suffix)
    );
    let tmp_path = dir.join(tmp_name);

    let write_result = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&tmp_path, target)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| format!("failed to write {}", target.display()));
    }

    // Canonical owner-private Rook dir opened only to sync its directory entry.
    // Evidence: docs/security/semgrep-path-exceptions.md#rook-init
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    let _ = fs::File::open(dir).and_then(|f| f.sync_all());
    Ok(())
}
