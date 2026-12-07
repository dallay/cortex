use std::collections::HashMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use encryption_inmemory::AesGcmKeyManager;
use rook::init::{run_init, InitOptions};

fn parse_env(content: &str) -> HashMap<String, String> {
    content
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let (k, v) = trimmed.split_once('=')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect()
}

#[test]
fn init_creates_private_config_and_valid_encryption_secrets_idempotently() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("rook-home");

    let first = run_init(&InitOptions {
        dir: dir.clone(),
        with_codex: true,
    })
    .unwrap();

    assert!(first.config_created);
    assert_eq!(
        first.added_env_keys,
        vec!["ENCRYPTION_PASSPHRASE", "ENCRYPTION_SALT"]
    );

    #[cfg(unix)]
    {
        assert_eq!(
            fs::symlink_metadata(&first.dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::symlink_metadata(&first.config_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::symlink_metadata(&first.env_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    let config_content = fs::read_to_string(&first.config_path).unwrap();
    assert!(!config_content.contains("[server.codex_accounts]"));

    let env_before = fs::read_to_string(&first.env_path).unwrap();
    let vars = parse_env(&env_before);
    AesGcmKeyManager::from_passphrase_and_salt(
        &vars["ENCRYPTION_PASSPHRASE"],
        &vars["ENCRYPTION_SALT"],
    )
    .expect("generated passphrase and salt must satisfy AesGcmKeyManager");

    // Second run must be a no-op and preserve generated secrets verbatim.
    let second = run_init(&InitOptions {
        dir,
        with_codex: true,
    })
    .unwrap();
    assert!(!second.config_created);
    assert!(second.added_env_keys.is_empty());
    assert_eq!(fs::read_to_string(&second.env_path).unwrap(), env_before);
}

#[test]
fn init_with_no_codex_writes_explicit_disable_block() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("rook-no-codex");

    let outcome = run_init(&InitOptions {
        dir,
        with_codex: false,
    })
    .unwrap();

    let config_content = fs::read_to_string(&outcome.config_path).unwrap();
    assert!(config_content.contains("[server.codex_accounts]"));
    assert!(config_content.contains("enabled = false"));
}

#[test]
fn init_preserves_existing_env_keys_and_fills_only_missing() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("existing-rook");
    fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

    fs::write(dir.join("config.toml"), "[server]\nhost = \"127.0.0.1\"\n").unwrap();
    let env_path = dir.join(".env");
    fs::write(
        &env_path,
        "CUSTOM_VAR=keep-me\nENCRYPTION_PASSPHRASE=existing-pass\n",
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(&env_path, fs::Permissions::from_mode(0o600)).unwrap();

    let outcome = run_init(&InitOptions {
        dir,
        with_codex: true,
    })
    .unwrap();

    assert!(!outcome.config_created);
    assert_eq!(outcome.added_env_keys, vec!["ENCRYPTION_SALT"]);
    let vars = parse_env(&fs::read_to_string(&outcome.env_path).unwrap());
    assert_eq!(vars["CUSTOM_VAR"], "keep-me");
    assert_eq!(vars["ENCRYPTION_PASSPHRASE"], "existing-pass");
    AesGcmKeyManager::from_passphrase_and_salt(
        &vars["ENCRYPTION_PASSPHRASE"],
        &vars["ENCRYPTION_SALT"],
    )
    .expect("filled salt must satisfy AesGcmKeyManager");
}

#[cfg(unix)]
#[test]
fn init_rejects_symlinks_and_insecure_permissions() {
    let parent = tempfile::tempdir().unwrap();

    // 1. Symlink directory rejected
    let real_outside = parent.path().join("outside");
    fs::create_dir(&real_outside).unwrap();
    fs::set_permissions(&real_outside, fs::Permissions::from_mode(0o700)).unwrap();
    let link_dir = parent.path().join("link-dir");
    std::os::unix::fs::symlink(&real_outside, &link_dir).unwrap();
    assert!(run_init(&InitOptions {
        dir: link_dir,
        with_codex: true,
    })
    .is_err());
    assert!(!real_outside.join(".env").exists());

    // 2. Insecure directory permissions rejected
    let loose_dir = parent.path().join("loose-dir");
    fs::create_dir(&loose_dir).unwrap();
    fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(run_init(&InitOptions {
        dir: loose_dir,
        with_codex: true,
    })
    .is_err());

    // 3. Insecure .env permissions rejected without modifying it
    let private_dir = parent.path().join("private-dir");
    fs::create_dir(&private_dir).unwrap();
    fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let loose_env = private_dir.join(".env");
    fs::write(&loose_env, "EXISTING=1\n").unwrap();
    fs::set_permissions(&loose_env, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(run_init(&InitOptions {
        dir: private_dir.clone(),
        with_codex: true,
    })
    .is_err());
    assert_eq!(fs::read_to_string(&loose_env).unwrap(), "EXISTING=1\n");

    // 4. Symlink .env rejected without touching target
    let symlink_env_dir = parent.path().join("symlink-env-dir");
    fs::create_dir(&symlink_env_dir).unwrap();
    fs::set_permissions(&symlink_env_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let sentinel = parent.path().join("sentinel");
    fs::write(&sentinel, "do-not-touch").unwrap();
    std::os::unix::fs::symlink(&sentinel, symlink_env_dir.join(".env")).unwrap();
    assert!(run_init(&InitOptions {
        dir: symlink_env_dir,
        with_codex: true,
    })
    .is_err());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "do-not-touch");
}

#[cfg(unix)]
#[tokio::test]
async fn local_provider_crud_auto_enables_codex_and_respects_disable_override() {
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("auto-codex");
    let outcome = run_init(&InitOptions {
        dir: dir.clone(),
        with_codex: true,
    })
    .unwrap();
    let vars = parse_env(&fs::read_to_string(&outcome.env_path).unwrap());

    // Note: integration test runs in its own process; set the generated provider
    // encryption vars so RookContainer::build can derive the shared key manager.
    std::env::set_var("ENCRYPTION_PASSPHRASE", &vars["ENCRYPTION_PASSPHRASE"]);
    std::env::set_var("ENCRYPTION_SALT", &vars["ENCRYPTION_SALT"]);
    std::env::remove_var("ROOK_CODEX_ENCRYPTION_PASSPHRASE");
    std::env::remove_var("ROOK_CODEX_ENCRYPTION_SALT");

    let config: rook::config::RookConfig =
        toml::from_str(&fs::read_to_string(&outcome.config_path).unwrap()).unwrap();
    let container = rook::RookContainer::build(&config).await.unwrap();
    let codex = container
        .usecases
        .codex_accounts
        .as_ref()
        .expect("Codex accounts should auto-enable on local 127.0.0.1 + provider_crud");
    assert!(codex.list().await.unwrap().enabled);
    assert!(dir.join("codex-state").is_dir());
    container.shutdown().await.unwrap();

    // Explicit [server.codex_accounts] enabled = false disables Codex.
    let disabled_toml = format!(
        "{}\n[server.codex_accounts]\nenabled = false\n",
        fs::read_to_string(&outcome.config_path).unwrap()
    );
    let disabled_config: rook::config::RookConfig = toml::from_str(&disabled_toml).unwrap();
    let disabled_container = rook::RookContainer::build(&disabled_config).await.unwrap();
    assert!(disabled_container.usecases.codex_accounts.is_none());
    disabled_container.shutdown().await.unwrap();

    // Non-loopback host auto-disables Codex without failing startup.
    let remote_toml = fs::read_to_string(&outcome.config_path)
        .unwrap()
        .replace("host = \"127.0.0.1\"", "host = \"0.0.0.0\"");
    let remote_config: rook::config::RookConfig = toml::from_str(&remote_toml).unwrap();
    let remote_container = rook::RookContainer::build(&remote_config).await.unwrap();
    assert!(remote_container.usecases.codex_accounts.is_none());
    remote_container.shutdown().await.unwrap();
}
