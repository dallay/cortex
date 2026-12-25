//! SIWC runtime: per-registration token access with a journaled,
//! serialized refresh, provider construction and the administrator
//! management port.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rook_core::siwc::{
    siwc_provider_id, RegistrationId, SiwcAccountError, SiwcAccountView, SiwcAccountsPort,
    SiwcAccountsSnapshot, SiwcConnectionState, SiwcDisconnectOutcome, SiwcModel,
    SIWC_USAGE_SETTINGS_URL,
};
use rook_core::ProviderPort;
use shared_kernel::{CortexError, CortexResult};

use super::oauth::{DiscoveryError, RefreshError, Revocation, SiwcEndpoints, SiwcOAuthClient};
use super::provider::SiwcProvider;
use super::store::{CredentialGeneration, SiwcStore, StoreError};

type ChangeCallback = Arc<dyn Fn() + Send + Sync>;

type RegistrationLock = Arc<tokio::sync::RwLock<()>>;

/// The registration's exclusive side, owned so it can move into the
/// blocking task that persists a change.
type Exclusive = tokio::sync::OwnedRwLockWriteGuard<()>;

/// Owned handles required to persist a registration independently of a
/// cancelled request. No refresh task retains a borrow of the HTTP handler.
struct PersistenceContext {
    store: Arc<SiwcStore>,
    callback: Option<ChangeCallback>,
}

impl PersistenceContext {
    /// Run a store mutation (encrypt, write, fsync) on the blocking pool so
    /// slow storage never stalls an async worker.
    ///
    /// The registration's exclusive guard moves into the blocking task and
    /// is handed back only when the mutation has finished. If the caller is
    /// cancelled meanwhile, the guard is released by the task itself after
    /// the write, so no other change, refresh or dispatch can start before
    /// it or overtake it: journal ordering, exclusive account locks and the
    /// single refresh owner hold exactly as with an inline call. On error
    /// the guard is released (after the mutation) and not returned; every
    /// caller stops there.
    async fn write<T: Send + 'static>(
        &self,
        exclusive: Exclusive,
        id: &RegistrationId,
        op: impl FnOnce(&SiwcStore, &RegistrationId) -> Result<T, StoreError> + Send + 'static,
        should_notify: impl FnOnce(&Result<T, StoreError>) -> bool + Send + 'static,
    ) -> Result<(Exclusive, T), StoreError> {
        let store = self.store.clone();
        let id = id.clone();
        let callback = self.callback.clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let result = op(&store, &id);
            if should_notify(&result) {
                if let Some(callback) = callback {
                    // The callback schedules its registry rebuild on the runtime.
                    let _entered = handle.enter();
                    callback();
                }
            }
            result.map(|output| (exclusive, output))
        })
        .await
        .unwrap_or(Err(StoreError::Io))
    }
}

/// Held from the final state/model check until the upstream request has been
/// initiated (response headers received). Disable, disconnect, refresh and
/// model changes take the write side, so they wait for in-flight initiations
/// and no request is initiated after they begin.
pub(crate) type DispatchGuard = tokio::sync::OwnedRwLockReadGuard<()>;

const INFERENCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Shared SIWC state for one Rook process.
pub struct SiwcRuntime {
    store: Arc<SiwcStore>,
    oauth: SiwcOAuthClient,
    inference: reqwest::Client,
    locks: Mutex<HashMap<RegistrationId, RegistrationLock>>,
    on_change: Mutex<Option<ChangeCallback>>,
    #[cfg(test)]
    pub(crate) before_send: Mutex<Option<TestBarriers>>,
    /// Test seam: pauses an upstream 401 before it is applied.
    #[cfg(test)]
    pub(crate) before_unauthorized: Mutex<Option<TestBarriers>>,
    /// Test seam: pauses a successful discovery before its models apply.
    #[cfg(test)]
    pub(crate) before_models: Mutex<Option<TestBarriers>>,
}

#[cfg(test)]
pub(crate) type TestBarriers = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

/// Wait on a test seam's barriers, if installed (cloned out of the std
/// mutex before awaiting).
#[cfg(test)]
pub(crate) async fn pause_at(seam: &Mutex<Option<TestBarriers>>) {
    let barriers = seam.lock().ok().and_then(|slot| slot.clone());
    if let Some((reached, resume)) = barriers {
        reached.wait().await;
        resume.wait().await;
    }
}

impl std::fmt::Debug for SiwcRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiwcRuntime").finish_non_exhaustive()
    }
}

/// Client-facing reason a registration cannot serve a request. Messages are
/// static and never start with `provider `/`model ` (reserved for
/// allowlist codes).
pub(crate) fn unavailable(state: SiwcConnectionState) -> CortexError {
    let reason = match state {
        SiwcConnectionState::Disabled => "is disabled by the administrator",
        SiwcConnectionState::TransferPending => "is being transferred to another runtime",
        SiwcConnectionState::ReauthorizationRequired => "requires reauthorization",
        SiwcConnectionState::Disconnected | SiwcConnectionState::RevocationUnconfirmed => {
            "has been disconnected"
        }
        _ => "is not available",
    };
    CortexError::forbidden(format!("Sign in with ChatGPT registration {reason}"))
}

impl SiwcRuntime {
    pub fn new(store: Arc<SiwcStore>, endpoints: SiwcEndpoints) -> anyhow::Result<Arc<Self>> {
        // Fail closed: a client that could not be built with these settings
        // (notably redirects disabled) is never replaced by a default one.
        // HTTPS-only outside the exact loopback fixture boundary, like the
        // OAuth client.
        let inference = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(INFERENCE_TIMEOUT)
            .https_only(endpoints.is_official())
            .build()?;
        Ok(Arc::new(Self {
            store,
            oauth: SiwcOAuthClient::new(endpoints)?,
            inference,
            locks: Mutex::new(HashMap::new()),
            on_change: Mutex::new(None),
            #[cfg(test)]
            before_send: Mutex::new(None),
            #[cfg(test)]
            before_unauthorized: Mutex::new(None),
            #[cfg(test)]
            before_models: Mutex::new(None),
        }))
    }

    pub(crate) fn inference(&self) -> &reqwest::Client {
        &self.inference
    }

    pub fn store(&self) -> &Arc<SiwcStore> {
        &self.store
    }

    pub(crate) fn oauth(&self) -> &SiwcOAuthClient {
        &self.oauth
    }

    /// Called after changes that alter the provider set or their models.
    pub fn set_on_change(&self, callback: ChangeCallback) {
        if let Ok(mut slot) = self.on_change.lock() {
            *slot = Some(callback);
        }
    }

    /// Registry publication belongs to the task that owns the durable state
    /// change, not the HTTP request awaiting it. A cancelled caller must not
    /// lose notification of a successful (or fail-closed in-memory) mutation.
    async fn persisted_notifying<T: Send + 'static>(
        &self,
        exclusive: Exclusive,
        id: &RegistrationId,
        op: impl FnOnce(&SiwcStore, &RegistrationId) -> Result<T, StoreError> + Send + 'static,
        should_notify: impl FnOnce(&Result<T, StoreError>) -> bool + Send + 'static,
    ) -> Result<(Exclusive, T), StoreError> {
        self.persistence_context()
            .write(exclusive, id, op, should_notify)
            .await
    }

    fn persistence_context(&self) -> PersistenceContext {
        PersistenceContext {
            store: self.store.clone(),
            callback: self.on_change.lock().ok().and_then(|slot| slot.clone()),
        }
    }

    async fn exclusive(&self, id: &RegistrationId) -> Exclusive {
        self.registration_lock(id).write_owned().await
    }

    #[cfg(test)]
    pub(crate) async fn wait_until_registration_idle(&self, id: &RegistrationId) {
        drop(self.exclusive(id).await);
    }

    fn registration_lock(&self, id: &RegistrationId) -> RegistrationLock {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.entry(id.clone()).or_default().clone()
    }

    /// One provider per registration that has not been disconnected.
    pub fn providers(self: &Arc<Self>) -> Vec<Arc<dyn ProviderPort>> {
        self.store
            .registrations()
            .into_iter()
            .filter(|registration| {
                !matches!(
                    registration.state,
                    SiwcConnectionState::Disconnected | SiwcConnectionState::RevocationUnconfirmed
                )
            })
            .map(|registration| {
                Arc::new(SiwcProvider::new(
                    self.clone(),
                    registration.id,
                    registration.models,
                )) as Arc<dyn ProviderPort>
            })
            .collect()
    }

    pub(crate) fn state(&self, id: &RegistrationId) -> Option<SiwcConnectionState> {
        self.store
            .registration(id)
            .map(|registration| registration.state)
    }

    /// Check state (and, for inference, that `model` is still an eligible
    /// slug) and return a usable token, its credential generation (for
    /// [`Self::upstream_unauthorized`]) and the dispatch guard.
    /// Refreshes once, under the write side, when the token is near expiry.
    pub(crate) async fn dispatch(
        &self,
        id: &RegistrationId,
        model: Option<&str>,
    ) -> CortexResult<(DispatchGuard, String, CredentialGeneration)> {
        let lock = self.registration_lock(id);
        for _ in 0..2 {
            let guard = lock.clone().read_owned().await;
            let registration = self
                .store
                .registration(id)
                .ok_or_else(|| unavailable(SiwcConnectionState::Disconnected))?;
            if registration.state != SiwcConnectionState::Ready {
                return Err(unavailable(registration.state));
            }
            if let Some(model) = model {
                if !registration.models.iter().any(|m| m.slug == model) {
                    return Err(CortexError::invalid_request(
                        "Sign in with ChatGPT model is not available for this registration",
                    ));
                }
            }
            let (current, generation) = self
                .store
                .dispatch_credentials(id)
                .ok_or_else(|| unavailable(SiwcConnectionState::ReauthorizationRequired))?;
            if !current.needs_refresh(chrono::Utc::now().timestamp()) {
                return Ok((guard, current.access_token, generation));
            }
            drop(guard);
            let exclusive = lock.clone().write_owned().await;
            self.refresh_locked(exclusive, id).await?;
        }
        Err(CortexError::provider(
            "Sign in with ChatGPT token is not usable after refresh",
        ))
    }

    /// Refresh under the registration's write lock, held until it ends.
    async fn refresh_locked(&self, exclusive: Exclusive, id: &RegistrationId) -> CortexResult<()> {
        let state = self
            .state(id)
            .ok_or_else(|| unavailable(SiwcConnectionState::Disconnected))?;
        if state != SiwcConnectionState::Ready {
            return Err(unavailable(state));
        }
        let still_expiring = self
            .store
            .credentials(id)
            .is_some_and(|current| current.needs_refresh(chrono::Utc::now().timestamp()));
        if !still_expiring {
            return Ok(());
        }
        // The entire transaction owns the exclusive guard before journaling.
        // Dropping the caller's JoinHandle detaches (rather than cancels) it:
        // a committed refresh must settle even if the request disappears.
        let persistence = self.persistence_context();
        let oauth = self.oauth.clone();
        let id = id.clone();
        tokio::spawn(async move {
            Self::refresh_transaction(persistence, oauth, exclusive, id, state).await
        })
        .await
        .unwrap_or_else(|_| {
            Err(CortexError::provider(
                "Sign in with ChatGPT refresh did not settle",
            ))
        })
    }

    async fn refresh_transaction(
        persistence: PersistenceContext,
        oauth: SiwcOAuthClient,
        exclusive: Exclusive,
        id: RegistrationId,
        previous: SiwcConnectionState,
    ) -> CortexResult<()> {
        let (exclusive, current) = match persistence
            .write(exclusive, &id, SiwcStore::begin_refresh, |_| false)
            .await
        {
            Ok(begun) => begun,
            // The journal could not be written: nothing is sent upstream.
            Err(StoreError::Io) => {
                return Err(CortexError::provider(
                    "Sign in with ChatGPT state could not be persisted; refresh not attempted",
                ))
            }
            Err(_) => {
                return Err(unavailable(
                    persistence
                        .store
                        .registration(&id)
                        .map(|row| row.state)
                        .unwrap_or(previous),
                ))
            }
        };
        match oauth.refresh(&current).await {
            Ok(rotated) => persistence
                .write(
                    exclusive,
                    &id,
                    move |store, id| store.complete_refresh(id, rotated),
                    |_| false,
                )
                .await
                .map(|_| ())
                .map_err(|_| unavailable(SiwcConnectionState::ReauthorizationRequired)),
            Err(RefreshError::Transient) => {
                let _ = persistence
                    .write(exclusive, &id, SiwcStore::abort_refresh, |_| false)
                    .await;
                Err(CortexError::provider(
                    "Sign in with ChatGPT token refresh is temporarily unavailable",
                ))
            }
            Err(
                RefreshError::Rejected | RefreshError::Ambiguous | RefreshError::IdentityMismatch,
            ) => {
                let _ = persistence
                    .write(exclusive, &id, SiwcStore::require_reauthorization, |_| true)
                    .await;
                Err(unavailable(SiwcConnectionState::ReauthorizationRequired))
            }
        }
    }

    /// The upstream rejected the access token of `generation`: stop dispatch
    /// until a returning sign-in, unless the registration has meanwhile been
    /// refreshed, re-signed-in, disabled, transferred or disconnected. Runs
    /// under the registration's exclusive side, like every other state
    /// change; nothing is retried.
    pub(crate) async fn upstream_unauthorized(
        &self,
        id: &RegistrationId,
        generation: CredentialGeneration,
    ) {
        #[cfg(test)]
        pause_at(&self.before_unauthorized).await;
        let exclusive = self.exclusive(id).await;
        // A persistence failure still invalidated dispatch in memory.
        let _ = self
            .persisted_notifying(
                exclusive,
                id,
                move |store, id| store.reject_credentials(id, generation),
                |result| !matches!(result, Ok(false) | Err(StoreError::NotFound)),
            )
            .await;
    }

    fn view(&self, registration: super::store::StoredRegistration) -> SiwcAccountView {
        SiwcAccountView {
            provider_id: siwc_provider_id(&registration.id).to_string(),
            id: registration.id,
            label: registration.label,
            email: registration.email,
            state: registration.state,
            models: registration.models,
            linked_at: Some(registration.linked_at),
            models_discovered_at: registration.models_discovered_at,
        }
    }
}

fn account_error(error: StoreError) -> SiwcAccountError {
    match error {
        StoreError::NotFound => SiwcAccountError::NotFound,
        StoreError::Busy => SiwcAccountError::Busy,
        StoreError::Invalid | StoreError::IdentityMismatch => {
            SiwcAccountError::ReauthorizationRequired
        }
        StoreError::Exists | StoreError::Limit | StoreError::Io => SiwcAccountError::Unavailable,
    }
}

#[async_trait]
impl SiwcAccountsPort for SiwcRuntime {
    async fn snapshot(&self) -> SiwcAccountsSnapshot {
        let accounts: Vec<SiwcAccountView> = self
            .store
            .registrations()
            .into_iter()
            .map(|registration| self.view(registration))
            .collect();
        SiwcAccountsSnapshot {
            state: if accounts.is_empty() {
                SiwcConnectionState::AuthorizationRequired
            } else {
                SiwcConnectionState::Ready
            },
            host_id: self.store.host_id(),
            accounts,
            usage_settings_url: SIWC_USAGE_SETTINGS_URL,
        }
    }

    async fn set_disabled(
        &self,
        id: &RegistrationId,
        disabled: bool,
    ) -> Result<(), SiwcAccountError> {
        let exclusive = self.exclusive(id).await;
        let target = if disabled {
            SiwcConnectionState::Disabled
        } else {
            SiwcConnectionState::Ready
        };
        self.persisted_notifying(
            exclusive,
            id,
            move |store, id| store.set_state(id, target),
            Result::is_ok,
        )
        .await
        .map_err(account_error)?;
        Ok(())
    }

    async fn discover_models(
        &self,
        id: &RegistrationId,
    ) -> Result<Vec<SiwcModel>, SiwcAccountError> {
        let (guard, token, generation) =
            self.dispatch(id, None)
                .await
                .map_err(|_| match self.state(id) {
                    None => SiwcAccountError::NotFound,
                    Some(SiwcConnectionState::Ready) => SiwcAccountError::Unavailable,
                    Some(_) => SiwcAccountError::ReauthorizationRequired,
                })?;
        let listed = self.oauth.list_models(&token).await;
        drop(guard);
        let models = match listed {
            Ok(models) => models,
            Err(DiscoveryError::Unauthorized) => {
                self.upstream_unauthorized(id, generation).await;
                return Err(SiwcAccountError::ReauthorizationRequired);
            }
            Err(_) => return Err(SiwcAccountError::DiscoveryFailed),
        };
        #[cfg(test)]
        pause_at(&self.before_models).await;
        let exclusive = self.exclusive(id).await;
        let listed = models.clone();
        self.persisted_notifying(
            exclusive,
            id,
            move |store, id| store.set_discovered_models(id, listed, generation),
            Result::is_ok,
        )
        .await
        .map_err(account_error)?;
        Ok(models)
    }

    async fn disconnect(
        &self,
        id: &RegistrationId,
    ) -> Result<SiwcDisconnectOutcome, SiwcAccountError> {
        // Waits for in-flight request initiations; none can start afterwards.
        let exclusive = self.exclusive(id).await;
        // Dispatch stops here, before any network I/O. If the tombstone
        // cannot be journaled nothing is revoked and the failure is reported.
        let (exclusive, credentials) = self
            .persisted_notifying(exclusive, id, SiwcStore::begin_disconnect, |result| {
                !matches!(result, Err(StoreError::NotFound))
            })
            .await
            .map_err(account_error)?;
        let confirmed = match &credentials {
            Some(credentials) => self.oauth.revoke(credentials).await == Revocation::Confirmed,
            None => self.state(id) == Some(SiwcConnectionState::Disconnected),
        };
        self.persisted_notifying(
            exclusive,
            id,
            move |store, id| store.finish_disconnect(id, confirmed),
            |_| true,
        )
        .await
        .map_err(|_| SiwcAccountError::Unavailable)?;
        Ok(if confirmed {
            SiwcDisconnectOutcome::Disconnected
        } else {
            SiwcDisconnectOutcome::RevocationUnconfirmed
        })
    }
}
