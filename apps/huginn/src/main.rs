mod auth;
mod prompts;
mod rpc;
mod rpc_correlation;
mod rpc_input;
mod rpc_protocol;
#[cfg(test)]
#[path = "../tests/support/rpc_unit.rs"]
mod rpc_unit_tests;
mod terminal;

use anyhow::Context;
use clap::{Parser, Subcommand};
use huginn::{
    config::{cortex_home_dir, Config, ModelReadiness},
    resolve_workspace, skill_completion, ui_settings,
};
use huginn_application::authorization::HostPolicy;
use huginn_core::{
    kernel::ServiceSlotHandle, ApprovalPolicy, CancellationToken, EventSink, LoopService,
    ModelService, Session, SessionStore,
};
use huginn_presentation::settings::UiConfig;
use huginn_runtime::{
    composition, loop_engine::LoopConfig, mcp, sessions::SqliteSessions, tools::Registry,
};
use std::{collections::BTreeSet, io::Write, path::PathBuf, sync::Arc};
use terminal::{Input, LinePrompt, Output};

const EPHEMERAL_SESSION_NOTICE: &str =
    "This conversation is ephemeral and will not be saved or resumable.";
const EPHEMERAL_INTERRUPTION_NOTICE: &str =
    "The ephemeral session was not saved. If a tool effect was in progress, its outcome may be unknown; nothing will be replayed automatically.";

fn escape_terminal_value(value: &str) -> String {
    value.chars().fold(String::new(), |mut escaped, character| {
        if character.is_control()
            || matches!(character, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
        escaped
    })
}

#[derive(Parser)]
#[command(name = "huginn", version, about = "Huginn, the Cortex coding agent")]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    workspace: Option<PathBuf>,
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[arg(long, global = true)]
    provider: Option<String>,
    #[arg(long, global = true)]
    base_url: Option<String>,
    #[arg(long, global = true)]
    model: Option<String>,
    /// Emit newline-delimited JSON events to stdout.
    #[arg(long, global = true)]
    json: bool,
    /// Keep conversation history in memory without saving a resumable session.
    #[arg(long, global = true)]
    no_session: bool,
    /// Use the explicit line-oriented recovery adapter instead of Ratatui.
    #[arg(long, global = true)]
    line_mode: bool,
    /// Explicitly load one experimental local WASM outline component in headless mode.
    #[cfg(feature = "experimental-wasm")]
    #[arg(long, global = true)]
    experimental_wasm_outline: Option<PathBuf>,
    /// Explicitly load one experimental external WASM inference provider.
    /// Guest codecs receive conversation messages, images, tool definitions and results, and provider responses.
    /// They do not receive the endpoint, credentials, workspace path, authorization state, or host capabilities.
    #[cfg(feature = "experimental-wasm")]
    #[arg(long = "experimental-wasm-provider", global = true)]
    experimental_wasm_provider: Option<PathBuf>,
    /// Explicitly load experimental external WASM components that provide tools.
    #[cfg(feature = "experimental-wasm")]
    #[arg(long = "experimental-wasm-tool", global = true)]
    experimental_wasm_tool: Vec<PathBuf>,
    /// Explicitly load experimental WASM hooks; selected components receive tool arguments.
    #[cfg(feature = "experimental-wasm")]
    #[arg(long = "experimental-wasm-tool-hook", global = true)]
    experimental_wasm_tool_hook: Vec<PathBuf>,
    /// Explicit action grants for this invocation only (e.g. native.shell).
    #[arg(long, global = true, value_delimiter = ',')]
    allow: Vec<String>,
    #[command(subcommand)]
    command: Option<Commands>,
}
#[derive(Subcommand)]
enum Commands {
    /// Configure provider credentials and active model without starting a conversation.
    Auth {
        #[command(subcommand)]
        command: AuthCommands,
    },
    /// Interactive conversation (default).
    Chat,
    /// Run one prompt. Effects are denied unless explicitly granted with --allow.
    Run {
        /// Optional when the prompt is provided through piped stdin.
        prompt: Option<String>,
    },
    /// Run a persistent, local JSONL control session on stdin/stdout.
    Rpc,
    /// Resume a session; optionally run a single prompt without interaction.
    Resume {
        id: String,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Create an independent branch from a complete session turn.
    Branch {
        id: String,
        /// Select a one-based completed-turn ordinal; defaults to the latest turn.
        #[arg(long, value_name = "N")]
        turn: Option<u64>,
    },
    /// List saved sessions without starting a model or MCP server.
    Sessions,
    /// Inspect scoped Agent Skills without starting models or sessions.
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },
    /// Validate configuration and show service diagnostics without network/model calls.
    Doctor,
}

#[derive(Subcommand)]
enum SkillsCommand {
    /// List fresh metadata and diagnostics from global and project skill roots.
    List,
}

#[derive(Subcommand)]
enum AuthCommands {
    /// Connect a provider and select a model using secure interactive forms (requires a terminal).
    Login,
    /// Select the active model for a configured provider (requires a terminal).
    Model,
}

fn prepare_config(cli: &Cli) -> anyhow::Result<Config> {
    let mut config = Config::load(cli.config.as_deref())?;
    if let Some(provider) = &cli.provider {
        config.provider = provider.clone();
        config.provider_explicit = true;
    }
    if let Some(base_url) = &cli.base_url {
        config.base_url = Some(base_url.clone());
    }
    if let Some(model) = &cli.model {
        config.model = Some(model.clone());
    }
    if let Some(db) = &cli.db {
        config.db = db.clone();
    }
    let persistence_only = matches!(
        cli.command,
        Some(Commands::Sessions | Commands::Branch { .. })
    );
    if !persistence_only {
        config.fill_from_env();
        config.validate_common()?;
    }
    // Reject an invalid explicit winner before opening any database, but give
    // an unconfigured invocation a chance to recover its durable selection.
    if !persistence_only && config.model_readiness() == ModelReadiness::Invalid {
        config.require_model()?;
    }
    Ok(config)
}

fn validate_no_session_command(cli: &Cli) -> anyhow::Result<()> {
    if cli.no_session {
        anyhow::ensure!(
            matches!(
                cli.command.as_ref(),
                None | Some(Commands::Chat | Commands::Run { .. })
            ),
            "--no-session can only be used with the default command, `chat`, or `run`"
        );
    }
    Ok(())
}

fn doctor_report(
    config: &Config,
    session: &Session,
    services: impl serde::Serialize,
    model_readiness: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "workspace": session.workspace,
        "database": config.db,
        "provider": config.provider,
        "base_url": config.base_url,
        "model": config.model,
        "api_key_env": config.api_key_env,
        "api_key_resolved": config.resolve_api_key()?.is_some(),
        "mcp_servers": config.mcp.iter().map(|server| &server.name).collect::<Vec<_>>(),
        "services": services,
        "model_readiness": model_readiness,
        "rook_compatibility": "unsupported",
    }))
}

fn current_model_ready(model_slot: &ServiceSlotHandle<ModelService>) -> bool {
    // `acquire` resolves the current slot generation; an unavailable slot is not ready.
    model_slot
        .acquire()
        .is_ok_and(|model| model.0.is_configured())
}

async fn list_sessions_if_requested(
    cli: &Cli,
    sessions: &Arc<SqliteSessions>,
) -> anyhow::Result<bool> {
    if !matches!(cli.command, Some(Commands::Sessions)) {
        return Ok(false);
    }
    for session in sessions.list().await? {
        if cli.json {
            println!("{}", serde_json::to_string(&session)?);
        } else {
            println!(
                "{}\t{}{}",
                session.id,
                session.workspace.display(),
                if session.interrupted {
                    "\tinterrupted"
                } else {
                    ""
                }
            );
        }
    }
    Ok(true)
}

async fn branch_session_if_requested(
    cli: &Cli,
    sessions: &Arc<SqliteSessions>,
) -> anyhow::Result<bool> {
    let Some(Commands::Branch { id, turn }) = &cli.command else {
        return Ok(false);
    };

    // Lock before loading to prevent a stale snapshot while a conversation is active.
    let _lease = sessions.lease(id)?;
    let source = sessions.load(id).await?;
    if let Some(workspace) = &cli.workspace {
        anyhow::ensure!(
            workspace.canonicalize()? == source.workspace,
            "branch workspace differs from saved session"
        );
    }
    anyhow::ensure!(source.workspace.is_dir(), "saved workspace is unavailable");

    let checkpoints = sessions.list_checkpoints(&source.id).await?;
    let (branch, copied_checkpoints) = match turn {
        Some(ordinal) => source.fork_completed_turn_with_checkpoints(
            *ordinal,
            &checkpoints,
            huginn_runtime::sessions::sha256_digest,
        )?,
        None => source.fork_completed_head_with_checkpoints(
            &checkpoints,
            huginn_runtime::sessions::sha256_digest,
        )?,
    };
    sessions
        .create_with_checkpoints(&branch, &copied_checkpoints)
        .await?;
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "id": branch.id,
                "parent_id": source.id,
                "forked_at_turn": branch.forked_at_turn
            })
        );
    } else {
        println!("{}", branch.id);
    }
    Ok(true)
}

async fn prepare_session(
    cli: &Cli,
    sessions: Option<&SqliteSessions>,
    run_prompt: Option<String>,
) -> anyhow::Result<(
    Session,
    Option<String>,
    Option<huginn_runtime::sessions::SessionLease>,
)> {
    let (session, prompt, lease) = match &cli.command {
        Some(Commands::Resume { id, prompt }) => {
            let sessions = sessions.context("resuming requires persistent session storage")?;
            // Lock before loading the snapshot to prevent a stale load-then-lock race.
            let lease = sessions.lease(id)?;
            let session = sessions.load(id).await?;
            if let Some(workspace) = &cli.workspace {
                anyhow::ensure!(
                    workspace.canonicalize()? == session.workspace,
                    "resume workspace differs from saved session"
                );
            }
            (session, prompt.clone(), Some(lease))
        }
        _ => {
            let workspace = cli
                .workspace
                .clone()
                .unwrap_or(std::env::current_dir()?)
                .canonicalize()?;
            let prompt = match &cli.command {
                Some(Commands::Run { .. }) => run_prompt,
                _ => None,
            };
            (Session::new(workspace), prompt, None)
        }
    };
    anyhow::ensure!(session.workspace.is_dir(), "saved workspace is unavailable");
    Ok((session, prompt, lease))
}

const MAX_RUN_PROMPT_BYTES: usize = 1024 * 1024;

async fn resolve_run_prompt(cli: &Cli) -> anyhow::Result<Option<String>> {
    let Some(Commands::Run { prompt: argument }) = cli.command.as_ref() else {
        return Ok(None);
    };

    use std::io::IsTerminal;
    let piped = if std::io::stdin().is_terminal() {
        None
    } else {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        tokio::io::stdin()
            .take((MAX_RUN_PROMPT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        anyhow::ensure!(
            bytes.len() <= MAX_RUN_PROMPT_BYTES,
            "piped prompt exceeds the maximum size of {MAX_RUN_PROMPT_BYTES} bytes"
        );
        Some(String::from_utf8(bytes).context("piped prompt is not valid UTF-8")?)
    };

    let mut piped = piped.unwrap_or_default();
    if piped.ends_with("\r\n") {
        piped.truncate(piped.len() - 2);
    } else if piped.ends_with('\n') {
        piped.pop();
    }
    let argument = argument.as_deref().unwrap_or_default();
    let prompt = match (piped.is_empty(), argument.is_empty()) {
        (false, false) => format!("{piped}\n{argument}"),
        (false, true) => piped,
        (true, false) => argument.to_owned(),
        (true, true) => String::new(),
    };
    anyhow::ensure!(
        !prompt.trim().is_empty(),
        "run requires a prompt argument or non-empty piped stdin"
    );
    anyhow::ensure!(
        prompt.len() <= MAX_RUN_PROMPT_BYTES,
        "combined prompt exceeds the maximum size of {MAX_RUN_PROMPT_BYTES} bytes"
    );
    Ok(Some(prompt))
}

fn prepare_interaction(
    cli: &Cli,
    has_prompt: bool,
    is_doctor: bool,
    is_rpc: bool,
) -> anyhow::Result<(bool, bool, Option<Arc<Input>>)> {
    let interactive = !has_prompt && !is_doctor && !is_rpc;
    let tui = interactive && !cli.line_mode && !cli.json;
    if interactive {
        use std::io::IsTerminal;
        // TUI requires a TTY. Line and JSON modes support piped input.
        anyhow::ensure!(
            std::io::stdin().is_terminal() || cli.line_mode || cli.json,
            "interactive mode needs a terminal; use `huginn run <prompt>` or explicit --line-mode recovery"
        );
    }
    let input = (interactive && !tui).then(|| Arc::new(Input::new()));
    Ok((interactive, tui, input))
}

/// Prints the discovered Agent Skills catalog, as JSON when `--json` is set.
fn print_skills_report(cli: &Cli) -> anyhow::Result<()> {
    use huginn_application::skills::SkillCatalogQuery;
    let workspace = resolve_workspace(cli.workspace.clone())?;
    let home = std::env::var_os("HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    let catalog =
        huginn_runtime::skills::FilesystemSkillCatalog.refresh(&workspace, home.as_deref())?;
    let mut out = std::io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", catalog.to_json())?;
    } else {
        writeln!(out, "Agent Skills ({})", catalog.fingerprint)?;
        for skill in &catalog.skills {
            writeln!(
                out,
                "{} [{}; {}; untrusted]\n  {}\n  logical: {}\n  canonical: {}",
                escape_terminal_value(&skill.name),
                skill.source_scope.as_str(),
                if skill.selected {
                    "selected"
                } else {
                    "overridden"
                },
                escape_terminal_value(&skill.description),
                escape_terminal_value(&skill.logical_path.to_string_lossy()),
                escape_terminal_value(&skill.canonical_path.to_string_lossy())
            )?;
        }
        for diagnostic in &catalog.diagnostics {
            writeln!(
                out,
                "{} [{}; {}] {}: {}",
                diagnostic.code,
                diagnostic.scope.as_str(),
                diagnostic.severity,
                escape_terminal_value(&diagnostic.path.to_string_lossy()),
                escape_terminal_value(&diagnostic.message)
            )?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct ConnectionManagementStatus {
    enabled: bool,
    selected_provider_unavailable: bool,
}

const UNAVAILABLE_PROVIDER_GUIDANCE: &str = "The persisted provider component is not loaded. Build Huginn with `experimental-wasm` and pass `--experimental-wasm-provider <path>` to load it explicitly; no component is auto-loaded.";

/// Registers durable connection management unless another process already owns it.
async fn enable_connection_management(
    config: &Config,
    supervisor: &mut huginn_core::kernel::Supervisor,
    access: Arc<huginn_application::connections::ConnectionAccess>,
    tui: bool,
    is_doctor: bool,
) -> anyhow::Result<ConnectionManagementStatus> {
    use huginn_application::{
        connections::{ConnectionManager, ConnectionsPlugin},
        providers::{catalog_id, providers_id},
    };
    use huginn_core::{
        connections::ConnectionStore,
        providers::{ProviderAction, ProviderCatalogService, ProvidersService},
    };
    supervisor.register(Box::new(huginn_runtime::providers::OllamaLocalPlugin {
        timeout_secs: config.timeout_secs,
    }))?;
    supervisor.register(Box::new(huginn_runtime::providers::OllamaCloudPlugin {
        timeout_secs: config.timeout_secs,
    }))?;
    supervisor.register(Box::new(huginn_runtime::providers::CustomProviderPlugin {
        timeout_secs: config.timeout_secs,
    }))?;
    let host_id_storage = config.db.parent().map(|p| p.join("siwc_host_id"));
    let siwc_auth = Arc::new(huginn_runtime::siwc::SiwcOAuthClient::with_storage(
        config.timeout_secs,
        host_id_storage,
    ));
    let siwc_persistence = Arc::new(std::sync::OnceLock::new());
    supervisor.register(Box::new(huginn_runtime::siwc::SiwcProviderPlugin {
        auth: siwc_auth.clone(),
        persistence: Some(siwc_persistence.clone()),
        timeout_secs: config.timeout_secs,
    }))?;
    supervisor.start().await?;
    let providers = supervisor.resolve::<ProvidersService>(&providers_id())?;
    let catalog = supervisor.resolve::<ProviderCatalogService>(&catalog_id())?;
    let explicit_selection = if config.model_readiness() == ModelReadiness::Ready {
        providers.0.diagnostic()?.selection
    } else {
        None
    };
    let store = match huginn_runtime::connections::SqliteConnections::open(
        &config.db.with_extension("providers.db"),
    ) {
        Ok(store) => Arc::new(store) as Arc<dyn ConnectionStore>,
        Err(huginn_core::connections::ConnectionError::Conflict) if tui || is_doctor => {
            // Another process owns durable connection management. Keep
            // the TUI/doctor available; management is optional here.
            return Ok(ConnectionManagementStatus::default());
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = store.load().await?;
    let selected_provider_unavailable = metadata
        .selected
        .and_then(|selected| metadata.connections.get(&selected))
        .is_some_and(|connection| {
            !catalog
                .0
                .adapters()
                .iter()
                .any(|(_, descriptor)| descriptor.id == connection.settings.provider)
        });
    let manager = Arc::new(
        ConnectionManager::open(store, access, providers.0.clone(), catalog.0.clone())
            .await?
            .with_siwc_auth(siwc_auth),
    );
    let _ = siwc_persistence.set(manager.clone());
    // Explicit configuration still wins at startup; UI choices are deliberate
    // runtime changes. Never combine stored credentials with legacy settings.
    if let Some(selection) = explicit_selection {
        providers
            .0
            .execute(ProviderAction::Select(selection), CancellationToken::new())
            .await?;
    }
    supervisor.register(Box::new(ConnectionsPlugin(manager)))?;
    supervisor.start().await?;
    Ok(ConnectionManagementStatus {
        enabled: true,
        selected_provider_unavailable,
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    validate_no_session_command(&cli)?;
    #[cfg(feature = "experimental-wasm")]
    let selected_wasm_provider = if let Some(path) = &cli.experimental_wasm_provider {
        if !matches!(
            &cli.command,
            None | Some(
                Commands::Chat | Commands::Run { .. } | Commands::Rpc | Commands::Resume { .. }
            )
        ) {
            anyhow::bail!(
                "--experimental-wasm-provider is available only for chat, run, resume or rpc"
            );
        }
        let timeout_secs = Config::load(cli.config.as_deref())?.timeout_secs;
        Some(
            huginn_runtime::wasm::WasmProviderPlugin::load_with_timeout_secs(path, timeout_secs)
                .await
                .context("failed to load selected WASM provider component")?,
        )
    } else {
        None
    };
    #[cfg(feature = "experimental-wasm")]
    let selected_wasm_tools = {
        anyhow::ensure!(
            cli.experimental_wasm_tool.len() <= 8,
            "at most 8 external WASM tool components can be selected"
        );
        if !cli.experimental_wasm_tool.is_empty()
            && !matches!(
                &cli.command,
                None | Some(
                    Commands::Chat | Commands::Run { .. } | Commands::Rpc | Commands::Resume { .. }
                )
            )
        {
            anyhow::bail!(
                "--experimental-wasm-tool is available only for chat, run, resume or rpc"
            );
        }
        let mut names = BTreeSet::new();
        let mut plugins = Vec::with_capacity(cli.experimental_wasm_tool.len());
        for path in &cli.experimental_wasm_tool {
            let plugin = huginn_runtime::wasm::WasmToolPlugin::load(path)
                .await
                .context("failed to load selected WASM tool component")?;
            for name in plugin.tool_names() {
                anyhow::ensure!(
                    names.insert(name.clone()),
                    "selected WASM tool components declare a name collision: {name}"
                );
            }
            plugins.push(plugin);
        }
        plugins
    };
    #[cfg(feature = "experimental-wasm")]
    let selected_wasm_tool_hooks = {
        anyhow::ensure!(
            cli.experimental_wasm_tool_hook.len() <= 8,
            "at most 8 external WASM tool hook components can be selected"
        );
        if !cli.experimental_wasm_tool_hook.is_empty()
            && !matches!(
                &cli.command,
                None | Some(
                    Commands::Chat | Commands::Run { .. } | Commands::Rpc | Commands::Resume { .. }
                )
            )
        {
            anyhow::bail!(
                "--experimental-wasm-tool-hook is available only for chat, run, resume or rpc"
            );
        }
        let mut ids = BTreeSet::new();
        let mut plugins = Vec::with_capacity(cli.experimental_wasm_tool_hook.len());
        for path in &cli.experimental_wasm_tool_hook {
            let plugin = huginn_runtime::wasm::WasmToolHookPlugin::load(path)
                .context("failed to load selected WASM tool hook component")?;
            anyhow::ensure!(
                ids.insert(plugin.plugin_id().to_owned()),
                "selected WASM tool hook components contain a duplicate component"
            );
            plugins.push(plugin);
        }
        plugins
    };
    #[cfg(feature = "experimental-wasm")]
    if cli.experimental_wasm_outline.is_some()
        && !matches!(
            &cli.command,
            Some(
                Commands::Run { .. }
                    | Commands::Resume {
                        prompt: Some(_),
                        ..
                    }
            )
        )
    {
        anyhow::bail!("--experimental-wasm-outline requires run or resume --prompt; interactive loading is not supported");
    }
    if matches!(cli.command, Some(Commands::Skills { .. })) {
        return print_skills_report(&cli);
    }
    if let Some(Commands::Auth { command }) = &cli.command {
        return match command {
            AuthCommands::Login => {
                auth::require_interactive(cli.json, cli.line_mode, "login")?;
                auth::login(prepare_config(&cli)?, cli.workspace.clone()).await
            }
            AuthCommands::Model => {
                auth::require_interactive(cli.json, cli.line_mode, "model")?;
                auth::model(prepare_config(&cli)?, cli.workspace.clone()).await
            }
        };
    }
    let config = prepare_config(&cli)?;
    let run_prompt = resolve_run_prompt(&cli).await?;
    let persistent_sessions = if cli.no_session {
        None
    } else {
        Some(Arc::new(if config.db == Config::default().db {
            SqliteSessions::open_managed(&config.db, &cortex_home_dir())?
        } else {
            SqliteSessions::open_custom(&config.db)?
        }))
    };
    let sessions: Arc<dyn SessionStore> = match &persistent_sessions {
        Some(sessions) => sessions.clone(),
        None => Arc::new(huginn_runtime::sessions::EphemeralSessions),
    };
    if let Some(persistent_sessions) = &persistent_sessions {
        if list_sessions_if_requested(&cli, persistent_sessions).await? {
            return Ok(());
        }
        if branch_session_if_requested(&cli, persistent_sessions).await? {
            return Ok(());
        }
    }
    let (mut session, prompt, lease) =
        prepare_session(&cli, persistent_sessions.as_deref(), run_prompt).await?;
    let effective_policy = Arc::new(config.effective_policy());
    let guards = huginn_runtime::guardrails::load_guardrails(&session.workspace)?;
    let _lease = match lease {
        Some(lease) => Some(lease),
        None => persistent_sessions
            .as_ref()
            .map(|sessions| sessions.lease(&session.id))
            .transpose()?,
    };
    let is_rpc = matches!(cli.command, Some(Commands::Rpc));
    let is_doctor = matches!(cli.command, Some(Commands::Doctor));
    let (_, tui, input) = prepare_interaction(&cli, prompt.is_some(), is_doctor, is_rpc)?;
    let allowed = cli.allow.into_iter().collect::<BTreeSet<_>>();
    let prompt_adapter = Arc::new(LinePrompt::new(input.clone()));
    let policy_context = PolicyContext {
        allowed: allowed.clone(),
        effective: effective_policy.clone(),
    };
    let policy = Arc::new(
        HostPolicy::new(prompt_adapter.clone(), policy_context.allowed.clone())
            .with_effective_policy(policy_context.effective.clone())
            .for_session(session.id.clone()),
    );
    let (output, rpc_output, rpc_writer_completion) = if is_rpc {
        let (output, rpc_output, receiver) = Output::rpc();
        let (completion_sender, completion) = tokio::sync::oneshot::channel();
        let writer_output = rpc_output.clone();
        std::thread::Builder::new()
            .name("huginn-rpc-stdout".into())
            .spawn(move || {
                let result = rpc::write_frames(receiver, writer_output, std::io::stdout());
                let _ = completion_sender.send(result);
            })
            .context("could not start RPC stdout writer")?;
        let output = Arc::new(output);
        (output, Some(rpc_output), Some(completion))
    } else {
        (Arc::new(Output::new(cli.json)), None, None)
    };
    let model = if is_doctor && config.model_readiness() == ModelReadiness::Unconfigured {
        Arc::new(huginn_runtime::model::UnconfiguredModelProvider)
            as Arc<dyn huginn_core::ModelProvider>
    } else {
        config.create_model()?
    };
    let registry = Registry::default();
    let startup = CancellationToken::new();
    let mut loop_config = LoopConfig {
        skills: None,
        hooks: None,
        inference_hooks: None,
        steering: None,
        context_report_observer: None,
        max_turn_tokens: None,
        // One transient inference failure is worth repeating; effects never are.
        max_model_retries: 1,
        max_iterations: config.max_iterations,
        max_output_tokens: config.max_output_tokens,
        model_limits: config.model_limits_policy(),
        context_headroom: config.headroom_policy(),
        tool_output_pruning: config.tool_output_pruning_policy(),
        prompt_guidance: config.prompt_guidance(),
        ..LoopConfig::default()
    };
    let control_enabled = tui || is_rpc;
    let steering = control_enabled.then(|| composition::shared_steering(&mut loop_config));
    let follow_ups = control_enabled.then(|| Arc::new(huginn_core::FollowUpQueue::default()));
    let access = huginn_application::connections::ConnectionAccess::new(Arc::new(
        huginn_runtime::connections::HostSecrets::default(),
    ));
    let instructions = Arc::new(
        huginn_runtime::instructions::ConfiguredFilesystemInstructions::new(
            config
                .instruction_loader_config()
                .with_guards(guards.clone()),
        ),
    );
    let mut supervisor = composition::build_native_with_connections_and_guards_and_instructions(
        model.clone(),
        access.clone(),
        registry.clone(),
        sessions.clone(),
        loop_config,
        config.tool_timeout_secs,
        guards.clone(),
        instructions,
    )
    .await?;
    drop(model);
    #[cfg(feature = "experimental-wasm")]
    if let Some(plugin) = selected_wasm_provider {
        if let Err(error) = supervisor.register(Box::new(plugin)) {
            supervisor.shutdown().await;
            return Err(error.into());
        }
    }
    #[cfg(feature = "experimental-wasm")]
    if !selected_wasm_tools.is_empty()
        || !selected_wasm_tool_hooks.is_empty()
        || cli.experimental_wasm_provider.is_some()
    {
        // Activate explicitly selected components before restoring durable connections.
        for plugin in selected_wasm_tools {
            if let Err(error) = supervisor.register(Box::new(plugin)) {
                supervisor.shutdown().await;
                return Err(error.into());
            }
        }
        for plugin in selected_wasm_tool_hooks {
            if let Err(error) = supervisor.register(Box::new(plugin)) {
                supervisor.shutdown().await;
                return Err(error.into());
            }
        }
        if let Err(error) = supervisor.start().await {
            supervisor.shutdown().await;
            return Err(error.into());
        }
    }
    // Explicit headless configurations need neither durable metadata nor its
    // global writer lease. TUI always needs management for deliberate UI changes.
    let mut connection_management = false;
    let mut selected_provider_unavailable = false;
    if tui || config.model_readiness() == ModelReadiness::Unconfigured {
        match enable_connection_management(&config, &mut supervisor, access, tui, is_doctor).await {
            Ok(status) => {
                connection_management = status.enabled;
                selected_provider_unavailable = status.selected_provider_unavailable;
            }
            Err(error) => {
                supervisor.shutdown().await;
                return Err(error);
            }
        }
    }
    let model_readiness =
        supervisor.service_slot_handle::<ModelService>(&composition::model_id())?;
    if is_doctor {
        let readiness = if current_model_ready(&model_readiness) {
            "ready"
        } else {
            "unconfigured"
        };
        let report = doctor_report(&config, &session, supervisor.diagnostics(), readiness)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        supervisor.shutdown().await;
        return Ok(());
    }
    if tui {
        let steering = steering.expect("TUI mode initializes steering");
        let result = tui_chat(
            &config,
            cli.config.as_deref(),
            &mut session,
            &mut supervisor,
            policy_context,
            TuiContext {
                model_readiness,
                connection_management,
                selected_provider_unavailable,
                ephemeral_session: cli.no_session,
                steering,
                follow_ups: follow_ups.expect("TUI follow-up queue is initialized with steering"),
            },
        )
        .await;
        supervisor.shutdown().await;
        return result;
    }
    if prompt.is_some() && !current_model_ready(&model_readiness) {
        supervisor.shutdown().await;
        if selected_provider_unavailable {
            anyhow::bail!("{UNAVAILABLE_PROVIDER_GUIDANCE}");
        }
        config.require_model()?;
    }
    #[cfg(feature = "experimental-wasm")]
    if let Some(path) = &cli.experimental_wasm_outline {
        let result =
            huginn_runtime::wasm::WasmOutlinePlugin::load(path, &session.workspace, guards)
                .and_then(|plugin| supervisor.register(Box::new(plugin)));
        if let Err(error) = result {
            supervisor.shutdown().await;
            return Err(error.into());
        }
    }
    if let Err(error) = mcp::register_plugins(
        &mut supervisor,
        &config.mcp,
        &session.workspace,
        policy.clone(),
        startup.clone(),
        config.tool_timeout_secs,
    ) {
        supervisor.shutdown().await;
        return Err(error.into());
    }
    if let Err(error) = interruptible(startup, supervisor.start()).await {
        supervisor.shutdown().await;
        return Err(error.into());
    }
    let implementation = supervisor.resolve::<LoopService>(&composition::loop_id())?;
    if is_rpc {
        let rpc_output = rpc_output.expect("RPC mode creates an RPC output channel");
        let result = rpc::serve(rpc::RpcContext {
            session: &mut session,
            sessions: sessions.as_ref(),
            implementation: implementation.0.as_ref(),
            prompt_adapter: &prompt_adapter,
            policy: policy.as_ref(),
            output: &output,
            model_readiness: &model_readiness,
            output_channel: rpc_output.clone(),
            steering: steering
                .as_ref()
                .expect("RPC mode initializes steering")
                .clone(),
            follow_ups: follow_ups
                .as_ref()
                .expect("RPC mode initializes follow-ups")
                .clone(),
        })
        .await;
        drop(implementation);
        supervisor.shutdown().await;
        rpc::finish_writer(
            &rpc_output,
            rpc_writer_completion.expect("RPC mode creates a writer completion channel"),
            rpc::RPC_WRITER_SHUTDOWN_TIMEOUT,
        )
        .await?;
        result?;
        return Ok(());
    }
    if !cli.json && !is_doctor && !is_rpc {
        huginn::banner::print_banner();
    }
    if cli.no_session {
        eprintln!(
            "Session: {} (ephemeral; not saved or resumable)\nWorkspace: {}",
            session.id,
            escape_terminal_value(&session.workspace.display().to_string())
        );
    } else if !cli.json && !is_rpc {
        eprintln!(
            "Session: {}\nWorkspace: {}",
            session.id,
            escape_terminal_value(&session.workspace.display().to_string())
        );
    }
    if session.interrupted {
        eprintln!("Previous turn was interrupted. Effect completion may be unknown; nothing will be replayed automatically.");
    }
    let result = run_prompt_loop(
        prompt,
        PromptLoopContext {
            session: &mut session,
            implementation: implementation.0.as_ref(),
            input: input.as_deref(),
            prompt_adapter: &prompt_adapter,
            policy: policy.as_ref(),
            output: &output,
            model_readiness: &model_readiness,
            ephemeral_session: cli.no_session,
            operation_cancel: None,
        },
    )
    .await;
    drop(implementation);
    supervisor.shutdown().await;
    result
}

#[derive(Debug)]
pub(crate) struct PromptExpansionFailure;

impl std::fmt::Display for PromptExpansionFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("prompt template expansion failed")
    }
}

impl std::error::Error for PromptExpansionFailure {}

struct PromptLoopContext<'a> {
    session: &'a mut Session,
    implementation: &'a dyn huginn_core::AgentLoop,
    input: Option<&'a Input>,
    prompt_adapter: &'a LinePrompt,
    policy: &'a dyn ApprovalPolicy,
    output: &'a Output,
    model_readiness: &'a ServiceSlotHandle<ModelService>,
    ephemeral_session: bool,
    operation_cancel: Option<CancellationToken>,
}

async fn run_prompt_loop(
    prompt: Option<String>,
    context: PromptLoopContext<'_>,
) -> anyhow::Result<()> {
    let PromptLoopContext {
        session,
        implementation,
        input,
        prompt_adapter,
        policy,
        output,
        model_readiness,
        ephemeral_session,
        operation_cancel,
    } = context;
    if let Some(prompt) = prompt {
        if !current_model_ready(model_readiness) {
            anyhow::bail!(
                "No model configured. Set HUGINN_BASE_URL and HUGINN_MODEL to enable inference."
            );
        }
        let rpc_operation = operation_cancel.is_some();
        let prompt = prompts::expand(session, prompt).map_err(|error| {
            if rpc_operation {
                anyhow::Error::new(PromptExpansionFailure).context(error)
            } else {
                error
            }
        })?;
        prompt_adapter.reset_turn();
        let cancel = operation_cancel.unwrap_or_default();
        let result = interruptible(
            cancel.clone(),
            implementation.run(session, prompt, policy, output, cancel),
        )
        .await;
        if ephemeral_session && session.interrupted {
            eprintln!("\n{EPHEMERAL_INTERRUPTION_NOTICE}");
        }
        finish_presentation(output)?;
        return result.map_err(anyhow::Error::from);
    }
    let terminal_input = input.context("missing terminal input")?;
    loop {
        eprint!("\nhuginn> ");
        let line =
            tokio::select! {value=terminal_input.line()=>value?,_=tokio::signal::ctrl_c()=>break};
        let Some(line) = line else {
            break;
        };
        let line = if line.trim_start().starts_with("/skill:") {
            line
        } else {
            line.trim().to_string()
        };
        if matches!(line.as_str(), "/quit" | "/exit") {
            break;
        }
        if line.is_empty() {
            continue;
        }
        if !current_model_ready(model_readiness) {
            eprintln!(
                "\nNo model configured. Set HUGINN_BASE_URL and HUGINN_MODEL to enable inference."
            );
            continue;
        }
        // `/compact` and `/summarize` (alias) run the same real-model
        // summarizer the conservative byte budget would call. We
        // require explicit confirmation through the same `Input`
        // reader that handles approvals.
        if matches!(line.as_str(), "/compact" | "/summarize") {
            let cancel = CancellationToken::new();
            let outcome = interruptible(
                cancel.clone(),
                run_compact(implementation, session, terminal_input, output, cancel),
            )
            .await;
            finish_presentation(output)?;
            if let Err(error) = outcome {
                eprintln!("\n{error}");
            }
            continue;
        }
        let line = match prompts::expand(session, line) {
            Ok(line) => line,
            Err(error) => {
                eprintln!("\n{error}");
                continue;
            }
        };
        prompt_adapter.reset_turn();
        let cancel = CancellationToken::new();
        let outcome = interruptible(
            cancel.clone(),
            implementation.run(session, line, policy, output, cancel),
        )
        .await;
        finish_presentation(output)?;
        if let Err(error) = outcome {
            eprintln!("\n{error}");
            if ephemeral_session && session.interrupted {
                eprintln!("{EPHEMERAL_INTERRUPTION_NOTICE}");
            }
        }
    }
    Ok(())
}

/// Emits the text of the turn that just ended and surfaces a broken stdout.
///
/// A completed turn emits its own boundary, but a cancelled or failed run can end
/// without one, so the run that owns the sink flushes here rather than waiting for a
/// later event. A failed write must fail the command instead of silently dropping the
/// answer the user asked for.
fn finish_presentation(output: &Output) -> anyhow::Result<()> {
    output.flush();
    match output.take_failure() {
        Some(failure) => Err(anyhow::anyhow!("could not write command output: {failure}")),
        None => Ok(()),
    }
}

async fn interruptible<T>(
    cancel: CancellationToken,
    future: impl std::future::Future<Output = huginn_core::Result<T>>,
) -> huginn_core::Result<T> {
    tokio::pin!(future);
    tokio::select! {
        result=&mut future=>result,
        signal=tokio::signal::ctrl_c()=>{
            signal.map_err(huginn_core::AgentError::Io)?;cancel.cancel();future.await
        }
    }
}

async fn run_compact(
    agent_loop: &dyn huginn_core::AgentLoop,
    session: &mut Session,
    input: &Input,
    output: &Output,
    cancel: CancellationToken,
) -> huginn_core::Result<()> {
    eprint!(
        "\nCompact session now? Older history will be summarized; original messages remain in session history. [y/N] "
    );
    std::io::stderr().flush().ok();
    // Ctrl+C is handled by the surrounding `interruptible()` wrapper; we
    // only need to react to a cancel already in flight and to the readline.
    let line = tokio::select! {
        _ = cancel.cancelled() => return Err(huginn_core::AgentError::Cancelled),
        l = input.line() => l?,
    };
    let accepted = line
        .as_deref()
        .is_some_and(|s| matches!(s.trim(), "y" | "Y" | "yes"));
    if !accepted {
        eprintln!("Compaction skipped.");
        return Ok(());
    }
    agent_loop.compact(session, output, cancel).await
}

#[derive(Clone)]
struct PolicyContext {
    allowed: BTreeSet<String>,
    effective: Arc<huginn_application::permission_policy::EffectivePolicy>,
}

struct TuiContext {
    model_readiness: ServiceSlotHandle<ModelService>,
    connection_management: bool,
    selected_provider_unavailable: bool,
    ephemeral_session: bool,
    steering: Arc<huginn_core::SteeringQueue>,
    follow_ups: Arc<huginn_core::FollowUpQueue>,
}

fn restore_undelivered_messages(
    ui: &dyn huginn_presentation::Interaction,
    messages: &[String],
    queue_name: &str,
) -> anyhow::Result<()> {
    if !messages.is_empty() && !ui.restore_undelivered_messages(messages, queue_name) {
        anyhow::bail!("presentation cannot restore undelivered {queue_name} input");
    }
    Ok(())
}

async fn tui_chat(
    config: &Config,
    cli_config: Option<&std::path::Path>,
    session: &mut Session,
    supervisor: &mut huginn_core::kernel::Supervisor,
    policy_context: PolicyContext,
    tui_context: TuiContext,
) -> anyhow::Result<()> {
    use huginn_presentation::{
        contributions::ConversationPlugin, presentation_id, PresentationService, RatatuiPlugin,
    };
    let _stale_steering = tui_context.steering.finish_turn();
    let readiness = tui_context.model_readiness.clone();
    // Reading and writing share one path: an explicit --config, otherwise
    // ~/.cortex/huginn/config.toml. There is no legacy layout to seed from.
    let save_path =
        cli_config.map_or_else(Config::primary_config_path, std::path::Path::to_path_buf);
    let ui_config = Arc::new(config.ui.clone());
    let save_ui_config: huginn_presentation::settings::SaveUiConfig =
        Arc::new(move |ui: &UiConfig| ui_settings::persist_seeded(ui, &save_path, None));
    supervisor.register(Box::new(
        RatatuiPlugin::with_readiness(Arc::new(move || current_model_ready(&readiness)))
            .with_steering(tui_context.steering.clone())
            .with_follow_ups(tui_context.follow_ups.clone())
            .with_connection(
                supervisor
                    .resolve::<huginn_core::providers::ProvidersService>(
                        &huginn_application::providers::providers_id(),
                    )?
                    .0
                    .subscribe(),
            )
            .with_settings(ui_config, save_ui_config),
    ))?;
    supervisor.register(Box::new(ConversationPlugin))?;
    if tui_context.connection_management {
        supervisor.register(Box::new(huginn_presentation::providers::ProvidersUiPlugin))?;
    }
    #[cfg(feature = "reference-extension")]
    supervisor.register(Box::new(huginn_reference_extension::ReferenceExtension))?;
    supervisor.start().await?;
    let presentation = supervisor.resolve::<PresentationService>(&presentation_id())?;
    let catalog = prompts::catalog(session)?;
    let skill_result = {
        let implementation = supervisor.resolve::<LoopService>(&composition::loop_id())?;
        implementation
            .0
            .skill_commands(&session.workspace, CancellationToken::new())
            .await
    };
    let (mut host_commands, skill_error) = skill_completion::completion_result(skill_result);
    host_commands.extend(catalog.entries.iter().map(|entry| {
        (
            format!("/prompts:{}", entry.name),
            format!(
                "{} {} [{}]",
                entry.description,
                entry.argument_hint,
                if entry.project { "project" } else { "user" }
            ),
        )
    }));
    let connection = presentation.0.open(session).await?;
    let ui = connection.ui.clone();
    ui.set_prompt_templates(host_commands);
    let startup_notification =
        skill_completion::startup_notification(skill_error, catalog.diagnostics);
    let notification = match (tui_context.ephemeral_session, startup_notification) {
        (true, Some(message)) => Some(format!("{EPHEMERAL_SESSION_NOTICE} {message}")),
        (true, None) => Some(EPHEMERAL_SESSION_NOTICE.to_owned()),
        (false, message) => message,
    };
    if let Some(message) = notification {
        ui.notification(message);
    }
    let policy = Arc::new(
        HostPolicy::new(ui.clone(), policy_context.allowed)
            .with_effective_policy(policy_context.effective)
            .for_session(session.id.clone()),
    );
    let result: anyhow::Result<()> = async {
        let startup = CancellationToken::new();
        let startup_operation = ui.begin(startup.clone());
        mcp::register_plugins(supervisor, &config.mcp, &session.workspace, policy.clone(), startup.clone(), config.tool_timeout_secs)?;
        interruptible(startup, supervisor.start()).await?;
        ui.synchronize(session);
        ui.finish_operation(startup_operation);
        let implementation = supervisor.resolve::<LoopService>(&composition::loop_id())?;
        while let Some((prompt, images)) = ui.prompt_submission().await {
            if !current_model_ready(&tui_context.model_readiness) {
                let message = if tui_context.selected_provider_unavailable {
                    UNAVAILABLE_PROVIDER_GUIDANCE
                } else {
                    huginn::config::UNCONFIGURED_MODEL_TUI_GUIDANCE
                };
                ui.notification(message.into());
                ui.synchronize(session);
                continue;
            }
            let prompt = if prompt.is_empty() {
                prompt
            } else {
                match prompts::expand(session, prompt) {
                    Ok(prompt) => prompt,
                    Err(error) => {
                        ui.notification(error.to_string());
                        ui.synchronize(session);
                        continue;
                    }
                }
            };
            let cancel = CancellationToken::new();
            let operation = ui.begin(cancel.clone());
            let scoped_events = huginn_core::ScopedEventSink { sink: ui.as_ref(), operation };
            if let Err(error) = tui_context.follow_ups.begin_operation() {
                ui.notification(error.to_string());
                restore_undelivered_messages(
                    ui.as_ref(),
                    &tui_context.follow_ups.cancel_and_drain(),
                    "follow-up",
                )?;
                ui.finish_operation(operation);
                continue;
            }
            if let Err(error) = tui_context.steering.begin_turn() {
                ui.notification(error.to_string());
                restore_undelivered_messages(
                    ui.as_ref(),
                    &tui_context.steering.finish_turn(),
                    "steering",
                )?;
                restore_undelivered_messages(
                    ui.as_ref(),
                    &tui_context.follow_ups.cancel_and_drain(),
                    "follow-up",
                )?;
                ui.finish_operation(operation);
                continue;
            }

            let mut current_prompt = prompt;
            let mut current_images = images;
            let mut current_follow_up = None;
            loop {
                let message_start = session.messages.len();
                let result = if current_follow_up.is_none()
                    && current_images.is_empty()
                    && matches!(current_prompt.as_str(), "/compact" | "/summarize")
                {
                    let request = huginn_core::ApprovalRequest {
                        id: uuid::Uuid::new_v4().to_string(),
                        action: "session.compact".into(),
                        preview: "Older history will be summarized by the model. Original messages remain in session history. No effects are replayed.".into(),
                        resource: None,
                        provenance: None,
                    };
                    match policy.approve(&request, cancel.clone()).await {
                        Ok(huginn_core::ApprovalDecision::ApproveOnce) => {
                            interruptible(
                                cancel.clone(),
                                implementation.0.compact(session, &scoped_events, cancel.clone()),
                            )
                            .await
                        }
                        Ok(_) => {
                            ui.notification("Compaction skipped.".into());
                            Ok(())
                        }
                        Err(error) => Err(error),
                    }
                } else if current_images.is_empty() {
                    interruptible(
                        cancel.clone(),
                        implementation.0.run(
                            session,
                            current_prompt.clone(),
                            policy.as_ref(),
                            &scoped_events,
                            cancel.clone(),
                        ),
                    )
                    .await
                } else {
                    interruptible(
                        cancel.clone(),
                        implementation.0.run_with_images(
                            session,
                            current_prompt.clone(),
                            current_images,
                            policy.as_ref(),
                            &scoped_events,
                            cancel.clone(),
                        ),
                    )
                    .await
                };
                current_images = Vec::new();
                ui.synchronize(session);
                if let Err(error) = &result {
                    scoped_events.emit(huginn_core::Event::Error {
                        turn: huginn_core::TurnId::UNKNOWN,
                        message: error.to_string(),
                    });
                }

                restore_undelivered_messages(
                    ui.as_ref(),
                    &tui_context.steering.finish_turn(),
                    "steering",
                )?;
                if let Err(error) = result {
                    let mut undelivered = tui_context.follow_ups.cancel_and_drain();
                    let prompt_was_persisted = session.messages[message_start..].iter().any(
                        |message| {
                            message.role == huginn_core::Role::User
                                && current_follow_up.is_some()
                                && message.content == current_prompt
                        },
                    );
                    if let Some(prompt) = current_follow_up.take() {
                        if !prompt_was_persisted {
                            undelivered.insert(0, prompt);
                        }
                    }
                    if undelivered.is_empty() {
                        let error = error.to_string();
                        ui.notification(if tui_context.ephemeral_session && session.interrupted {
                            format!("{error} — {EPHEMERAL_INTERRUPTION_NOTICE}")
                        } else {
                            error
                        });
                    } else {
                        ui.notification(format!(
                            "{error} — Undelivered follow-up restored to composer ({}){}",
                            undelivered.len(),
                            if tui_context.ephemeral_session && session.interrupted {
                                format!(" — {EPHEMERAL_INTERRUPTION_NOTICE}")
                            } else {
                                String::new()
                            }
                        ));
                    }
                    restore_undelivered_messages(ui.as_ref(), &undelivered, "follow-up")?;
                    break;
                }

                let Some(next_follow_up) = tui_context.follow_ups.next_or_close() else {
                    break;
                };
                let expanded = match prompts::expand(session, next_follow_up.clone()) {
                    Ok(prompt) => prompt,
                    Err(error) => {
                        let mut undelivered = vec![next_follow_up];
                        undelivered.extend(tui_context.follow_ups.cancel_and_drain());
                        ui.notification(error.to_string());
                        restore_undelivered_messages(ui.as_ref(), &undelivered, "follow-up")?;
                        break;
                    }
                };
                if let Err(error) = tui_context.steering.begin_turn() {
                    let mut undelivered = vec![next_follow_up];
                    undelivered.extend(tui_context.follow_ups.cancel_and_drain());
                    ui.notification(error.to_string());
                    restore_undelivered_messages(ui.as_ref(), &undelivered, "follow-up")?;
                    break;
                }
                current_prompt = expanded;
                current_follow_up = Some(next_follow_up);
            }
            ui.finish_operation(operation);
        }
        Ok(())
    }
        .await;
    // Restore the TTY before any shutdown error can be printed by the host.
    let restored = connection.finish().await;
    result?;
    restored?;
    Ok(())
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use async_trait::async_trait;
    use futures::stream::BoxStream;
    use huginn_core::{
        kernel::{Manifest, Plugin, PluginContext, SubstitutionPolicy, Supervisor},
        AgentError, AgentLoop, ApprovalDecision, ApprovalPolicy, CancellationToken, EventSink,
        ModelDelta, ModelProvider, ModelRequest, ModelService, Session,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };

    struct ConfiguredModel(bool);

    #[async_trait]
    impl ModelProvider for ConfiguredModel {
        fn is_configured(&self) -> bool {
            self.0
        }

        async fn stream(
            &self,
            _: ModelRequest,
            _: CancellationToken,
        ) -> huginn_core::Result<BoxStream<'static, huginn_core::Result<ModelDelta>>> {
            Err(AgentError::Model("readiness test does not infer".into()))
        }
    }

    struct ModelPlugin {
        id: &'static str,
        configured: bool,
    }

    #[async_trait]
    impl Plugin for ModelPlugin {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: self.id.into(),
                provides: vec![huginn_runtime::composition::model_id()],
                requires: Vec::new(),
            }
        }

        async fn activate(&mut self, ctx: &mut PluginContext) -> huginn_core::Result<()> {
            ctx.provide(
                huginn_runtime::composition::model_id(),
                ModelService(Arc::new(ConfiguredModel(self.configured))),
            )
        }
    }

    struct RecordingLoop {
        prompts: Mutex<Vec<String>>,
        compactions: AtomicUsize,
        interrupt_on_run: bool,
        fail_compaction: bool,
    }

    #[async_trait]
    impl AgentLoop for RecordingLoop {
        async fn run(
            &self,
            session: &mut Session,
            prompt: String,
            _: &dyn ApprovalPolicy,
            _: &dyn EventSink,
            _: CancellationToken,
        ) -> huginn_core::Result<()> {
            self.prompts.lock().unwrap().push(prompt);
            if self.interrupt_on_run {
                session.interrupted = true;
                Err(AgentError::Cancelled)
            } else {
                Ok(())
            }
        }

        async fn compact(
            &self,
            _: &mut Session,
            _: &dyn EventSink,
            _: CancellationToken,
        ) -> huginn_core::Result<()> {
            self.compactions.fetch_add(1, Ordering::SeqCst);
            if self.fail_compaction {
                Err(AgentError::Configuration("test compaction failure".into()))
            } else {
                Ok(())
            }
        }
    }

    struct TestPolicy;

    #[async_trait]
    impl ApprovalPolicy for TestPolicy {
        async fn approve(
            &self,
            _: &huginn_core::ApprovalRequest,
            _: CancellationToken,
        ) -> huginn_core::Result<ApprovalDecision> {
            Ok(ApprovalDecision::Reject)
        }
    }

    async fn test_model_readiness(
        configured: bool,
    ) -> (Supervisor, ServiceSlotHandle<ModelService>) {
        let service = huginn_runtime::composition::model_id();
        let mut supervisor = Supervisor::default();
        supervisor
            .register(Box::new(ModelPlugin {
                id: "test.model.prompt-loop",
                configured,
            }))
            .unwrap();
        supervisor.start().await.unwrap();
        let readiness = supervisor
            .service_slot_handle::<ModelService>(&service)
            .unwrap();
        (supervisor, readiness)
    }

    fn test_input(lines: &[&str]) -> Arc<Input> {
        Arc::new(Input::from_lines(
            lines.iter().map(|line| (*line).to_owned()),
        ))
    }

    struct FailedStdout;

    impl std::io::Write for FailedStdout {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "test stdout failure",
            ))
        }
    }

    #[tokio::test]
    async fn retained_readiness_slot_tracks_replacement_and_fails_closed() {
        let service = huginn_runtime::composition::model_id();
        let mut supervisor = Supervisor::default();
        supervisor
            .register(Box::new(ModelPlugin {
                id: "test.model.initial",
                configured: false,
            }))
            .unwrap();
        supervisor.start().await.unwrap();
        let readiness = supervisor
            .service_slot_handle::<ModelService>(&service)
            .unwrap();

        assert!(!current_model_ready(&readiness));
        supervisor
            .substitute(
                &service,
                Box::new(ModelPlugin {
                    id: "test.model.replacement",
                    configured: true,
                }),
                SubstitutionPolicy::ReportUndrained,
                std::time::Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert!(current_model_ready(&readiness));

        supervisor.remove("test.model.replacement").await.unwrap();
        assert!(!current_model_ready(&readiness));
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn prompt_loop_skips_blank_input_and_recovers_when_model_is_unconfigured() {
        let workspace = tempfile::tempdir().unwrap();
        let (mut supervisor, readiness) = test_model_readiness(false).await;
        let input = test_input(&["", "hello", "/quit"]);
        let prompt_adapter = LinePrompt::new(Some(input.clone()));
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: false,
            fail_compaction: false,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        run_prompt_loop(
            None,
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: Some(&input),
                prompt_adapter: &prompt_adapter,
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: false,
                operation_cancel: None,
            },
        )
        .await
        .unwrap();

        assert!(implementation.prompts.lock().unwrap().is_empty());
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn prompt_loop_recovers_from_template_error_and_declined_compaction() {
        let workspace = tempfile::tempdir().unwrap();
        let template_dir = workspace.path().join(".huginn/prompts");
        std::fs::create_dir_all(&template_dir).unwrap();
        std::fs::write(template_dir.join("review.md"), "Review $2").unwrap();
        let (mut supervisor, readiness) = test_model_readiness(true).await;
        let input = test_input(&[
            "/prompts:review one",
            "/compact",
            "n",
            "continue after recovery",
        ]);
        let prompt_adapter = LinePrompt::new(Some(input.clone()));
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: false,
            fail_compaction: false,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        run_prompt_loop(
            None,
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: Some(&input),
                prompt_adapter: &prompt_adapter,
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: false,
                operation_cancel: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(
            *implementation.prompts.lock().unwrap(),
            ["continue after recovery"]
        );
        assert_eq!(implementation.compactions.load(Ordering::SeqCst), 0);
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn headless_prompt_requires_a_ready_model_before_running() {
        let workspace = tempfile::tempdir().unwrap();
        let (mut supervisor, readiness) = test_model_readiness(false).await;
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: false,
            fail_compaction: false,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        let error = run_prompt_loop(
            Some("headless prompt".into()),
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: None,
                prompt_adapter: &LinePrompt::new(None),
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: false,
                operation_cancel: None,
            },
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("No model configured"));
        assert!(implementation.prompts.lock().unwrap().is_empty());
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn ephemeral_headless_interruption_keeps_the_unknown_outcome_notice_path() {
        let workspace = tempfile::tempdir().unwrap();
        let (mut supervisor, readiness) = test_model_readiness(true).await;
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: true,
            fail_compaction: false,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        let result = run_prompt_loop(
            Some("interrupt this ephemeral run".into()),
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: None,
                prompt_adapter: &LinePrompt::new(None),
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: true,
                operation_cancel: Some(CancellationToken::new()),
            },
        )
        .await;

        assert!(matches!(result, Err(error) if error.to_string().contains("cancelled")));
        assert!(session.interrupted);
        assert_eq!(
            *implementation.prompts.lock().unwrap(),
            ["interrupt this ephemeral run"]
        );
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn interactive_compaction_error_does_not_stop_later_prompts() {
        let workspace = tempfile::tempdir().unwrap();
        let (mut supervisor, readiness) = test_model_readiness(true).await;
        let input = test_input(&["/compact", "y", "continue after compact error"]);
        let prompt_adapter = LinePrompt::new(Some(input.clone()));
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: false,
            fail_compaction: true,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        run_prompt_loop(
            None,
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: Some(&input),
                prompt_adapter: &prompt_adapter,
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: false,
                operation_cancel: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(implementation.compactions.load(Ordering::SeqCst), 1);
        assert_eq!(
            *implementation.prompts.lock().unwrap(),
            ["continue after compact error"]
        );
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn ephemeral_line_mode_reports_interrupted_effects_without_saving() {
        let workspace = tempfile::tempdir().unwrap();
        let (mut supervisor, readiness) = test_model_readiness(true).await;
        let input = test_input(&["interrupt this ephemeral prompt"]);
        let prompt_adapter = LinePrompt::new(Some(input.clone()));
        let implementation = RecordingLoop {
            prompts: Mutex::new(Vec::new()),
            compactions: AtomicUsize::new(0),
            interrupt_on_run: true,
            fail_compaction: false,
        };
        let mut session = Session::new(workspace.path().to_path_buf());

        run_prompt_loop(
            None,
            PromptLoopContext {
                session: &mut session,
                implementation: &implementation,
                input: Some(&input),
                prompt_adapter: &prompt_adapter,
                policy: &TestPolicy,
                output: &Output::new(true),
                model_readiness: &readiness,
                ephemeral_session: true,
                operation_cancel: None,
            },
        )
        .await
        .unwrap();

        assert!(session.interrupted);
        assert_eq!(
            *implementation.prompts.lock().unwrap(),
            ["interrupt this ephemeral prompt"]
        );
        supervisor.shutdown().await;
    }
    #[test]
    fn finish_presentation_reports_failed_stdout_writes() {
        let output = Output::with_writer(false, FailedStdout);
        output.emit(huginn_core::Event::Text {
            step: huginn_core::StepId(1),
            text: "pending output".into(),
        });
        let error = finish_presentation(&output).unwrap_err();
        assert!(error.to_string().contains("could not write command output"));
    }
}
