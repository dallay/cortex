//! SIWC OAuth: PKCE authorization, loopback callback, code exchange with OIDC
//! ID-token verification, refresh, revocation and model discovery.
//!
//! Security notes:
//! - Endpoints are fixed to the official HTTPS hosts. The loopback variant
//!   exists only for fixture tests and accepts nothing but `http://127.0.0.1`.
//! - Discovered JWKS and revocation endpoints must stay on the issuer origin.
//! - Error values never carry token material or upstream response bodies.

use std::fmt;
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use reqwest::{redirect::Policy, StatusCode, Url};
use ring::rand::SecureRandom;
use ring::signature::{
    RsaPublicKeyComponents, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED, ED25519,
    RSA_PKCS1_2048_8192_SHA256,
};
use rook_core::siwc::{
    parse_model_listing, HostId, SiwcCredentials, SiwcModel, SIWC_AGENT_NAME_HINT,
    SIWC_API_BASE_URL, SIWC_AUTHORIZE_URL, SIWC_CALLBACK_PATH, SIWC_INITIAL_CLIENT_ID,
    SIWC_ISSUER_HOST, SIWC_ISSUER_URL, SIWC_MAX_TOKEN_LIFETIME_SECS, SIWC_OIDC_DISCOVERY_URL,
    SIWC_REQUESTED_SCOPES, SIWC_TOKEN_URL,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OAUTH_BYTES: usize = 64 * 1024;
const MAX_MODELS_BYTES: usize = 1024 * 1024;
const MAX_CALLBACK_REQUEST_BYTES: usize = 8 * 1024;
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(2);
const REVOKE_ATTEMPTS: u32 = 3;
const REVOKE_BACKOFF: Duration = Duration::from_millis(100);
/// Default time an administrator has to finish the browser sign-in.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug)]
enum Boundary {
    /// Production: HTTPS on the official hosts only.
    Official,
    /// Fixture tests: one `http://127.0.0.1:<port>` origin.
    Loopback(String),
}

/// Fixed SIWC endpoints and the boundary discovered endpoints must respect.
#[derive(Clone, Debug)]
pub struct SiwcEndpoints {
    authorize: Url,
    token: Url,
    discovery: Url,
    api_base: Url,
    boundary: Boundary,
}

impl SiwcEndpoints {
    pub fn official() -> Self {
        Self {
            authorize: Url::parse(SIWC_AUTHORIZE_URL).expect("static URL"),
            token: Url::parse(SIWC_TOKEN_URL).expect("static URL"),
            discovery: Url::parse(SIWC_OIDC_DISCOVERY_URL).expect("static URL"),
            api_base: Url::parse(SIWC_API_BASE_URL).expect("static URL"),
            boundary: Boundary::Official,
        }
    }

    /// Fixture-only endpoints on a local mock server (`http://127.0.0.1:<port>`).
    #[doc(hidden)]
    pub fn loopback(base: &str) -> anyhow::Result<Self> {
        let parsed = Url::parse(base)?;
        anyhow::ensure!(
            parsed.scheme() == "http"
                && parsed.host_str() == Some("127.0.0.1")
                && parsed.port().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none(),
            "SIWC loopback endpoints require http://127.0.0.1:<port>"
        );
        let origin = parsed.origin().ascii_serialization();
        Ok(Self {
            authorize: Url::parse(&format!("{origin}/authorize"))?,
            token: Url::parse(&format!("{origin}/oauth/token"))?,
            discovery: Url::parse(&format!("{origin}/.well-known/openid-configuration"))?,
            api_base: Url::parse(&format!("{origin}/v1"))?,
            boundary: Boundary::Loopback(origin),
        })
    }

    pub fn api_base(&self) -> &Url {
        &self.api_base
    }

    pub(crate) fn api_url(&self, suffix: &str) -> Url {
        let base = self.api_base.as_str().trim_end_matches('/');
        Url::parse(&format!("{base}/{suffix}")).expect("valid API URL")
    }

    pub(crate) fn is_official(&self) -> bool {
        matches!(self.boundary, Boundary::Official)
    }

    /// The exact issuer that discovery and every ID token must carry.
    pub fn expected_issuer(&self) -> &str {
        match &self.boundary {
            Boundary::Official => SIWC_ISSUER_URL,
            Boundary::Loopback(origin) => origin,
        }
    }

    /// Whether a discovered OAuth URL stays on the issuer boundary.
    pub(crate) fn permits_issuer_url(&self, url: &Url) -> bool {
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return false;
        }
        match &self.boundary {
            Boundary::Official => {
                url.scheme() == "https"
                    && url.host_str() == Some(SIWC_ISSUER_HOST)
                    && url.port_or_known_default() == Some(443)
            }
            Boundary::Loopback(origin) => &url.origin().ascii_serialization() == origin,
        }
    }

    /// Whether a URL stays under the fixed API base (same origin, path
    /// within the base path, no credentials or fragment).
    pub(crate) fn permits_api_url(&self, url: &Url) -> bool {
        let base_path = self.api_base.path().trim_end_matches('/');
        url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.origin() == self.api_base.origin()
            && url
                .path()
                .strip_prefix(base_path)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Exact loopback redirect URI used for the whole attempt.
pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{SIWC_CALLBACK_PATH}")
}

/// The identity a returning sign-in must reproduce exactly.
#[derive(Clone, PartialEq, Eq)]
pub struct ReturningIdentity {
    pub client_id: String,
    pub issuer: String,
    pub account_sub: String,
    /// Last verified ID token, sent as `id_token_hint` when available.
    pub id_token_hint: Option<String>,
}

impl fmt::Debug for ReturningIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReturningIdentity")
            .field("client_id", &self.client_id)
            .field(
                "id_token_hint",
                &self.id_token_hint.as_ref().map(|_| "[REDACTED]"),
            )
            .finish_non_exhaustive()
    }
}

/// What the authorization is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorizationTarget {
    /// First registration through `dynamic_agent_client`.
    NewRegistration,
    /// Returning sign-in for an existing registration with its issued client.
    Returning(ReturningIdentity),
}

/// In-flight authorization attempt. Holds PKCE and nonce secrets; its `Debug`
/// output redacts them and the authorization URL.
pub struct PendingAuthorization {
    authorize_url: String,
    state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    host_id: HostId,
    target: AuthorizationTarget,
    token_url: Url,
    resource: String,
}

impl fmt::Debug for PendingAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthorization")
            .field("redirect_uri", &self.redirect_uri)
            .field("host_id", &self.host_id)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl PendingAuthorization {
    /// Sensitive: open it in the browser; never log it.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }
    pub fn state(&self) -> &str {
        &self.state
    }
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
    pub fn verifier(&self) -> &str {
        &self.verifier
    }
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }
    pub fn host_id(&self) -> &HostId {
        &self.host_id
    }
    pub fn target(&self) -> &AuthorizationTarget {
        &self.target
    }
}

pub(crate) fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0_u8; bytes];
    ring::rand::SystemRandom::new()
        .fill(&mut buffer)
        .expect("system CSPRNG unavailable");
    URL_SAFE_NO_PAD.encode(buffer)
}

/// Build a fresh authorization attempt (new state, nonce and PKCE verifier).
pub fn begin_authorization(
    endpoints: &SiwcEndpoints,
    redirect_uri: &str,
    host_id: &HostId,
    target: AuthorizationTarget,
) -> PendingAuthorization {
    let state = random_token(32);
    let nonce = random_token(32);
    let verifier = random_token(48);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let resource = endpoints.api_base.as_str().trim_end_matches('/').to_owned();
    let mut url = endpoints.authorize.clone();
    {
        let mut query = url.query_pairs_mut();
        match &target {
            AuthorizationTarget::NewRegistration => {
                query
                    .append_pair("client_id", SIWC_INITIAL_CLIENT_ID)
                    .append_pair("agent_name_hint", SIWC_AGENT_NAME_HINT);
            }
            AuthorizationTarget::Returning(identity) => {
                // Issued client, no `agent_name_hint`.
                query.append_pair("client_id", &identity.client_id);
                if let Some(hint) = &identity.id_token_hint {
                    // Only ever appended to the fixed authorization endpoint.
                    query.append_pair("id_token_hint", hint);
                }
            }
        }
        query
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", SIWC_REQUESTED_SCOPES)
            .append_pair("resource", &resource)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("ext_agent_host_id", host_id.as_str());
    }
    PendingAuthorization {
        authorize_url: url.into(),
        state,
        nonce,
        verifier,
        redirect_uri: redirect_uri.to_owned(),
        host_id: host_id.clone(),
        target,
        token_url: endpoints.token.clone(),
        resource,
    }
}

/// Parameters returned to the loopback callback.
pub struct CallbackParams {
    code: String,
    client_id: Option<String>,
}

impl fmt::Debug for CallbackParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallbackParams")
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

impl CallbackParams {
    pub fn code(&self) -> &str {
        &self.code
    }
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CallbackError {
    #[error("the callback state did not match this sign-in attempt")]
    StateMismatch,
    #[error("the sign-in was denied or cancelled in the browser")]
    Denied,
    #[error("the callback request was malformed")]
    Malformed,
    #[error("the sign-in attempt expired")]
    Expired,
    #[error("the loopback callback listener failed")]
    Listener,
}

/// Parse a callback request target (`/auth/callback?...`) for this attempt.
pub fn parse_callback(target: &str, expected_state: &str) -> Result<CallbackParams, CallbackError> {
    let url =
        Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_| CallbackError::Malformed)?;
    if url.path() != SIWC_CALLBACK_PATH {
        return Err(CallbackError::Malformed);
    }
    let (mut code, mut state, mut client_id, mut error) = (None, None, None, None);
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "client_id" => &mut client_id,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err(CallbackError::Malformed);
        }
    }
    let state_matches = state
        .as_deref()
        .is_some_and(|state| bool::from(state.as_bytes().ct_eq(expected_state.as_bytes())));
    if !state_matches {
        return Err(CallbackError::StateMismatch);
    }
    if error.is_some() {
        return Err(CallbackError::Denied);
    }
    let code = code
        .filter(|code| !code.is_empty() && code.len() <= 4096)
        .ok_or(CallbackError::Malformed)?;
    let client_id = client_id.filter(|id| !id.is_empty() && id.len() <= 256);
    Ok(CallbackParams { code, client_id })
}

/// Bind the temporary callback listener on `127.0.0.1` only.
pub async fn bind_loopback_callback() -> std::io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", 0)).await
}

const LAUNCH_PATH_PREFIX: &str = "/auth/launch/";

/// One-time loopback launch: the browser opener receives only
/// `http://127.0.0.1:<port>/auth/launch/<random>`, and the loopback listener
/// answers it once with a `302` to the authorization URL. The authorization
/// URL (state, nonce, PKCE challenge, `id_token_hint`) therefore never
/// appears in process arguments, terminal output or logs.
pub struct LaunchRedirect {
    path: String,
    location: String,
}

impl LaunchRedirect {
    pub fn new(location: String) -> Self {
        Self {
            path: format!("{LAUNCH_PATH_PREFIX}{}", random_token(32)),
            location,
        }
    }

    /// The only URL handed to a browser opener.
    pub fn url(&self, port: u16) -> String {
        format!("http://127.0.0.1:{port}{}", self.path)
    }

    fn matches(&self, target: &str) -> bool {
        target.len() == self.path.len() && bool::from(target.as_bytes().ct_eq(self.path.as_bytes()))
    }
}

impl fmt::Debug for LaunchRedirect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LaunchRedirect([redacted])")
    }
}

/// Serve the loopback callback until a request with the expected state
/// arrives, the deadline passes, or the future is dropped (cancellation).
/// The listener is always closed when this returns.
pub async fn serve_loopback_callback(
    listener: TcpListener,
    expected_state: String,
    deadline: Duration,
) -> Result<CallbackParams, CallbackError> {
    serve_loopback_sign_in(listener, expected_state, None, deadline).await
}

/// [`serve_loopback_callback`] that also answers a single-use launch path.
pub async fn serve_loopback_sign_in(
    listener: TcpListener,
    expected_state: String,
    mut launch: Option<LaunchRedirect>,
    deadline: Duration,
) -> Result<CallbackParams, CallbackError> {
    let serve = async {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return Err(CallbackError::Listener);
            };
            let target = read_request_target(&mut stream).await;
            if let Some(target) = target.as_deref() {
                if launch.as_ref().is_some_and(|launch| launch.matches(target)) {
                    let launch = launch.take().expect("checked above");
                    let response = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        launch.location
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    continue;
                }
            }
            let outcome = target
                .as_deref()
                .ok_or(CallbackError::Malformed)
                .and_then(|target| parse_callback(target, &expected_state));
            let (status, body) = match &outcome {
                Ok(_) => (
                    "200 OK",
                    "Rook received the sign-in. You can close this tab.",
                ),
                Err(CallbackError::Denied) => (
                    "400 Bad Request",
                    "Sign-in was cancelled. You can close this tab.",
                ),
                Err(_) => ("400 Bad Request", "Invalid sign-in callback."),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            match outcome {
                // Stray or forged requests do not end the attempt.
                Err(CallbackError::StateMismatch | CallbackError::Malformed) => continue,
                other => return other,
            }
        }
    };
    let result = tokio::time::timeout(deadline, serve)
        .await
        .unwrap_or(Err(CallbackError::Expired));
    drop(listener);
    result
}

async fn read_request_target(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];
    loop {
        let read = tokio::time::timeout(CALLBACK_READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > MAX_CALLBACK_REQUEST_BYTES {
            return None;
        }
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let text = std::str::from_utf8(&buffer).ok()?;
    let mut parts = text.lines().next()?.split_whitespace();
    (parts.next()? == "GET").then_some(())?;
    parts.next().map(str::to_owned)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("the SIWC authorization server could not be reached")]
    Transport,
    #[error("the SIWC authorization server rejected the request (HTTP {0})")]
    Rejected(u16),
    #[error("the SIWC authorization server returned a malformed response")]
    Malformed,
    #[error("the SIWC ID token is invalid: {0}")]
    IdToken(&'static str),
    #[error("SIWC authorization did not grant every required scope")]
    Scope,
    #[error("the issued SIWC client ID is missing or unexpected")]
    ClientMismatch,
    #[error("the signed-in account does not match the selected registration")]
    IdentityMismatch,
    #[error("a discovered SIWC endpoint is outside the issuer boundary")]
    Endpoint,
}

/// Determine the issued client for this attempt from the callback.
pub fn resolve_issued_client(
    pending: &PendingAuthorization,
    callback: &CallbackParams,
) -> Result<String, OAuthError> {
    match (&pending.target, callback.client_id()) {
        (AuthorizationTarget::NewRegistration, Some(issued))
            if issued != SIWC_INITIAL_CLIENT_ID =>
        {
            Ok(issued.to_owned())
        }
        (AuthorizationTarget::NewRegistration, _) => Err(OAuthError::ClientMismatch),
        (AuthorizationTarget::Returning(identity), None) => Ok(identity.client_id.clone()),
        (AuthorizationTarget::Returning(identity), Some(issued))
            if issued == identity.client_id =>
        {
            Ok(identity.client_id.clone())
        }
        (AuthorizationTarget::Returning(_), Some(_)) => Err(OAuthError::ClientMismatch),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    #[error("the SIWC refresh token was rejected; reauthorization is required")]
    Rejected,
    /// The grant was certainly not processed (no connection, or explicit 429).
    #[error("SIWC token refresh is temporarily unavailable")]
    Transient,
    /// The server may have rotated the refresh token; the old one must not be
    /// reused and reauthorization is required.
    #[error("the SIWC token refresh outcome is unknown; reauthorization is required")]
    Ambiguous,
    #[error("the refreshed SIWC session does not match the registration")]
    IdentityMismatch,
}

/// Outcome of renewable-session (refresh token) revocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revocation {
    /// The OIDC revocation endpoint answered HTTP 200.
    Confirmed,
    /// Not confirmed: only local cleanup can be relied upon.
    LocalOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiscoveryError {
    #[error("the SIWC access token was rejected")]
    Unauthorized,
    #[error("model discovery is not permitted for this account")]
    Forbidden,
    #[error("SIWC model discovery is temporarily unavailable")]
    Unavailable,
    #[error("SIWC model listing is invalid")]
    Invalid,
}

struct Discovery {
    issuer: String,
    jwks_uri: Url,
    revocation_endpoint: Option<Url>,
}

/// HTTP client for the SIWC authorization server and models listing.
#[derive(Clone)]
pub struct SiwcOAuthClient {
    http: reqwest::Client,
    endpoints: SiwcEndpoints,
}

impl SiwcOAuthClient {
    pub fn new(endpoints: SiwcEndpoints) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(HTTP_TIMEOUT)
            .https_only(endpoints.is_official())
            .build()?;
        Ok(Self { http, endpoints })
    }

    pub fn endpoints(&self) -> &SiwcEndpoints {
        &self.endpoints
    }

    async fn read_limited(response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
        let mut response = response;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > limit {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        Some(body)
    }

    pub(super) async fn get_json(&self, url: Url) -> Result<Value, OAuthError> {
        // Revalidated at the sink, whatever the URL's origin.
        if !self.endpoints.permits_issuer_url(&url) {
            return Err(OAuthError::Endpoint);
        }
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| OAuthError::Transport)?;
        if !response.status().is_success() {
            return Err(OAuthError::Rejected(response.status().as_u16()));
        }
        let body = Self::read_limited(response, MAX_OAUTH_BYTES)
            .await
            .ok_or(OAuthError::Malformed)?;
        serde_json::from_slice(&body).map_err(|_| OAuthError::Malformed)
    }

    async fn discovery(&self) -> Result<Discovery, OAuthError> {
        let doc = self.get_json(self.endpoints.discovery.clone()).await?;
        let issuer = doc
            .get("issuer")
            .and_then(Value::as_str)
            .filter(|issuer| !issuer.is_empty())
            .ok_or(OAuthError::Malformed)?
            .to_owned();
        if issuer != self.endpoints.expected_issuer() {
            return Err(OAuthError::Endpoint);
        }
        let discovered = |key: &str| -> Result<Option<Url>, OAuthError> {
            match doc.get(key).and_then(Value::as_str) {
                None => Ok(None),
                Some(raw) => {
                    let url = Url::parse(raw).map_err(|_| OAuthError::Endpoint)?;
                    if self.endpoints.permits_issuer_url(&url) {
                        Ok(Some(url))
                    } else {
                        Err(OAuthError::Endpoint)
                    }
                }
            }
        };
        Ok(Discovery {
            issuer,
            jwks_uri: discovered("jwks_uri")?.ok_or(OAuthError::Malformed)?,
            revocation_endpoint: discovered("revocation_endpoint")?,
        })
    }

    pub(super) async fn post_token(
        &self,
        url: &Url,
        form: &[(&str, &str)],
    ) -> Result<TokenGrant, TokenFailure> {
        // Revalidated at the sink: credentials are never posted elsewhere.
        if !self.endpoints.permits_issuer_url(url) {
            return Err(TokenFailure::OffBoundary);
        }
        let response = self
            .http
            .post(url.clone())
            .form(form)
            .send()
            .await
            .map_err(|error| {
                if error.is_connect() {
                    TokenFailure::NotSent
                } else {
                    TokenFailure::NoResponse
                }
            })?;
        let status = response.status();
        if status != StatusCode::OK {
            return Err(TokenFailure::Status(status.as_u16()));
        }
        let body = Self::read_limited(response, MAX_OAUTH_BYTES)
            .await
            .ok_or(TokenFailure::Malformed)?;
        let payload: Value = serde_json::from_slice(&body).map_err(|_| TokenFailure::Malformed)?;
        TokenGrant::parse(&payload).ok_or(TokenFailure::Malformed)
    }

    /// Exchange an authorization code and return verified credentials.
    pub async fn exchange(
        &self,
        pending: &PendingAuthorization,
        code: &str,
        issued_client_id: &str,
    ) -> Result<SiwcCredentials, OAuthError> {
        let grant = self
            .post_token(
                &pending.token_url,
                &[
                    ("grant_type", "authorization_code"),
                    ("client_id", issued_client_id),
                    ("code", code),
                    ("redirect_uri", &pending.redirect_uri),
                    ("code_verifier", &pending.verifier),
                    ("resource", &pending.resource),
                ],
            )
            .await
            .map_err(|failure| match failure {
                TokenFailure::Status(status) => OAuthError::Rejected(status),
                TokenFailure::Malformed => OAuthError::Malformed,
                TokenFailure::OffBoundary => OAuthError::Endpoint,
                TokenFailure::NotSent | TokenFailure::NoResponse => OAuthError::Transport,
            })?;
        let refresh_token = grant.refresh_token.ok_or(OAuthError::Malformed)?;
        let id_token = grant.id_token.ok_or(OAuthError::Malformed)?;
        let discovery = self.discovery().await?;
        let claims = self
            .verify_id_token(
                &discovery,
                &id_token,
                issued_client_id,
                Some(&pending.nonce),
            )
            .await?;
        if let AuthorizationTarget::Returning(expected) = &pending.target {
            if expected.issuer != discovery.issuer
                || expected.account_sub != claims.sub
                || expected.client_id != issued_client_id
            {
                return Err(OAuthError::IdentityMismatch);
            }
        }
        let credentials = SiwcCredentials {
            client_id: issued_client_id.to_owned(),
            access_token: grant.access_token,
            refresh_token,
            id_token: Some(id_token),
            expires_at: grant.expires_at,
            granted_scopes: grant.scopes.unwrap_or_default(),
            issuer: discovery.issuer,
            account_sub: claims.sub,
            email: claims.email,
            authorized_host_id: pending.host_id.clone(),
        };
        validate_scopes(&credentials)?;
        Ok(credentials)
    }

    /// Refresh with the registration's issued client and current refresh token.
    pub async fn refresh(
        &self,
        current: &SiwcCredentials,
    ) -> Result<SiwcCredentials, RefreshError> {
        let resource = self
            .endpoints
            .api_base
            .as_str()
            .trim_end_matches('/')
            .to_owned();
        let grant = match self
            .post_token(
                &self.endpoints.token,
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", &current.client_id),
                    ("refresh_token", &current.refresh_token),
                    ("resource", &resource),
                ],
            )
            .await
        {
            Ok(grant) => grant,
            // Explicit throttling or no connection: the grant was not processed.
            Err(TokenFailure::NotSent | TokenFailure::OffBoundary | TokenFailure::Status(429)) => {
                return Err(RefreshError::Transient)
            }
            Err(TokenFailure::Status(status)) if (400..500).contains(&status) => {
                return Err(RefreshError::Rejected)
            }
            // 5xx, lost response or malformed success: rotation may have happened.
            Err(_) => return Err(RefreshError::Ambiguous),
        };
        // Fail closed: never silently keep the old refresh token.
        let rotated = grant.refresh_token.ok_or(RefreshError::Ambiguous)?;
        let mut next = current.clone();
        next.access_token = grant.access_token;
        next.refresh_token = rotated;
        next.expires_at = grant.expires_at;
        if let Some(scopes) = grant.scopes {
            next.granted_scopes = scopes;
        }
        if let Some(id_token) = grant.id_token {
            // Tokens were already rotated upstream: an unverifiable result is ambiguous.
            let discovery = self
                .discovery()
                .await
                .map_err(|_| RefreshError::Ambiguous)?;
            let claims = self
                .verify_id_token(&discovery, &id_token, &current.client_id, None)
                .await
                .map_err(|_| RefreshError::IdentityMismatch)?;
            if claims.sub != current.account_sub || discovery.issuer != current.issuer {
                return Err(RefreshError::IdentityMismatch);
            }
            next.id_token = Some(id_token);
        }
        if next.validate().is_err() || !next.same_identity(current) {
            return Err(RefreshError::IdentityMismatch);
        }
        Ok(next)
    }

    /// Revoke the renewable session at the OIDC-discovered endpoint.
    pub async fn revoke(&self, credentials: &SiwcCredentials) -> Revocation {
        let Ok(Discovery {
            revocation_endpoint: Some(endpoint),
            ..
        }) = self.discovery().await
        else {
            return Revocation::LocalOnly;
        };
        // Revalidated at the sink: the refresh token is never posted elsewhere.
        if !self.endpoints.permits_issuer_url(&endpoint) {
            return Revocation::LocalOnly;
        }
        let form = [
            ("token", credentials.refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", credentials.client_id.as_str()),
        ];
        for attempt in 1..=REVOKE_ATTEMPTS {
            match self.http.post(endpoint.clone()).form(&form).send().await {
                // RFC 7009 §2.2: the documented success response is HTTP 200.
                Ok(response) if response.status() == StatusCode::OK => {
                    return Revocation::Confirmed
                }
                Ok(response) if !retryable(response.status()) => return Revocation::LocalOnly,
                _ => {}
            }
            if attempt < REVOKE_ATTEMPTS {
                tokio::time::sleep(REVOKE_BACKOFF * attempt).await;
            }
        }
        Revocation::LocalOnly
    }

    /// List models visible to the registration that owns `access_token`.
    pub async fn list_models(&self, access_token: &str) -> Result<Vec<SiwcModel>, DiscoveryError> {
        let url = self.endpoints.api_url("models");
        // Revalidated at the sink: the access token only goes to the API base.
        if !self.endpoints.permits_api_url(&url) {
            return Err(DiscoveryError::Unavailable);
        }
        let response = self
            .http
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|_| DiscoveryError::Unavailable)?;
        match response.status() {
            status if status.is_success() => {}
            StatusCode::UNAUTHORIZED => return Err(DiscoveryError::Unauthorized),
            StatusCode::FORBIDDEN | StatusCode::PAYMENT_REQUIRED => {
                return Err(DiscoveryError::Forbidden)
            }
            _ => return Err(DiscoveryError::Unavailable),
        }
        let body = Self::read_limited(response, MAX_MODELS_BYTES)
            .await
            .ok_or(DiscoveryError::Invalid)?;
        let doc: Value = serde_json::from_slice(&body).map_err(|_| DiscoveryError::Invalid)?;
        parse_model_listing(&doc).map_err(|_| DiscoveryError::Invalid)
    }

    async fn verify_id_token(
        &self,
        discovery: &Discovery,
        token: &str,
        audience: &str,
        nonce: Option<&str>,
    ) -> Result<IdClaims, OAuthError> {
        let mut parts = token.split('.');
        let (Some(head), Some(body), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(OAuthError::IdToken("format"));
        };
        let decode = |part: &str| {
            URL_SAFE_NO_PAD
                .decode(part)
                .map_err(|_| OAuthError::IdToken("encoding"))
        };
        let header: Value =
            serde_json::from_slice(&decode(head)?).map_err(|_| OAuthError::IdToken("header"))?;
        let claims: Value =
            serde_json::from_slice(&decode(body)?).map_err(|_| OAuthError::IdToken("claims"))?;
        let signature = decode(signature)?;
        let alg = header
            .get("alg")
            .and_then(Value::as_str)
            .ok_or(OAuthError::IdToken("algorithm"))?;
        let kid = header.get("kid").and_then(Value::as_str);

        let jwks = self.get_json(discovery.jwks_uri.clone()).await?;
        let keys = jwks
            .get("keys")
            .and_then(Value::as_array)
            .ok_or(OAuthError::IdToken("jwks"))?;
        let signing_input = format!("{head}.{body}");
        let verified = keys.iter().any(|key| {
            kid.is_none_or(|kid| key.get("kid").and_then(Value::as_str) == Some(kid))
                && verify_signature(key, alg, signing_input.as_bytes(), &signature)
        });
        if !verified {
            return Err(OAuthError::IdToken("signature"));
        }
        if claims.get("iss").and_then(Value::as_str) != Some(discovery.issuer.as_str()) {
            return Err(OAuthError::IdToken("issuer"));
        }
        let audiences: Vec<&str> = match claims.get("aud") {
            Some(Value::String(aud)) => vec![aud.as_str()],
            Some(Value::Array(auds)) => auds.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !audiences.contains(&audience) {
            return Err(OAuthError::IdToken("audience"));
        }
        // OIDC Core §3.1.3.7: with several audiences, `azp` must name this
        // client; when present it must always match.
        match claims.get("azp") {
            Some(azp) if azp.as_str() != Some(audience) => {
                return Err(OAuthError::IdToken("authorized party"))
            }
            None if audiences.len() > 1 => return Err(OAuthError::IdToken("authorized party")),
            _ => {}
        }
        let expires = claims
            .get("exp")
            .and_then(Value::as_i64)
            .ok_or(OAuthError::IdToken("expiry"))?;
        if expires <= chrono::Utc::now().timestamp() {
            return Err(OAuthError::IdToken("expiry"));
        }
        if let Some(expected) = nonce {
            let matches = claims
                .get("nonce")
                .and_then(Value::as_str)
                .is_some_and(|nonce| bool::from(nonce.as_bytes().ct_eq(expected.as_bytes())));
            if !matches {
                return Err(OAuthError::IdToken("nonce"));
            }
        }
        let sub = claims
            .get("sub")
            .and_then(Value::as_str)
            .filter(|sub| !sub.trim().is_empty() && sub.len() <= 256)
            .ok_or(OAuthError::IdToken("subject"))?
            .to_owned();
        let email = claims
            .get("email")
            .and_then(Value::as_str)
            .filter(|email| email.len() <= 256 && !email.chars().any(char::is_control))
            .map(str::to_owned);
        Ok(IdClaims { sub, email })
    }
}

struct IdClaims {
    sub: String,
    email: Option<String>,
}

fn retryable(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

fn string_field(payload: &Value, key: &str) -> Option<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

/// Why a token-endpoint call did not yield a usable grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TokenFailure {
    /// The URL is outside the issuer boundary: nothing was sent.
    OffBoundary,
    /// The connection was never established: the grant was not sent.
    NotSent,
    /// Sent, but no complete response arrived (timeout, reset, body error).
    NoResponse,
    /// Any status other than the documented HTTP 200.
    Status(u16),
    /// HTTP 200 with an invalid body.
    Malformed,
}

/// A validated successful token response (RFC 6749 §5.1).
pub(super) struct TokenGrant {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_at: i64,
    scopes: Option<Vec<String>>,
}

impl TokenGrant {
    fn parse(payload: &Value) -> Option<Self> {
        let bearer = payload
            .get("token_type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("bearer"));
        let expires_in = payload
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|seconds| (1..=SIWC_MAX_TOKEN_LIFETIME_SECS).contains(seconds))?;
        if !bearer {
            return None;
        }
        Some(Self {
            access_token: string_field(payload, "access_token")?,
            refresh_token: string_field(payload, "refresh_token"),
            id_token: string_field(payload, "id_token"),
            expires_at: chrono::Utc::now().timestamp().saturating_add(expires_in),
            scopes: string_field(payload, "scope")
                .map(|scope| scope.split_whitespace().map(str::to_owned).collect()),
        })
    }
}

fn validate_scopes(credentials: &SiwcCredentials) -> Result<(), OAuthError> {
    use rook_core::siwc::CredentialValidationError as E;
    match credentials.validate() {
        Ok(()) => Ok(()),
        Err(E::MissingScope) => Err(OAuthError::Scope),
        Err(E::UnissuedClient) => Err(OAuthError::ClientMismatch),
        Err(E::Incomplete) => Err(OAuthError::Malformed),
    }
}

fn verify_signature(key: &Value, alg: &str, input: &[u8], signature: &[u8]) -> bool {
    let field = |name: &str| {
        key.get(name)
            .and_then(Value::as_str)
            .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())
    };
    let kty = key.get("kty").and_then(Value::as_str);
    let crv = key.get("crv").and_then(Value::as_str);
    match (alg, kty) {
        ("RS256", Some("RSA")) => match (field("n"), field("e")) {
            (Some(n), Some(e)) => RsaPublicKeyComponents { n, e }
                .verify(&RSA_PKCS1_2048_8192_SHA256, input, signature)
                .is_ok(),
            _ => false,
        },
        ("ES256", Some("EC")) if crv == Some("P-256") => match (field("x"), field("y")) {
            (Some(x), Some(y)) if x.len() == 32 && y.len() == 32 => {
                let mut point = Vec::with_capacity(65);
                point.push(0x04);
                point.extend_from_slice(&x);
                point.extend_from_slice(&y);
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
                    .verify(input, signature)
                    .is_ok()
            }
            _ => false,
        },
        ("EdDSA", Some("OKP")) if crv == Some("Ed25519") => field("x").is_some_and(|x| {
            UnparsedPublicKey::new(&ED25519, x)
                .verify(input, signature)
                .is_ok()
        }),
        _ => false,
    }
}
