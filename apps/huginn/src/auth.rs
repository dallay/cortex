//! Standalone connection composition: no session store, model, tools, or chat loop.
use anyhow::Context;
use huginn::config::Config;
use huginn_application::{
    connections::{ConnectionAccess, ConnectionManager, ConnectionsPlugin},
    providers::{catalog_id, providers_id, ProvidersPlugin},
};
use huginn_core::{
    kernel::Supervisor,
    providers::{ProviderCatalogService, ProvidersService},
};
use huginn_runtime::connections::{HostSecrets, SqliteConnections};
use std::{io::IsTerminal, sync::Arc};

pub fn require_interactive(json: bool, line_mode: bool, subcommand: &str) -> anyhow::Result<()> {
    let action = match subcommand {
        "model" => "Model selection",
        _ => "Provider login",
    };
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal() && !json && !line_mode,
        "{action} requires an interactive terminal. Run `huginn auth {subcommand}` directly in a terminal without --json, --line-mode, or input/output redirection. Credentials cannot be supplied as arguments or piped input."
    );
    Ok(())
}

async fn run_standalone(
    config: Config,
    workspace: Option<std::path::PathBuf>,
    command_name: &str,
    require_connections: bool,
) -> anyhow::Result<Arc<huginn_presentation::providers::StandaloneOutcome>> {
    let access = ConnectionAccess::new(Arc::new(HostSecrets::default()));
    let mut supervisor = Supervisor::default();
    let result = async {
        supervisor.register(Box::new(ProvidersPlugin::with_credentials(access.clone())))?;
        supervisor.register(Box::new(huginn_runtime::providers::OllamaLocalPlugin { timeout_secs: config.timeout_secs }))?;
        supervisor.register(Box::new(huginn_runtime::providers::OllamaCloudPlugin { timeout_secs: config.timeout_secs }))?;
        supervisor.register(Box::new(huginn_runtime::providers::CustomProviderPlugin { timeout_secs: config.timeout_secs }))?;
        supervisor.start().await?;
        let providers = supervisor.resolve::<ProvidersService>(&providers_id())?;
        let catalog = supervisor.resolve::<ProviderCatalogService>(&catalog_id())?;
        let store = Arc::new(SqliteConnections::open(
            &config.db.with_extension("providers.db"),
        ).context("opening secure connection storage")?);
        let manager = Arc::new(ConnectionManager::open(store, access, providers.0.clone(), catalog.0.clone()).await?);
        if require_connections {
            manager.recover().await?;
            anyhow::ensure!(
                !manager.list().await?.is_empty(),
                "No provider connections configured. Run `huginn auth login` first to connect a provider."
            );
        }
        supervisor.register(Box::new(ConnectionsPlugin(manager.clone())))?;
        supervisor.start().await?;
        let outcome = Arc::new(huginn_presentation::providers::StandaloneOutcome::default());
        supervisor.register(Box::new(huginn_presentation::ContributionsPlugin))?;
        supervisor.register(Box::new(huginn_presentation::providers::StandaloneProvidersUiPlugin(outcome.clone())))?;
        supervisor.start().await?;
        let contributions = supervisor.resolve::<huginn_presentation::ProviderUiService>(&huginn_presentation::contributions_id())?;
        huginn_presentation::run_standalone_workflow(
            contributions.0.clone(),
            command_name,
            workspace.unwrap_or(std::env::current_dir()?),
        )
        .await?;
        Ok(outcome)
    }.await;
    supervisor.shutdown().await;
    result
}

pub async fn login(config: Config, workspace: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let outcome = run_standalone(config, workspace, "/login", false).await?;
    match (outcome.connection_saved(), outcome.selected_model()) {
        (true, Some(model)) => {
            println!("Connection configured locally and model `{model}` selected.\nHuginn is ready for prompts.");
            Ok(())
        }
        (true, None) => {
            println!("Connection configured locally.\nNext: run `huginn auth model` (or `/model` in chat) to select a model.");
            Ok(())
        }
        (false, _) => {
            anyhow::bail!("Provider login cancelled. No successful save was confirmed; if a write was pending, check connection status on the next startup.")
        }
    }
}

pub async fn model(config: Config, workspace: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let outcome = run_standalone(config, workspace, "/model", true).await?;
    if let Some(model) = outcome.selected_model() {
        println!("Active model set to `{model}`.\nHuginn is ready for prompts.");
        Ok(())
    } else {
        anyhow::bail!("Model selection cancelled. Active model unchanged.")
    }
}
