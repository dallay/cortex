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
use super::store::{SiwcStore, StoreError};

type ChangeCallback = Arc<dyn Fn() + Send + Sync>;

type RegistrationLock = Arc<tokio::sync::RwLock<()>>;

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
    pub(crate) before_send: Mutex<Option<(Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>)>>,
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
        let inference = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(INFERENCE_TIMEOUT)
            .build()?;
        Ok(Arc::new(Self {
            store,
            oauth: SiwcOAuthClient::new(endpoints)?,
            inference,
            locks: Mutex::new(HashMap::new()),
            on_change: Mutex::new(None),
            #[cfg(test)]
            before_send: Mutex::new(None),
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

    fn notify(&self) {
        let callback = self.on_change.lock().ok().and_then(|slot| slot.clone());
        if let Some(callback) = callback {
            callback();
        }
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
    /// slug) and return a usable token together with the dispatch guard.
    /// Refreshes once, under the write side, when the token is near expiry.
    pub(crate) async fn dispatch(
        &self,
        id: &RegistrationId,
        model: Option<&str>,
    ) -> CortexResult<(DispatchGuard, String)> {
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
            let current = self
                .store
                .credentials(id)
                .ok_or_else(|| unavailable(SiwcConnectionState::ReauthorizationRequired))?;
            if !current.needs_refresh(chrono::Utc::now().timestamp()) {
                return Ok((guard, current.access_token));
            }
            drop(guard);
            let _exclusive = lock.write().await;
            self.refresh_locked(id).await?;
        }
        Err(CortexError::provider(
            "Sign in with ChatGPT token is not usable after refresh",
        ))
    }

    /// Refresh under the registration's write lock (caller holds it).
    async fn refresh_locked(&self, id: &RegistrationId) -> CortexResult<()> {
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
        let current = match self.store.begin_refresh(id) {
            Ok(current) => current,
            // The journal could not be written: nothing is sent upstream.
            Err(StoreError::Io) => {
                return Err(CortexError::provider(
                    "Sign in with ChatGPT state could not be persisted; refresh not attempted",
                ))
            }
            Err(_) => return Err(unavailable(self.state(id).unwrap_or(state))),
        };
        match self.oauth.refresh(&current).await {
            Ok(rotated) => self
                .store
                .complete_refresh(id, rotated)
                .map_err(|_| unavailable(SiwcConnectionState::ReauthorizationRequired)),
            Err(RefreshError::Transient) => {
                let _ = self.store.abort_refresh(id);
                Err(CortexError::provider(
                    "Sign in with ChatGPT token refresh is temporarily unavailable",
                ))
            }
            Err(
                RefreshError::Rejected | RefreshError::Ambiguous | RefreshError::IdentityMismatch,
            ) => {
                let _ = self.store.require_reauthorization(id);
                self.notify();
                Err(unavailable(SiwcConnectionState::ReauthorizationRequired))
            }
        }
    }

    /// The upstream rejected the access token: stop dispatch until a
    /// returning sign-in.
    pub(crate) fn upstream_unauthorized(&self, id: &RegistrationId) {
        let _ = self.store.require_reauthorization(id);
        self.notify();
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
        let lock = self.registration_lock(id);
        let _exclusive = lock.write().await;
        let target = if disabled {
            SiwcConnectionState::Disabled
        } else {
            SiwcConnectionState::Ready
        };
        self.store.set_state(id, target).map_err(account_error)?;
        self.notify();
        Ok(())
    }

    async fn discover_models(
        &self,
        id: &RegistrationId,
    ) -> Result<Vec<SiwcModel>, SiwcAccountError> {
        let (guard, token) = self
            .dispatch(id, None)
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
                self.upstream_unauthorized(id);
                return Err(SiwcAccountError::ReauthorizationRequired);
            }
            Err(_) => return Err(SiwcAccountError::DiscoveryFailed),
        };
        {
            let lock = self.registration_lock(id);
            let _exclusive = lock.write().await;
            self.store
                .set_models(id, models.clone())
                .map_err(account_error)?;
        }
        self.notify();
        Ok(models)
    }

    async fn disconnect(
        &self,
        id: &RegistrationId,
    ) -> Result<SiwcDisconnectOutcome, SiwcAccountError> {
        let lock = self.registration_lock(id);
        // Waits for in-flight request initiations; none can start afterwards.
        let _exclusive = lock.write().await;
        // Dispatch stops here, before any network I/O.
        let credentials = self.store.begin_disconnect(id).map_err(account_error)?;
        self.notify();
        let revocation = match &credentials {
            Some(credentials) => self.oauth.revoke(credentials).await,
            None => Revocation::LocalOnly,
        };
        let confirmed = revocation == Revocation::Confirmed;
        let cleanup = self.store.finish_disconnect(id, confirmed);
        self.notify();
        cleanup.map_err(|_| SiwcAccountError::Unavailable)?;
        Ok(if confirmed {
            SiwcDisconnectOutcome::Disconnected
        } else {
            SiwcDisconnectOutcome::RevocationUnconfirmed
        })
    }
}
