//! Synthetic SIWC fixtures: local mock OIDC/JWKS/token/models/responses
//! endpoints and per-test Ed25519 signing keys. No real account or provider.

use std::sync::Arc;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rook_core::siwc::{HostId, SiwcCredentials, SIWC_REQUESTED_SCOPES};
use serde_json::{json, Value};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

use crate::siwc::oauth::SiwcEndpoints;

pub const CANARY_ACCESS: &str = "synthetic-access-canary-5e1f";
pub const CANARY_REFRESH: &str = "synthetic-refresh-canary-a9c2";
pub const CANARY_ID_TOKEN_MARK: &str = "synthetic-idtoken-canary";
pub const ISSUED_CLIENT: &str = "issued-client-synthetic-1";
pub const SUB: &str = "user-sub-synthetic";
pub const KID: &str = "kid-synthetic";

pub struct Idp {
    pub server: MockServer,
    pub key: Arc<Ed25519KeyPair>,
}

impl Idp {
    pub async fn start() -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let key = Arc::new(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap());
        let server = MockServer::start().await;
        let idp = Self { server, key };
        idp.mount_discovery(json!({})).await;
        idp
    }

    pub fn issuer(&self) -> String {
        self.server.uri()
    }

    pub fn endpoints(&self) -> SiwcEndpoints {
        SiwcEndpoints::loopback(&self.server.uri()).expect("loopback endpoints")
    }

    pub fn jwk(&self) -> Value {
        json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "kid": KID,
            "x": URL_SAFE_NO_PAD.encode(self.key.public_key().as_ref()),
        })
    }

    /// Mount discovery; `overrides` replaces individual metadata fields.
    pub async fn mount_discovery(&self, overrides: Value) {
        let base = self.issuer();
        let mut doc = json!({
            "issuer": base,
            "jwks_uri": format!("{base}/jwks"),
            "revocation_endpoint": format!("{base}/revoke"),
        });
        if let (Some(doc), Some(overrides)) = (doc.as_object_mut(), overrides.as_object()) {
            for (key, value) in overrides {
                doc.insert(key.clone(), value.clone());
            }
        }
        self.server.reset().await;
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(doc))
            .mount(&self.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/jwks"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys": [self.jwk()]})))
            .mount(&self.server)
            .await;
    }

    pub fn sign(&self, header: Value, claims: Value) -> String {
        let head = URL_SAFE_NO_PAD.encode(header.to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let input = format!("{head}.{body}");
        let signature = URL_SAFE_NO_PAD.encode(self.key.sign(input.as_bytes()).as_ref());
        format!("{input}.{signature}")
    }

    pub fn id_token(&self, claims: Value) -> String {
        self.sign(json!({"alg": "EdDSA", "kid": KID, "typ": "JWT"}), claims)
    }

    pub fn claims(&self, nonce: &str) -> Value {
        json!({
            "iss": self.issuer(),
            "aud": ISSUED_CLIENT,
            "sub": SUB,
            "exp": chrono::Utc::now().timestamp() + 600,
            "iat": chrono::Utc::now().timestamp(),
            "nonce": nonce,
            "email": "person@example.test",
            "canary": CANARY_ID_TOKEN_MARK,
        })
    }

    pub fn token_body(&self, id_token: &str, scope: &str) -> Value {
        json!({
            "access_token": CANARY_ACCESS,
            "refresh_token": CANARY_REFRESH,
            "id_token": id_token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": scope,
        })
    }

    pub async fn mount_token(&self, status: u16, body: Value) {
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.server)
            .await;
    }
}

pub fn host_id() -> HostId {
    HostId::parse("urn:uuid:11111111-2222-4333-8444-555555555555").unwrap()
}

pub fn credentials(issuer: &str, expires_at: i64) -> SiwcCredentials {
    SiwcCredentials {
        client_id: ISSUED_CLIENT.into(),
        access_token: CANARY_ACCESS.into(),
        refresh_token: CANARY_REFRESH.into(),
        id_token: Some(format!("{CANARY_ID_TOKEN_MARK}.x.y")),
        expires_at,
        granted_scopes: SIWC_REQUESTED_SCOPES
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        issuer: issuer.into(),
        account_sub: SUB.into(),
        email: Some("person@example.test".into()),
        authorized_host_id: host_id(),
    }
}

pub fn assert_no_canary(rendered: &str) {
    // Failure messages name the canary kind only: never the value or the
    // rendered payload, so a failing assertion cannot echo secrets.
    for (kind, canary) in [
        ("access token", CANARY_ACCESS),
        ("refresh token", CANARY_REFRESH),
        ("ID token", CANARY_ID_TOKEN_MARK),
    ] {
        assert!(!rendered.contains(canary), "{kind} canary leaked");
    }
}
