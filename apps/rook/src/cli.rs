// cli — Clap command-line interface definition for the rook binary

use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "rook")]
#[command(version)]
#[command(about = "AI proxy server", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(clap::Subcommand)]
pub enum Commands {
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
pub enum AuthCommands {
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
pub enum SiwcCommands {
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
    pub fn is_guided(&self) -> bool {
        matches!(
            self,
            Self::Connect { .. } | Self::ConnectStatus | Self::ConnectResolve { .. }
        )
    }
}

#[derive(clap::Subcommand, Debug)]
pub enum AdminCommands {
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
pub enum DbCommands {
    /// Run pending database migrations
    Migrate,
    /// Show current migration status
    Status,
    /// Explain the safe forward-migration process; no rollback is performed
    Rollback,
}
