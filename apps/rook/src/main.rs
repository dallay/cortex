// rook — AI proxy server entry point
//
// Boots the dependency injection container and starts the HTTP server.

use rook::{config, di, init, server};

use anyhow::Context;
use clap::Parser;
use rook::startup::{build_bootstrap_banner, load_dotenv};
use std::io::Write;
use std::path::PathBuf;

use db_migration::MigrationRunner;
use observability::init_tracing;

#[derive(Parser)]
#[command(name = "rook")]
#[command(version)]
#[command(about = "AI proxy server", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(clap::Subcommand)]
enum Commands {
    /// Initialize local Rook configuration and encryption secrets safely
    Init {
        /// Target directory (defaults to ~/.cortex/rook)
        #[arg(short, long)]
        dir: Option<PathBuf>,
    },
    /// Admin setup and user management commands
    Admin {
        #[command(subcommand)]
        command: AdminCommands,
    },
    /// Seed the admin user with a password (for initial setup or E2E testing)
    /// Password is read from $ROOK_SEED_PASSWORD, or prompted from stdin.
    SeedAdmin {
        /// Path to the config file (defaults to $ROOK_CONFIG or ~/.cortex/rook/config.toml)
        #[arg(short, long)]
        config: Option<PathBuf>,
    },
    /// Database migration commands
    Db {
        #[command(subcommand)]
        command: DbCommands,
    },
    /// Account sign-in commands
    Auth {
        #[command(subcommand)]
        command: AuthCommands,
    },
}

#[derive(clap::Subcommand, Debug)]
enum AuthCommands {
    /// Sign in with ChatGPT for a private self-hosted runtime (offline maintenance:
    /// every subcommand needs the Rook server using the same state to be stopped)
    Siwc {
        /// Path to the config file (defaults to $ROOK_CONFIG or ~/.cortex/rook/config.toml)
        #[arg(short, long, global = true)]
        config: Option<PathBuf>,
        #[command(subcommand)]
        command: SiwcCommands,
    },
}

#[derive(clap::Subcommand, Debug)]
enum SiwcCommands {
    /// Print this installation's host ID, creating it if absent
    HostId,
    /// List registrations (no credentials are shown)
    List,
    /// Continue with ChatGPT in a browser on this machine
    Login {
        /// Label for a new registration
        #[arg(long, conflicts_with = "account")]
        label: Option<String>,
        /// Sign in again for this existing registration (same account only)
        #[arg(long)]
        account: Option<String>,
    },
    /// Move a ready registration to a runtime over SSH (known host keys only)
    Transfer {
        /// Registration ID
        #[arg(long)]
        account: String,
        /// SSH destination as [user@]host
        #[arg(long)]
        to: String,
    },
    /// Reconcile a transfer whose outcome was unknown, after checking the destination
    ResolveTransfer {
        /// Registration ID
        #[arg(long)]
        account: String,
        /// The destination holds the registration: remove the local copy
        #[arg(
            long,
            conflicts_with = "not_imported",
            required_unless_present = "not_imported"
        )]
        imported: bool,
        /// The destination does not hold the registration: make it ready here again
        #[arg(long)]
        not_imported: bool,
    },
    /// Import one transferred registration from stdin (explicit bundle or guided connect)
    Import,
    /// Guided: Continue with ChatGPT in this computer's browser, then transfer to a
    /// verified runtime over SSH (dedicated local store; ignores Rook config and dotenv)
    Connect {
        /// SSH destination as [user@]host (trusted host keys only)
        #[arg(long)]
        to: String,
        /// The runtime host ID shown in the dashboard (urn:uuid:...)
        #[arg(long = "expect-host-id")]
        expect_host_id: String,
        /// Resume a registration already ready on this computer (no new sign-in)
        #[arg(long)]
        account: Option<String>,
        /// Label for a new registration
        #[arg(long, conflicts_with = "account")]
        label: Option<String>,
    },
    /// Guided: list registrations held by this computer's guided connect store
    ConnectStatus,
    /// Guided: reconcile a guided transfer whose outcome was unknown, after checking the runtime
    ConnectResolve {
        /// Registration ID
        #[arg(long)]
        account: String,
        /// The runtime holds the registration: remove the local copy
        #[arg(
            long,
            conflicts_with = "not_imported",
            required_unless_present = "not_imported"
        )]
        imported: bool,
        /// The runtime does not hold the registration: make it ready here again
        #[arg(long)]
        not_imported: bool,
    },
}

impl SiwcCommands {
    /// Guided commands use only their dedicated local store.
    fn is_guided(&self) -> bool {
        matches!(
            self,
            Self::Connect { .. } | Self::ConnectStatus | Self::ConnectResolve { .. }
        )
    }
}

#[derive(clap::Subcommand, Debug)]
enum AdminCommands {
    /// Prompt for and set the initial admin password
    Bootstrap,
    /// Create an additional admin user (placeholder; only one admin is currently supported)
    CreateUser {
        /// Email/username for the user to create
        #[arg(long)]
        email: String,
    },
    /// List admin users (placeholder; only bootstrap status is currently supported)
    ListUsers,
}

#[derive(clap::Subcommand, Debug)]
enum DbCommands {
    /// Run pending database migrations
    Migrate,
    /// Show current migration status
    Status,
    /// Explain the safe forward-migration process; no rollback is performed
    Rollback,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // `rook auth` output is a machine-read protocol on stdout (the transfer
    // confirmation line), so the JSON log layer is not installed for it.
    if !matches!(cli.command, Some(Commands::Auth { .. })) {
        init_tracing();
    }

    if let Some(Commands::Init { dir }) = cli.command {
        return run_init_command(dir);
    }

    // Guided connect never loads dotenv, ROOK_CONFIG or the Rook config.
    if let Some(Commands::Auth {
        command: AuthCommands::Siwc { config, command },
    }) = cli.command
    {
        if command.is_guided() {
            anyhow::ensure!(
                config.is_none(),
                "guided connect commands do not use a Rook configuration file"
            );
            return run_guided_command(command).await;
        }
        load_dotenv(config.as_deref());
        return run_siwc_command(config, command).await;
    }

    // Extract the explicit config path (if any) so dotenv loads from the right directory
    let explicit_config_path: Option<PathBuf> = match &cli.command {
        Some(Commands::SeedAdmin { config }) => config.clone(),
        _ => None,
    };

    // Load .env from the same directory as the config file (silent failure if missing)
    load_dotenv(explicit_config_path.as_deref());

    match cli.command {
        Some(Commands::Init { .. } | Commands::Auth { .. }) => {
            unreachable!("handled before dotenv loading")
        }
        Some(Commands::Admin { command }) => return run_admin_command(command).await,
        Some(Commands::SeedAdmin { config }) => return seed_admin(config).await,
        Some(Commands::Db { command }) => return run_db_command(command).await,
        None => {}
    }

    start_server().await
}

fn run_init_command(dir: Option<PathBuf>) -> anyhow::Result<()> {
    let target_dir = dir.unwrap_or_else(init::default_rook_dir);
    let outcome = init::run_init(&init::InitOptions {
        dir: target_dir,
        with_codex: true,
    })?;

    if outcome.config_created {
        println!("Created config: {}", outcome.config_path.display());
    } else {
        println!(
            "Existing config preserved: {}",
            outcome.config_path.display()
        );
    }
    if outcome.added_env_keys.is_empty() {
        println!(
            "Existing secrets preserved (all required keys present): {}",
            outcome.env_path.display()
        );
    } else {
        println!(
            "Generated private secrets in {} (mode 0600): {}",
            outcome.env_path.display(),
            outcome.added_env_keys.join(", ")
        );
    }
    Ok(())
}

async fn run_admin_command(command: AdminCommands) -> anyhow::Result<()> {
    match command {
        AdminCommands::Bootstrap => seed_admin(None).await,
        AdminCommands::CreateUser { email } => {
            anyhow::bail!(
                "creating additional admin users is not supported yet (requested: {email})"
            )
        }
        AdminCommands::ListUsers => {
            let config = load_config()?;
            let container = di::RookContainer::build(&config)
                .await
                .context("failed to build container")?;
            let result = container.usecases.bootstrap_status.execute().await;
            let shutdown_result = container.shutdown().await;
            let state = result?;
            shutdown_result?;
            println!("initialized: {}", state.is_initialized);
            println!("admin_user_exists: {}", state.admin_user_exists);
            Ok(())
        }
    }
}

fn prompt_password() -> anyhow::Result<String> {
    print!("Admin password: ");
    std::io::stdout().flush()?;
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let password = password.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        anyhow::bail!("password must not be empty");
    }
    Ok(password)
}

async fn seed_admin(config_path: Option<PathBuf>) -> anyhow::Result<()> {
    use rook_usecases::SetAdminPasswordInput;

    // Get password from environment variable or prompt from stdin
    let password = std::env::var("ROOK_SEED_PASSWORD").or_else(|_| {
        prompt_password().map_err(|e| {
            anyhow::anyhow!("password required: set ROOK_SEED_PASSWORD or provide via stdin ({e})")
        })
    })?;

    let config = load_config_with_path(config_path)?;
    let container = di::RookContainer::build(&config)
        .await
        .context("failed to build container")?;

    let result = async {
        let input = SetAdminPasswordInput {
            new_password: password,
        };
        container
            .usecases
            .set_admin_password
            .execute(input)
            .await
            .context("failed to set admin password")
    }
    .await;
    let shutdown_result = container.shutdown().await;
    result?;
    shutdown_result?;

    tracing::info!("admin password set successfully");
    Ok(())
}

async fn start_server() -> anyhow::Result<()> {
    rook::banner::print_banner();
    let config = load_config()?;

    // Run pending migrations (fail-fast — server doesn't start if migrations fail)
    di::run_startup_migrations(&config.database.db_path)?;

    let container = di::RookContainer::build(&config)
        .await
        .context("failed to build container")?;

    if let Err(error) = announce_bootstrap_if_needed(&container).await {
        let shutdown_result = container.shutdown().await;
        shutdown_result?;
        return Err(error);
    }

    tracing::info!("container built successfully");
    server::run(container, config.server).await
}

async fn announce_bootstrap_if_needed(container: &di::RookContainer) -> anyhow::Result<()> {
    let state = container.usecases.bootstrap_status.execute().await?;

    if !state.is_initialized {
        // Read the generated token from the in-memory RwLock (set during container build)
        let setup_token_guard = container.usecases.setup_token.read().await;
        match setup_token_guard.as_ref() {
            Some(token) => {
                // Sanitize: replace control/non-printable chars to prevent log injection
                let sanitized: String = token
                    .chars()
                    .map(|c| {
                        if c.is_ascii_control()
                            || c == '"'
                            || c == '\\'
                            || c == '\n'
                            || c == '\r'
                            || c == '\t'
                        {
                            '?'
                        } else {
                            c
                        }
                    })
                    .collect();
                let preview = if sanitized.chars().count() > 8 {
                    format!("{}…", sanitized.chars().take(8).collect::<String>())
                } else {
                    sanitized.clone()
                };
                tracing::warn!(setup_token_preview = %preview, setup_token_len = token.len(), "rook is in bootstrap mode; set the admin password before using the server");
                let banner = build_bootstrap_banner(&sanitized);
                eprintln!("{banner}");
            }
            None => {
                tracing::warn!("rook is in bootstrap mode; run `rook admin bootstrap` or set ROOK_SETUP_TOKEN and POST /api/bootstrap/setup");
                eprintln!(
                    "rook bootstrap mode: run `rook admin bootstrap` to set the admin password"
                );
            }
        }
    }

    Ok(())
}

async fn run_db_command(cmd: DbCommands) -> anyhow::Result<()> {
    let config = load_config()?;
    let runner = MigrationRunner::new(&config.database.db_path);

    match cmd {
        DbCommands::Migrate => {
            let count = runner.run()?;
            if count > 0 {
                println!("Applied {} migration(s)", count);
            } else {
                println!("No pending migrations");
            }
        }
        DbCommands::Status => {
            let status = runner.status()?;
            match status.current_version {
                Some(v) => println!("Current version: {}", v),
                None => println!("No migrations applied"),
            }
            if !status.applied.is_empty() {
                println!("\nApplied migrations:");
                for m in &status.applied {
                    println!("  V{}  {}", m.version, m.name);
                }
            }
        }
        DbCommands::Rollback => {
            println!("Automatic rollback is not supported.");
            println!("No database changes were made.");
            println!("To reverse a schema change, add a forward SQL migration to the application, rebuild Rook, and run `rook db migrate`.");
        }
    }

    Ok(())
}

#[cfg(not(unix))]
async fn run_siwc_command(_config: Option<PathBuf>, _command: SiwcCommands) -> anyhow::Result<()> {
    anyhow::bail!("Sign in with ChatGPT requires a Unix host")
}

#[cfg(unix)]
async fn run_siwc_command(config: Option<PathBuf>, command: SiwcCommands) -> anyhow::Result<()> {
    use providers_openai::siwc::transfer::TransferOutcome;
    use rook::siwc_cli::{offline, SshTarget};

    // Validate the destination before touching any state.
    let target = match &command {
        SiwcCommands::Transfer { to, .. } => Some(SshTarget::parse(to)?),
        _ => None,
    };
    let config = load_config_with_path(config)?;
    let store = offline::open_store(&config)?;
    match command {
        SiwcCommands::HostId => println!("{}", offline::host_id(&store)?),
        SiwcCommands::List => {
            for line in offline::list(&store) {
                println!("{line}");
            }
        }
        SiwcCommands::Login { label, account } => {
            let id = offline::login(&store, label, account.as_deref()).await?;
            println!("Signed in: {}", id.as_str());
        }
        SiwcCommands::Transfer { account, .. } => {
            let target = target.expect("validated above");
            match offline::transfer_to(&store, &account, &target)? {
                TransferOutcome::Imported => {
                    println!("Transferred to {target}; the local copy was removed.");
                }
                TransferOutcome::Rejected => {
                    anyhow::bail!("The destination rejected the transfer; the registration is ready here again.")
                }
                _ => anyhow::bail!(
                    "The transfer outcome is unknown; the registration stays transfer_pending and unusable here. \
                     Check `rook auth siwc list` on {target}, then run \
                     `rook auth siwc resolve-transfer --account {account} --imported` or `--not-imported`."
                ),
            }
        }
        SiwcCommands::ResolveTransfer {
            account, imported, ..
        } => {
            offline::resolve_transfer(&store, &account, imported)?;
        }
        SiwcCommands::Import => {
            // Stdout carries only the protocol lines; stderr stays silent.
            let code = offline::import(&store, std::io::stdin(), &mut std::io::stdout());
            drop(store);
            std::process::exit(code);
        }
        SiwcCommands::Connect { .. }
        | SiwcCommands::ConnectStatus
        | SiwcCommands::ConnectResolve { .. } => {
            unreachable!("guided commands are dispatched before configuration loading")
        }
    }
    Ok(())
}

#[cfg(not(unix))]
async fn run_guided_command(_command: SiwcCommands) -> anyhow::Result<()> {
    anyhow::bail!("Sign in with ChatGPT requires a Unix host")
}

/// Guided connect: dedicated local store only (no Rook config, dotenv or
/// ambient encryption variables).
#[cfg(unix)]
async fn run_guided_command(command: SiwcCommands) -> anyhow::Result<()> {
    use providers_openai::siwc::local_key::OpenMode;
    use rook::siwc_connect::{
        default_connect_home, open_guided_store, prepare_guided_store, prompt_consent, resolve,
        run_connect, status_lines, ConnectRequest, SshGuidedChannel,
    };

    match command {
        SiwcCommands::Connect {
            to,
            expect_host_id,
            account,
            label,
        } => {
            // Validate everything before any local state exists.
            let request =
                ConnectRequest::parse(&to, &expect_host_id, account.as_deref(), label.as_deref())?;
            let guided = prepare_guided_store(&default_connect_home()?, &request, prompt_consent)?;
            let store = guided.store.clone();
            let result = run_connect(
                &guided.store,
                &request,
                |text| request.account.is_none() || prompt_consent(text),
                |label| async move { rook::siwc_cli::offline::login(&store, label, None).await },
                || SshGuidedChannel::ssh(&request.target, request.expected_host.clone()),
            )
            .await?;
            match result.report(&request) {
                Ok(message) => println!("{message}"),
                Err(message) => anyhow::bail!(message),
            }
        }
        SiwcCommands::ConnectStatus => {
            let guided = open_guided_store(&default_connect_home()?, OpenMode::ExistingOnly)?;
            let lines = status_lines(&guided.store);
            if lines.is_empty() {
                println!("No guided registrations are held on this computer.");
            }
            for line in lines {
                println!("{line}");
            }
        }
        SiwcCommands::ConnectResolve {
            account, imported, ..
        } => {
            let guided = open_guided_store(&default_connect_home()?, OpenMode::ExistingOnly)?;
            resolve(&guided.store, &account, imported)?;
            println!("Reconciled.");
        }
        _ => unreachable!("only guided commands are dispatched here"),
    }
    Ok(())
}

fn load_config() -> anyhow::Result<config::RookConfig> {
    match std::env::var("ROOK_CONFIG") {
        Ok(path) => load_config_file(&PathBuf::from(path)),
        Err(_) => load_default_config(&config::default_config_path()),
    }
}

fn load_config_with_path(config_path: Option<PathBuf>) -> anyhow::Result<config::RookConfig> {
    match config_path {
        Some(path) => load_config_file(&path),
        None => match std::env::var("ROOK_CONFIG") {
            Ok(path) => load_config_file(&PathBuf::from(path)),
            Err(_) => load_default_config(&config::default_config_path()),
        },
    }
}

fn load_config_file(config_path: &std::path::Path) -> anyhow::Result<config::RookConfig> {
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    config::RookConfig::load(config_path)
        .with_context(|| format!("failed to load config from {}", config_path.display()))
}

fn load_default_config(config_path: &std::path::Path) -> anyhow::Result<config::RookConfig> {
    // nosemgrep: rust.actix.path-traversal.tainted-path.tainted-path
    config::RookConfig::load_or_default(config_path)
        .with_context(|| format!("failed to load config from {}", config_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn missing_implicit_config_uses_builtin_defaults() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let config_path = directory.path().join("rook").join("config.toml");

        let config = load_default_config(&config_path).expect("missing config uses defaults");

        assert_eq!(config.server.host, "127.0.0.1");
        assert_eq!(config.server.port, 3773);
        assert!(matches!(
            config.routing.strategy,
            config::StrategyConfig::Priority
        ));
        assert!(config.cache.enabled);
        assert_eq!(config.cache.ttl_secs, 300);
    }

    #[test]
    fn missing_explicit_config_still_fails() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let config_path = directory.path().join("missing.toml");

        let error = load_config_file(&config_path).expect_err("explicit missing config fails");

        assert!(error.to_string().contains("failed to load config"));
    }

    #[test]
    fn malformed_implicit_config_does_not_fall_back_to_defaults() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let config_path = directory.path().join("config.toml");
        std::fs::write(&config_path, "[server\nhost = ").expect("write malformed config");

        let error = load_default_config(&config_path).expect_err("malformed config fails");

        assert!(error.to_string().contains("failed to load config"));
    }

    #[test]
    fn load_dotenv_reads_from_the_explicit_config_directory() {
        let _guard = ENV_LOCK.lock().expect("environment lock");
        let directory = tempfile::tempdir().expect("temporary directory");
        let config_path = directory.path().join("config.toml");
        let dotenv_path = directory.path().join(".env");
        let variable = format!("ROOK_DOTENV_TEST_{}", std::process::id());
        std::env::remove_var(&variable);
        std::fs::write(
            &dotenv_path,
            format!("{variable}=loaded-from-explicit-config\n"),
        )
        .expect("write controlled dotenv file");

        load_dotenv(Some(&config_path));

        assert_eq!(
            std::env::var(&variable).as_deref(),
            Ok("loaded-from-explicit-config")
        );
        std::env::remove_var(&variable);
    }

    #[test]
    fn load_dotenv_keeps_valid_entries_when_a_line_is_malformed() {
        let _guard = ENV_LOCK.lock().expect("environment lock");
        let directory = tempfile::tempdir().expect("temporary directory");
        let config_path = directory.path().join("config.toml");
        let dotenv_path = directory.path().join(".env");
        let variable = format!("ROOK_DOTENV_INVALID_TEST_{}", std::process::id());
        std::env::remove_var(&variable);
        std::fs::write(
            &dotenv_path,
            format!("{variable}=loaded\nthis line is invalid dotenv syntax\n"),
        )
        .expect("write controlled dotenv file");

        load_dotenv(Some(&config_path));

        assert_eq!(std::env::var(&variable).as_deref(), Ok("loaded"));
        std::env::remove_var(&variable);
    }

    const FIRST_RUN_DIRECTORY_ENV: &str = "ROOK_TEST_FIRST_RUN_DIRECTORY";

    #[test]
    fn fresh_data_directory_completes_bootstrap_and_login() {
        use std::process::Command;

        let directory = tempfile::tempdir().expect("temporary directory");
        let executable = std::env::current_exe().expect("test executable path");
        let output = Command::new(executable)
            .arg("--exact")
            .arg("tests::fresh_data_directory_child")
            .arg("--ignored")
            .arg("--nocapture")
            .env(FIRST_RUN_DIRECTORY_ENV, directory.path())
            .env_remove("ROOK_CONFIG")
            .env_remove("ROOK_SETUP_TOKEN")
            .env_remove("ROOK_ENV")
            .env("ENCRYPTION_PASSPHRASE", "rook-first-run-test-passphrase")
            .env("ENCRYPTION_SALT", "Z3G83UBdTUkfGGWr-QDnQg")
            .current_dir(directory.path())
            .output()
            .expect("spawn isolated first-run test");

        assert!(
            output.status.success(),
            "first-run child failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("ROOK -- BOOTSTRAP MODE ACTIVE"),
            "startup banner was not printed:\n{stderr}"
        );
        let token_line = stderr
            .lines()
            .find(|line| line.contains("Setup token:"))
            .expect("startup banner includes the setup token");
        let token = token_line
            .split("Setup token:")
            .nth(1)
            .expect("setup token follows its label")
            .trim();
        assert!(
            token.starts_with("rk-setup-"),
            "unexpected setup token: {token}"
        );
    }

    #[tokio::test]
    #[ignore = "child process entry point; spawned by fresh_data_directory_completes_bootstrap_and_login"]
    async fn fresh_data_directory_child() {
        use laravel::axum::body::{to_bytes, Body};
        use laravel::axum::http::{header::SET_COOKIE, Request, StatusCode};
        use tower::ServiceExt;

        let Ok(directory) = std::env::var(FIRST_RUN_DIRECTORY_ENV) else {
            return;
        };
        let directory = PathBuf::from(directory);
        assert!(
            directory.is_absolute()
                && !directory
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "test directory must be absolute and normalized"
        );
        let directory = directory.canonicalize().expect("canonical test directory");
        let config_path = directory.join(".cortex/rook/config.toml");
        let database_path = directory.join(".cortex/rook/rook.db");
        assert!(config_path.starts_with(&directory));
        assert!(database_path.starts_with(&directory));
        assert!(!config_path.exists(), "config directory must start empty");

        let mut config = load_default_config(&config_path).expect("built-in defaults load");
        assert_eq!(config.server.host, "127.0.0.1");
        assert_eq!(config.server.port, 3773);
        config.database.db_path = database_path.to_string_lossy().into_owned();

        di::run_startup_migrations(&config.database.db_path)
            .expect("first-run migrations create the nested database directory");
        assert!(database_path.is_file(), "migrations create the database");

        let container = di::RookContainer::build(&config)
            .await
            .expect("container builds with the fresh database");
        let setup_token = container
            .usecases
            .setup_token
            .read()
            .await
            .clone()
            .expect("fresh database creates a setup token");
        announce_bootstrap_if_needed(&container)
            .await
            .expect("bootstrap banner is emitted");

        let application = server::build_application(&container);
        application.boot().await.expect("Laravel application boots");
        let app = application.into_router();

        let status_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/bootstrap/status")
                    .header("host", "localhost")
                    .body(Body::empty())
                    .expect("valid bootstrap status request"),
            )
            .await
            .expect("bootstrap status response");
        assert_eq!(status_response.status(), StatusCode::OK);
        let status_body = to_bytes(status_response.into_body(), usize::MAX)
            .await
            .expect("bootstrap status body");
        let status: serde_json::Value =
            serde_json::from_slice(&status_body).expect("bootstrap status JSON");
        assert_eq!(status["is_initialized"], false);
        assert!(status.get("setup_token").is_none());

        let setup_csrf_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/login")
                    .header("host", "localhost")
                    .body(Body::empty())
                    .expect("valid setup CSRF request"),
            )
            .await
            .expect("setup CSRF response");
        assert_eq!(setup_csrf_response.status(), StatusCode::OK);
        let setup_csrf_cookie = setup_csrf_response
            .headers()
            .get(SET_COOKIE)
            .and_then(|cookie| cookie.to_str().ok())
            .and_then(|cookie| cookie.split(';').next())
            .expect("setup CSRF response sets a cookie")
            .to_owned();
        let setup_csrf_body = to_bytes(setup_csrf_response.into_body(), usize::MAX)
            .await
            .expect("setup CSRF body");
        let setup_csrf: serde_json::Value =
            serde_json::from_slice(&setup_csrf_body).expect("setup CSRF JSON");
        let setup_csrf_token = setup_csrf["csrf_token"]
            .as_str()
            .expect("setup CSRF token is present");

        let password = format!("Fake-Test-Pass-{}!", shared_kernel::RequestId::new());
        let setup_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/bootstrap/setup")
                    .header("host", "localhost")
                    .header("content-type", "application/json")
                    .header("cookie", setup_csrf_cookie)
                    .header("x-csrf-token", setup_csrf_token)
                    .body(Body::from(
                        serde_json::json!({
                            "setup_token": setup_token,
                            "password": password,
                        })
                        .to_string(),
                    ))
                    .expect("valid bootstrap setup request"),
            )
            .await
            .expect("bootstrap setup response");
        assert_eq!(setup_response.status(), StatusCode::OK);
        let setup_body = to_bytes(setup_response.into_body(), usize::MAX)
            .await
            .expect("bootstrap setup body");
        let setup: serde_json::Value =
            serde_json::from_slice(&setup_body).expect("bootstrap setup JSON");
        assert!(setup["api_key"].as_str().is_some_and(|key| !key.is_empty()));
        assert!(container.usecases.setup_token.read().await.is_none());

        let login_page = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/login")
                    .header("host", "localhost")
                    .body(Body::empty())
                    .expect("valid login page request"),
            )
            .await
            .expect("login page response");
        assert_eq!(login_page.status(), StatusCode::OK);
        let login_page_body = to_bytes(login_page.into_body(), usize::MAX)
            .await
            .expect("login page body");
        let login_page: serde_json::Value =
            serde_json::from_slice(&login_page_body).expect("login page JSON");
        let csrf_token = login_page["csrf_token"]
            .as_str()
            .expect("login page provides CSRF token");

        let login_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("host", "localhost")
                    .header("content-type", "application/json")
                    .header("cookie", format!("csrf_token={csrf_token}"))
                    .header("x-csrf-token", csrf_token)
                    .body(Body::from(
                        serde_json::json!({
                            "username": "admin",
                            "password": password,
                        })
                        .to_string(),
                    ))
                    .expect("valid login request"),
            )
            .await
            .expect("login response");
        assert_eq!(login_response.status(), StatusCode::OK);
        let auth_token = login_response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|cookie| cookie.to_str().ok())
            .find_map(|cookie| cookie.strip_prefix("auth_token="))
            .and_then(|cookie| cookie.split(';').next())
            .expect("successful login sets an auth_token cookie")
            .to_owned();

        let me_response = app
            .oneshot(
                Request::builder()
                    .uri("/api/me")
                    .header("host", "localhost")
                    .header("cookie", format!("auth_token={auth_token}"))
                    .body(Body::empty())
                    .expect("valid authenticated user request"),
            )
            .await
            .expect("authenticated user response");
        assert_eq!(me_response.status(), StatusCode::OK);

        container.shutdown().await.expect("container shuts down");
        assert!(
            !config_path.exists(),
            "first run does not write a config file"
        );
    }
}
