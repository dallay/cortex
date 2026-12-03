//! Serialized headless management with durable write intents and revision-bound access.
use async_trait::async_trait;
use huginn_core::{
    connections::{
        connections_id, ConnectionChoice, ConnectionCredentials, ConnectionError, ConnectionInputs,
        ConnectionManagement, ConnectionMaterial, ConnectionMetadata, ConnectionProvenance,
        ConnectionRecord, ConnectionResult, ConnectionRevision, ConnectionSettings,
        ConnectionStore, ConnectionsService, Secret, SecretMode, SecretReference, SecretStore,
    },
    providers::{
        AuthenticationMethod, ConnectionIdentity, ConnectionSnapshot, DiscoveredModel,
        ModelCatalog, ModelSelection, ProviderAction, ProviderActionOutput, ProviderCatalog,
        ProviderCatalogService, ProviderError, ProviderManagement, ProvidersService, SelectionMode,
        ToolSupport,
    },
    AgentError, CancellationToken,
};
use std::{
    collections::BTreeMap,
    future::{poll_fn, Future},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

struct Binding {
    identity: ConnectionIdentity,
    record: ConnectionRecord,
}
/// Shared by the manager and the only model router. An identity cannot adopt a new secret.
pub struct ConnectionAccess {
    secrets: Arc<dyn SecretStore>,
    bindings: Mutex<BTreeMap<String, Binding>>,
    runtime_secrets: Mutex<BTreeMap<String, Secret>>,
    serial: AsyncMutex<()>,
    lifecycle: Mutex<()>,
    epoch: AtomicU64,
}
impl ConnectionAccess {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Arc<Self> {
        Arc::new(Self {
            secrets,
            bindings: Mutex::new(BTreeMap::new()),
            runtime_secrets: Mutex::new(BTreeMap::new()),
            serial: AsyncMutex::new(()),
            lifecycle: Mutex::new(()),
            epoch: AtomicU64::new(0),
        })
    }
    fn bind(&self, identity: ConnectionIdentity, record: ConnectionRecord) -> ConnectionResult<()> {
        self.runtime_secrets
            .lock()
            .map_err(|_| ConnectionError::SecretStore)?
            .remove(&identity.id);
        self.bindings
            .lock()
            .map_err(|_| ConnectionError::Revoked)?
            .insert(identity.id.clone(), Binding { identity, record });
        Ok(())
    }
    fn bind_runtime(
        &self,
        identity: ConnectionIdentity,
        settings: ConnectionSettings,
        secret: Option<Secret>,
    ) -> ConnectionResult<()> {
        let record = ConnectionRecord {
            id: Uuid::parse_str(&identity.id).map_err(|_| ConnectionError::InvalidSelection)?,
            revision: Uuid::new_v4(),
            settings,
            secret: None,
            mode: self.secrets.mode(),
        };
        let mut runtime_secrets = self
            .runtime_secrets
            .lock()
            .map_err(|_| ConnectionError::SecretStore)?;
        match secret {
            Some(secret) => {
                runtime_secrets.insert(identity.id.clone(), secret);
            }
            None => {
                runtime_secrets.remove(&identity.id);
            }
        }
        drop(runtime_secrets);
        self.bindings
            .lock()
            .map_err(|_| ConnectionError::Revoked)?
            .insert(identity.id.clone(), Binding { identity, record });
        Ok(())
    }
    fn unbind(&self, id: Uuid) {
        self.runtime_secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id.to_string());
        self.bindings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id.to_string());
    }
    fn identity(&self, id: Uuid) -> ConnectionResult<ConnectionIdentity> {
        self.bindings
            .lock()
            .map_err(|_| ConnectionError::Revoked)?
            .get(&id.to_string())
            .map(|b| b.identity.clone())
            .ok_or(ConnectionError::Revoked)
    }
    // Keep binding retirement and runtime invalidation serialized with rebinding.
    #[allow(clippy::significant_drop_tightening)]
    fn invalidate_all(&self, providers: &dyn ProviderManagement, owner: u64) {
        if self.epoch.load(Ordering::SeqCst) != owner {
            return;
        }
        let mut bindings = self
            .bindings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.runtime_secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        for binding in std::mem::take(&mut *bindings).into_values() {
            // Exact identities cannot revoke a replacement generation on recovery.
            let _ = providers.invalidate(&binding.identity);
        }
        let _ = providers.clear_selection();
    }
}
#[async_trait]
impl ConnectionCredentials for ConnectionAccess {
    async fn resolve(
        &self,
        identity: &ConnectionIdentity,
        cancel: CancellationToken,
    ) -> ConnectionResult<ConnectionMaterial> {
        if cancel.is_cancelled() {
            return Err(ConnectionError::Cancelled);
        }
        let record = self
            .bindings
            .lock()
            .map_err(|_| ConnectionError::Revoked)?
            .get(&identity.id)
            .filter(|b| b.identity == *identity)
            .map(|b| b.record.clone())
            .ok_or(ConnectionError::Revoked)?;
        let secret = match &record.secret {
            Some(reference) => Some(tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ConnectionError::Cancelled),
                result = self.secrets.read_mode(record.mode, reference) => result?,
            }),
            None if record.settings.requires_secret => Some(Secret::new(
                self.runtime_secrets
                    .lock()
                    .map_err(|_| ConnectionError::SecretStore)?
                    .get(&identity.id)
                    .ok_or(ConnectionError::MissingSecret)?
                    .expose()
                    .to_owned(),
            )?),
            None => None,
        };
        // Secret I/O may race rotation: recheck the exact runtime identity afterwards.
        let bound = self.bindings.lock().map_err(|_| ConnectionError::Revoked)?;
        if cancel.is_cancelled()
            || !bound
                .get(&identity.id)
                .is_some_and(|b| b.identity == *identity)
        {
            return Err(ConnectionError::Revoked);
        }
        drop(bound);
        Ok(ConnectionMaterial {
            origin: record
                .secret
                .as_ref()
                .map(|_| ConnectionRevision::from(&record)),
            settings: record.settings,
            secret,
        })
    }
}

struct State {
    metadata: ConnectionMetadata,
    failed: bool,
    pending_model: Option<ConnectionRecord>,
    model_save_pending: bool,
    cleanup_status: BTreeMap<SecretReference, ConnectionError>,
}
// Selection is not revocation. A failed/dropped publication closes only new
// admission, including providers that publish before their future completes.
struct ModelPublication<'a> {
    manager: &'a ConnectionManager,
    armed: bool,
}
impl Drop for ModelPublication<'_> {
    fn drop(&mut self) {
        if self.armed && self.manager.access.epoch.load(Ordering::SeqCst) == self.manager.owner {
            let _ = self.manager.providers.clear_selection();
        }
    }
}
struct MetadataMutation<'a> {
    access: &'a ConnectionAccess,
    providers: &'a dyn ProviderManagement,
    armed: bool,
    owner: u64,
}
impl Drop for MetadataMutation<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.access.invalidate_all(self.providers, self.owner);
        }
    }
}
pub struct ConnectionManager {
    store: Arc<dyn ConnectionStore>,
    access: Arc<ConnectionAccess>,
    providers: Arc<dyn ProviderManagement>,
    catalog: Arc<dyn ProviderCatalog>,
    siwc_auth: Option<Arc<dyn huginn_core::siwc::SiwcAuthPort>>,
    state: AsyncMutex<State>,
    owner: u64,
    retired: CancellationToken,
}
pub struct ResolvedConnection {
    pub selection: Option<ModelSelection>,
    pub provenance: ConnectionProvenance,
}
impl ConnectionManager {
    #[cfg(all(feature = "test-hooks", debug_assertions))]
    #[doc(hidden)]
    pub fn bind_runtime_for_test(
        access: &ConnectionAccess,
        identity: ConnectionIdentity,
        settings: ConnectionSettings,
        secret: Option<Secret>,
    ) -> ConnectionResult<()> {
        access.bind_runtime(identity, settings, secret)
    }

    #[cfg(all(feature = "test-hooks", debug_assertions))]
    #[doc(hidden)]
    pub fn bind_record_for_test(
        access: &ConnectionAccess,
        identity: ConnectionIdentity,
        record: ConnectionRecord,
    ) -> ConnectionResult<()> {
        access.bind(identity, record)
    }

    /// Open only after the adapter catalog has activated. Missing credentials remain
    /// visible in metadata but never become router-ready.
    pub async fn open(
        store: Arc<dyn ConnectionStore>,
        access: Arc<ConnectionAccess>,
        providers: Arc<dyn ProviderManagement>,
        catalog: Arc<dyn ProviderCatalog>,
    ) -> ConnectionResult<Self> {
        let serial = access.serial.lock().await;
        let owner = {
            let lifecycle = access
                .lifecycle
                .lock()
                .map_err(|_| ConnectionError::Revoked)?;
            let owner = access.epoch.fetch_add(1, Ordering::SeqCst) + 1;
            access.invalidate_all(providers.as_ref(), owner);
            drop(lifecycle);
            owner
        };
        let mut opening = MetadataMutation {
            access: &access,
            providers: providers.as_ref(),
            armed: true,
            owner,
        };
        let metadata = store.load().await?;
        Self::validate_metadata(&metadata)?;
        let manager = Self {
            store,
            access: access.clone(),
            providers: providers.clone(),
            catalog,
            siwc_auth: None,
            state: AsyncMutex::new(State {
                metadata,
                failed: false,
                pending_model: None,
                model_save_pending: false,
                cleanup_status: BTreeMap::new(),
            }),
            owner,
            retired: CancellationToken::new(),
        };
        let mut state = manager.state.lock().await;
        manager.restore_locked(&mut state).await?;
        drop(state);
        opening.armed = false;
        drop(opening);
        drop(serial);
        Ok(manager)
    }
    fn validate_metadata(metadata: &ConnectionMetadata) -> ConnectionResult<()> {
        let mut references = std::collections::BTreeSet::new();
        for (id, record) in &metadata.connections {
            if *id != record.id || record.settings.requires_secret != record.secret.is_some() {
                return Err(ConnectionError::Metadata);
            }
            if !record.settings.is_legacy_loopback_http() {
                record.settings.validate()?;
            }
            if let Some(reference) = &record.secret {
                if !references.insert(reference.clone()) || metadata.cleanup.contains_key(reference)
                {
                    return Err(ConnectionError::Metadata);
                }
            }
        }
        Ok(())
    }
    async fn restore_locked(&self, state: &mut State) -> ConnectionResult<()> {
        // Reopening on the same activation must retire stale bindings before installing
        // the authoritative records, including records removed by an uncertain write.
        if let Err(error) = self.reconcile_locked(state).await {
            if !state.cleanup_status.values().any(|e| *e == error) || state.failed {
                return Err(error);
            }
        }
        for record in state.metadata.connections.values() {
            // Keep structurally valid legacy local HTTP records visible and revocable,
            // but never install or select them without a deliberate repair/update.
            if record.settings.is_legacy_loopback_http() {
                continue;
            }
            record.settings.validate()?;
            match self.validate_adapter_settings(
                record,
                &record.settings.model,
                record.settings.reasoning_effort,
            ) {
                Ok(()) => {}
                Err(
                    ConnectionError::InvalidConfiguration | ConnectionError::AdapterUnavailable,
                ) => {
                    continue;
                }
                Err(error) => return Err(error),
            }
            // A locked/missing backend is not silently downgraded. Diagnosis can still list records.
            if self.check_ready(record).await.is_ok() {
                // Adapter availability is per record, not a fatal metadata error.
                match self.install(record).await {
                    Ok(_) | Err(ConnectionError::AdapterUnavailable) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        if let Some(id) = state.metadata.selected {
            if !state.metadata.connections.contains_key(&id) {
                return Err(ConnectionError::InvalidSelection);
            }
            if self.access.identity(id).is_ok() {
                self.select_runtime(&state.metadata.connections[&id])
                    .await?;
            }
        }
        Ok(())
    }
    async fn operation(&self) -> ConnectionResult<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.access.serial.lock().await;
        if self.access.epoch.load(Ordering::SeqCst) != self.owner {
            return Err(ConnectionError::Revoked);
        }
        Ok(guard)
    }
    // Retirement and each poll share a publication gate. The synchronous guard
    // never survives Pending: store/secret I/O holds only the async serial lock.
    // This also covers synchronous publication within an otherwise async provider
    // action, without relying on that action to honor cancellation atomically.
    async fn run_operation<T>(
        &self,
        future: impl Future<Output = ConnectionResult<T>>,
    ) -> ConnectionResult<T> {
        let mut future = Box::pin(future);
        let mut cancelled = Box::pin(self.retired.cancelled());
        poll_fn(|cx| {
            let lifecycle = self
                .access
                .lifecycle
                .lock()
                .map_err(|_| ConnectionError::Revoked)?;
            if self.access.epoch.load(Ordering::SeqCst) != self.owner {
                return std::task::Poll::Ready(Err(ConnectionError::Revoked));
            }
            let _ = cancelled.as_mut().poll(cx);
            let result = future.as_mut().poll(cx);
            drop(lifecycle);
            result
        })
        .await
    }
    const fn check_state(state: &State) -> ConnectionResult<()> {
        if state.failed {
            Err(ConnectionError::Metadata)
        } else {
            Ok(())
        }
    }
    async fn persist(
        &self,
        state: &mut State,
        mut next: ConnectionMetadata,
    ) -> ConnectionResult<()> {
        next.version = state
            .metadata
            .version
            .checked_add(1)
            .ok_or(ConnectionError::Metadata)?;
        // If this future is dropped during I/O, stale in-memory metadata must not
        // perform another mutation. Recovery reads the authoritative document.
        state.failed = true;
        let mut mutation = MetadataMutation {
            access: &self.access,
            providers: self.providers.as_ref(),
            armed: true,
            owner: self.owner,
        };
        if state.model_save_pending {
            // A preference write can be cancelled without revoking authorization
            // held by existing turns. Recovery will read the authoritative store.
            mutation.armed = false;
        }
        // The state lock stays held through the I/O and guard drop: mutation and
        // authoritative recovery must remain serialized, even on cancellation.
        self.store.save(state.metadata.version, &next).await?;
        state.metadata = next;
        state.failed = false;
        mutation.armed = false;
        Ok(())
    }
    async fn check_secret(&self, record: &ConnectionRecord) -> ConnectionResult<()> {
        match &record.secret {
            Some(reference) => {
                self.access
                    .secrets
                    .read_mode(record.mode, reference)
                    .await?;
                Ok(())
            }
            None if record.settings.requires_secret => Err(ConnectionError::MissingSecret),
            None => Ok(()),
        }
    }
    fn validate_adapter_settings(
        &self,
        record: &ConnectionRecord,
        model: &str,
        reasoning_effort: Option<huginn_core::providers::ReasoningEffort>,
    ) -> ConnectionResult<()> {
        let registration = self
            .catalog
            .adapters()
            .into_iter()
            .find(|(registration, _)| registration.provider == record.settings.provider)
            .map(|(registration, _)| registration)
            .ok_or(ConnectionError::AdapterUnavailable)?;
        self.catalog
            .validate_connection_settings(&registration, &record.settings, model, reasoning_effort)
            .map_err(|error| match error {
                AgentError::Cancelled => ConnectionError::Cancelled,
                AgentError::Provider(ProviderError::Revoked) => ConnectionError::Revoked,
                AgentError::Provider(ProviderError::Unavailable) => {
                    ConnectionError::AdapterUnavailable
                }
                AgentError::Connection(error) => error,
                _ => ConnectionError::InvalidConfiguration,
            })
    }
    async fn check_ready(&self, record: &ConnectionRecord) -> ConnectionResult<()> {
        if !self
            .catalog
            .adapters()
            .iter()
            .any(|(r, _)| r.provider == record.settings.provider)
        {
            return Err(ConnectionError::AdapterUnavailable);
        }
        self.check_secret(record).await
    }
    async fn install(&self, record: &ConnectionRecord) -> ConnectionResult<ConnectionIdentity> {
        let adapter = self
            .catalog
            .adapters()
            .into_iter()
            .find(|(r, _)| r.provider == record.settings.provider)
            .ok_or(ConnectionError::AdapterUnavailable)?
            .0;
        let output = self
            .providers
            .execute(
                ProviderAction::Connect {
                    id: record.id.to_string(),
                    adapter,
                },
                CancellationToken::new(),
            )
            .await
            .map_err(|_| ConnectionError::AdapterUnavailable)?;
        let ProviderActionOutput::Connected(identity) = output else {
            return Err(ConnectionError::AdapterUnavailable);
        };
        self.access.bind(identity.clone(), record.clone())?;
        Ok(identity)
    }
    async fn invalidate(&self, id: Uuid) {
        if let Ok(identity) = self.access.identity(id) {
            self.access.unbind(id);
            // Already-revoked runtime handles are harmless; this never revokes another ID.
            let _ = self
                .providers
                .execute(ProviderAction::Revoke(identity), CancellationToken::new())
                .await;
        }
    }
    async fn select_runtime(&self, record: &ConnectionRecord) -> ConnectionResult<ModelSelection> {
        let mut publication = ModelPublication {
            manager: self,
            armed: true,
        };
        self.check_secret(record).await?;
        let identity = self.access.identity(record.id)?;
        let selection = ModelSelection {
            connection: identity,
            model: record.settings.model.clone(),
            reasoning_effort: record.settings.reasoning_effort,
        };
        self.validate_adapter_settings(record, &selection.model, selection.reasoning_effort)?;
        let staged = self
            .providers
            .execute(
                ProviderAction::StageSelection(selection.clone()),
                CancellationToken::new(),
            )
            .await
            .map_err(|_| ConnectionError::InvalidSelection)?;
        if staged != ProviderActionOutput::Staged(selection.clone()) {
            return Err(ConnectionError::InvalidSelection);
        }
        self.providers
            .publish_selection(&selection, SelectionMode::Managed(record.mode))
            .map_err(|_| ConnectionError::InvalidSelection)?;
        publication.armed = false;
        Ok(selection)
    }
    pub fn with_siwc_auth(mut self, auth: Arc<dyn huginn_core::siwc::SiwcAuthPort>) -> Self {
        self.siwc_auth = Some(auth);
        self
    }

    pub async fn sign_in_siwc(
        &self,
        cancel: CancellationToken,
    ) -> ConnectionResult<ConnectionRecord> {
        let Some(auth) = self.siwc_auth.clone() else {
            return Err(ConnectionError::AdapterUnavailable);
        };
        if self.access.secrets.mode() != SecretMode::Secure {
            return Err(ConnectionError::BackendUnavailable);
        }
        // Enforce single SIWC account in this first vertical slice.
        let existing = self.list().await?;
        if existing
            .iter()
            .any(|record| record.settings.provider == huginn_core::siwc::SIWC_PROVIDER_ID)
        {
            return Err(ConnectionError::InvalidConfiguration);
        }
        let creds = auth.sign_in(cancel).await.map_err(|err| match err {
            huginn_core::AgentError::Cancelled => ConnectionError::Cancelled,
            _ => ConnectionError::InvalidConfiguration,
        })?;
        creds
            .validate_grants()
            .map_err(|_| ConnectionError::InvalidConfiguration)?;
        let secret_json = creds
            .to_secret_json()
            .map_err(|_| ConnectionError::InvalidConfiguration)?;
        let secret = Secret::new(secret_json)?;
        let settings = ConnectionSettings {
            provider: huginn_core::siwc::SIWC_PROVIDER_ID.into(),
            endpoint: Some(huginn_core::siwc::SIWC_API_BASE_URL.into()),
            model: "chatgpt-siwc-pending-selection".into(),
            requires_secret: true,
            allow_loopback_http: false,
            reasoning_effort: None,
        };
        self.run_operation(async {
            let _operation = self.operation().await?;
            self.write_connection(
                None,
                settings,
                Some(secret),
                SecretMode::Secure,
                AuthenticationMethod::OAuth,
            )
            .await
        })
        .await
    }

    pub async fn revoke_with_report(
        &self,
        id: Uuid,
        cancel: CancellationToken,
    ) -> ConnectionResult<String> {
        enum RemoteCandidate {
            None,
            Ready {
                auth: Arc<dyn huginn_core::siwc::SiwcAuthPort>,
                creds: huginn_core::siwc::SiwcCredentials,
            },
            LocalOnly(String),
        }

        // Capture the latest stored token and revoke locally under the same operation
        // guard, so refresh persistence cannot write between the read and revocation.
        let (candidate, local_result) = self
            .run_operation(async {
                let _operation = self.operation().await?;
                let mut state = self.state.lock().await;
                Self::check_state(&state)?;
                let candidate = async {
                    let record = state.metadata.connections.get(&id).cloned();
                    let Some(record) = record
                        .filter(|r| r.settings.provider == huginn_core::siwc::SIWC_PROVIDER_ID)
                    else {
                        return RemoteCandidate::None;
                    };
                    let (Some(auth), Some(reference)) =
                        (self.siwc_auth.clone(), record.secret.as_ref())
                    else {
                        return RemoteCandidate::None;
                    };
                    self.invalidate(id).await;
                    match self.access.secrets.read_mode(record.mode, reference).await {
                        Ok(secret) => {
                            if self.access.epoch.load(Ordering::SeqCst) != self.owner
                                || self.retired.is_cancelled()
                            {
                                return RemoteCandidate::LocalOnly(
                                    "connection ownership changed before remote revocation".into(),
                                );
                            }
                            match huginn_core::siwc::SiwcCredentials::from_secret_json(
                                secret.expose(),
                            ) {
                                Ok(creds) => RemoteCandidate::Ready { auth, creds },
                                Err(_) => RemoteCandidate::LocalOnly(
                                    "stored OAuth credentials could not be parsed".into(),
                                ),
                            }
                        }
                        Err(_) => RemoteCandidate::LocalOnly(
                            "stored OAuth credentials were unavailable".into(),
                        ),
                    }
                }
                .await;
                let local_result = self.revoke_locked(&mut state, id).await;
                Ok((candidate, local_result))
            })
            .await?;

        let remote_report = match candidate {
            RemoteCandidate::None => None,
            RemoteCandidate::LocalOnly(reason) => {
                Some(huginn_core::siwc::SiwcRevocationOutcome::LocalOnly { reason })
            }
            RemoteCandidate::Ready { auth, creds } => {
                if self.access.epoch.load(Ordering::SeqCst) != self.owner
                    || self.retired.is_cancelled()
                {
                    Some(huginn_core::siwc::SiwcRevocationOutcome::LocalOnly {
                        reason: "connection ownership changed before remote revocation".into(),
                    })
                } else {
                    Some(auth.revoke_remote(&creds, cancel).await)
                }
            }
        };

        local_result?;
        Ok(match remote_report {
            Some(huginn_core::siwc::SiwcRevocationOutcome::RemoteConfirmed) => {
                "Sign in with ChatGPT session revoked remotely and deleted locally.".into()
            }
            Some(huginn_core::siwc::SiwcRevocationOutcome::LocalOnly { reason }) => {
                format!(
                    "Local Sign in with ChatGPT credentials deleted, but remote revocation was not confirmed ({reason})."
                )
            }
            None => "Connection revoked locally. Next inference is blocked, including in a pinned turn. Remote completion remains unknown.".into(),
        })
    }

    pub async fn list(&self) -> ConnectionResult<Vec<ConnectionRecord>> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let state = self.state.lock().await;
            Self::check_state(&state)?;
            Ok(state.metadata.connections.values().cloned().collect())
        })
        .await
    }
    /// Reload after uncertain persistence without replacing this manager's owner.
    pub async fn recover(&self) -> ConnectionResult<()> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let mut state = self.state.lock().await;
            if !state.failed {
                return Ok(());
            }
            if state.model_save_pending {
                let metadata = self.store.load().await?;
                Self::validate_metadata(&metadata)?;
                state.metadata = metadata;
                state.model_save_pending = false;
                if let Some(record) = state
                    .metadata
                    .selected
                    .and_then(|id| state.metadata.connections.get(&id).cloned())
                {
                    state.pending_model = Some(record.clone());
                    return self.publish_model(&mut state, &record).await;
                }
                self.providers
                    .clear_selection()
                    .map_err(|_| ConnectionError::InvalidSelection)?;
                state.failed = false;
                return Ok(());
            }
            if let Some(record) = state.pending_model.clone() {
                // Persistence completed: retry only publication, retaining the
                // exact authorization of existing turns and credential revision.
                return self.publish_model(&mut state, &record).await;
            }
            self.access
                .invalidate_all(self.providers.as_ref(), self.owner);
            let mut recovery = MetadataMutation {
                access: &self.access,
                providers: self.providers.as_ref(),
                armed: true,
                owner: self.owner,
            };
            let metadata = self.store.load().await?;
            Self::validate_metadata(&metadata)?;
            // Keep the published state failed until ALL restoration has completed.
            // In particular, cleanup persistence may succeed before installation is dropped.
            let mut restored = State {
                metadata,
                failed: false,
                pending_model: None,
                model_save_pending: false,
                cleanup_status: BTreeMap::new(),
            };
            self.restore_locked(&mut restored).await?;
            *state = restored;
            drop(state);
            recovery.armed = false;
            Ok(())
        })
        .await
    }
    pub async fn status(&self, id: Uuid) -> ConnectionResult<()> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let state = self.state.lock().await;
            Self::check_state(&state)?;
            let record = state
                .metadata
                .connections
                .get(&id)
                .cloned()
                .ok_or(ConnectionError::InvalidSelection)?;
            drop(state);
            if record.settings.is_legacy_loopback_http() {
                return Err(ConnectionError::InvalidConfiguration);
            }
            record.settings.validate()?;
            self.validate_adapter_settings(
                &record,
                &record.settings.model,
                record.settings.reasoning_effort,
            )?;
            self.check_ready(&record).await
        })
        .await
    }
    async fn verify_connection_revision(
        &self,
        id: Uuid,
        revision: Uuid,
        cancel: &CancellationToken,
    ) -> ConnectionResult<()> {
        if cancel.is_cancelled() {
            return Err(ConnectionError::Cancelled);
        }
        if self.access.epoch.load(Ordering::SeqCst) != self.owner || self.retired.is_cancelled() {
            return Err(ConnectionError::Revoked);
        }
        let state = self.state.lock().await;
        if cancel.is_cancelled() {
            return Err(ConnectionError::Cancelled);
        }
        if self.access.epoch.load(Ordering::SeqCst) != self.owner || self.retired.is_cancelled() {
            return Err(ConnectionError::Revoked);
        }
        Self::check_state(&state)?;
        if state
            .metadata
            .connections
            .get(&id)
            .is_some_and(|current| current.revision == revision)
        {
            Ok(())
        } else {
            Err(ConnectionError::Revoked)
        }
    }
    /// Discover models for a saved connection under host authority without exposing secrets
    /// or mutating the active selection.
    pub async fn discover_models(
        &self,
        id: Uuid,
        cancel: CancellationToken,
    ) -> ConnectionResult<ModelCatalog> {
        if cancel.is_cancelled() {
            return Err(ConnectionError::Cancelled);
        }
        let (record, registration, descriptor) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ConnectionError::Cancelled),
            _ = self.retired.cancelled() => return Err(ConnectionError::Revoked),
            result = self.run_operation(async {
                let _operation = self.operation().await?;
                let state = self.state.lock().await;
                Self::check_state(&state)?;
                let record = state
                    .metadata
                    .connections
                    .get(&id)
                    .cloned()
                    .ok_or(ConnectionError::InvalidSelection)?;
                drop(state);
                if record.settings.is_legacy_loopback_http() {
                    return Err(ConnectionError::InvalidConfiguration);
                }
                record.settings.validate()?;
                let (registration, descriptor) = self
                    .catalog
                    .adapters()
                    .into_iter()
                    .find(|(r, _)| r.provider == record.settings.provider)
                    .ok_or(ConnectionError::AdapterUnavailable)?;
                Ok((record, registration, descriptor))
            }) => result?,
        };
        let secret = match &record.secret {
            Some(reference) => Some(tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ConnectionError::Cancelled),
                _ = self.retired.cancelled() => return Err(ConnectionError::Revoked),
                result = self.access.secrets.read_mode(record.mode, reference) => result?,
            }),
            None if record.settings.requires_secret => return Err(ConnectionError::MissingSecret),
            None => None,
        };
        self.verify_connection_revision(id, record.revision, &cancel)
            .await?;
        if !descriptor.models.is_empty() {
            drop(secret);
            return Ok(ModelCatalog::Available(
                descriptor
                    .models
                    .into_iter()
                    .map(|model| DiscoveredModel {
                        id: model.id,
                        tools: if model.supports_tools {
                            ToolSupport::Supported
                        } else {
                            ToolSupport::Unsupported
                        },
                    })
                    .collect(),
            ));
        }
        let material = ConnectionMaterial {
            origin: Some(ConnectionRevision::from(&record)),
            settings: record.settings,
            secret,
        };
        let discovery_cancel = cancel.child_token();
        let catalog_result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                discovery_cancel.cancel();
                drop(material);
                return Err(ConnectionError::Cancelled);
            }
            _ = self.retired.cancelled() => {
                discovery_cancel.cancel();
                drop(material);
                return Err(ConnectionError::Revoked);
            }
            result = self.catalog.discover_models(&registration, &material, discovery_cancel.clone()) => {
                drop(material);
                result
            }
        };
        self.verify_connection_revision(id, record.revision, &cancel)
            .await?;
        match catalog_result {
            Ok(catalog) => Ok(catalog),
            Err(AgentError::Cancelled) => Err(ConnectionError::Cancelled),
            Err(AgentError::Provider(ProviderError::Revoked)) => Err(ConnectionError::Revoked),
            Err(
                AgentError::Configuration(_) | AgentError::Provider(ProviderError::InvalidMetadata),
            ) => Err(ConnectionError::InvalidConfiguration),
            Err(_) => Err(ConnectionError::AdapterUnavailable),
        }
    }
    pub async fn create(
        &self,
        settings: ConnectionSettings,
        secret: Option<Secret>,
    ) -> ConnectionResult<ConnectionRecord> {
        let authentication = if settings.requires_secret {
            AuthenticationMethod::ApiKey
        } else {
            AuthenticationMethod::None
        };
        self.run_operation(async {
            let _operation = self.operation().await?;
            self.write_connection(
                None,
                settings,
                secret,
                self.access.secrets.mode(),
                authentication,
            )
            .await
        })
        .await
    }
    pub async fn update(
        &self,
        id: Uuid,
        settings: ConnectionSettings,
        secret: Option<Secret>,
    ) -> ConnectionResult<ConnectionRecord> {
        let authentication = if settings.requires_secret {
            AuthenticationMethod::ApiKey
        } else {
            AuthenticationMethod::None
        };
        self.run_operation(async {
            let _operation = self.operation().await?;
            self.write_connection(
                Some(id),
                settings,
                secret,
                self.access.secrets.mode(),
                authentication,
            )
            .await
        })
        .await
    }
    // The lock serializes the entire mutation, including installation and cleanup.
    #[allow(clippy::significant_drop_tightening)]
    async fn write_connection(
        &self,
        previous: Option<Uuid>,
        settings: ConnectionSettings,
        secret: Option<Secret>,
        mode: SecretMode,
        authentication: AuthenticationMethod,
    ) -> ConnectionResult<ConnectionRecord> {
        settings.validate()?;
        if settings.requires_secret != secret.is_some() {
            return Err(ConnectionError::MissingSecret);
        }
        let descriptor = self
            .catalog
            .adapters()
            .into_iter()
            .find(|(r, _)| r.provider == settings.provider)
            .ok_or(ConnectionError::AdapterUnavailable)?
            .1;
        // An empty catalog is reserved by registration for connection-scoped
        // adapters. This stores a candidate, not proof of remote availability;
        // their factory must validate it before the router can pin inference.
        if !descriptor.models.is_empty()
            && !descriptor.models.iter().any(|m| m.id == settings.model)
        {
            return Err(ConnectionError::InvalidConfiguration);
        }
        if !descriptor.authentication.contains(&authentication) {
            return Err(ConnectionError::InvalidConfiguration);
        }
        let mut state = self.state.lock().await;
        Self::check_state(&state)?;
        if previous.is_none()
            && settings.provider == huginn_core::siwc::SIWC_PROVIDER_ID
            && state
                .metadata
                .connections
                .values()
                .any(|r| r.settings.provider == huginn_core::siwc::SIWC_PROVIDER_ID)
        {
            return Err(ConnectionError::InvalidConfiguration);
        }
        let id = previous.unwrap_or_else(Uuid::new_v4);
        let old = match previous {
            Some(id) => Some(
                state
                    .metadata
                    .connections
                    .get(&id)
                    .cloned()
                    .ok_or(ConnectionError::InvalidSelection)?,
            ),
            None => None,
        };
        let record = ConnectionRecord {
            id,
            revision: Uuid::new_v4(),
            settings,
            secret: secret.as_ref().map(|_| SecretReference::new()),
            mode,
        };
        self.validate_adapter_settings(
            &record,
            &record.settings.model,
            record.settings.reasoning_effort,
        )?;
        let mut intent = state.metadata.clone();
        if let Some(old) = &old {
            intent.connections.remove(&old.id);
            if intent.selected == Some(old.id) {
                intent.selected = None;
            }
            if let Some(reference) = &old.secret {
                intent.cleanup.insert(reference.clone(), old.mode);
            }
        }
        if let Some(reference) = &record.secret {
            intent.cleanup.insert(reference.clone(), record.mode);
        }
        // Revocation precedes awaited durable intent: even a failed rotation cannot retain old turns.
        if old.is_some() {
            self.invalidate(id).await;
        }
        self.persist(&mut state, intent).await?;
        if let (Some(reference), Some(secret)) = (&record.secret, &secret) {
            // Cancellation/drop leaves a durable orphan intent for the next open/reconcile.
            self.access
                .secrets
                .write_mode(record.mode, reference, secret)
                .await?;
        }
        let mut commit = state.metadata.clone();
        if let Some(reference) = &record.secret {
            commit.cleanup.remove(reference);
        }
        commit.connections.insert(id, record.clone());
        self.persist(&mut state, commit).await?;
        self.install(&record).await?;
        // Selection must be explicit after rotation; old turns never adopt replacements.
        if let Err(error) = self.reconcile_locked(&mut state).await {
            if state.failed || !state.cleanup_status.values().any(|e| *e == error) {
                return Err(error);
            }
        }
        Ok(record)
    }
    // Keep persistence and runtime selection in the same serialized transition.
    #[allow(clippy::significant_drop_tightening)]
    pub async fn select(&self, id: Uuid) -> ConnectionResult<ModelSelection> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            self.select_locked(id).await
        })
        .await
    }
    /// A model preference is not credential rotation: retain the authorization
    /// identity so already pinned turns continue with their original model.
    pub async fn select_model(&self, id: Uuid, model: String) -> ConnectionResult<ModelSelection> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let mut state = self.state.lock().await;
            Self::check_state(&state)?;
            let mut record = state
                .metadata
                .connections
                .get(&id)
                .cloned()
                .ok_or(ConnectionError::InvalidSelection)?;
            record.settings.model = model;
            if record.settings.reasoning_effort.is_some() {
                match self.validate_adapter_settings(
                    &record,
                    &record.settings.model,
                    record.settings.reasoning_effort,
                ) {
                    Ok(()) => {}
                    Err(ConnectionError::InvalidConfiguration) => {
                        record.settings.reasoning_effort = None;
                    }
                    Err(error) => return Err(error),
                }
            }
            record.settings.validate()?;
            let descriptor = self
                .catalog
                .adapters()
                .into_iter()
                .find(|(r, _)| r.provider == record.settings.provider)
                .ok_or(ConnectionError::AdapterUnavailable)?
                .1;
            if !descriptor.models.is_empty()
                && !descriptor
                    .models
                    .iter()
                    .any(|m| m.id == record.settings.model)
            {
                return Err(ConnectionError::InvalidSelection);
            }
            self.apply_selection_update(&mut state, id, record).await
        })
        .await
    }
    /// Update the reasoning effort preference for the NEXT turn on a saved connection.
    /// Retains the authorization identity so already pinned turns keep their original setting.
    pub async fn select_reasoning_effort(
        &self,
        id: Uuid,
        effort: Option<huginn_core::providers::ReasoningEffort>,
    ) -> ConnectionResult<ModelSelection> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let mut state = self.state.lock().await;
            Self::check_state(&state)?;
            let mut record = state
                .metadata
                .connections
                .get(&id)
                .cloned()
                .ok_or(ConnectionError::InvalidSelection)?;
            record.settings.reasoning_effort = effort;
            record.settings.validate()?;
            self.validate_adapter_settings(&record, &record.settings.model, effort)?;
            self.apply_selection_update(&mut state, id, record).await
        })
        .await
    }
    /// Shared selection persistence and publication transition preserving the
    /// `model_save_pending`, `failed`, and `pending_model` write order used by `recover`.
    async fn apply_selection_update(
        &self,
        state: &mut State,
        id: Uuid,
        record: ConnectionRecord,
    ) -> ConnectionResult<ModelSelection> {
        self.validate_adapter_settings(
            &record,
            &record.settings.model,
            record.settings.reasoning_effort,
        )?;
        self.check_secret(&record).await?;
        if self.access.identity(id).is_err() {
            self.install(&record).await?;
        }
        let mut next = state.metadata.clone();
        next.connections.insert(id, record.clone());
        next.selected = Some(id);
        self.providers
            .clear_selection()
            .map_err(|_| ConnectionError::InvalidSelection)?;
        state.model_save_pending = true;
        self.persist(state, next).await?;
        state.model_save_pending = false;
        // No await between confirmed persistence and arming recovery. Keep
        // the state lock until publication succeeds or its guard is dropped.
        state.failed = true;
        state.pending_model = Some(record.clone());
        self.publish_model(state, &record).await?;
        Ok(ModelSelection {
            connection: self.access.identity(id)?,
            model: record.settings.model,
            reasoning_effort: record.settings.reasoning_effort,
        })
    }
    async fn publish_model(
        &self,
        state: &mut State,
        record: &ConnectionRecord,
    ) -> ConnectionResult<()> {
        let mut publication = ModelPublication {
            manager: self,
            armed: true,
        };
        match self.access.identity(record.id) {
            Ok(identity) => {
                self.access.bind(identity.clone(), record.clone())?;
                match self.select_runtime(record).await {
                    Ok(_) => {}
                    Err(ConnectionError::Revoked) => {
                        self.access.unbind(record.id);
                        self.install(record).await?;
                        self.select_runtime(record).await?;
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(ConnectionError::Revoked) => {
                self.install(record).await?;
                self.select_runtime(record).await?;
            }
            Err(error) => return Err(error),
        }
        state.pending_model = None;
        state.failed = false;
        publication.armed = false;
        Ok(())
    }
    #[allow(clippy::significant_drop_tightening)]
    async fn select_locked(&self, id: Uuid) -> ConnectionResult<ModelSelection> {
        let mut state = self.state.lock().await;
        Self::check_state(&state)?;
        self.providers
            .clear_selection()
            .map_err(|_| ConnectionError::InvalidSelection)?;
        let record = state
            .metadata
            .connections
            .get(&id)
            .cloned()
            .ok_or(ConnectionError::InvalidSelection)?;
        if record.settings.is_legacy_loopback_http() {
            return Err(ConnectionError::InvalidConfiguration);
        }
        record.settings.validate()?;
        self.validate_adapter_settings(
            &record,
            &record.settings.model,
            record.settings.reasoning_effort,
        )?;
        self.check_secret(&record).await?;
        if self.access.identity(id).is_err() {
            self.install(&record).await?;
        }
        let mut next = state.metadata.clone();
        next.selected = Some(id);
        self.persist(&mut state, next).await?;
        self.select_runtime(&record).await
    }
    // Durable revocation and cleanup are one serialized metadata mutation.
    #[allow(clippy::significant_drop_tightening)]
    pub async fn revoke(&self, id: Uuid) -> ConnectionResult<()> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let mut state = self.state.lock().await;
            self.revoke_locked(&mut state, id).await
        })
        .await
    }
    async fn revoke_locked(&self, state: &mut State, id: Uuid) -> ConnectionResult<()> {
        Self::check_state(state)?;
        let record = state
            .metadata
            .connections
            .get(&id)
            .cloned()
            .ok_or(ConnectionError::InvalidSelection)?;
        self.invalidate(id).await;
        let mut next = state.metadata.clone();
        next.connections.remove(&id);
        if next.selected == Some(id) {
            next.selected = None;
        }
        if let Some(reference) = record.secret {
            next.cleanup.insert(reference, record.mode);
        }
        self.persist(state, next).await?;
        self.reconcile_locked(state).await
    }
    pub async fn reconcile(&self) -> ConnectionResult<()> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let mut state = self.state.lock().await;
            Self::check_state(&state)?;
            self.reconcile_locked(&mut state).await
        })
        .await
    }
    async fn reconcile_locked(&self, state: &mut State) -> ConnectionResult<()> {
        let mut next = state.metadata.clone();
        state.cleanup_status.clear();
        for (reference, mode) in &state.metadata.cleanup {
            // Never garbage-collect a live reference, including corrupted metadata.
            if state
                .metadata
                .connections
                .values()
                .any(|r| r.secret.as_ref() == Some(reference))
            {
                return Err(ConnectionError::Metadata);
            }
            {
                if let Err(error) = self.access.secrets.delete_mode(*mode, reference).await {
                    state.cleanup_status.insert(reference.clone(), error);
                    continue;
                }
            }
            next.cleanup.remove(reference);
        }
        if next != state.metadata {
            self.persist(state, next).await?;
        }
        state
            .cleanup_status
            .values()
            .next()
            .copied()
            .map_or(Ok(()), Err)
    }
    /// Pending cleanup failures, without exposing credential bytes. Reconcile retries them.
    pub async fn cleanup_status(
        &self,
    ) -> ConnectionResult<BTreeMap<SecretReference, ConnectionError>> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            let state = self.state.lock().await;
            Self::check_state(&state)?;
            Ok(state.cleanup_status.clone())
        })
        .await
    }
    pub async fn resolve(&self, inputs: ConnectionInputs) -> ConnectionResult<ResolvedConnection> {
        self.run_operation(async {
            let _operation = self.operation().await?;
            if let Some((choice, provenance)) = inputs.highest() {
                let id = match choice {
                    ConnectionChoice::Stored(id) => id,
                    ConnectionChoice::Explicit { settings, secret } => {
                        let mut publication = ModelPublication {
                            manager: self,
                            armed: true,
                        };
                        // Clear before validation/I/O too: an invalid winner must never
                        // leave a lower-precedence connection usable for new turns.
                        let state = self.state.lock().await;
                        Self::check_state(&state)?;
                        self.providers
                            .clear_selection()
                            .map_err(|_| ConnectionError::InvalidSelection)?;
                        drop(state);
                        let id = Uuid::new_v4();
                        let record = ConnectionRecord {
                            id,
                            revision: Uuid::new_v4(),
                            mode: self.access.secrets.mode(),
                            secret: None,
                            settings: settings.clone(),
                        };
                        settings.validate()?;
                        if settings.requires_secret != secret.is_some() {
                            return Err(ConnectionError::MissingSecret);
                        }
                        self.validate_adapter_settings(
                            &record,
                            &settings.model,
                            settings.reasoning_effort,
                        )?;
                        let identity = self.install(&record).await?;
                        self.access
                            .bind_runtime(identity.clone(), settings.clone(), secret)?;
                        let selection = ModelSelection {
                            connection: identity,
                            model: settings.model,
                            reasoning_effort: settings.reasoning_effort,
                        };
                        let staged = self
                            .providers
                            .execute(
                                ProviderAction::StageSelection(selection.clone()),
                                CancellationToken::new(),
                            )
                            .await
                            .map_err(|_| ConnectionError::InvalidSelection)?;
                        if staged != ProviderActionOutput::Staged(selection.clone()) {
                            return Err(ConnectionError::InvalidSelection);
                        }
                        self.providers
                            .publish_selection(
                                &selection,
                                SelectionMode::Managed(SecretMode::Ephemeral),
                            )
                            .map_err(|_| ConnectionError::InvalidSelection)?;
                        publication.armed = false;
                        return Ok(ResolvedConnection {
                            selection: Some(selection),
                            provenance,
                        });
                    }
                };
                return Ok(ResolvedConnection {
                    selection: Some(self.select_locked(id).await?),
                    provenance,
                });
            }
            let selected = {
                let state = self.state.lock().await;
                Self::check_state(&state)?;
                state.metadata.selected
            };
            match selected {
                Some(id) => Ok(ResolvedConnection {
                    selection: Some(self.select_locked(id).await?),
                    provenance: ConnectionProvenance::Persisted,
                }),
                None => Ok(ResolvedConnection {
                    selection: None,
                    provenance: ConnectionProvenance::Unconfigured,
                }),
            }
        })
        .await
    }
}

#[async_trait]
impl ConnectionManagement for ConnectionManager {
    fn subscribe(&self) -> tokio::sync::watch::Receiver<ConnectionSnapshot> {
        self.providers.subscribe()
    }
    async fn recover(&self) -> ConnectionResult<()> {
        self.recover().await
    }
    async fn list(&self) -> ConnectionResult<Vec<ConnectionRecord>> {
        self.list().await
    }
    async fn status(&self, id: Uuid) -> ConnectionResult<()> {
        self.status(id).await
    }
    async fn save(
        &self,
        id: Option<Uuid>,
        settings: ConnectionSettings,
        secret: Option<Secret>,
        mode: SecretMode,
    ) -> ConnectionResult<ConnectionRecord> {
        let authentication = if settings.requires_secret {
            AuthenticationMethod::ApiKey
        } else {
            AuthenticationMethod::None
        };
        self.run_operation(async {
            let _operation = self.operation().await?;
            self.write_connection(id, settings, secret, mode, authentication)
                .await
        })
        .await
    }
    async fn select_model(&self, id: Uuid, model: String) -> ConnectionResult<ModelSelection> {
        self.select_model(id, model).await
    }
    async fn select_reasoning_effort(
        &self,
        id: Uuid,
        effort: Option<huginn_core::providers::ReasoningEffort>,
    ) -> ConnectionResult<ModelSelection> {
        self.select_reasoning_effort(id, effort).await
    }
    async fn discover_models(
        &self,
        id: Uuid,
        cancel: CancellationToken,
    ) -> ConnectionResult<ModelCatalog> {
        self.discover_models(id, cancel).await
    }
    async fn revoke(&self, id: Uuid) -> ConnectionResult<()> {
        self.revoke(id).await
    }
    async fn sign_in_siwc(&self, cancel: CancellationToken) -> ConnectionResult<ConnectionRecord> {
        self.sign_in_siwc(cancel).await
    }
    async fn revoke_with_report(
        &self,
        id: Uuid,
        cancel: CancellationToken,
    ) -> ConnectionResult<String> {
        self.revoke_with_report(id, cancel).await
    }
}

fn siwc_record(state: &State, origin: ConnectionRevision) -> ConnectionResult<&ConnectionRecord> {
    ConnectionManager::check_state(state)?;
    state
        .metadata
        .connections
        .get(&origin.id)
        .filter(|r| {
            r.revision == origin.revision
                && r.settings.provider == huginn_core::siwc::SIWC_PROVIDER_ID
        })
        .ok_or(ConnectionError::Revoked)
}

#[async_trait]
impl huginn_core::siwc::SiwcCredentialPersistence for ConnectionManager {
    async fn persist_rotated(
        &self,
        origin: ConnectionRevision,
        credentials: &huginn_core::siwc::SiwcCredentials,
    ) -> huginn_core::Result<()> {
        let secret = Secret::new(credentials.to_secret_json()?)?;
        self.run_operation(async {
            let _operation = self.operation().await?;
            let state = self.state.lock().await;
            let record = siwc_record(&state, origin)?;
            let reference = record
                .secret
                .as_ref()
                .ok_or(ConnectionError::MissingSecret)?;
            let current_secret = self
                .access
                .secrets
                .read_mode(record.mode, reference)
                .await?;
            let current_creds =
                huginn_core::siwc::SiwcCredentials::from_secret_json(current_secret.expose())
                    .map_err(|_| ConnectionError::InvalidConfiguration)?;
            if current_creds.host_id != credentials.host_id
                || current_creds.account_sub != credentials.account_sub
            {
                return Err(ConnectionError::Revoked);
            }
            self.access
                .secrets
                .write_mode(record.mode, reference, &secret)
                .await
        })
        .await?;
        Ok(())
    }

    async fn load_latest(
        &self,
        origin: ConnectionRevision,
    ) -> huginn_core::Result<Option<huginn_core::siwc::SiwcCredentials>> {
        let secret = self
            .run_operation(async {
                let _operation = self.operation().await?;
                let state = self.state.lock().await;
                let record = siwc_record(&state, origin)?;
                let Some(reference) = record.secret.as_ref() else {
                    return Ok(None);
                };
                match self.access.secrets.read_mode(record.mode, reference).await {
                    Ok(secret) => Ok(Some(secret)),
                    Err(ConnectionError::MissingSecret) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await?;
        secret
            .map(|secret| huginn_core::siwc::SiwcCredentials::from_secret_json(secret.expose()))
            .transpose()
    }
}

/// Publish management independently from the optional UI service.
pub struct ConnectionsPlugin(pub Arc<ConnectionManager>);
struct ManagerLease(Arc<ConnectionManager>);
impl Drop for ManagerLease {
    fn drop(&mut self) {
        let lifecycle = self
            .0
            .access
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.0
            .access
            .invalidate_all(self.0.providers.as_ref(), self.0.owner);
        let _ = self.0.access.epoch.compare_exchange(
            self.0.owner,
            self.0.owner + 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        self.0.retired.cancel();
        drop(lifecycle);
    }
}
#[async_trait]
impl huginn_core::kernel::Plugin for ConnectionsPlugin {
    fn manifest(&self) -> huginn_core::kernel::Manifest {
        huginn_core::kernel::Manifest {
            id: "builtin.providers.connections".into(),
            provides: vec![connections_id()],
            requires: vec![
                crate::providers::providers_id(),
                crate::providers::catalog_id(),
            ],
        }
    }
    async fn activate(
        &mut self,
        ctx: &mut huginn_core::kernel::PluginContext,
    ) -> huginn_core::Result<()> {
        ctx.resolve::<ProvidersService>(&crate::providers::providers_id())?;
        ctx.resolve::<ProviderCatalogService>(&crate::providers::catalog_id())?;
        ctx.own_resource(ManagerLease(self.0.clone()));
        ctx.provide(connections_id(), ConnectionsService(self.0.clone()))
    }
}
