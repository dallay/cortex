use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[path = "support/binary_path.rs"]
mod binary_path;

fn test_password() -> String {
    format!("{}Aa!1", uuid::Uuid::new_v4().simple())
}

fn config_contents(database: &Path) -> String {
    let database = toml::Value::String(database.to_string_lossy().into_owned());
    format!(
        r#"
[server]
host = "127.0.0.1"
port = 3773
[routing]
strategy = "priority"
[cache]
enabled = false
ttl_secs = 300
[database]
db_path = {database}
"#
    )
}

fn write_config(directory: &Path, name: &str, database: &Path) -> PathBuf {
    std::fs::write(directory.join(".env"), "# isolated CLI test\n")
        .expect("isolated dotenv file is written");
    let config_path = directory.join(name);
    std::fs::write(&config_path, config_contents(database))
        .expect("isolated config file is written");
    config_path
}

#[test]
fn config_fixture_round_trips_windows_database_paths() {
    let database = Path::new(r"C:\Users\fixture\rook.db");
    let config: toml::Table =
        toml::from_str(&config_contents(database)).expect("fixture is valid TOML");

    assert_eq!(config["database"]["db_path"].as_str(), database.to_str());
}

#[test]
fn cli_fixture_does_not_request_unix_only_codex_linking() {
    let config: toml::Table =
        toml::from_str(&config_contents(Path::new("rook.db"))).expect("fixture is valid TOML");

    assert!(
        config["server"].get("codex_accounts").is_none(),
        "the portable CLI fixture must not explicitly request Codex account linking"
    );
}

fn cli(config_path: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary_path::rook());
    command
        .args(args)
        .env("ROOK_CONFIG", config_path)
        .env("ENCRYPTION_PASSPHRASE", "test")
        .env("ENCRYPTION_SALT", "AAAAAAAAAAAAAAAAAAAAAA")
        .env_remove("API_KEY_HASH_SECRET")
        .current_dir(config_path.parent().expect("config has a parent"));
    command
}

#[test]
fn cli_reports_package_version() {
    let output = Command::new(binary_path::rook())
        .arg("--version")
        .output()
        .expect("version command starts");

    assert!(
        output.status.success(),
        "version command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .expect("version output is UTF-8")
            .trim(),
        format!("rook {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn database_rollback_is_non_destructive_and_gives_supported_guidance() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let database = directory.path().join("rook.db");
    let config_path = write_config(directory.path(), "rook.toml", &database);

    let output = cli(&config_path, &["db", "rollback"])
        .output()
        .expect("rollback CLI starts");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("CLI output is UTF-8");
    assert!(stdout.contains("Automatic rollback is not supported."));
    assert!(stdout.contains("No database changes were made."));
    assert!(!stdout.contains("create-migration"));
    assert!(!database.exists(), "rollback must not create the database");
}

#[test]
fn init_is_idempotent_and_preserves_existing_files() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let rook_dir = directory.path().join("rook-home");
    let first = Command::new(binary_path::rook())
        .arg("init")
        .arg("--dir")
        .arg(&rook_dir)
        .env_remove("ROOK_CONFIG")
        .current_dir(directory.path())
        .output()
        .expect("init command starts");
    assert!(first.status.success());

    let config_path = rook_dir.join("config.toml");
    let env_path = rook_dir.join(".env");
    let config_before = std::fs::read(&config_path).expect("config was created");
    let env_before = std::fs::read(&env_path).expect("secrets were created");
    assert!(!String::from_utf8_lossy(&config_before).contains("enabled = false"));
    assert!(!rook_dir.join("codex-state").exists());

    let second = Command::new(binary_path::rook())
        .arg("init")
        .arg("--dir")
        .arg(&rook_dir)
        .env_remove("ROOK_CONFIG")
        .current_dir(directory.path())
        .output()
        .expect("repeat init command starts");
    assert!(second.status.success());
    assert_eq!(std::fs::read(config_path).unwrap(), config_before);
    assert_eq!(std::fs::read(env_path).unwrap(), env_before);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&rook_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(rook_dir.join(".env"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[test]
fn init_help_does_not_offer_a_codex_disable_switch() {
    let output = Command::new(binary_path::rook())
        .args(["init", "--help"])
        .output()
        .expect("init help starts");

    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).expect("CLI output is UTF-8");
    assert!(!help.contains("--no-codex"));
}

#[test]
fn admin_bootstrap_db_commands_and_placeholders_keep_cli_contract() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let database = directory.path().join("rook.db");
    let config_path = write_config(directory.path(), "rook.toml", &database);

    let mut bootstrap = cli(&config_path, &["admin", "bootstrap"]);
    let mut child = bootstrap
        .env_remove("ROOK_SEED_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("admin bootstrap starts");
    child
        .stdin
        .take()
        .expect("bootstrap stdin is piped")
        .write_all(format!("{}\n", test_password()).as_bytes())
        .expect("synthetic password is provided");
    let bootstrap = child.wait_with_output().expect("admin bootstrap completes");
    assert!(
        bootstrap.status.success(),
        "bootstrap failed: {}",
        String::from_utf8_lossy(&bootstrap.stderr)
    );

    let users = cli(&config_path, &["admin", "list-users"])
        .output()
        .expect("admin list-users starts");
    assert!(users.status.success());
    let users = String::from_utf8(users.stdout).expect("user status is UTF-8");
    assert!(users.contains("initialized: true"));
    assert!(users.contains("admin_user_exists: true"));

    let create_user = cli(
        &config_path,
        &["admin", "create-user", "--email", "second@example.test"],
    )
    .output()
    .expect("admin create-user starts");
    assert!(!create_user.status.success());
    assert!(String::from_utf8_lossy(&create_user.stderr).contains("not supported yet"));

    let migrate = cli(&config_path, &["db", "migrate"])
        .output()
        .expect("db migrate starts");
    assert!(migrate.status.success());
    assert!(String::from_utf8_lossy(&migrate.stdout).contains("No pending migrations"));

    let status = cli(&config_path, &["db", "status"])
        .output()
        .expect("db status starts");
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("Current version:"));
}

#[test]
fn seed_admin_explicit_config_precedes_rook_config_environment() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let env_database = directory.path().join("environment.db");
    let explicit_database = directory.path().join("explicit.db");
    let env_config = write_config(directory.path(), "environment.toml", &env_database);
    let explicit_config = write_config(directory.path(), "explicit.toml", &explicit_database);

    let output = Command::new(binary_path::rook())
        .arg("seed-admin")
        .arg("--config")
        .arg(&explicit_config)
        .env("ROOK_CONFIG", &env_config)
        .env("ROOK_SEED_PASSWORD", test_password())
        .env("ENCRYPTION_PASSPHRASE", "rook-s09-synthetic-passphrase")
        .env("ENCRYPTION_SALT", "Z3G83UBdTUkfGGWr-QDnQg")
        .env_remove("API_KEY_HASH_SECRET")
        .current_dir(directory.path())
        .output()
        .expect("seed-admin starts");

    assert!(
        output.status.success(),
        "seed-admin failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(explicit_database.exists());
    assert!(!env_database.exists());
}

#[test]
fn database_migration_failure_preserves_the_existing_file() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let database = directory.path().join("invalid.db");
    let invalid_contents = b"not a SQLite database\n";
    std::fs::write(&database, invalid_contents).expect("write isolated invalid database");
    let config_path = write_config(directory.path(), "rook.toml", &database);

    let output = cli(&config_path, &["db", "migrate"])
        .output()
        .expect("db migrate starts against the invalid fixture");

    assert!(!output.status.success());
    assert_eq!(std::fs::read(database).unwrap(), invalid_contents);
}

#[test]
fn migration_commands_report_invalid_checksums_without_panicking_or_writing() {
    let directory = tempfile::tempdir().expect("temporary CLI directory");
    let database = directory.path().join("rook.db");
    let config_path = write_config(directory.path(), "rook.toml", &database);

    let initial_migration = cli(&config_path, &["db", "migrate"])
        .output()
        .expect("initial migration command starts");
    assert!(initial_migration.status.success());

    let connection = rusqlite::Connection::open(&database).expect("migration database opens");
    connection
        .execute(
            "UPDATE _migrations SET checksum = 'invalid' WHERE version = 0",
            [],
        )
        .expect("test fixture checksum is corrupted");
    drop(connection);

    for args in [&["db", "migrate"][..], &["db", "status"][..]] {
        let output = cli(&config_path, args)
            .output()
            .expect("migration command starts");
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid checksum for migration version 0"));
        assert!(!stderr.contains("panicked at"));
    }

    let connection = rusqlite::Connection::open(&database).expect("migration database reopens");
    let checksum: String = connection
        .query_row(
            "SELECT checksum FROM _migrations WHERE version = 0",
            [],
            |row| row.get(0),
        )
        .expect("checksum remains readable");
    assert_eq!(checksum, "invalid");
}
