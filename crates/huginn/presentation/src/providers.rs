//! Optional Providers author. The host renders forms and runs asynchronous work.
use async_trait::async_trait;
use huginn_core::{
    connections::{
        connections_id, ConnectionError, ConnectionManagement, ConnectionMaterial,
        ConnectionRecord, ConnectionSettings, ConnectionsService, SecretMode,
    },
    kernel::{Manifest, Plugin, PluginContext, ServiceId},
    providers::{
        supports_openai_reasoning_effort, AuthenticationMethod, ModelCatalog, ProviderCatalog,
        ProviderCatalogService, ProviderDescriptor, ProviderOnboarding, ProviderRegistration,
        ReasoningEffort, ToolSupport,
    },
    Result,
};
use huginn_plugin_api::v1::{
    contributions_id, CommandMetadata, CommandResult, Field, FieldKind, FormInput, OverlayKind,
    UiService, View, Workflow,
};
use std::sync::{Arc, Mutex};

pub struct ProvidersUiPlugin;

#[derive(Default)]
pub struct StandaloneOutcome {
    connection_saved: std::sync::atomic::AtomicBool,
    selected_model: Mutex<Option<String>>,
}

impl StandaloneOutcome {
    pub fn connection_saved(&self) -> bool {
        self.connection_saved
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn selected_model(&self) -> Option<String> {
        self.selected_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record_connection_saved(&self) {
        self.connection_saved
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn record_model_selected(&self, model: String) {
        *self
            .selected_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(model);
    }
}

pub struct StandaloneProvidersUiPlugin(pub Arc<StandaloneOutcome>);
#[async_trait]
impl Plugin for StandaloneProvidersUiPlugin {
    fn manifest(&self) -> Manifest {
        ProvidersUiPlugin.manifest()
    }
    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        register_ui(ctx, Some(self.0.clone()))
    }
}
#[derive(Clone)]
struct Management {
    connections: Arc<dyn ConnectionManagement>,
    catalog: Arc<dyn ProviderCatalog>,
    standalone: Option<Arc<StandaloneOutcome>>,
}

fn catalog_id() -> ServiceId {
    ServiceId::new("agent:provider-catalog", 1)
}
#[async_trait]
impl Plugin for ProvidersUiPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "builtin.providers.ui".into(),
            provides: vec![],
            requires: vec![contributions_id(), connections_id(), catalog_id()],
        }
    }
    async fn activate(&mut self, ctx: &mut PluginContext) -> Result<()> {
        register_ui(ctx, None)
    }
}
fn register_ui(ctx: &mut PluginContext, standalone: Option<Arc<StandaloneOutcome>>) -> Result<()> {
    let ui = ctx.resolve::<UiService>(&contributions_id())?.0.clone();
    let management = Management {
        standalone,
        connections: ctx
            .resolve::<ConnectionsService>(&connections_id())?
            .0
            .clone(),
        catalog: ctx
            .resolve::<ProviderCatalogService>(&catalog_id())?
            .0
            .clone(),
    };
    for (name, description) in [
        (
            "/login",
            "Search providers and connect with transient host-owned forms",
        ),
        ("/providers", "Manage connections and credential status"),
        ("/model", "Choose the model for the next turn"),
        (
            "/reasoning",
            "Configure reasoning effort for verified OpenAI API models (next turn)",
        ),
        (
            "/logout",
            "Revoke a connection; remote completion may be unknown",
        ),
    ] {
        let management = management.clone();
        ui.register_command(ctx, format!("builtin.providers.ui.{}", &name[1..]), name.into(),
                            CommandMetadata { description: description.into(), ..CommandMetadata::default() },
                            Arc::new(move |args| {
                                if !args.is_empty() {
                                    return Ok(notice("Use the host form, not command arguments. Never type credentials in commands."));
                                }
                                let management = management.clone();
                                Ok(CommandResult::Workflow(Workflow::new("Providers", "Loading…", vec![], Arc::new(move |_, _| {
                                    let management = management.clone();
                                    Box::pin(async move {
                                        if name == "/login" {
                                            management.login()
                                        } else if name == "/reasoning" {
                                            management.reasoning().await
                                        } else {
                                            management.connections(name).await
                                        }
                                    })
                                }))?.with_overlay_kind(command_surface(name))?))
                            }))?;
    }
    Ok(())
}
fn command_surface(command: &str) -> OverlayKind {
    match command {
        "/login" => OverlayKind::Login,
        "/providers" => OverlayKind::Provider,
        "/model" | "/reasoning" => OverlayKind::ModelPicker,
        "/logout" => OverlayKind::Confirm,
        _ => unreachable!("registered provider command"),
    }
}
fn notice(text: impl Into<String>) -> CommandResult {
    CommandResult::Notice(View::text(text))
}
fn failure(error: ConnectionError) -> CommandResult {
    CommandResult::Notice(View {
        title: "Connection action failed".into(),
        body: format!(
            "{error}. Reopen /providers to check actual status; durable completion may be unknown."
        ),
        is_error: true,
    })
}
/// Trailing slashes do not change the official endpoint.
fn same_endpoint(left: &str, right: Option<&str>) -> bool {
    right.is_some_and(|right| left.trim_end_matches('/') == right.trim_end_matches('/'))
}
/// One actionable reason at a time, so the user knows exactly what to change.
fn connection_problem(settings: &ConnectionSettings, discover: bool) -> Option<String> {
    use huginn_core::connections::EndpointProblem;
    if let Some(problem) = huginn_core::connections::endpoint_problem(settings) {
        return Some(
            match problem {
                EndpointProblem::Malformed => "The endpoint is not a valid URL.",
                EndpointProblem::RemoteHttp => "HTTP is only allowed for a literal loopback address such as 127.0.0.1. Use HTTPS for any other host.",
                EndpointProblem::LoopbackHttpDisabled => "Local HTTP is disabled. Set Allow HTTP on literal loopback only to Yes, then submit again.",
            }
                .into(),
        );
    }
    if !discover
        && !settings.model.is_empty()
        && !huginn_core::connections::valid_identifier(&settings.model)
    {
        return Some(
            "The model ID may only contain letters, digits and the characters - _ . : /".into(),
        );
    }
    if settings.validate().is_err() {
        return Some("The endpoint is not valid. Use HTTPS, or explicitly allow HTTP for a literal loopback address.".into());
    }
    None
}
fn form_error(body: impl Into<String>) -> CommandResult {
    CommandResult::Notice(View {
        title: "Connection error".into(),
        body: body.into(),
        is_error: true,
    })
}
fn field(id: &str, label: &str, kind: FieldKind, initial: impl Into<String>) -> Field {
    Field {
        id: id.into(),
        label: label.into(),
        kind,
        initial: initial.into(),
    }
}
fn choice(id: &str, label: &str, options: Vec<String>) -> Field {
    field(id, label, FieldKind::Choice(options), "")
}
fn provider_labels(options: &[(ProviderRegistration, ProviderDescriptor)]) -> Vec<String> {
    let mut totals = std::collections::HashMap::new();
    for (_, descriptor) in options {
        *totals
            .entry(descriptor.display_name.as_str())
            .or_insert(0_usize) += 1;
    }
    options
        .iter()
        .map(|(_, descriptor)| {
            if totals[descriptor.display_name.as_str()] > 1 {
                format!("{} ({})", descriptor.display_name, descriptor.id)
            } else {
                descriptor.display_name.clone()
            }
        })
        .collect()
}

fn index(input: &FormInput, id: &str) -> usize {
    input
        .public
        .get(id)
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX)
}
fn value(input: &mut FormInput, id: &str) -> String {
    input.public.remove(id).unwrap_or_default()
}
/// The values a submitted connection form was built from.
struct ConnectionForm {
    registration: ProviderRegistration,
    descriptor: ProviderDescriptor,
    requires_secret: bool,
    previous: Option<ConnectionRecord>,
    onboarding: ProviderOnboarding,
}

impl Management {
    fn authentication_diagnostics(&self) -> String {
        self.catalog
            .adapters()
            .into_iter()
            .map(|(_, descriptor)| {
                let available: Vec<_> = descriptor
                    .authentication
                    .iter()
                    .filter_map(|method| match method {
                        AuthenticationMethod::ApiKey => Some("API key"),
                        AuthenticationMethod::None => Some("no authentication"),
                        AuthenticationMethod::OAuth => None,
                    })
                    .collect();
                format!(
                    "{} — OAuth: unsupported in Huginn (no verified interactive local flow). Available: {}.",
                    descriptor.display_name,
                    if available.is_empty() { "none".into() } else { available.join(", ") }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn login(&self) -> Result<CommandResult> {
        let diagnostics = self.authentication_diagnostics();
        let options = self.catalog.adapters();
        if options.is_empty() {
            if !diagnostics.is_empty() {
                return Ok(notice(format!(
                    "No supported login methods.\n{diagnostics}"
                )));
            }
            return Ok(notice(
                "No provider adapters available. The Providers core still works headless.",
            ));
        }
        let labels = provider_labels(&options);
        let management = self.clone();
        Ok(CommandResult::Workflow(
            Workflow::new(
                "Connect a provider — Step 1 of 4",
                format!("Search the installed provider catalog.\n{diagnostics}"),
                vec![choice("provider", "Provider", labels)],
                Arc::new(move |input, _| {
                    let management = management.clone();
                    let selected = options.get(index(&input, "provider")).cloned();
                    Box::pin(async move {
                        let Some((registration, descriptor)) = selected else {
                            return Ok(failure(ConnectionError::InvalidConfiguration));
                        };
                        if let Err(error) = management.connections.recover().await {
                            return Ok(failure(error));
                        }
                        let records = match management.connections.list().await {
                            Ok(records) => records,
                            Err(error) => return Ok(failure(error)),
                        };
                        if management.standalone.is_none()
                            && records.iter().any(|r| r.settings.provider == descriptor.id)
                        {
                            management.existing_provider(registration, descriptor, records)
                        } else {
                            management.authentication_form(registration, descriptor)
                        }
                    })
                }),
            )?
            .searchable()
            .with_overlay_kind(OverlayKind::Login)?,
        ))
    }
    fn existing_provider(
        &self,
        registration: ProviderRegistration,
        descriptor: ProviderDescriptor,
        records: Vec<ConnectionRecord>,
    ) -> Result<CommandResult> {
        let owner = self.clone();
        let summary = records
            .iter()
            .filter(|r| r.settings.provider == descriptor.id)
            .map(|r| {
                format!(
                    "{} · {:?} · {}",
                    r.id,
                    r.mode,
                    r.settings.endpoint.as_deref().unwrap_or("default endpoint")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(CommandResult::Workflow(
            Workflow::new(
                "Provider already configured",
                format!(
                    "{}\n{summary}\nChoose explicitly; adding never overwrites a connection.",
                    descriptor.display_name
                ),
                vec![choice(
                    "action",
                    "Action",
                    vec![
                        "Manage existing connections".into(),
                        "Add another connection".into(),
                    ],
                )],
                Arc::new(move |input, _| {
                    let owner = owner.clone();
                    let registration = registration.clone();
                    let descriptor = descriptor.clone();
                    Box::pin(async move {
                        if index(&input, "action") == 0 {
                            owner.connections("/providers").await
                        } else {
                            owner.authentication_form(registration, descriptor)
                        }
                    })
                }),
            )?
            .with_overlay_kind(OverlayKind::Login)?,
        ))
    }
    fn authentication_form(
        &self,
        registration: ProviderRegistration,
        descriptor: ProviderDescriptor,
    ) -> Result<CommandResult> {
        if descriptor.id == huginn_core::siwc::SIWC_PROVIDER_ID {
            let owner = self.clone();
            return Ok(CommandResult::Workflow(
                Workflow::new(
                    "Sign in with ChatGPT (SIWC OAuth) — Consent",
                    "Opens your browser for OpenAI Sign in with ChatGPT (PKCE loopback on 127.0.0.1). Uses your ChatGPT plan over the Responses API (text-only, store: false, separate from OpenAI Platform API billing). Requires OS secure storage (Keychain / Secret Service). Single account only.",
                    vec![choice(
                        "confirm",
                        "Action",
                        vec![
                            "Continue in browser (Sign in with ChatGPT)".into(),
                            "Back to provider catalog".into(),
                        ],
                    )],
                    Arc::new(move |input, cancel| {
                        let owner = owner.clone();
                        Box::pin(async move {
                            if index(&input, "confirm") != 0 {
                                return owner.login().map(|result| match result {
                                    CommandResult::Workflow(workflow) => {
                                        CommandResult::Workflow(workflow.without_history())
                                    }
                                    other => other,
                                });
                            }
                            match owner.connections.sign_in_siwc(cancel).await {
                                Ok(_) => owner.configured_result(),
                                Err(ConnectionError::Cancelled) => {
                                    Err(huginn_core::AgentError::Cancelled)
                                }
                                Err(error) => Ok(form_error(format!(
                                    "Sign in with ChatGPT failed: {error}. Existing API-key and Ollama connections are unchanged."
                                ))),
                            }
                        })
                    }),
                )?
                .with_overlay_kind(OverlayKind::Login)?,
            ));
        }
        let authentication = self
            .catalog
            .onboarding(&registration)?
            .authentication
            .unwrap_or_else(|| descriptor.authentication.clone());
        let methods: Vec<_> = authentication
            .iter()
            .filter(|a| !matches!(a, AuthenticationMethod::OAuth))
            .cloned()
            .collect();
        if methods.is_empty() {
            return Ok(CommandResult::Workflow(Workflow::new(
                "Unsupported authentication — Step 2 of 4",
                format!("{}: OAuth: unsupported. No implemented API-key or no-authentication method is available. Esc returns; Ctrl+C cancels. No connection was created.", descriptor.display_name),
                vec![choice("action", "Action", vec!["Back to provider catalog".into()])],
                {
                    let owner = self.clone();
                    Arc::new(move |_, _| {
                        // The explicit action returns to the catalog as the first
                        // step. Without this the host would inherit the current
                        // history and stack another catalog on it.
                        let result = owner.login().map(|result| match result {
                            CommandResult::Workflow(workflow) => {
                                CommandResult::Workflow(workflow.without_history())
                            }
                            other => other,
                        });
                        Box::pin(async move { result })
                    })
                },
            )?.with_overlay_kind(OverlayKind::Login)?));
        }
        let owner = self.clone();
        Ok(CommandResult::Workflow(
            Workflow::new(
                "Authentication method — Step 2 of 4",
                format!(
                    "{}: choose authentication for this connection.",
                    descriptor.display_name
                ),
                vec![choice(
                    "authentication",
                    "Authentication",
                    methods
                        .iter()
                        .map(|a| match a {
                            AuthenticationMethod::ApiKey => "API key".into(),
                            _ => "No authentication".into(),
                        })
                        .collect(),
                )],
                Arc::new(move |input, _| {
                    let result = methods.get(index(&input, "authentication")).map_or_else(
                        || Ok(notice("Invalid authentication choice")),
                        |auth| {
                            owner.connection_form(
                                registration.clone(),
                                descriptor.clone(),
                                *auth == AuthenticationMethod::ApiKey,
                                None,
                            )
                        },
                    );
                    Box::pin(async move { result })
                }),
            )?
            .with_overlay_kind(OverlayKind::Login)?,
        ))
    }
    fn connection_form(
        &self,
        registration: ProviderRegistration,
        descriptor: ProviderDescriptor,
        requires_secret: bool,
        previous: Option<ConnectionRecord>,
    ) -> Result<CommandResult> {
        let onboarding = self.catalog.onboarding(&registration)?;
        let fields =
            Self::connection_fields(&descriptor, previous.as_ref(), &onboarding, requires_secret);
        let management = self.clone();
        let title = if previous.is_some() {
            "Update connection (rotates authorization)"
        } else {
            "Connection settings — Step 3 of 4"
        };
        Ok(CommandResult::Workflow(Workflow::new(title,
                                                 "Public settings and secrets are separate. Leave Model ID empty to discover models. Cloud uses its fixed official endpoint. Esc goes back and clears secrets; Ctrl+C cancels. After saving select with /model.", fields,
                                                 Arc::new(move |input, cancel| {
                                                     let management = management.clone();
                                                     let form = ConnectionForm {
                                                         registration: registration.clone(),
                                                         descriptor: descriptor.clone(),
                                                         requires_secret,
                                                         previous: previous.clone(),
                                                         onboarding: onboarding.clone(),
                                                     };
                                                     Box::pin(async move { management.submit_connection_form(form, input, cancel).await })
                                                 }))?.with_overlay_kind(OverlayKind::Login)?))
    }

    /// The form fields of the connection workflow, in the order the host renders them.
    fn connection_fields(
        descriptor: &ProviderDescriptor,
        previous: Option<&ConnectionRecord>,
        onboarding: &ProviderOnboarding,
        requires_secret: bool,
    ) -> Vec<Field> {
        let mut fields = vec![field(
            "endpoint",
            "Endpoint (TLS or explicitly allowed literal loopback)",
            FieldKind::Text,
            previous
                .and_then(|r| r.settings.endpoint.clone())
                .or_else(|| onboarding.default_endpoint.clone())
                .unwrap_or_default(),
        )];
        let default_model = previous
            .map(|r| r.settings.model.clone())
            .unwrap_or_default();
        if descriptor.models.is_empty() {
            fields.push(field(
                "model",
                "Model ID (optional; discover if empty)",
                FieldKind::Text,
                default_model,
            ));
        } else {
            fields.push(choice(
                "model",
                "Model",
                descriptor.models.iter().map(|m| m.id.clone()).collect(),
            ));
            fields.last_mut().unwrap().initial = descriptor
                .models
                .iter()
                .position(|m| m.id == default_model)
                .unwrap_or(0)
                .to_string();
        }
        fields.push(choice(
            "http",
            "Allow HTTP on literal loopback only",
            vec!["No".into(), "Yes, explicitly allow local HTTP".into()],
        ));
        fields.last_mut().unwrap().initial =
            usize::from(previous.is_some_and(|r| r.settings.allow_loopback_http)).to_string();
        if requires_secret {
            fields.push(choice(
                "storage",
                "Credential storage",
                vec![
                    "Secure OS store (no automatic fallback)".into(),
                    "Ephemeral — lost on restart".into(),
                ],
            ));
            fields.last_mut().unwrap().initial =
                usize::from(previous.is_some_and(|r| r.mode == SecretMode::Ephemeral)).to_string();
            fields.push(field("credential", "API key", FieldKind::Secret, ""));
        }
        fields
    }

    /// Turns the submitted connection form into a saved connection, discovering models when the
    /// form left the model empty.
    async fn submit_connection_form(
        self,
        form: ConnectionForm,
        mut input: FormInput,
        cancel: huginn_core::CancellationToken,
    ) -> Result<CommandResult> {
        let ConnectionForm {
            registration,
            descriptor,
            requires_secret,
            previous,
            onboarding,
        } = form;
        let model = if descriptor.models.is_empty() {
            value(&mut input, "model")
        } else {
            descriptor
                .models
                .get(index(&input, "model"))
                .map(|m| m.id.clone())
                .unwrap_or_default()
        };
        let allow_loopback_http = index(&input, "http") == 1;
        let mode = if requires_secret && index(&input, "storage") == 1 {
            SecretMode::Ephemeral
        } else {
            SecretMode::Secure
        };
        let endpoint = value(&mut input, "endpoint");
        if !onboarding.allow_endpoint_edit
            && !same_endpoint(&endpoint, onboarding.default_endpoint.as_deref())
        {
            return Ok(form_error(
                "This provider requires its official HTTPS endpoint. No request was sent.",
            ));
        }
        let discover = model.is_empty();
        let endpoint_opt = (!endpoint.is_empty()).then_some(endpoint);
        let model_value = if discover {
            "discovery-placeholder".into()
        } else {
            model
        };
        let reasoning_effort = previous
            .as_ref()
            .and_then(|record| record.settings.reasoning_effort)
            .filter(|_| {
                !discover
                    && supports_openai_reasoning_effort(
                        &descriptor.id,
                        endpoint_opt.as_deref(),
                        &model_value,
                    )
            });
        let settings = ConnectionSettings {
            provider: descriptor.id,
            endpoint: endpoint_opt,
            model: model_value,
            requires_secret,
            allow_loopback_http,
            reasoning_effort,
        };
        let secret = input.secrets.remove("credential");
        if requires_secret && secret.is_none() && previous.is_none() {
            return Ok(form_error("An API key is required for this connection."));
        }
        let material = ConnectionMaterial {
            origin: None,
            settings,
            secret,
        };
        if previous.is_some() && discover {
            return Ok(form_error(
                "A model ID is required when updating. Use /login to discover models for a new connection.",
            ));
        }
        // The same precise diagnosis applies to new and updated connections.
        if let Some(problem) = connection_problem(&material.settings, discover) {
            return Ok(form_error(problem));
        }
        // Updating preserves the existing credential-store semantics. Discovery is
        // for new connections; an update may reuse a key we must not resolve here.
        if (previous.is_some() || !descriptor.models.is_empty()) && !discover {
            return self
                .save_form(registration, previous.map(|r| r.id), material, mode, cancel)
                .await;
        }
        self.discover_connection_models(registration, material, discover, mode, cancel)
            .await
    }

    /// Discovers the provider's models and either saves the connection or offers the picker.
    async fn discover_connection_models(
        self,
        registration: ProviderRegistration,
        material: ConnectionMaterial,
        discover: bool,
        mode: SecretMode,
        cancel: huginn_core::CancellationToken,
    ) -> Result<CommandResult> {
        match self
            .catalog
            .discover_models(&registration, &material, cancel.clone())
            .await
        {
            Ok(ModelCatalog::Available(models)) if models.is_empty() => Ok(form_error(
                "No models available. Install a local model or check the Cloud account, then submit again.",
            )),
            Ok(ModelCatalog::Available(models)) if !discover => {
                if !models.iter().any(|m| m.id == material.settings.model) {
                    return Ok(form_error(
                        "Model is not available from this provider. Leave Model ID empty to discover models.",
                    ));
                }
                self.save_form(registration, None, material, mode, cancel)
                    .await
            }
            Ok(ModelCatalog::Available(models)) => {
                let labels: Vec<_> = models.into_iter().map(|m| m.id).collect();
                if labels.len() > 256 {
                    return Ok(form_error("Too many models for the picker. Enter a model ID."));
                }
                let pending = Arc::new(Mutex::new(Some(material)));
                Ok(CommandResult::Workflow(Workflow::new(
                    "Connection model",
                    "Choose a discovered model. After saving, use /model to select it for chat.",
                    vec![choice("model", "Model", labels.clone())],
                    Arc::new(move |input, cancel| {
                        let material = pending.lock().ok().and_then(|mut p| p.take());
                        let selected = labels.get(index(&input, "model")).cloned();
                        let management = self.clone();
                        let registration = registration.clone();
                        Box::pin(async move {
                            let (Some(mut material), Some(model)) = (material, selected) else {
                                return Ok(form_error("This connection was not saved and its API key was already used. Reopen /login and enter the API key again."));
                            };
                            material.settings.model = model;
                            management.save_form(registration, None, material, mode, cancel).await
                        })
                    }),
                )?
                    .with_overlay_kind(OverlayKind::ModelPicker)?))
            }
            Ok(ModelCatalog::Unsupported) if !discover => {
                self.save_form(registration, None, material, mode, cancel)
                    .await
            }
            Ok(ModelCatalog::Unsupported) => {
                Ok(form_error("Model discovery is unsupported. Enter a model ID manually."))
            }
            Ok(ModelCatalog::Unavailable) => Ok(form_error(
                "Cannot reach the provider or authenticate. Check the endpoint, service and API key, then submit again.",
            )),
            Ok(ModelCatalog::Invalid) | Err(_) => Ok(form_error(
                "Provider discovery failed. Check the provider configuration and reopen /login.",
            )),
        }
    }

    async fn save_form(
        &self,
        registration: ProviderRegistration,
        previous: Option<uuid::Uuid>,
        material: ConnectionMaterial,
        mode: SecretMode,
        cancel: huginn_core::CancellationToken,
    ) -> Result<CommandResult> {
        if cancel.is_cancelled()
            || !self
                .catalog
                .adapters()
                .iter()
                .any(|(r, _)| r == &registration)
        {
            return Ok(notice("Provider is no longer available. Reopen /login."));
        }
        match self
            .connections
            .save(previous, material.settings, material.secret, mode)
            .await
        {
            Ok(_) => self.configured_result(),
            Err(error) => Ok(form_error(format!(
                "Could not save the connection: {error}. Reopen /providers to check actual status; durable completion may be unknown."
            ))),
        }
    }
    fn configured_result(&self) -> Result<CommandResult> {
        if let Some(standalone) = &self.standalone {
            standalone.record_connection_saved();
        }
        let owner = self.clone();
        Ok(CommandResult::Workflow(Workflow::new(
            "Connection configured — Step 4 of 4",
            "Local configuration stored. Remote authorization and model discovery have not been verified. The active model is unchanged.",
            vec![choice("action", "Next", vec!["Select model (/model)".into(), "Manage connections".into(), "Close".into()])],
            Arc::new(move |input, _| {
                let owner = owner.clone();
                Box::pin(async move {
                    match index(&input, "action") {
                        0 => owner.connections("/model").await,
                        1 => owner.connections("/providers").await,
                        _ => Ok(CommandResult::Dismiss),
                    }
                })
            }),
        )?.without_history().with_overlay_kind(OverlayKind::Login)?))
    }
    async fn connections(&self, command: &'static str) -> Result<CommandResult> {
        if let Err(error) = self.connections.recover().await {
            return Ok(failure(error));
        }
        let records = match self.connections.list().await {
            Ok(records) => records,
            Err(error) => return Ok(failure(error)),
        };
        if records.is_empty() {
            return Ok(notice(format!(
                "No connections. Use /login to connect a provider, then /model.{}",
                if command == "/providers" {
                    format!("\n{}", self.authentication_diagnostics())
                } else {
                    String::new()
                }
            )));
        }
        if records.len() > 256 {
            return Ok(notice(
                "Too many connections for this UI; manage connections headless.",
            ));
        }
        let mut labels = Vec::new();
        for record in &records {
            let status = match self.connections.status(record.id).await {
                Ok(()) => "credentials ready (remote availability not checked)".into(),
                Err(error) => error.to_string(),
            };
            let reasoning = record
                .settings
                .reasoning_effort
                .map(|effort| format!(" · reasoning:{effort}"))
                .unwrap_or_default();
            labels.push(format!(
                "{} · {} · {}{reasoning} · {:?} · {status}",
                record.id, record.settings.provider, record.settings.model, record.mode
            ));
        }
        let mut fields = vec![choice("connection", "Connection", labels)];
        if command == "/providers" {
            fields.push(choice(
                "action",
                "Action",
                vec![
                    "Select model for next turn".into(),
                    "Update settings/credentials".into(),
                    "Disconnect".into(),
                ],
            ));
        }
        if command == "/logout" {
            fields.push(choice(
                "confirm",
                "Confirm revocation",
                vec![
                    "Keep connection".into(),
                    "Disconnect and revoke locally".into(),
                ],
            ));
        }
        let management = self.clone();
        let diagnostics = if command == "/providers" {
            format!("\n{}", self.authentication_diagnostics())
        } else {
            String::new()
        };
        Ok(CommandResult::Workflow(Workflow::new("Providers", format!("Selection affects the NEXT turn, not the model pinned in an active turn. Revocation blocks subsequent inference even in that turn. Local cancellation does not prove remote revocation.{diagnostics}"), fields,
                                                 Arc::new(move |input, cancel| {
                                                     let management = management.clone();
                                                     let record = records.get(index(&input, "connection")).cloned();
                                                     Box::pin(async move {
                                                         let Some(record) = record else { return Ok(failure(ConnectionError::InvalidSelection)); };
                                                         if command == "/logout" {
                                                             if index(&input, "confirm") != 1 { return Ok(notice("Connection kept.")); }
                                                             return Ok(match management.connections.revoke_with_report(record.id, cancel).await {
                                                                 Ok(report) => notice(report),
                                                                 Err(error) => failure(error),
                                                             });
                                                         }
                                                         if command == "/providers" {
                                                             match index(&input, "action") {
                                                                 1 => {
                                                                     let Some((registration, descriptor)) = management.catalog.adapters().into_iter().find(|(_, d)| d.id == record.settings.provider) else { return Ok(failure(ConnectionError::AdapterUnavailable)); };
                                                                     return management.connection_form(registration, descriptor, record.settings.requires_secret, Some(record));
                                                                 }
                                                                 2 => return management.revoke_form(record),
                                                                 _ => {}
                                                             }
                                                         }
                                                         if command == "/reasoning" {
                                                             return management.reasoning_form(record);
                                                         }
                                                         management.model_form(record, cancel).await
                                                     })
                                                 }))?.with_overlay_kind(command_surface(command))?))
    }
    fn revoke_form(&self, record: ConnectionRecord) -> Result<CommandResult> {
        let management = self.clone();
        Ok(CommandResult::Workflow(Workflow::new("Disconnect", "Revoke local authorization and delete stored credentials. This does not revoke a remote API key.",
                                                 vec![choice("confirm", "Confirm", vec!["Keep connection".into(), "Disconnect".into()])], Arc::new(move |input, _| {
                let management = management.clone();
                let id = record.id;
                Box::pin(async move {
                    if index(&input, "confirm") != 1 { return Ok(notice("Connection kept.")); }
                    Ok(match management.connections.revoke_with_report(id, huginn_core::CancellationToken::new()).await {
                        Ok(report) => notice(report),
                        Err(error) => failure(error)
                    })
                })
            }))?.with_overlay_kind(OverlayKind::Confirm)?))
    }
    async fn model_form(
        &self,
        record: ConnectionRecord,
        cancel: huginn_core::CancellationToken,
    ) -> Result<CommandResult> {
        let Some((registration, descriptor)) = self
            .catalog
            .adapters()
            .into_iter()
            .find(|(_, d)| d.id == record.settings.provider)
        else {
            return Ok(failure(ConnectionError::AdapterUnavailable));
        };
        if !descriptor.models.is_empty() {
            let labels: Vec<String> = descriptor
                .models
                .iter()
                .filter(|model| model.supports_tools)
                .map(|model| model.id.clone())
                .collect();
            if labels.is_empty() {
                return Ok(form_error(
                    "No models compatible with tool calling are available. Current selection unchanged.",
                ));
            }
            return self.searchable_model_picker(record, labels);
        }
        match self.connections.discover_models(record.id, cancel).await {
            Ok(ModelCatalog::Available(models)) if models.is_empty() => Ok(form_error(
                "No models available for this connection. Install a model or check the provider account. Current selection unchanged.",
            )),
            Ok(ModelCatalog::Available(models)) => {
                if models.len() > huginn_core::providers::MAX_DISCOVERED_MODELS {
                    return Ok(form_error(
                        "Provider returned more models than the supported catalog limit. Current selection unchanged.",
                    ));
                }
                let labels: Vec<String> = models
                    .into_iter()
                    .filter(|model| model.tools != ToolSupport::Unsupported)
                    .map(|model| model.id)
                    .collect();
                if labels.is_empty() {
                    return Ok(form_error(
                        "No models compatible with tool calling are available. Current selection unchanged.",
                    ));
                }
                self.searchable_model_picker(record, labels)
            }
            Ok(ModelCatalog::Unsupported) => {
                let allow_manual = self
                    .catalog
                    .onboarding(&registration)
                    .map(|onboarding| onboarding.allow_manual_model_when_unsupported)
                    .unwrap_or(false);
                if allow_manual {
                    self.manual_model_form(record)
                } else {
                    Ok(form_error(
                        "Model discovery is unsupported by this provider. Current selection unchanged.",
                    ))
                }
            }
            Ok(ModelCatalog::Unavailable) => Ok(form_error(
                "Cannot reach the provider or authenticate for model discovery. Check the endpoint, service, and credentials. Current selection unchanged.",
            )),
            Ok(ModelCatalog::Invalid) => Ok(form_error(
                "Provider returned an invalid model catalog. Current selection unchanged.",
            )),
            Err(ConnectionError::Cancelled) => Err(huginn_core::AgentError::Cancelled),
            Err(error) => Ok(failure(error)),
        }
    }
    fn searchable_model_picker(
        &self,
        record: ConnectionRecord,
        labels: Vec<String>,
    ) -> Result<CommandResult> {
        let mut model_field = choice("model", "Model", labels.clone());
        model_field.initial = labels
            .iter()
            .position(|model| model == &record.settings.model)
            .unwrap_or(0)
            .to_string();
        let management = self.clone();
        let id = record.id;
        Ok(CommandResult::Workflow(
            Workflow::new_searchable(
                "Next-turn model",
                "Search and select a model for the NEXT turn. The current turn keeps its pinned connection/model. Esc goes back; Ctrl+C cancels.",
                vec![model_field],
                Arc::new(move |input, _| {
                    let management = management.clone();
                    let selected = labels.get(index(&input, "model")).cloned();
                    Box::pin(async move {
                        let Some(model) = selected else {
                            return Ok(failure(ConnectionError::InvalidSelection));
                        };
                        Ok(match management.connections.select_model(id, model.clone()).await {
                            Ok(_) => {
                                if let Some(standalone) = &management.standalone {
                                    standalone.record_model_selected(model);
                                }
                                notice(
                                    "Model selected for the NEXT turn. An active turn keeps its pinned model; no restart needed.",
                                )
                            }
                            Err(error) => failure(error),
                        })
                    })
                }),
            )?
            .with_overlay_kind(OverlayKind::ModelPicker)?,
        ))
    }
    async fn reasoning(&self) -> Result<CommandResult> {
        if let Err(error) = self.connections.recover().await {
            return Ok(failure(error));
        }
        let records = match self.connections.list().await {
            Ok(records) => records,
            Err(error) => return Ok(failure(error)),
        };
        if records.is_empty() {
            return Ok(notice(
                "No connections. Use /login to connect a provider, then /model.",
            ));
        }
        let selected_id = self
            .connections
            .subscribe()
            .borrow()
            .selection
            .as_ref()
            .and_then(|selection| uuid::Uuid::parse_str(&selection.connection).ok());
        if let Some(record) = selected_id.and_then(|id| records.iter().find(|r| r.id == id)) {
            return self.reasoning_form(record.clone());
        }
        if records.len() == 1 {
            return self.reasoning_form(records[0].clone());
        }
        self.connections("/reasoning").await
    }
    fn reasoning_form(&self, record: ConnectionRecord) -> Result<CommandResult> {
        if !supports_openai_reasoning_effort(
            &record.settings.provider,
            record.settings.endpoint.as_deref(),
            &record.settings.model,
        ) {
            return Ok(form_error(format!(
                "Reasoning effort is not supported or verified for {}/{}. Unavailable options are not offered; current selection unchanged.",
                record.settings.provider, record.settings.model
            )));
        }
        let options = vec![
            "Off (provider default)".into(),
            "Low".into(),
            "Medium".into(),
            "High".into(),
        ];
        let mut effort_field = choice("effort", "Reasoning effort", options);
        effort_field.initial = match record.settings.reasoning_effort {
            None => "0",
            Some(ReasoningEffort::Low) => "1",
            Some(ReasoningEffort::Medium) => "2",
            Some(ReasoningEffort::High) => "3",
        }
        .into();
        let management = self.clone();
        let id = record.id;
        let model = record.settings.model;
        Ok(CommandResult::Workflow(
            Workflow::new(
                "Next-turn reasoning effort",
                format!(
                    "Configure reasoning effort for {model}. Changes apply to the NEXT turn; an active turn keeps its pinned setting."
                ),
                vec![effort_field],
                Arc::new(move |input, _| {
                    let management = management.clone();
                    let effort = match index(&input, "effort") {
                        0 => Ok(None),
                        1 => Ok(Some(ReasoningEffort::Low)),
                        2 => Ok(Some(ReasoningEffort::Medium)),
                        3 => Ok(Some(ReasoningEffort::High)),
                        _ => Err(ConnectionError::InvalidSelection),
                    };
                    Box::pin(async move {
                        let effort = match effort {
                            Ok(effort) => effort,
                            Err(error) => return Ok(failure(error)),
                        };
                        Ok(
                            match management.connections.select_reasoning_effort(id, effort).await {
                                Ok(_) => match effort {
                                    Some(level) => notice(format!(
                                        "Reasoning effort set to {level} for the NEXT turn. An active turn keeps its pinned setting."
                                    )),
                                    None => notice(
                                        "Reasoning effort set to off (provider default) for the NEXT turn. An active turn keeps its pinned setting.",
                                    ),
                                },
                                Err(error) => failure(error),
                            },
                        )
                    })
                }),
            )?
            .with_overlay_kind(OverlayKind::ModelPicker)?,
        ))
    }
    fn manual_model_form(&self, record: ConnectionRecord) -> Result<CommandResult> {
        let model_field = field(
            "model",
            "Model ID (manual; discovery unsupported)",
            FieldKind::Text,
            record.settings.model.clone(),
        );
        let management = self.clone();
        let id = record.id;
        Ok(CommandResult::Workflow(
            Workflow::new(
                "Next-turn model (manual entry)",
                "Model discovery is unsupported by this Custom endpoint. Enter a model ID for the NEXT turn. The current turn keeps its pinned connection/model.",
                vec![model_field],
                Arc::new(move |mut input, _| {
                    let management = management.clone();
                    Box::pin(async move {
                        let model = value(&mut input, "model");
                        Ok(match management.connections.select_model(id, model.clone()).await {
                            Ok(_) => {
                                if let Some(standalone) = &management.standalone {
                                    standalone.record_model_selected(model);
                                }
                                notice(
                                    "Model selected for the NEXT turn. An active turn keeps its pinned model; no restart needed.",
                                )
                            }
                            Err(error) => failure(error),
                        })
                    })
                }),
            )?
            .with_overlay_kind(OverlayKind::ModelPicker)?,
        ))
    }
}
