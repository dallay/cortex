//! Sign in with ChatGPT (SIWC) domain contracts for private self-hosted runtimes.
//!
//! Pure domain types only: no network, filesystem or process I/O. Endpoint and
//! scope values are the declarative source for the `chatgpt-siwc` provider; see
//! `docs/rook/adr/0002-siwc-private-self-hosted-runtime.md` for the eligibility
//! boundary and the open decisions that still require primary-source review.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared_kernel::ProviderId;

use crate::{CompletionRequest, MessageContent};

/// Stable provider kind shown in the dashboard and documentation.
pub const SIWC_PROVIDER_KIND: &str = "chatgpt-siwc";
/// Reserved runtime provider namespace: `chatgpt-siwc:<registration-uuid>`.
pub const SIWC_PROVIDER_PREFIX: &str = "chatgpt-siwc:";
pub const SIWC_DISPLAY_NAME: &str = "Sign in with ChatGPT (OAuth)";

pub const SIWC_API_BASE_URL: &str = "https://api.openai.com/v1";
pub const SIWC_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
pub const SIWC_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const SIWC_OIDC_DISCOVERY_URL: &str =
    "https://auth.openai.com/.well-known/openid-configuration";
/// Host every discovered OAuth endpoint (JWKS, revocation) must stay on.
pub const SIWC_ISSUER_HOST: &str = "auth.openai.com";
/// Exact issuer the discovery document and every ID token must carry.
pub const SIWC_ISSUER_URL: &str = "https://auth.openai.com";
/// Upper bound accepted for an access-token `expires_in` (seconds).
pub const SIWC_MAX_TOKEN_LIFETIME_SECS: i64 = 7 * 24 * 60 * 60;
pub const SIWC_USAGE_SETTINGS_URL: &str = "https://chatgpt.com/#settings/Usage";

/// Client used only for the first, dynamic registration.
pub const SIWC_INITIAL_CLIENT_ID: &str = "dynamic_agent_client";
pub const SIWC_AGENT_NAME_HINT: &str = "Rook";
pub const SIWC_CALLBACK_PATH: &str = "/auth/callback";
pub const SIWC_REQUESTED_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Scopes that must be granted before a registration may become ready.
pub const SIWC_REQUIRED_SCOPES: &[&str] = &[
    "openid",
    "offline_access",
    "resource.invoke",
    "chatgpt.tokens.use.direct",
];

/// Refresh this many seconds before the access token expires.
pub const SIWC_REFRESH_SKEW_SECS: i64 = 60;
/// Upper bound on a serialized transfer bundle.
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024;
/// Upper bound on models retained per registration.
pub const MAX_SIWC_MODELS: usize = 256;
const MAX_LABEL_CHARS: usize = 64;
const MAX_SLUG_LEN: usize = 128;

/// Provider namespaces that may only be dispatched through an exclusive
/// single-provider API key pin. Consulted by [`requires_exclusive_pin`].
pub const EXCLUSIVE_PIN_PROVIDER_PREFIXES: &[&str] = &[SIWC_PROVIDER_PREFIX];

/// True when `provider_id` may only be used by a key pinned to exactly it.
pub fn requires_exclusive_pin(provider_id: &str) -> bool {
    EXCLUSIVE_PIN_PROVIDER_PREFIXES
        .iter()
        .any(|prefix| provider_id.starts_with(prefix))
}

fn is_canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

/// Internal, immutable registration identifier (lowercase hyphenated UUID).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RegistrationId(String);

impl RegistrationId {
    pub fn parse(value: &str) -> Result<Self, InvalidIdentifier> {
        if is_canonical_uuid(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(InvalidIdentifier)
        }
    }

    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().hyphenated().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RegistrationId {
    type Error = InvalidIdentifier;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<RegistrationId> for String {
    fn from(value: RegistrationId) -> Self {
        value.0
    }
}

impl fmt::Display for RegistrationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable per-installation host identifier: `urn:uuid:<uuid>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HostId(String);

impl HostId {
    pub fn parse(value: &str) -> Result<Self, InvalidIdentifier> {
        match value.strip_prefix("urn:uuid:") {
            Some(uuid) if is_canonical_uuid(uuid) => Ok(Self(value.to_owned())),
            _ => Err(InvalidIdentifier),
        }
    }

    pub fn generate() -> Self {
        Self(format!("urn:uuid:{}", uuid::Uuid::new_v4().hyphenated()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for HostId {
    type Error = InvalidIdentifier;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<HostId> for String {
    fn from(value: HostId) -> Self {
        value.0
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid SIWC identifier")]
pub struct InvalidIdentifier;

pub fn siwc_provider_id(id: &RegistrationId) -> ProviderId {
    ProviderId::new(format!("{SIWC_PROVIDER_PREFIX}{id}"))
}

pub fn is_siwc_provider_id(provider_id: &str) -> bool {
    provider_id.starts_with(SIWC_PROVIDER_PREFIX)
}

pub fn registration_from_provider_id(provider_id: &str) -> Option<RegistrationId> {
    provider_id
        .strip_prefix(SIWC_PROVIDER_PREFIX)
        .and_then(|id| RegistrationId::parse(id).ok())
}

/// Normalize an administrator-supplied label to bounded printable text.
pub fn normalize_label(label: &str) -> Option<String> {
    let trimmed = label.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.chars().take(MAX_LABEL_CHARS).collect())
}

/// Protected credential record. Only ever persisted encrypted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiwcCredentials {
    /// Client ID issued by dynamic registration; never `dynamic_agent_client`.
    pub client_id: String,
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    /// Access-token expiry as a Unix timestamp in seconds.
    pub expires_at: i64,
    pub granted_scopes: Vec<String>,
    /// Verified ID-token issuer.
    pub issuer: String,
    /// Verified ID-token subject.
    pub account_sub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Host ID of the installation that performed the browser authorization
    /// (`ext_agent_host_id`). After a VM transfer this is the local client's
    /// host ID; the runtime keeps its own host ID separately and never replaces
    /// it with this value. Metadata only: never an import gate.
    pub authorized_host_id: HostId,
}

impl fmt::Debug for SiwcCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SiwcCredentials")
            .field("client_id", &self.client_id)
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("id_token", &self.id_token.as_ref().map(|_| "[REDACTED]"))
            .field("expires_at", &self.expires_at)
            .field("granted_scopes", &self.granted_scopes)
            .field("authorized_host_id", &self.authorized_host_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CredentialValidationError {
    #[error("SIWC credentials are incomplete")]
    Incomplete,
    #[error("SIWC client ID was not issued by registration")]
    UnissuedClient,
    #[error("SIWC authorization is missing a required scope")]
    MissingScope,
}

impl SiwcCredentials {
    pub fn validate(&self) -> Result<(), CredentialValidationError> {
        if [
            &self.client_id,
            &self.access_token,
            &self.refresh_token,
            &self.issuer,
            &self.account_sub,
        ]
        .iter()
        .any(|value| value.trim().is_empty())
        {
            return Err(CredentialValidationError::Incomplete);
        }
        if self.client_id == SIWC_INITIAL_CLIENT_ID {
            return Err(CredentialValidationError::UnissuedClient);
        }
        if !SIWC_REQUIRED_SCOPES
            .iter()
            .all(|required| self.granted_scopes.iter().any(|scope| scope == required))
        {
            return Err(CredentialValidationError::MissingScope);
        }
        Ok(())
    }

    pub const fn needs_refresh(&self, now: i64) -> bool {
        now.saturating_add(SIWC_REFRESH_SKEW_SECS) >= self.expires_at
    }

    /// Same issuer, subject and issued client: the immutable identity of a
    /// registration. A returning sign-in or refresh must preserve all three.
    pub fn same_identity(&self, other: &Self) -> bool {
        self.issuer == other.issuer
            && self.account_sub == other.account_sub
            && self.client_id == other.client_id
    }
}

/// Bundle envelope version accepted by import.
pub const SIWC_BUNDLE_VERSION: u32 = 1;
const SIWC_BUNDLE_KIND: &str = "rook-siwc-registration";

/// Transfer envelope moved between a local Rook client and a private runtime.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiwcBundle {
    pub kind: String,
    pub version: u32,
    pub registration_id: RegistrationId,
    pub label: String,
    pub credentials: SiwcCredentials,
}

impl fmt::Debug for SiwcBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SiwcBundle")
            .field("version", &self.version)
            .field("registration_id", &self.registration_id)
            .field("label", &self.label)
            .field("credentials", &self.credentials)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SiwcBundleError {
    #[error("SIWC transfer bundle is malformed")]
    Malformed,
    #[error("SIWC transfer bundle exceeds the size limit")]
    TooLarge,
    #[error("SIWC transfer bundle version is not supported")]
    UnsupportedVersion,
    #[error("SIWC transfer bundle carries invalid credentials")]
    InvalidCredentials,
}

impl SiwcBundle {
    pub fn new(
        registration_id: RegistrationId,
        label: String,
        credentials: SiwcCredentials,
    ) -> Self {
        Self {
            kind: SIWC_BUNDLE_KIND.into(),
            version: SIWC_BUNDLE_VERSION,
            registration_id,
            label,
            credentials,
        }
    }

    pub fn to_json(&self) -> Result<String, SiwcBundleError> {
        let json = serde_json::to_string(self).map_err(|_| SiwcBundleError::Malformed)?;
        if json.len() > MAX_BUNDLE_BYTES {
            return Err(SiwcBundleError::TooLarge);
        }
        Ok(json)
    }

    pub fn from_json(raw: &str) -> Result<Self, SiwcBundleError> {
        if raw.len() > MAX_BUNDLE_BYTES {
            return Err(SiwcBundleError::TooLarge);
        }
        let value: Value = serde_json::from_str(raw).map_err(|_| SiwcBundleError::Malformed)?;
        if value.get("kind").and_then(Value::as_str) != Some(SIWC_BUNDLE_KIND) {
            return Err(SiwcBundleError::Malformed);
        }
        if value.get("version").and_then(Value::as_u64) != Some(u64::from(SIWC_BUNDLE_VERSION)) {
            return Err(SiwcBundleError::UnsupportedVersion);
        }
        let bundle: Self = serde_json::from_value(value).map_err(|_| SiwcBundleError::Malformed)?;
        if normalize_label(&bundle.label).as_deref() != Some(bundle.label.as_str()) {
            return Err(SiwcBundleError::Malformed);
        }
        bundle
            .credentials
            .validate()
            .map_err(|_| SiwcBundleError::InvalidCredentials)?;
        Ok(bundle)
    }
}

/// Lifecycle states exposed to administrators (FR-008).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiwcConnectionState {
    /// No encryption key or state directory: SIWC cannot be used.
    NotConfigured,
    /// Configured, but no registration has been imported yet.
    AuthorizationRequired,
    Ready,
    Refreshing,
    ReauthorizationRequired,
    TemporarilyUnavailable,
    Disabled,
    /// Credentials cleared and remote revocation confirmed.
    Disconnected,
    /// Credentials cleared locally; upstream revocation was not confirmed.
    RevocationUnconfirmed,
    /// A transfer started and this copy must not refresh until reconciled.
    TransferPending,
}

impl SiwcConnectionState {
    /// Whether inference may be dispatched for a registration in this state.
    pub const fn dispatchable(self) -> bool {
        matches!(self, Self::Ready | Self::Refreshing)
    }
}

/// A model discovered for one registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiwcModel {
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("SIWC model listing is invalid")]
pub struct InvalidModelListing;

/// Whether `slug` is an acceptable SIWC model identifier.
pub fn is_valid_model_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_SLUG_LEN
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b':'))
}

/// Parse a documented `/v1/models` SIWC document: keep `visibility == "list"`
/// entries with valid slugs, deduplicated, in upstream order.
pub fn parse_model_listing(doc: &Value) -> Result<Vec<SiwcModel>, InvalidModelListing> {
    let entries = doc
        .get("data")
        .or_else(|| doc.get("models"))
        .and_then(Value::as_array)
        .ok_or(InvalidModelListing)?;
    let mut models: Vec<SiwcModel> = Vec::new();
    for entry in entries {
        if entry.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        let Some(slug) = entry
            .get("slug")
            .and_then(Value::as_str)
            .filter(|s| is_valid_model_slug(s))
        else {
            continue;
        };
        if models.iter().any(|model| model.slug == slug) {
            continue;
        }
        if models.len() >= MAX_SIWC_MODELS {
            return Err(InvalidModelListing);
        }
        let display_name = entry
            .get("display_name")
            .and_then(Value::as_str)
            .and_then(normalize_label);
        models.push(SiwcModel {
            slug: slug.to_owned(),
            display_name,
        });
    }
    Ok(models)
}

/// The only Rook surface allowed to dispatch to SIWC in VS-1 (`/v1/responses`).
pub const SIWC_REQUEST_ORIGIN: &str = "responses";

/// Why a request cannot be sent to the SIWC Responses preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SiwcRequestRejection {
    #[error("Sign in with ChatGPT is only available through /v1/responses")]
    UnsupportedSurface,
    #[error("Sign in with ChatGPT supports text input only; tools are not supported")]
    Tools,
    #[error("Sign in with ChatGPT does not support the `{0}` parameter")]
    UnsupportedParameter(&'static str),
    #[error("Sign in with ChatGPT requires at least one input message")]
    EmptyInput,
}

/// Reject client-requested behavior the SIWC Responses preview cannot honour,
/// before any upstream I/O. Never silently drops constraints.
pub fn check_request_contract(req: &CompletionRequest) -> Result<(), SiwcRequestRejection> {
    // The origin is assigned by Rook's transport adapter, never by the client.
    if req.metadata.origin != SIWC_REQUEST_ORIGIN {
        return Err(SiwcRequestRejection::UnsupportedSurface);
    }
    if req.tools.as_ref().is_some_and(|tools| !tools.is_null())
        || req
            .tool_choice
            .as_ref()
            .is_some_and(|choice| !choice.is_null())
    {
        return Err(SiwcRequestRejection::Tools);
    }
    if req.temperature.is_some() {
        return Err(SiwcRequestRejection::UnsupportedParameter("temperature"));
    }
    if req.max_tokens.is_some() {
        return Err(SiwcRequestRejection::UnsupportedParameter(
            "max_output_tokens",
        ));
    }
    if req.messages.iter().any(|message| {
        !message.tool_calls.is_empty() || !matches!(message.content, MessageContent::Text(_))
    }) {
        return Err(SiwcRequestRejection::Tools);
    }
    if req.messages.is_empty() {
        return Err(SiwcRequestRejection::EmptyInput);
    }
    Ok(())
}

/// Non-secret view of one registration for management surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiwcAccountView {
    pub id: RegistrationId,
    pub provider_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub state: SiwcConnectionState,
    pub models: Vec<SiwcModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_discovered_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiwcAccountsSnapshot {
    /// Provider-level state: `not_configured`, `authorization_required` or `ready`.
    pub state: SiwcConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    pub accounts: Vec<SiwcAccountView>,
    pub usage_settings_url: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SiwcDisconnectOutcome {
    /// Upstream revocation confirmed and local credentials cleared.
    Disconnected,
    /// Local credentials cleared; upstream revocation not confirmed.
    RevocationUnconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SiwcAccountError {
    #[error("SIWC account not found")]
    NotFound,
    #[error("SIWC account is busy")]
    Busy,
    #[error("SIWC is unavailable")]
    Unavailable,
    #[error("SIWC model discovery failed")]
    DiscoveryFailed,
    #[error("SIWC account requires reauthorization")]
    ReauthorizationRequired,
}

/// Administrator management port. Never returns credential material.
#[async_trait]
pub trait SiwcAccountsPort: Send + Sync {
    async fn snapshot(&self) -> SiwcAccountsSnapshot;
    async fn set_disabled(
        &self,
        id: &RegistrationId,
        disabled: bool,
    ) -> Result<(), SiwcAccountError>;
    async fn discover_models(
        &self,
        id: &RegistrationId,
    ) -> Result<Vec<SiwcModel>, SiwcAccountError>;
    async fn disconnect(
        &self,
        id: &RegistrationId,
    ) -> Result<SiwcDisconnectOutcome, SiwcAccountError>;
}

#[cfg(test)]
mod tests;
