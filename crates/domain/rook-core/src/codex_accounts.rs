//! Management-only Codex accounts. These records are not routing connections.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexAccountMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexAccount {
    pub id: String,
    #[serde(flatten, default)]
    pub metadata: CodexAccountMetadata,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexLoginStatus {
    Pending,
    Linked,
    Cancelled,
    Expired,
    Failed,
}

#[derive(Clone, Serialize)]
pub struct CodexAttempt {
    pub id: String,
    pub status: CodexLoginStatus,
}

#[derive(Serialize)]
pub struct CodexAccounts {
    pub enabled: bool,
    pub accounts: Vec<CodexAccount>,
    pub attempt: Option<CodexAttempt>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexLogin {
    pub id: String,
    pub auth_url: String,
}

#[derive(Debug)]
pub enum CodexAccountError {
    Busy,
    Capacity,
    NotFound,
    Unavailable,
    /// The loopback callback port is already in use (for example, by `codex login`).
    CallbackBusy,
}

/// Loopback path pinned by the public Codex OAuth client.
pub const CODEX_CALLBACK_PATH: &str = "/auth/callback";

/// Loopback port pinned by the public Codex OAuth client.
pub const CODEX_CALLBACK_PORT: u16 = 1455;

/// Canonical models routable through linked OpenAI Codex OAuth accounts.
pub const DEFAULT_CODEX_MODEL_IDS: &[&str] = &[
    "gpt-5.4",
    "gpt-5.3-codex",
    "gpt-5.2-codex",
    "gpt-5.1-codex",
    "gpt-5.1-codex-max",
    "gpt-5.1-codex-mini",
    "gpt-5-codex",
    "gpt-5-codex-mini",
    "gpt-6-luna",
    "gpt-6-sol",
    "gpt-6-astra",
    "gpt-6.1-sol",
    "gpt-5.6-sol",
];

/// Runtime `ProviderId` string for a linked Codex OAuth account.
pub fn codex_provider_id_str(account_id: &str) -> String {
    format!("codex:{account_id}")
}

/// The exact redirect URI the public Codex OAuth client accepts.
pub fn codex_redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CODEX_CALLBACK_PATH}")
}

pub enum CodexCallback {
    Code(String),
    Denied,
    Failed,
}

#[async_trait]
pub trait CodexAccountsPort: Send + Sync {
    async fn list(&self) -> Result<CodexAccounts, CodexAccountError>;
    async fn start(&self) -> Result<CodexLogin, CodexAccountError>;
    async fn reauthenticate(&self, _id: &str) -> Result<CodexLogin, CodexAccountError> {
        Err(CodexAccountError::Unavailable)
    }
    async fn callback(&self, state: &str, response: CodexCallback)
        -> Result<(), CodexAccountError>;
    async fn cancel(&self, id: &str) -> Result<(), CodexAccountError>;
    async fn disconnect(&self, id: &str) -> Result<(), CodexAccountError>;
    async fn shutdown(&self);
}
