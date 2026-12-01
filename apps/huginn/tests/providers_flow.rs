//! Composed boundary tests: real UI/management/SQLite/router/adapters, local HTTP
//! and credential doubles only. Not native keychain or installed Ollama acceptance.
use async_trait::async_trait;
use axum::{
    extract::{Path, Request},
    http::HeaderMap,
    middleware::{self, Next},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use huginn_application::{
    composition::model_id,
    connections::{ConnectionAccess, ConnectionManager, ConnectionsPlugin},
    providers::{catalog_id, providers_id, ProvidersPlugin},
};
use huginn_core::{
    connections::*,
    kernel::{Manifest, Plugin, PluginContext, Supervisor},
    providers::*,
    CancellationToken, Message, ModelDelta, ModelProvider, ModelRequest, ModelService, Role,
    Session, SessionStore,
};
use huginn_plugin_api::v1::{contributions_id, Contributions, UiService};
use huginn_presentation::{providers::ProvidersUiPlugin, state::Ui};
use huginn_runtime::{
    connections::SqliteConnections,
    providers::{CustomProviderPlugin, OllamaCloudPlugin, OllamaLocalPlugin},
    sessions::SqliteSessions,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[path = "support/session_storage.rs"]
mod session_storage;

const A: &str = "d674-connection-a-secret-never-public";
const B: &str = "d674-connection-b-secret-never-public";

struct Secrets {
    mode: SecretMode,
    values: Mutex<BTreeMap<SecretReference, String>>,
    locked: AtomicBool,
    read_errors: Mutex<BTreeMap<SecretReference, ConnectionError>>,
    fail_write: AtomicBool,
    suspend_write: AtomicBool,
    write_entered: tokio::sync::Notify,
    write_release: tokio::sync::Notify,
}
impl Secrets {
    fn new(mode: SecretMode) -> Arc<Self> {
        Arc::new(Self {
            mode,
            values: Mutex::new(BTreeMap::new()),
            locked: AtomicBool::new(false),
            read_errors: Mutex::new(BTreeMap::new()),
            fail_write: AtomicBool::new(false),
            suspend_write: AtomicBool::new(false),
            write_entered: tokio::sync::Notify::new(),
            write_release: tokio::sync::Notify::new(),
        })
    }
    fn ready(&self) -> ConnectionResult<()> {
        if self.locked.load(Ordering::SeqCst) {
            Err(ConnectionError::Locked)
        } else {
            Ok(())
        }
    }
}
#[async_trait]
impl SecretStore for Secrets {
    fn mode(&self) -> SecretMode {
        self.mode
    }
    async fn read(&self, reference: &SecretReference) -> ConnectionResult<Secret> {
        self.ready()?;
        if let Some(error) = self.read_errors.lock().unwrap().get(reference) {
            return Err(*error);
        }
        Secret::new(
            self.values
                .lock()
                .unwrap()
                .get(reference)
                .cloned()
                .ok_or(ConnectionError::MissingSecret)?,
        )
    }
    async fn write(&self, reference: &SecretReference, secret: &Secret) -> ConnectionResult<()> {
        self.ready()?;
        self.values
            .lock()
            .unwrap()
            .insert(reference.clone(), secret.expose().into());
        if self.suspend_write.swap(false, Ordering::SeqCst) {
            self.write_entered.notify_one();
            self.write_release.notified().await;
        }
        // Fail after the side effect, exercising durable intent cleanup.
        if self.fail_write.swap(false, Ordering::SeqCst) {
            Err(ConnectionError::SecretStore)
        } else {
            Ok(())
        }
    }
    async fn delete(&self, reference: &SecretReference) -> ConnectionResult<()> {
        self.ready()?;
        self.values.lock().unwrap().remove(reference);
        Ok(())
    }
}

// Route explicit modes to independent injected backends, just like the host.
// Restart can lose the ephemeral backend while a competing secure key stays usable.
struct RoutedSecrets {
    secure: Arc<Secrets>,
    ephemeral: Arc<Secrets>,
}
impl RoutedSecrets {
    fn backend(&self, mode: SecretMode) -> &Secrets {
        match mode {
            SecretMode::Secure => &self.secure,
            SecretMode::Ephemeral => &self.ephemeral,
        }
    }
}
#[async_trait]
impl SecretStore for RoutedSecrets {
    fn mode(&self) -> SecretMode {
        SecretMode::Secure
    }
    async fn read(&self, reference: &SecretReference) -> ConnectionResult<Secret> {
        self.secure.read(reference).await
    }
    async fn write(&self, reference: &SecretReference, secret: &Secret) -> ConnectionResult<()> {
        self.secure.write(reference, secret).await
    }
    async fn delete(&self, reference: &SecretReference) -> ConnectionResult<()> {
        self.secure.delete(reference).await
    }
    async fn read_mode(
        &self,
        mode: SecretMode,
        reference: &SecretReference,
    ) -> ConnectionResult<Secret> {
        self.backend(mode).read(reference).await
    }
    async fn write_mode(
        &self,
        mode: SecretMode,
        reference: &SecretReference,
        secret: &Secret,
    ) -> ConnectionResult<()> {
        self.backend(mode).write(reference, secret).await
    }
    async fn delete_mode(
        &self,
        mode: SecretMode,
        reference: &SecretReference,
    ) -> ConnectionResult<()> {
        self.backend(mode).delete(reference).await
    }
}

struct UiHost(Arc<Contributions>);
#[async_trait]
impl Plugin for UiHost {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "test.ui-host".into(),
            provides: vec![contributions_id()],
            requires: vec![],
        }
    }
    async fn activate(&mut self, ctx: &mut PluginContext) -> huginn_core::Result<()> {
        ctx.provide(contributions_id(), UiService(self.0.clone()))
    }
}
struct Harness {
    supervisor: Supervisor,
    ui: Arc<Ui>,
    manager: Arc<ConnectionManager>,
    model: Arc<ModelService>,
    store: Arc<SqliteConnections>,
    session: Session,
}
async fn open(root: &std::path::Path, secrets: Arc<dyn SecretStore>) -> Harness {
    let store = Arc::new(SqliteConnections::open(&root.join("providers.db")).unwrap());
    let access = ConnectionAccess::new(secrets);
    let contributions = Arc::new(Contributions::default());
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(access.clone())))
        .unwrap();
    supervisor
        .register(Box::new(OllamaLocalPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor
        .register(Box::new(OllamaCloudPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor
        .register(Box::new(CustomProviderPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor
        .register(Box::new(UiHost(contributions.clone())))
        .unwrap();
    supervisor.start().await.unwrap();
    let providers = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap();
    let model = supervisor.resolve::<ModelService>(&model_id()).unwrap();
    let manager = Arc::new(
        ConnectionManager::open(
            store.clone(),
            access,
            providers.0.clone(),
            catalog.0.clone(),
        )
        .await
        .unwrap(),
    );
    supervisor
        .register(Box::new(ConnectionsPlugin(manager.clone())))
        .unwrap();
    supervisor.register(Box::new(ProvidersUiPlugin)).unwrap();
    supervisor.start().await.unwrap();
    let session = Session::new(root.into());
    let ui = Ui::new(
        &session,
        contributions,
        CancellationToken::new(),
        Arc::new(huginn_presentation::settings::UiConfig::defaults()),
        Arc::new(|_: &huginn_presentation::settings::UiConfig| Ok(())),
    )
    .0;
    Harness {
        supervisor,
        ui,
        manager,
        model,
        store,
        session,
    }
}

#[derive(Debug)]
struct Call {
    connection: String,
    authorization: Option<String>,
    body: Value,
}
#[derive(Debug)]
struct Inbound {
    method: String,
    path: String,
    authorization: Option<Vec<u8>>,
}
struct Service {
    endpoint: String,
    calls: Arc<Mutex<Vec<Call>>>,
    inbound: Arc<Mutex<Vec<Inbound>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn service() -> Service {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let capture = calls.clone();
    let inbound = Arc::new(Mutex::new(Vec::new()));
    let all_requests = inbound.clone();
    let router = Router::new()
        .route("/{connection}/v1/models", get(|| async { Json(json!({"data":[{"id":"alpha"},{"id":"beta"}]})) }))
        .route("/{connection}/v1/chat/completions", post(move |Path(connection): Path<String>, headers: HeaderMap, Json(body): Json<Value>| {
            let capture = capture.clone();
            async move {
                capture.lock().unwrap().push(Call { connection: connection.clone(), authorization: headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned), body });
                ([("content-type", "text/event-stream")], format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"answer-{connection}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"))
            }
        }))
        // This outer layer records before route extraction/header validation,
        // including catalog requests, unmatched paths, and absent/invalid auth.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            let all_requests = all_requests.clone();
            async move {
                all_requests.lock().unwrap().push(Inbound {
                    method: request.method().to_string(),
                    path: request.uri().path().into(),
                    authorization: request.headers().get("authorization").map(|v| v.as_bytes().to_vec()),
                });
                next.run(request).await
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Service {
        endpoint,
        calls,
        inbound,
        task,
    }
}

#[tokio::test]
async fn recorder_sees_catalog_unmatched_and_rejected_requests_without_authorization() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let service = service().await;
    for (method, path, body) in [
        ("GET", "/a/v1/models", ""),
        ("GET", "/unmatched", ""),
        ("POST", "/a/v1/chat/completions", "not-json"),
        ("POST", "/a/v1/chat/completions", "{}"),
    ] {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut stream = tokio::net::TcpStream::connect(service.endpoint.trim_start_matches("http://")).await.unwrap();
            stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            assert!(!response.is_empty());
        }).await.unwrap();
    }
    let inbound = service.inbound.lock().unwrap();
    assert_eq!(
        inbound
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("GET", "/a/v1/models"),
            ("GET", "/unmatched"),
            ("POST", "/a/v1/chat/completions"),
            ("POST", "/a/v1/chat/completions"),
        ]
    );
    assert!(inbound.iter().all(|r| r.authorization.is_none()));
    drop(inbound);
    let calls = service.calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        1,
        "invalid JSON must still be visible in the outer recorder"
    );
    assert!(calls[0].authorization.is_none());
    drop(calls);
}
async fn settle(ui: &Ui) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            ui.refresh_contributions();
            if !ui.lock().workflow().is_some_and(|w| w.is_pending()) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("UI action did not settle");
}
async fn command(ui: &Ui, name: &str) {
    assert!(ui.dispatch_command(name));
    settle(ui).await;
}
async fn submit(ui: &Ui) {
    assert!(ui.submit_workflow());
    settle(ui).await;
}
fn replace(ui: &Ui, old: &str, new: &str) {
    let mut state = ui.lock();
    let form = state.workflow_mut().unwrap();
    for _ in old.chars() {
        form.backspace();
    }
    form.insert(new);
    drop(state);
}
async fn login_form(h: &Harness, endpoint: &str, secret: &str, mode: SecretMode) {
    command(&h.ui, "/login").await;
    let catalog = h
        .supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap();
    let index = catalog
        .0
        .adapters()
        .into_iter()
        .position(|(_, d)| d.id == "openai")
        .unwrap();
    for _ in 0..index {
        h.ui.lock().workflow_mut().unwrap().choice(true);
    }
    submit(&h.ui).await;
    if h.ui.lock().workflow().unwrap().snapshot().0 == "Provider already configured" {
        h.ui.lock().workflow_mut().unwrap().choice(true);
        submit(&h.ui).await;
    }
    h.ui.lock().workflow_mut().unwrap().choice(true); // API key within Custom
    submit(&h.ui).await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        form.insert(endpoint);
        form.navigate(true);
        form.insert("alpha");
        form.navigate(true);
        form.choice(true); // explicit loopback HTTP
        form.navigate(true);
        if mode == SecretMode::Ephemeral {
            form.choice(true);
        }
        form.navigate(true);
        form.insert(secret);
        assert_public(&format!("{:?}", form.snapshot()));
        drop(state);
    }
}
async fn login(h: &Harness, endpoint: &str, secret: &str, mode: SecretMode) -> Option<uuid::Uuid> {
    let before = h.manager.list().await.unwrap();
    login_form(h, endpoint, secret, mode).await;
    submit(&h.ui).await;
    h.manager
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|r| !before.iter().any(|b| b.id == r.id))
        .map(|r| r.id)
}
async fn select(h: &Harness, id: uuid::Uuid, model: &str) {
    let records = h.manager.list().await.unwrap();
    let index = records.iter().position(|r| r.id == id).unwrap();
    command(&h.ui, "/model").await;
    for _ in 0..index {
        h.ui.lock().workflow_mut().unwrap().choice(true);
    }
    submit(&h.ui).await;
    replace(&h.ui, &records[index].settings.model, model);
    submit(&h.ui).await;
}
async fn logout(h: &Harness, id: uuid::Uuid) {
    let index = h
        .manager
        .list()
        .await
        .unwrap()
        .iter()
        .position(|r| r.id == id)
        .unwrap();
    command(&h.ui, "/logout").await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        for _ in 0..index {
            form.choice(true);
        }
        form.navigate(true);
        form.choice(true);
        drop(state);
    }
    submit(&h.ui).await;
}
fn request() -> ModelRequest {
    ModelRequest {
        messages: vec![Message::text(Role::User, "hello")],
        tools: vec![],
        max_tokens: 32,
    }
}
async fn answer(model: &dyn ModelProvider) -> huginn_core::Result<String> {
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut stream = model.stream(request(), CancellationToken::new()).await?;
        let mut text = String::new();
        let mut finished = false;
        while let Some(delta) = stream.next().await {
            match delta? {
                ModelDelta::Text(value) => text.push_str(&value),
                ModelDelta::Finished => finished = true,
                _ => {}
            }
        }
        assert!(finished);
        Ok(text)
    })
    .await
    .expect("inference did not settle")
}
async fn assert_blocked(model: &dyn ModelProvider, service: &Service) {
    let count = service.inbound.lock().unwrap().len();
    assert!(answer(model).await.is_err());
    assert_eq!(
        service.inbound.lock().unwrap().len(),
        count,
        "blocked inference must not send any HTTP request"
    );
}
fn assert_public(value: &str) {
    for secret in [A, B] {
        assert!(!value.contains(secret), "secret leaked to public surface");
    }
}
async fn assert_surfaces(h: &Harness, root: &std::path::Path) {
    {
        let state = h.ui.lock();
        assert_public(&format!(
            "{:?}{:?}{:?}{:?}{}",
            state.conversation,
            state.events,
            state.tail,
            state.editor.text,
            state
                .workflow()
                .map(|w| format!("{:?}", w.snapshot()))
                .unwrap_or_default()
        ));
        drop(state);
    }
    assert_public(&format!("{:?}", h.ui.contributions.widgets()));
    assert_public(&serde_json::to_string(&h.store.load().await.unwrap()).unwrap());
    assert_public(&serde_json::to_string(&h.session).unwrap());
    // Inspect live database/WAL/SHM bytes, not just a post-checkpoint SQL query.
    // The directory listing is untrusted for path-injection purposes: rebuild
    // each read from a validated single file name inside the fixture root.
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(
                !name.contains('/') && !name.contains('\\') && !name.contains(".."),
                "unexpected fixture entry: {name}"
            );
            let path = root.join(name.as_ref());
            let bytes = std::fs::read(&path).unwrap();
            for secret in [A, B] {
                assert!(
                    !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                    "secret in {}",
                    path.display()
                );
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ui_two_connections_select_switch_pin_revoke_and_persist_without_secret_leaks() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let secrets = Secrets::new(SecretMode::Secure);
    let mut h = open(root.path(), secrets.clone()).await;
    // 1: Unconfigured is explicit and does not perform inference.
    assert_blocked(h.model.0.as_ref(), &service).await;
    command(&h.ui, "/providers").await;
    assert!(h
        .ui
        .lock()
        .notifications
        .iter()
        .any(|event| event.summary.contains("No connections")));
    assert!(service.inbound.lock().unwrap().is_empty());
    // 2–3: Host-owned login, isolated credentials, real SQLite metadata.
    let a = login(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure,
    )
    .await
    .unwrap();
    let b = login(
        &h,
        &format!("{}/b/v1", service.endpoint),
        B,
        SecretMode::Secure,
    )
    .await
    .unwrap();
    assert_eq!(secrets.values.lock().unwrap().len(), 2);
    assert_blocked(h.model.0.as_ref(), &service).await; // login must not implicitly select
    assert_surfaces(&h, root.path()).await;
    // 4–5: UI selection reaches the actual adapter; model changes need no restart.
    select(&h, a, "alpha").await;
    let pinned = h
        .model
        .0
        .pin_turn(CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "answer-a");
    select(&h, a, "beta").await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-a");
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "answer-a");
    select(&h, b, "beta").await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "answer-a");
    {
        let calls = service.calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|c| (c.connection.as_str(), c.body["model"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            [
                ("a", "alpha"),
                ("a", "beta"),
                ("a", "alpha"),
                ("b", "beta"),
                ("a", "alpha")
            ]
        );
        for call in calls.iter() {
            assert_eq!(
                call.authorization,
                Some(format!(
                    "Bearer {}",
                    if call.connection == "a" { A } else { B }
                ))
            );
        }
    }
    {
        let inbound = service.inbound.lock().unwrap();
        for request in inbound.iter() {
            let secret = match request.path.as_str() {
                "/a/v1/models" | "/a/v1/chat/completions" => A,
                "/b/v1/models" | "/b/v1/chat/completions" => B,
                path => panic!("unexpected HTTP request: {path}"),
            };
            assert_eq!(
                request.authorization.as_deref(),
                Some(format!("Bearer {secret}").as_bytes()),
                "catalog and inference credentials must both stay connection-local"
            );
        }
        drop(inbound);
    }
    // 6: UI revoke invalidates an old pinned turn, but never another connection.
    logout(&h, a).await;
    let count = service.inbound.lock().unwrap().len();
    assert_blocked(pinned.as_ref(), &service).await;
    assert_eq!(service.inbound.lock().unwrap().len(), count);
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
    assert_eq!(h.manager.list().await.unwrap().len(), 1);
    assert_eq!(secrets.values.lock().unwrap().len(), 1);
    h.session
        .messages
        .push(Message::text(Role::Assistant, "answer-b"));
    let database = root.path().join("sessions.db");
    session_storage::make_db_parent_private(&database);
    SqliteSessions::open(&database)
        .unwrap()
        .save(&h.session)
        .await
        .unwrap();
    assert_surfaces(&h, root.path()).await;
    drop(pinned);
    drop(h);
    // 7: Fresh composition restores the saved selection and credential binding.
    let h = open(root.path(), secrets).await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
    assert_eq!(h.store.load().await.unwrap().selected, Some(b));
    logout(&h, b).await;
    assert_blocked(h.model.0.as_ref(), &service).await;
    assert_surfaces(&h, root.path()).await;
}

#[tokio::test]
async fn restart_locked_or_ephemeral_is_visible_fail_closed_and_never_falls_back() {
    for mode in [SecretMode::Secure, SecretMode::Ephemeral] {
        let root = tempfile::tempdir().unwrap();
        let service = service().await;
        let secure = Secrets::new(SecretMode::Secure);
        let ephemeral = Secrets::new(SecretMode::Ephemeral);
        let h = open(
            root.path(),
            Arc::new(RoutedSecrets {
                secure: secure.clone(),
                ephemeral: ephemeral.clone(),
            }),
        )
        .await;
        let id = login(&h, &format!("{}/a/v1", service.endpoint), A, mode)
            .await
            .unwrap();
        let competitor = login(
            &h,
            &format!("{}/b/v1", service.endpoint),
            B,
            SecretMode::Secure,
        )
        .await
        .unwrap();
        // Positive control: B is a genuinely usable competing endpoint/key.
        select(&h, competitor, "beta").await;
        assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
        select(&h, id, "alpha").await;
        assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-a");
        let reference = h
            .manager
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
            .secret
            .unwrap();
        drop(h);
        let restarted_ephemeral = if mode == SecretMode::Secure {
            secure
                .read_errors
                .lock()
                .unwrap()
                .insert(reference.clone(), ConnectionError::Locked);
            ephemeral
        } else {
            Secrets::new(SecretMode::Ephemeral)
        };
        let count = service.inbound.lock().unwrap().len();
        let h = open(
            root.path(),
            Arc::new(RoutedSecrets {
                secure: secure.clone(),
                ephemeral: restarted_ephemeral,
            }),
        )
        .await;
        let expected = if mode == SecretMode::Secure {
            ConnectionError::Locked
        } else {
            ConnectionError::MissingSecret
        };
        assert_eq!(h.manager.status(id).await, Err(expected));
        assert_eq!(h.manager.status(competitor).await, Ok(()));
        command(&h.ui, "/providers").await;
        let index = h
            .manager
            .list()
            .await
            .unwrap()
            .iter()
            .position(|r| r.id == id)
            .unwrap();
        for _ in 0..index {
            h.ui.lock().workflow_mut().unwrap().choice(true);
        }
        assert!(format!("{:?}", h.ui.lock().workflow().unwrap().snapshot())
            .contains(&expected.to_string()));
        assert_blocked(h.model.0.as_ref(), &service).await;
        assert_eq!(
            service.inbound.lock().unwrap().len(),
            count,
            "unavailable selection must contact neither A nor usable B, including catalogs"
        );
        assert_eq!(h.manager.list().await.unwrap().len(), 2);
        assert_surfaces(&h, root.path()).await;
        h.ui.cancel_workflow();
        // B remains usable after restart, but only after deliberate UI selection.
        select(&h, competitor, "beta").await;
        assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
        assert_eq!(
            service.calls.lock().unwrap().last().unwrap().authorization,
            Some(format!("Bearer {B}"))
        );
        if mode == SecretMode::Secure {
            secure.read_errors.lock().unwrap().remove(&reference);
            select(&h, id, "beta").await;
            assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-a");
        }
    }
}

#[tokio::test]
async fn failed_secret_write_rolls_back_and_cancelled_form_cannot_publish() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let secrets = Secrets::new(SecretMode::Secure);
    let h = open(root.path(), secrets.clone()).await;
    // Existing service validation must survive the surface migration. Reject
    // invalid public settings before any credential write, then allow reopening.
    for (endpoint, invalid_model) in [
        ("http://192.168.1.2/v1".to_string(), false),
        (format!("{}/a/v1", service.endpoint), true),
    ] {
        login_form(&h, &endpoint, A, SecretMode::Secure).await;
        if invalid_model {
            // Secret -> Endpoint -> Model; captured model is a public text field.
            h.ui.lock().workflow_mut().unwrap().navigate(true);
            h.ui.lock().workflow_mut().unwrap().navigate(true);
            replace(&h.ui, "alpha", "invalid model");
        }
        submit(&h.ui).await;
        assert!(h.manager.list().await.unwrap().is_empty());
        assert!(secrets.values.lock().unwrap().is_empty());
        // A rejected form stays open with an actionable inline error.
        let state = h.ui.lock();
        let error = state
            .workflow()
            .expect("the form stays editable")
            .error_message()
            .expect("the failure stays visible")
            .to_owned();
        drop(state);
        assert!(
            error.contains(if invalid_model {
                "The model ID may only contain"
            } else {
                "HTTP is only allowed for a literal loopback address"
            }),
            "unexpected error: {error}"
        );
    }
    secrets.fail_write.store(true, Ordering::SeqCst);
    assert!(login(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure
    )
    .await
    .is_none());
    {
        let state = h.ui.lock();
        let error = state
            .workflow()
            .expect("the form stays editable")
            .error_message()
            .expect("the failure stays visible")
            .to_owned();
        assert!(error.contains("Could not save the connection"), "{error}");
        assert!(!error.contains(A), "the key must never reach the message");
        drop(state);
    }
    command(&h.ui, "/providers").await;
    assert!(h.manager.list().await.unwrap().is_empty());
    // A failed secret write retains an orphan cleanup intent until reopen.
    assert_eq!(h.store.load().await.unwrap().cleanup.len(), 1);
    assert_surfaces(&h, root.path()).await;
    drop(h);
    let h = open(root.path(), secrets.clone()).await;
    assert!(h.store.load().await.unwrap().cleanup.is_empty());
    assert!(secrets.values.lock().unwrap().is_empty());
    assert_blocked(h.model.0.as_ref(), &service).await;
    // A dismissed, unsubmitted secret form cannot write or contaminate a later generation.
    login_form(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure,
    )
    .await;
    h.ui.cancel_workflow();
    assert!(!h.ui.submit_workflow());
    assert!(h.manager.list().await.unwrap().is_empty());
    assert!(secrets.values.lock().unwrap().is_empty());
    let id = login(
        &h,
        &format!("{}/b/v1", service.endpoint),
        B,
        SecretMode::Secure,
    )
    .await
    .unwrap();
    select(&h, id, "beta").await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
    assert_eq!(secrets.values.lock().unwrap().len(), 1);
    assert_surfaces(&h, root.path()).await;
}

#[tokio::test]
async fn cancelling_pending_login_prevents_stale_completion_and_next_save_cleans_orphan() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let secrets = Secrets::new(SecretMode::Secure);
    let h = open(root.path(), secrets.clone()).await;
    secrets.suspend_write.store(true, Ordering::SeqCst);
    login_form(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure,
    )
    .await;
    assert!(h.ui.submit_workflow());
    tokio::time::timeout(Duration::from_secs(3), secrets.write_entered.notified())
        .await
        .unwrap();
    // Durable intent and secret side effect exist, but no public connection yet.
    assert_eq!(h.store.load().await.unwrap().cleanup.len(), 1);
    h.ui.cancel_workflow();
    command(&h.ui, "/providers").await;
    secrets.write_release.notify_one();
    assert!(h.manager.list().await.unwrap().is_empty());
    assert!(h.ui.lock().workflow().is_none());
    assert!(h
        .ui
        .lock()
        .notifications
        .iter()
        .any(|event| event.summary.contains("cancelled locally")));
    let id = login(
        &h,
        &format!("{}/b/v1", service.endpoint),
        B,
        SecretMode::Secure,
    )
    .await
    .unwrap();
    select(&h, id, "beta").await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-b");
    assert_eq!(h.manager.list().await.unwrap().len(), 1);
    assert!(h.store.load().await.unwrap().cleanup.is_empty());
    assert_eq!(
        secrets
            .values
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect::<Vec<_>>(),
        [B]
    );
    assert_surfaces(&h, root.path()).await;
}

#[tokio::test]
async fn ui_credential_rotation_retires_pinned_authorization_until_explicit_reselection() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let secrets = Secrets::new(SecretMode::Secure);
    let h = open(root.path(), secrets.clone()).await;
    let id = login(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure,
    )
    .await
    .unwrap();
    select(&h, id, "alpha").await;
    let pinned = h
        .model
        .0
        .pin_turn(CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "answer-a");
    let previous = h.manager.list().await.unwrap()[0].revision;
    command(&h.ui, "/providers").await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        form.navigate(true);
        form.choice(true); // update settings/credentials
        drop(state);
    }
    submit(&h.ui).await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        for _ in 0..4 {
            form.navigate(true);
        }
        form.insert(B);
        drop(state);
    }
    submit(&h.ui).await;
    assert_ne!(h.manager.list().await.unwrap()[0].revision, previous);
    let count = service.inbound.lock().unwrap().len();
    assert_blocked(pinned.as_ref(), &service).await;
    assert_blocked(h.model.0.as_ref(), &service).await;
    assert_eq!(service.inbound.lock().unwrap().len(), count);
    select(&h, id, "beta").await;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "answer-a");
    assert_blocked(pinned.as_ref(), &service).await; // reselection cannot revive old authorization
    assert_eq!(
        service.calls.lock().unwrap().last().unwrap().authorization,
        Some(format!("Bearer {B}"))
    );
    assert_eq!(
        secrets
            .values
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect::<Vec<_>>(),
        [B]
    );
    assert_surfaces(&h, root.path()).await;
}

#[tokio::test]
async fn core_login_has_three_entries_local_defaults_cloud_key_and_custom_discovery() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let h = open(root.path(), Secrets::new(SecretMode::Ephemeral)).await;
    command(&h.ui, "/login").await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        assert!(form.snapshot().2[0].contains("Ollama local"));
        form.choice(true);
        assert!(form.snapshot().2[0].contains("Ollama Cloud"));
        form.choice(true);
        assert!(form.snapshot().2[0].contains("Custom"));
        form.choice(true);
        assert!(form.snapshot().2[0].contains("Ollama local"));
        drop(state);
    }
    submit(&h.ui).await;
    submit(&h.ui).await;
    {
        let snapshot = h.ui.lock().workflow().unwrap().snapshot();
        assert!(snapshot.2[0].contains("http://127.0.0.1:11434"));
        assert_eq!(snapshot.2.len(), 3, "local has no key/storage form");
        assert!(snapshot.2[2].ends_with(": No"));
    }
    h.ui.cancel_workflow();
    command(&h.ui, "/login").await;
    h.ui.lock().workflow_mut().unwrap().choice(true);
    submit(&h.ui).await;
    submit(&h.ui).await;
    {
        let snapshot = h.ui.lock().workflow().unwrap().snapshot();
        assert!(format!("{snapshot:?}").contains("https://ollama.com"));
        assert!(snapshot.2.iter().any(|line| line.contains("API key")));
    }
    h.ui.cancel_workflow();
    // Custom no-auth uses its own form; an empty model opens discovered choices.
    command(&h.ui, "/login").await;
    h.ui.lock().workflow_mut().unwrap().choice(true);
    h.ui.lock().workflow_mut().unwrap().choice(true);
    submit(&h.ui).await;
    submit(&h.ui).await; // no authentication
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        form.insert(&format!("{}/a/v1", service.endpoint));
        form.navigate(true); // leave model empty
        form.navigate(true);
        form.choice(true); // explicit loopback HTTP
        drop(state);
    }
    submit(&h.ui).await;
    assert!(
        h.manager.list().await.unwrap().is_empty(),
        "discovering does not persist a candidate"
    );
    assert_eq!(
        h.ui.lock().workflow().unwrap().snapshot().0,
        "Connection model"
    );
    submit(&h.ui).await;
    let records = h.manager.list().await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].settings.provider, "openai");
    assert_eq!(records[0].settings.model, "alpha");
    assert!(!records[0].settings.requires_secret);
    assert!(records[0].secret.is_none());
    assert_public(&format!("{:?}", h.ui.lock().notifications));
    drop(h);
    service.task.abort();
}

#[tokio::test]
async fn local_onboarding_discovers_models_without_authentication_or_persisting_empty_catalogs() {
    for empty in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let router = Router::new().route(
            "/api/tags",
            get(move |headers: HeaderMap| {
                let captured = captured.clone();
                async move {
                    captured
                        .lock()
                        .unwrap()
                        .push(headers.contains_key("authorization"));
                    Json(if empty {
                        json!({"models":[]})
                    } else {
                        json!({"models":[{"name":"fixture"}]})
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let h = open(root.path(), Secrets::new(SecretMode::Secure)).await;
        command(&h.ui, "/login").await;
        submit(&h.ui).await;
        submit(&h.ui).await;
        {
            let mut state = h.ui.lock();
            let form = state.workflow_mut().unwrap();
            for _ in 0.."http://127.0.0.1:11434".len() {
                form.backspace();
            }
            form.insert(&endpoint);
            form.navigate(true);
            form.navigate(true);
            form.choice(true);
            drop(state);
        }
        submit(&h.ui).await;
        assert!(h.manager.list().await.unwrap().is_empty());
        if empty {
            let state = h.ui.lock();
            let error = state
                .workflow()
                .expect("the form stays editable")
                .error_message()
                .expect("the failure stays visible")
                .to_owned();
            drop(state);
            assert!(error.contains("No models available"), "{error}");
        } else {
            assert_eq!(
                h.ui.lock().workflow().unwrap().snapshot().0,
                "Connection model"
            );
            submit(&h.ui).await;
            let records = h.manager.list().await.unwrap();
            assert_eq!(records[0].settings.provider, "ollama");
            assert_eq!(records[0].settings.model, "fixture");
            assert!(records[0].secret.is_none());
        }
        assert_eq!(*requests.lock().unwrap(), vec![false]);
        drop(h);
        task.abort();
    }
}

#[tokio::test]
async fn updating_a_connection_reports_the_same_precise_endpoint_problem() {
    let root = tempfile::tempdir().unwrap();
    let service = service().await;
    let h = open(root.path(), Secrets::new(SecretMode::Secure)).await;
    let id = login(
        &h,
        &format!("{}/a/v1", service.endpoint),
        A,
        SecretMode::Secure,
    )
    .await
    .expect("the connection is saved");
    command(&h.ui, "/providers").await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        form.navigate(true); // action field
        form.choice(true); // Update settings/credentials
        drop(state);
    }
    submit(&h.ui).await;
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().unwrap();
        for _ in 0..80 {
            form.backspace();
        }
        form.insert("http://192.168.1.2:11434");
        form.navigate(true); // model
        form.navigate(true); // http
        form.navigate(true); // storage
        form.navigate(true); // credential
        form.insert(A);
        drop(state);
    }
    submit(&h.ui).await;
    {
        let state = h.ui.lock();
        let error = state
            .workflow()
            .expect("the update form stays editable")
            .error_message()
            .expect("the failure stays visible")
            .to_owned();
        drop(state);
        assert!(
            error.contains("HTTP is only allowed for a literal loopback address"),
            "{error}"
        );
        assert!(!error.contains(A), "the key must never reach the message");
    }
    let records = h.manager.list().await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, id);
    assert_eq!(
        records[0].settings.endpoint.as_deref(),
        Some(format!("{}/a/v1", service.endpoint).as_str())
    );
    drop(h);
}

#[tokio::test]
async fn model_command_searches_large_catalog_without_reentering_credentials_and_pins_active_turn()
{
    let root = tempfile::tempdir().unwrap();
    let calls = Arc::new(Mutex::new(Vec::<(Option<String>, String)>::new()));
    let capture = calls.clone();
    let catalog_auth = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let capture_auth = catalog_auth.clone();
    let models_payload: Vec<Value> = (0..400)
        .map(|i| json!({"id": format!("model-{i:03}")}))
        .collect();
    let router = Router::new()
        .route(
            "/v1/models",
            get(move |headers: HeaderMap| {
                let capture_auth = capture_auth.clone();
                let models_payload = models_payload.clone();
                async move {
                    capture_auth.lock().unwrap().push(
                        headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    Json(json!({"data": models_payload}))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let capture = capture.clone();
                async move {
                    let model = body["model"].as_str().unwrap_or("").to_owned();
                    capture.lock().unwrap().push((
                        headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                        model.clone(),
                    ));
                    (
                        [("content-type", "text/event-stream")],
                        format!(
                            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok-{model}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                        ),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let h = open(root.path(), Secrets::new(SecretMode::Secure)).await;
    // Save connection with model-001 (without selecting).
    let record = h
        .manager
        .create(
            ConnectionSettings {
                provider: "openai".into(),
                endpoint: Some(endpoint),
                model: "model-001".into(),
                requires_secret: true,
                allow_loopback_http: true,
                reasoning_effort: None,
            },
            Some(Secret::new(A.into()).unwrap()),
        )
        .await
        .unwrap();
    h.manager.select(record.id).await.unwrap();

    // Pin active turn on model-001.
    let pinned = h
        .model
        .0
        .pin_turn(CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "ok-model-001");

    // Open /model and search the 400-model catalog without re-entering credentials.
    command(&h.ui, "/model").await;
    submit(&h.ui).await; // pick the saved connection -> triggers host-authoritative discovery
    {
        let mut state = h.ui.lock();
        let form = state.workflow_mut().expect("model picker open");
        assert!(form.searching(), "model picker must be searchable");
        let window = form.search_window(16);
        assert_eq!(window.total_options, 400);
        assert_eq!(window.total_matches, 400);
        assert_eq!(window.rows.len(), 16);
        assert_eq!(form.snapshot().2[0], "Model: model-001");
        form.insert("MODEL-38");
        assert_eq!(form.search_window(16).total_matches, 10);
        form.insert("7");
        assert_eq!(form.search_rows(), vec![("model-387".into(), true)]);
        drop(state);
    }
    submit(&h.ui).await;

    // Active pinned turn retains model-001; next turn uses model-387.
    assert_eq!(answer(pinned.as_ref()).await.unwrap(), "ok-model-001");
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "ok-model-387");
    assert!(catalog_auth
        .lock()
        .unwrap()
        .iter()
        .all(|auth| auth.as_deref() == Some(&format!("Bearer {A}"))));
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, model)| model.as_str())
            .collect::<Vec<_>>(),
        vec!["model-001", "model-001", "model-387"]
    );

    // Revoking the connection immediately blocks the pinned turn with no fallback.
    logout(&h, record.id).await;
    let count_before = calls.lock().unwrap().len();
    assert!(answer(pinned.as_ref()).await.is_err());
    assert_eq!(calls.lock().unwrap().len(), count_before);

    assert_surfaces(&h, root.path()).await;
    drop(h);
    server.abort();
}

#[tokio::test]
async fn model_command_preserves_selection_on_cancel_empty_and_failures_without_manual_fallback() {
    use axum::http::StatusCode;

    #[derive(Clone, Copy)]
    enum Mode {
        Normal,
        Empty,
        Unauthorized,
        Forbidden,
        ServerError,
        InvalidJson,
    }
    let root = tempfile::tempdir().unwrap();
    let mode = Arc::new(Mutex::new(Mode::Normal));
    let route_mode = mode.clone();
    let router = Router::new()
        .route(
            "/v1/models",
            get(move || {
                let current = *route_mode.lock().unwrap();
                async move {
                    match current {
                        Mode::Normal => (
                            StatusCode::OK,
                            r#"{"data":[{"id":"alpha"},{"id":"beta"}]}"#.to_owned(),
                        ),
                        Mode::Empty => (StatusCode::OK, r#"{"data":[]}"#.to_owned()),
                        Mode::Unauthorized => (StatusCode::UNAUTHORIZED, "denied".to_owned()),
                        Mode::Forbidden => (StatusCode::FORBIDDEN, "forbidden".to_owned()),
                        Mode::ServerError => (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_owned()),
                        Mode::InvalidJson => (StatusCode::OK, "{not-json".to_owned()),
                    }
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|Json(body): Json<Value>| async move {
                let model = body["model"].as_str().unwrap_or("");
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok-{model}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                    ),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let h = open(root.path(), Secrets::new(SecretMode::Secure)).await;
    let record = h
        .manager
        .create(
            ConnectionSettings {
                provider: "openai".into(),
                endpoint: Some(endpoint),
                model: "alpha".into(),
                requires_secret: true,
                allow_loopback_http: true,
                reasoning_effort: None,
            },
            Some(Secret::new(A.into()).unwrap()),
        )
        .await
        .unwrap();
    h.manager.select(record.id).await.unwrap();

    // 1. Cancellation at the model picker leaves alpha selected.
    command(&h.ui, "/model").await;
    submit(&h.ui).await;
    h.ui.lock().workflow_mut().unwrap().insert("beta");
    h.ui.cancel_workflow();
    assert!(h.ui.lock().workflow().is_none());
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "ok-alpha");

    // 2. Empty, auth (401/403), transport/500, and invalid catalogs all fail closed
    //    without falling back to manual entry and without changing selection.
    for (failure_mode, expected_snippet) in [
        (Mode::Empty, "No models available"),
        (
            Mode::Unauthorized,
            "Cannot reach the provider or authenticate",
        ),
        (Mode::Forbidden, "Cannot reach the provider or authenticate"),
        (
            Mode::ServerError,
            "Cannot reach the provider or authenticate",
        ),
        (Mode::InvalidJson, "invalid model catalog"),
    ] {
        *mode.lock().unwrap() = failure_mode;
        command(&h.ui, "/model").await;
        submit(&h.ui).await;
        {
            let state = h.ui.lock();
            let form = state
                .workflow()
                .expect("connection form stays open on error");
            assert_eq!(
                form.workflow.title(),
                "Providers",
                "failure must never fall back to manual model entry"
            );
            let error = form.error_message().expect("clear inline error");
            assert!(error.contains(expected_snippet), "{error}");
            assert!(error.contains("Current selection unchanged"), "{error}");
            assert!(!error.contains(A));
            drop(state);
        }
        h.ui.cancel_workflow();
    }

    // Current selection remained alpha throughout.
    *mode.lock().unwrap() = Mode::Normal;
    assert_eq!(answer(h.model.0.as_ref()).await.unwrap(), "ok-alpha");
    assert_surfaces(&h, root.path()).await;
    drop(h);
    server.abort();
}

#[tokio::test]
async fn model_command_retains_manual_entry_only_for_custom_unsupported_not_ollama() {
    use axum::http::StatusCode;

    let root = tempfile::tempdir().unwrap();
    let router = Router::new()
        .route("/v1/models", get(|| async { StatusCode::NOT_FOUND }))
        .route("/api/tags", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/v1/chat/completions",
            post(|Json(body): Json<Value>| async move {
                let model = body["model"].as_str().unwrap_or("");
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"manual-{model}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                    ),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let h = open(root.path(), Secrets::new(SecretMode::Secure)).await;
    let custom = h
        .manager
        .create(
            ConnectionSettings {
                provider: "openai".into(),
                endpoint: Some(format!("{base}/v1")),
                model: "initial-custom".into(),
                requires_secret: true,
                allow_loopback_http: true,
                reasoning_effort: None,
            },
            Some(Secret::new(A.into()).unwrap()),
        )
        .await
        .unwrap();
    let ollama = h
        .manager
        .create(
            ConnectionSettings {
                provider: "ollama".into(),
                endpoint: Some(base),
                model: "initial-ollama".into(),
                requires_secret: false,
                allow_loopback_http: true,
                reasoning_effort: None,
            },
            None,
        )
        .await
        .unwrap();

    let records = h.manager.list().await.unwrap();
    let custom_idx = records.iter().position(|r| r.id == custom.id).unwrap();
    let ollama_idx = records.iter().position(|r| r.id == ollama.id).unwrap();

    // 1. Custom with 404 /models retains explicit manual model entry.
    command(&h.ui, "/model").await;
    for _ in 0..custom_idx {
        h.ui.lock().workflow_mut().unwrap().choice(true);
    }
    submit(&h.ui).await;
    {
        let state = h.ui.lock();
        let form = state.workflow().expect("manual model form open");
        assert_eq!(form.workflow.title(), "Next-turn model (manual entry)");
        assert!(!form.searching());
        drop(state);
    }
    replace(&h.ui, "initial-custom", "custom-manual-42");
    submit(&h.ui).await;
    assert_eq!(
        answer(h.model.0.as_ref()).await.unwrap(),
        "manual-custom-manual-42"
    );

    // 2. Ollama local with 404 /api/tags does NOT fall back to manual entry and leaves selection unchanged.
    command(&h.ui, "/model").await;
    for _ in 0..ollama_idx {
        h.ui.lock().workflow_mut().unwrap().choice(true);
    }
    submit(&h.ui).await;
    {
        let state = h.ui.lock();
        let form = state.workflow().expect("connection form stays open");
        assert_eq!(form.workflow.title(), "Providers");
        let error = form.error_message().expect("clear error");
        assert!(error.contains("Model discovery is unsupported"), "{error}");
        assert!(error.contains("Current selection unchanged"), "{error}");
        drop(state);
    }
    h.ui.cancel_workflow();
    assert_eq!(
        answer(h.model.0.as_ref()).await.unwrap(),
        "manual-custom-manual-42"
    );

    assert_surfaces(&h, root.path()).await;
    drop(h);
    server.abort();
}
