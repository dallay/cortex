use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use reqwest::{redirect::Policy, Url};
use rook_core::codex_accounts::CodexAccountMetadata;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::time::Instant;

const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const MAX_TOKEN_RESPONSE: usize = 32 * 1024;
const MAX_JWT_PAYLOAD_BYTES: usize = 16 * 1024;
const MAX_CLAIM_LEN: usize = 256;
const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";
const OPENAI_PROFILE_CLAIM: &str = "https://api.openai.com/profile";

pub(super) struct Client {
    http: reqwest::Client,
    client_id: String,
    token_url: Url,
}

pub(super) struct Pending {
    state: String,
    pub(super) verifier: String,
    pub(super) deadline: Instant,
    pub(super) redirect_uri: String,
}

impl Pending {
    pub(super) fn matches(&self, state: &str) -> bool {
        self.deadline > Instant::now() && bool::from(self.state.as_bytes().ct_eq(state.as_bytes()))
    }
}

#[derive(Deserialize, Serialize)]
struct Tokens {
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing)]
    id_token: Option<String>,
    token_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_in: Option<u64>,
}

pub(super) struct ExchangeResult {
    pub(super) serialized_tokens: String,
    pub(super) metadata: CodexAccountMetadata,
}

#[derive(Clone)]
pub(super) struct StoredTokens {
    pub(super) access_token: String,
    pub(super) refresh_token: Option<String>,
    pub(super) metadata: CodexAccountMetadata,
}

impl Client {
    pub(super) fn new(client_id: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !client_id.is_empty()
                && client_id.len() <= 256
                && client_id.bytes().all(|b| b.is_ascii_graphic()),
            "Codex requires a valid operator OAuth client ID"
        );
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            client_id: client_id.into(),
            token_url: Url::parse(TOKEN_URL)?,
        })
    }

    #[cfg(test)]
    pub(super) fn with_test_token_endpoint(mut self, token_url: &str) -> Self {
        self.token_url = Url::parse(token_url).unwrap();
        self
    }

    pub(super) fn authorize(&self, redirect_uri: &str, timeout: Duration) -> (String, Pending) {
        let pending = Pending {
            state: random_secret(),
            verifier: random_secret(),
            deadline: Instant::now() + timeout,
            redirect_uri: redirect_uri.into(),
        };
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZE_URL).expect("fixed OpenAI authorization endpoint");
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", redirect_uri),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &pending.state),
            ("scope", "openid profile email offline_access"),
            ("prompt", "select_account"),
        ]);
        (url.into(), pending)
    }

    pub(super) async fn exchange(
        &self,
        redirect_uri: &str,
        verifier: &str,
        code: &str,
    ) -> anyhow::Result<ExchangeResult> {
        let mut response = self
            .http
            .post(self.token_url.clone())
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &self.client_id),
                ("redirect_uri", redirect_uri),
                ("code_verifier", verifier),
                ("code", code),
            ])
            .send()
            .await?;
        anyhow::ensure!(
            response.status().is_success(),
            "Codex token exchange rejected"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                bytes.len() + chunk.len() <= MAX_TOKEN_RESPONSE,
                "Codex token response exceeds limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        let tokens: Tokens = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            tokens.token_type.eq_ignore_ascii_case("bearer") && !tokens.access_token.is_empty(),
            "invalid Codex token response"
        );
        let linked_at = Utc::now().timestamp();
        let metadata = extract_metadata(&tokens, Some(linked_at));
        let serialized_tokens = serde_json::to_string(&tokens)?;
        Ok(ExchangeResult {
            serialized_tokens,
            metadata,
        })
    }

    pub(super) async fn refresh(&self, refresh_token: &str) -> anyhow::Result<ExchangeResult> {
        let mut response = self
            .http
            .post(self.token_url.clone())
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", &self.client_id),
                ("refresh_token", refresh_token),
            ])
            .send()
            .await?;
        anyhow::ensure!(
            response.status().is_success(),
            "Codex token refresh rejected"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                bytes.len() + chunk.len() <= MAX_TOKEN_RESPONSE,
                "Codex token refresh response exceeds limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        let mut tokens: Tokens = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            tokens.token_type.eq_ignore_ascii_case("bearer") && !tokens.access_token.is_empty(),
            "invalid Codex token refresh response"
        );
        if tokens.refresh_token.is_none() {
            tokens.refresh_token = Some(refresh_token.to_owned());
        }
        let refreshed_at = Utc::now().timestamp();
        let metadata = extract_metadata(&tokens, Some(refreshed_at));
        let serialized_tokens = serde_json::to_string(&tokens)?;
        Ok(ExchangeResult {
            serialized_tokens,
            metadata,
        })
    }
}

pub(super) fn parse_serialized_tokens(
    serialized: &str,
    linked_at: Option<i64>,
) -> anyhow::Result<StoredTokens> {
    let tokens: Tokens = serde_json::from_str(serialized)?;
    let metadata = extract_metadata(&tokens, linked_at);
    Ok(StoredTokens {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        metadata,
    })
}

pub(super) fn extract_metadata_from_serialized_tokens(
    serialized: &str,
    linked_at: Option<i64>,
) -> CodexAccountMetadata {
    let Ok(tokens) = serde_json::from_str::<Tokens>(serialized) else {
        return CodexAccountMetadata {
            linked_at,
            ..Default::default()
        };
    };
    extract_metadata(&tokens, linked_at)
}

fn extract_metadata(tokens: &Tokens, linked_at: Option<i64>) -> CodexAccountMetadata {
    let id_claims = tokens.id_token.as_deref().and_then(decode_jwt_payload);
    let access_claims = decode_jwt_payload(&tokens.access_token);

    let email = extract_string_claim(id_claims.as_ref(), &["email"])
        .or_else(|| extract_nested_string_claim(id_claims.as_ref(), OPENAI_PROFILE_CLAIM, "email"))
        .or_else(|| extract_string_claim(access_claims.as_ref(), &["email"]))
        .or_else(|| {
            extract_nested_string_claim(access_claims.as_ref(), OPENAI_PROFILE_CLAIM, "email")
        });

    let name = extract_string_claim(id_claims.as_ref(), &["name"])
        .or_else(|| extract_nested_string_claim(id_claims.as_ref(), OPENAI_PROFILE_CLAIM, "name"))
        .or_else(|| extract_string_claim(access_claims.as_ref(), &["name"]))
        .or_else(|| {
            extract_nested_string_claim(access_claims.as_ref(), OPENAI_PROFILE_CLAIM, "name")
        });

    let plan_type =
        extract_nested_string_claim(id_claims.as_ref(), OPENAI_AUTH_CLAIM, "chatgpt_plan_type")
            .or_else(|| {
                extract_nested_string_claim(
                    access_claims.as_ref(),
                    OPENAI_AUTH_CLAIM,
                    "chatgpt_plan_type",
                )
            });

    let account_id =
        extract_nested_string_claim(id_claims.as_ref(), OPENAI_AUTH_CLAIM, "chatgpt_account_id")
            .or_else(|| {
                extract_nested_string_claim(
                    access_claims.as_ref(),
                    OPENAI_AUTH_CLAIM,
                    "chatgpt_account_id",
                )
            });

    let expires_at = extract_i64_claim(access_claims.as_ref(), "exp")
        .or_else(|| {
            let base = linked_at?;
            let ttl = i64::try_from(tokens.expires_in?).ok()?;
            base.checked_add(ttl)
        })
        .or_else(|| extract_i64_claim(id_claims.as_ref(), "exp"));

    CodexAccountMetadata {
        email,
        name,
        plan_type,
        account_id,
        linked_at,
        expires_at,
    }
}

fn decode_jwt_payload(token: &str) -> Option<serde_json::Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload.is_empty() || payload.len() > MAX_JWT_PAYLOAD_BYTES * 2 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    if decoded.len() > MAX_JWT_PAYLOAD_BYTES {
        return None;
    }
    serde_json::from_slice(&decoded).ok()
}

fn sanitize_claim_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_CLAIM_LEN
        || trimmed.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn extract_string_claim(claims: Option<&serde_json::Value>, keys: &[&str]) -> Option<String> {
    let obj = claims?.as_object()?;
    for key in keys {
        if let Some(value) = obj.get(*key).and_then(|v| v.as_str()) {
            if let Some(clean) = sanitize_claim_str(value) {
                return Some(clean);
            }
        }
    }
    None
}

fn extract_nested_string_claim(
    claims: Option<&serde_json::Value>,
    parent: &str,
    key: &str,
) -> Option<String> {
    let nested = claims?.as_object()?.get(parent)?.as_object()?;
    let value = nested.get(key)?.as_str()?;
    sanitize_claim_str(value)
}

fn extract_i64_claim(claims: Option<&serde_json::Value>, key: &str) -> Option<i64> {
    claims?.as_object()?.get(key)?.as_i64()
}

fn random_secret() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}
