//! Local browser sign-in ("Continue with ChatGPT") for the Rook CLI.
//!
//! Runs only on the administrator's own machine: the loopback callback is
//! bound to `127.0.0.1` for the duration of one attempt. Authorization uses
//! this installation's own host ID (created on first use). A returning
//! sign-in uses the registration's issued client, omits `agent_name_hint`,
//! sends the retained `id_token_hint`, and must reproduce the registration's
//! issuer, subject and client exactly.

use std::time::Duration;

use rook_core::siwc::RegistrationId;

use super::oauth::{
    begin_authorization, bind_loopback_callback, redirect_uri, resolve_issued_client,
    serve_loopback_sign_in, AuthorizationTarget, CallbackError, LaunchRedirect, OAuthError,
    SiwcOAuthClient,
};
use super::store::{SiwcStore, StoreError};

pub enum SignInRequest {
    /// First registration of an account on this installation.
    New { label: String },
    /// Returning sign-in for an existing registration.
    Returning { id: RegistrationId },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SignInError {
    #[error("the local SIWC host ID could not be created")]
    HostId,
    #[error("no matching SIWC registration")]
    NotFound,
    #[error("a browser could not be opened on this machine")]
    BrowserLaunch,
    #[error("the sign-in was cancelled in the browser")]
    Denied,
    #[error("the sign-in attempt expired")]
    Expired,
    #[error("the sign-in callback failed")]
    Callback,
    #[error("{0}")]
    OAuth(OAuthError),
    #[error("the signed-in account does not match the selected registration")]
    IdentityMismatch,
    #[error("this ChatGPT account is already registered")]
    Exists,
    #[error("the registration could not be stored")]
    Store,
}

/// Run one sign-in attempt. `open_browser` receives only a single-use
/// loopback launch URL (no state, nonce or hint); the authorization URL is
/// delivered to the browser by a `302` from the loopback listener.
pub async fn sign_in(
    store: &SiwcStore,
    oauth: &SiwcOAuthClient,
    request: SignInRequest,
    open_browser: impl FnOnce(&str) -> std::io::Result<()>,
    timeout: Duration,
) -> Result<RegistrationId, SignInError> {
    let host_id = store.ensure_host_id().map_err(|_| SignInError::HostId)?;
    let target = match &request {
        SignInRequest::New { .. } => AuthorizationTarget::NewRegistration,
        SignInRequest::Returning { id } => AuthorizationTarget::Returning(
            store.returning_identity(id).ok_or(SignInError::NotFound)?,
        ),
    };
    let listener = bind_loopback_callback()
        .await
        .map_err(|_| SignInError::Callback)?;
    let port = listener
        .local_addr()
        .map_err(|_| SignInError::Callback)?
        .port();
    let pending = begin_authorization(oauth.endpoints(), &redirect_uri(port), &host_id, target);
    let launch = LaunchRedirect::new(pending.authorize_url().to_owned());
    // The opener sees only the opaque single-use loopback URL.
    open_browser(&launch.url(port)).map_err(|_| SignInError::BrowserLaunch)?;
    let callback =
        serve_loopback_sign_in(listener, pending.state().to_owned(), Some(launch), timeout)
            .await
            .map_err(|error| match error {
                CallbackError::Expired => SignInError::Expired,
                CallbackError::Denied => SignInError::Denied,
                _ => SignInError::Callback,
            })?;
    let client_id = resolve_issued_client(&pending, &callback).map_err(SignInError::OAuth)?;
    let credentials = oauth
        .exchange(&pending, callback.code(), &client_id)
        .await
        .map_err(|error| match error {
            OAuthError::IdentityMismatch => SignInError::IdentityMismatch,
            other => SignInError::OAuth(other),
        })?;
    match request {
        SignInRequest::New { label } => {
            if store.has_account(&credentials) {
                return Err(SignInError::Exists);
            }
            let id = RegistrationId::generate();
            store
                .insert(&id, &label, credentials)
                .map_err(|error| match error {
                    StoreError::Exists => SignInError::Exists,
                    _ => SignInError::Store,
                })?;
            Ok(id)
        }
        SignInRequest::Returning { id } => {
            store
                .reauthorize(&id, credentials)
                .map_err(|error| match error {
                    StoreError::IdentityMismatch => SignInError::IdentityMismatch,
                    StoreError::NotFound => SignInError::NotFound,
                    _ => SignInError::Store,
                })?;
            Ok(id)
        }
    }
}
