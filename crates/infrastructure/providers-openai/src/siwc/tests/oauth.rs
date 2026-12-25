use std::collections::HashMap;
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rook_core::siwc::{SIWC_INITIAL_CLIENT_ID, SIWC_REQUESTED_SCOPES};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::{
    matchers::{body_string_contains, method, path},
    Mock, ResponseTemplate,
};

use super::fixtures::*;
use crate::siwc::oauth::*;

fn query(url: &str) -> HashMap<String, String> {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[test]
fn first_registration_uses_the_documented_dynamic_client_parameters() {
    let endpoints = SiwcEndpoints::official();
    let pending = begin_authorization(
        &endpoints,
        &redirect_uri(4321),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    let url = pending.authorize_url();
    assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
    let q = query(url);
    assert_eq!(q["client_id"], SIWC_INITIAL_CLIENT_ID);
    assert_eq!(q["agent_name_hint"], "Rook");
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["resource"], "https://api.openai.com/v1");
    assert_eq!(q["scope"], SIWC_REQUESTED_SCOPES);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:4321/auth/callback");
    assert_eq!(q["ext_agent_host_id"], host_id().as_str());
    let expected_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier().as_bytes()));
    assert_eq!(q["code_challenge"], expected_challenge);
    assert_eq!(q["state"], pending.state());
    assert_eq!(q["nonce"], pending.nonce());
}

#[test]
fn returning_sign_in_uses_the_issued_client_and_omits_the_name_hint() {
    let pending = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(4321),
        &host_id(),
        returning_target(None),
    );
    let q = query(pending.authorize_url());
    assert_eq!(q["client_id"], ISSUED_CLIENT);
    assert!(!q.contains_key("agent_name_hint"));
    assert_eq!(q["ext_agent_host_id"], host_id().as_str());
}

#[test]
fn authorization_secrets_are_fresh_and_high_entropy() {
    let make = || {
        begin_authorization(
            &SiwcEndpoints::official(),
            &redirect_uri(1),
            &host_id(),
            AuthorizationTarget::NewRegistration,
        )
    };
    let (a, b) = (make(), make());
    assert_ne!(a.state(), b.state());
    assert_ne!(a.nonce(), b.nonce());
    assert_ne!(a.verifier(), b.verifier());
    assert!(a.verifier().len() >= 43, "RFC 7636 minimum verifier length");
    assert!(a.state().len() >= 32);
    assert_no_canary(&format!("{a:?}"));
    assert!(!format!("{a:?}").contains(a.verifier()));
}

#[test]
fn callback_parsing_enforces_state_and_extracts_the_issued_client() {
    let ok = parse_callback("/auth/callback?code=abc&state=s1&client_id=issued-1", "s1").unwrap();
    assert_eq!(ok.code(), "abc");
    assert_eq!(ok.client_id(), Some("issued-1"));
    assert_eq!(
        parse_callback("/auth/callback?code=abc&state=other", "s1").unwrap_err(),
        CallbackError::StateMismatch
    );
    assert_eq!(
        parse_callback("/auth/callback?error=access_denied&state=s1", "s1").unwrap_err(),
        CallbackError::Denied
    );
    assert_eq!(
        parse_callback("/auth/callback?state=s1", "s1").unwrap_err(),
        CallbackError::Malformed
    );
    assert_eq!(
        parse_callback("/other?code=abc&state=s1", "s1").unwrap_err(),
        CallbackError::Malformed
    );
}

#[test]
fn issued_client_is_required_for_new_and_pinned_for_returning_registrations() {
    let fresh = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(1),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    let callback = |client: Option<&str>| {
        let suffix = client
            .map(|c| format!("&client_id={c}"))
            .unwrap_or_default();
        parse_callback(&format!("/auth/callback?code=c&state=s{suffix}"), "s").unwrap()
    };
    assert_eq!(
        resolve_issued_client(&fresh, &callback(Some("issued-1"))).unwrap(),
        "issued-1"
    );
    assert!(resolve_issued_client(&fresh, &callback(None)).is_err());
    assert!(resolve_issued_client(&fresh, &callback(Some(SIWC_INITIAL_CLIENT_ID))).is_err());

    let returning = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(1),
        &host_id(),
        returning_target(None),
    );
    assert_eq!(
        resolve_issued_client(&returning, &callback(None)).unwrap(),
        ISSUED_CLIENT
    );
    assert_eq!(
        resolve_issued_client(&returning, &callback(Some(ISSUED_CLIENT))).unwrap(),
        ISSUED_CLIENT
    );
    assert_eq!(
        resolve_issued_client(&returning, &callback(Some("unexpected"))).unwrap_err(),
        OAuthError::ClientMismatch
    );
}

#[tokio::test]
async fn loopback_listener_binds_ipv4_loopback_and_closes_after_the_callback() {
    let listener = bind_loopback_callback().await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(addr.ip().is_loopback() && addr.is_ipv4());
    let serve = tokio::spawn(serve_loopback_callback(
        listener,
        "expected-state".to_owned(),
        Duration::from_secs(5),
    ));
    // A stray request with the wrong state is rejected without ending the attempt.
    let mut stray = tokio::net::TcpStream::connect(addr).await.unwrap();
    stray
        .write_all(b"GET /auth/callback?code=x&state=forged HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut reply = String::new();
    stray.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 400"));

    let mut real = tokio::net::TcpStream::connect(addr).await.unwrap();
    real.write_all(
        b"GET /auth/callback?code=good&state=expected-state&client_id=issued HTTP/1.1\r\n\r\n",
    )
    .await
    .unwrap();
    let mut reply = String::new();
    real.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"));
    let callback = serve.await.unwrap().unwrap();
    assert_eq!(callback.code(), "good");
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "listener must be closed after completion"
    );
}

#[tokio::test]
async fn loopback_listener_expires() {
    let listener = bind_loopback_callback().await.unwrap();
    let result = serve_loopback_callback(listener, "s".into(), Duration::from_millis(50)).await;
    assert_eq!(result.unwrap_err(), CallbackError::Expired);
}

async fn exchange_with(
    idp: &Idp,
    claims_edit: impl FnOnce(&mut serde_json::Value),
    scope: &str,
) -> Result<rook_core::siwc::SiwcCredentials, OAuthError> {
    let pending = begin_authorization(
        &idp.endpoints(),
        &redirect_uri(1),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    let mut claims = idp.claims(pending.nonce());
    claims_edit(&mut claims);
    let id_token = idp.id_token(claims);
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains(format!(
            "code_verifier={}",
            pending.verifier()
        )))
        .and(body_string_contains(format!("client_id={ISSUED_CLIENT}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(idp.token_body(&id_token, scope)))
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    client.exchange(&pending, "code-1", ISSUED_CLIENT).await
}

#[tokio::test]
async fn valid_exchange_yields_verified_credentials_bound_to_the_local_host() {
    let idp = Idp::start().await;
    let creds = exchange_with(&idp, |_| {}, SIWC_REQUESTED_SCOPES)
        .await
        .unwrap();
    assert_eq!(creds.client_id, ISSUED_CLIENT);
    assert_eq!(creds.account_sub, SUB);
    assert_eq!(creds.issuer, idp.issuer());
    assert_eq!(creds.authorized_host_id, host_id());
    assert!(creds.validate().is_ok());
}

#[tokio::test]
async fn invalid_identity_tokens_never_produce_credentials() {
    let idp = Idp::start().await;
    type Edit = Box<dyn FnOnce(&mut serde_json::Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "issuer",
            Box::new(|c| c["iss"] = json!("https://evil.example")),
        ),
        ("audience", Box::new(|c| c["aud"] = json!("someone-else"))),
        ("expiry", Box::new(|c| c["exp"] = json!(1))),
        ("nonce", Box::new(|c| c["nonce"] = json!("replayed"))),
        ("subject", Box::new(|c| c["sub"] = json!(""))),
    ];
    for (name, edit) in cases {
        idp.mount_discovery(json!({})).await;
        let result = exchange_with(&idp, edit, SIWC_REQUESTED_SCOPES).await;
        assert!(
            matches!(result, Err(OAuthError::IdToken(_))),
            "{name}: {result:?}"
        );
    }
}

#[tokio::test]
async fn forged_signatures_and_insufficient_scopes_are_rejected() {
    let idp = Idp::start().await;
    let other = Idp::start().await;
    let pending = begin_authorization(
        &idp.endpoints(),
        &redirect_uri(1),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    // Signed by a key that is not in the issuer's JWKS.
    let forged = other.id_token(idp.claims(pending.nonce()));
    idp.mount_token(200, idp.token_body(&forged, SIWC_REQUESTED_SCOPES))
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    assert!(matches!(
        client.exchange(&pending, "c", ISSUED_CLIENT).await,
        Err(OAuthError::IdToken(_))
    ));

    // `alg: none` is never accepted.
    idp.mount_discovery(json!({})).await;
    let unsigned = format!(
        "{}.{}.",
        URL_SAFE_NO_PAD.encode(json!({"alg": "none"}).to_string()),
        URL_SAFE_NO_PAD.encode(idp.claims(pending.nonce()).to_string())
    );
    idp.mount_token(200, idp.token_body(&unsigned, SIWC_REQUESTED_SCOPES))
        .await;
    assert!(client.exchange(&pending, "c", ISSUED_CLIENT).await.is_err());

    idp.mount_discovery(json!({})).await;
    let result = exchange_with(&idp, |_| {}, "openid profile email offline_access").await;
    assert_eq!(result.unwrap_err(), OAuthError::Scope);
}

#[tokio::test]
async fn discovered_endpoints_must_stay_on_the_issuer_boundary() {
    let idp = Idp::start().await;
    idp.mount_discovery(json!({"jwks_uri": "https://attacker.example/jwks"}))
        .await;
    let result = exchange_with(&idp, |_| {}, SIWC_REQUESTED_SCOPES).await;
    assert_eq!(result.unwrap_err(), OAuthError::Endpoint);
}

#[tokio::test]
async fn every_oauth_http_sink_refuses_urls_off_the_issuer_boundary() {
    let idp = Idp::start().await;
    // A second loopback origin that must never be contacted.
    let other = wiremock::MockServer::start().await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    // Loopback-only invocations: nothing here can resolve or reach an
    // external host. Assertion messages name the case, never the URL.
    for (case, raw) in [
        ("other loopback origin", format!("{}/jwks", other.uri())),
        (
            "userinfo",
            format!("http://user@{}/jwks", idp.server.address()),
        ),
        ("fragment", format!("{}/jwks#fragment", idp.issuer())),
    ] {
        let url = reqwest::Url::parse(&raw).unwrap();
        assert_eq!(
            client.get_json(url.clone()).await.err(),
            Some(OAuthError::Endpoint),
            "get_json: {case}"
        );
        assert_eq!(
            client
                .post_token(&url, &[("grant_type", "refresh_token")])
                .await
                .err(),
            Some(crate::siwc::oauth::TokenFailure::OffBoundary),
            "post_token: {case}"
        );
    }
    assert!(other.received_requests().await.unwrap().is_empty());
    assert!(idp
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.url.path() != "/jwks"));
    // The exact fixture boundary itself is still reachable.
    let jwks = reqwest::Url::parse(&format!("{}/jwks", idp.issuer())).unwrap();
    assert!(client.get_json(jwks).await.is_ok());
}

#[test]
fn api_sinks_accept_only_urls_under_the_fixed_api_base() {
    for endpoints in [
        SiwcEndpoints::official(),
        SiwcEndpoints::loopback("http://127.0.0.1:4100").unwrap(),
    ] {
        let base = endpoints
            .api_base()
            .as_str()
            .trim_end_matches('/')
            .to_owned();
        let parse = |raw: &str| reqwest::Url::parse(raw).unwrap();
        assert!(endpoints.permits_api_url(&endpoints.api_url("models")));
        assert!(endpoints.permits_api_url(&endpoints.api_url("responses")));
        // Pure checks only: no request is made.
        for (case, rejected) in [
            (
                "external origin",
                parse("https://attacker.example/v1/models"),
            ),
            ("other port", parse("http://127.0.0.1:4101/v1/models")),
            ("path outside base", parse(&format!("{base}x/models"))),
            ("fragment", parse(&format!("{base}/models#fragment"))),
            ("userinfo", parse(&base.replacen("://", "://user:pass@", 1))),
        ] {
            assert!(!endpoints.permits_api_url(&rejected), "{case}");
        }
    }
}

#[test]
fn oauth_sinks_accept_only_the_issuer_boundary() {
    let parse = |raw: &str| reqwest::Url::parse(raw).unwrap();
    let official = SiwcEndpoints::official();
    assert!(official.permits_issuer_url(&parse("https://auth.openai.com/jwks")));
    // Pure checks only: no request is made.
    for (case, rejected) in [
        ("external origin", "https://attacker.example/jwks"),
        ("plain http", "http://auth.openai.com/jwks"),
        ("other port", "https://auth.openai.com:8443/jwks"),
        ("userinfo", "https://user@auth.openai.com/jwks"),
        ("fragment", "https://auth.openai.com/jwks#x"),
    ] {
        assert!(!official.permits_issuer_url(&parse(rejected)), "{case}");
    }
    let loopback = SiwcEndpoints::loopback("http://127.0.0.1:4100").unwrap();
    assert!(loopback.permits_issuer_url(&parse("http://127.0.0.1:4100/jwks")));
    for (case, rejected) in [
        ("external origin", "https://attacker.example/jwks"),
        ("other port", "http://127.0.0.1:4101/jwks"),
        ("localhost name", "http://localhost:4100/jwks"),
    ] {
        assert!(!loopback.permits_issuer_url(&parse(rejected)), "{case}");
    }
}

#[tokio::test]
async fn token_endpoint_rejection_is_reported_without_response_bodies() {
    let idp = Idp::start().await;
    idp.mount_token(
        400,
        json!({"error": "invalid_grant", "echo": CANARY_REFRESH}),
    )
    .await;
    let pending = begin_authorization(
        &idp.endpoints(),
        &redirect_uri(1),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let error = client
        .exchange(&pending, "c", ISSUED_CLIENT)
        .await
        .unwrap_err();
    assert_eq!(error, OAuthError::Rejected(400));
    assert_no_canary(&format!("{error} {error:?}"));
}

#[tokio::test]
async fn refresh_rotates_tokens_and_preserves_identity() {
    let idp = Idp::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains(format!(
            "refresh_token={CANARY_REFRESH}"
        )))
        .and(body_string_contains(format!("client_id={ISSUED_CLIENT}")))
        .and(body_string_contains("resource="))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "rotated-access",
            "refresh_token": "rotated-refresh",
            "expires_in": 3600,
            "token_type": "Bearer",
        })))
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let old = credentials(&idp.issuer(), 0);
    let new = client.refresh(&old).await.unwrap();
    assert_eq!(new.access_token, "rotated-access");
    assert_eq!(new.refresh_token, "rotated-refresh");
    assert!(new.same_identity(&old));
    assert_eq!(new.granted_scopes, old.granted_scopes);
    assert!(new.expires_at > chrono::Utc::now().timestamp() + 3000);
}

#[tokio::test]
async fn refresh_failures_distinguish_rejection_safe_retry_and_ambiguous_rotation() {
    let idp = Idp::start().await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let old = credentials(&idp.issuer(), 0);

    idp.mount_token(400, json!({"error": "invalid_grant"}))
        .await;
    assert_eq!(
        client.refresh(&old).await.unwrap_err(),
        RefreshError::Rejected
    );

    // Explicit throttling: the server did not process the grant; safe to retry later.
    idp.mount_discovery(json!({})).await;
    idp.mount_token(429, json!({})).await;
    assert_eq!(
        client.refresh(&old).await.unwrap_err(),
        RefreshError::Transient
    );

    // The server may have rotated the refresh token: never reuse the old one.
    for (status, body) in [
        (503, json!({})),
        (500, json!({})),
        // Success without a replacement refresh token.
        (
            200,
            json!({"access_token": "a", "token_type": "Bearer", "expires_in": 3600}),
        ),
        // Malformed success.
        (
            200,
            json!({"access_token": "a", "refresh_token": "r", "token_type": "mac", "expires_in": 3600}),
        ),
        (
            200,
            json!({"access_token": "a", "refresh_token": "r", "token_type": "Bearer"}),
        ),
    ] {
        idp.mount_discovery(json!({})).await;
        idp.mount_token(status, body.clone()).await;
        assert_eq!(
            client.refresh(&old).await.unwrap_err(),
            RefreshError::Ambiguous,
            "{status} {body}"
        );
    }
}

#[tokio::test]
async fn refresh_connection_refused_is_safe_but_a_dropped_response_is_ambiguous() {
    // Nothing listens: the request never reached a server.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let client =
        SiwcOAuthClient::new(SiwcEndpoints::loopback(&format!("http://{closed}")).unwrap())
            .unwrap();
    let old = credentials("http://unused", 0);
    assert_eq!(
        client.refresh(&old).await.unwrap_err(),
        RefreshError::Transient
    );

    // The server accepts and reads the request, then drops the connection.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 4096];
        let _ = stream.read(&mut buf).await;
        drop(stream);
    });
    let client =
        SiwcOAuthClient::new(SiwcEndpoints::loopback(&format!("http://{addr}")).unwrap()).unwrap();
    assert_eq!(
        client.refresh(&old).await.unwrap_err(),
        RefreshError::Ambiguous
    );
}

#[tokio::test]
async fn token_responses_require_bearer_type_and_a_sane_lifetime() {
    for body_edit in [
        |b: &mut serde_json::Value| b["token_type"] = json!("mac"),
        |b: &mut serde_json::Value| {
            b.as_object_mut().unwrap().remove("token_type");
        },
        |b: &mut serde_json::Value| {
            b.as_object_mut().unwrap().remove("expires_in");
        },
        |b: &mut serde_json::Value| b["expires_in"] = json!(0),
        |b: &mut serde_json::Value| b["expires_in"] = json!(-5),
        |b: &mut serde_json::Value| b["expires_in"] = json!(10_000_000_000_i64),
        |b: &mut serde_json::Value| b["expires_in"] = json!("3600"),
    ] {
        let idp = Idp::start().await;
        let pending = begin_authorization(
            &idp.endpoints(),
            &redirect_uri(1),
            &host_id(),
            AuthorizationTarget::NewRegistration,
        );
        let mut body = idp.token_body(
            &idp.id_token(idp.claims(pending.nonce())),
            SIWC_REQUESTED_SCOPES,
        );
        body_edit(&mut body);
        idp.mount_token(200, body.clone()).await;
        let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
        assert_eq!(
            client
                .exchange(&pending, "c", ISSUED_CLIENT)
                .await
                .unwrap_err(),
            OAuthError::Malformed,
            "{body}"
        );
    }
    // Case-insensitive Bearer is valid (RFC 6749 §5.1).
    let idp = Idp::start().await;
    let ok = exchange_with(&idp, |_| {}, SIWC_REQUESTED_SCOPES).await;
    assert!(ok.is_ok());
}

#[test]
fn the_official_issuer_is_pinned_exactly() {
    assert_eq!(
        SiwcEndpoints::official().expected_issuer(),
        "https://auth.openai.com"
    );
    let loopback = SiwcEndpoints::loopback("http://127.0.0.1:4555").unwrap();
    assert_eq!(loopback.expected_issuer(), "http://127.0.0.1:4555");
}

#[tokio::test]
async fn discovery_issuer_must_equal_the_pinned_issuer_exactly() {
    let idp = Idp::start().await;
    for issuer in [
        format!("{}/tenant", idp.issuer()),
        format!("{}/", idp.issuer()),
    ] {
        idp.mount_discovery(json!({"issuer": issuer})).await;
        let result = exchange_with(
            &idp,
            |c| c["iss"] = json!(issuer.clone()),
            SIWC_REQUESTED_SCOPES,
        )
        .await;
        assert_eq!(result.unwrap_err(), OAuthError::Endpoint, "{issuer}");
    }
}

#[tokio::test]
async fn authorized_party_is_enforced_for_multi_audience_tokens() {
    let idp = Idp::start().await;
    let missing_azp = exchange_with(
        &idp,
        |c| c["aud"] = json!([ISSUED_CLIENT, "other-audience"]),
        SIWC_REQUESTED_SCOPES,
    )
    .await;
    assert_eq!(
        missing_azp.unwrap_err(),
        OAuthError::IdToken("authorized party")
    );

    idp.mount_discovery(json!({})).await;
    let wrong_azp = exchange_with(
        &idp,
        |c| c["azp"] = json!("other-audience"),
        SIWC_REQUESTED_SCOPES,
    )
    .await;
    assert_eq!(
        wrong_azp.unwrap_err(),
        OAuthError::IdToken("authorized party")
    );

    idp.mount_discovery(json!({})).await;
    let ok = exchange_with(
        &idp,
        |c| {
            c["aud"] = json!([ISSUED_CLIENT, "other-audience"]);
            c["azp"] = json!(ISSUED_CLIENT);
        },
        SIWC_REQUESTED_SCOPES,
    )
    .await;
    assert!(ok.is_ok());
}

#[tokio::test]
async fn revocation_is_confirmed_only_by_http_200() {
    let idp = Idp::start().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    assert_eq!(
        client.revoke(&credentials(&idp.issuer(), 0)).await,
        Revocation::LocalOnly,
        "an undocumented 2xx is not confirmation"
    );
}

fn returning_target(hint: Option<&str>) -> AuthorizationTarget {
    AuthorizationTarget::Returning(ReturningIdentity {
        client_id: ISSUED_CLIENT.into(),
        issuer: "http://placeholder".into(),
        account_sub: SUB.into(),
        id_token_hint: hint.map(str::to_owned),
    })
}

#[test]
fn returning_sign_in_sends_the_retained_id_token_hint_and_redacts_it() {
    let pending = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(4321),
        &host_id(),
        returning_target(Some("retained.id.token-canary")),
    );
    let q = query(pending.authorize_url());
    assert_eq!(q["id_token_hint"], "retained.id.token-canary");
    assert!(!q.contains_key("agent_name_hint"));
    assert!(!format!("{pending:?}").contains("retained.id.token-canary"));
    assert!(!format!("{:?}", pending.target()).contains("retained.id.token-canary"));

    let without = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(4321),
        &host_id(),
        returning_target(None),
    );
    assert!(!query(without.authorize_url()).contains_key("id_token_hint"));

    let fresh = begin_authorization(
        &SiwcEndpoints::official(),
        &redirect_uri(4321),
        &host_id(),
        AuthorizationTarget::NewRegistration,
    );
    assert!(!query(fresh.authorize_url()).contains_key("id_token_hint"));
}

#[tokio::test]
async fn returning_sign_in_must_match_the_prior_issuer_and_subject() {
    for (issuer_ok, sub) in [(true, "someone-else"), (false, SUB)] {
        let idp = Idp::start().await;
        let target = AuthorizationTarget::Returning(ReturningIdentity {
            client_id: ISSUED_CLIENT.into(),
            issuer: if issuer_ok {
                idp.issuer()
            } else {
                "https://old-issuer.example".into()
            },
            account_sub: SUB.into(),
            id_token_hint: None,
        });
        let pending = begin_authorization(&idp.endpoints(), &redirect_uri(1), &host_id(), target);
        let mut claims = idp.claims(pending.nonce());
        claims["sub"] = json!(sub);
        idp.mount_token(
            200,
            idp.token_body(&idp.id_token(claims), SIWC_REQUESTED_SCOPES),
        )
        .await;
        let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
        assert_eq!(
            client
                .exchange(&pending, "c", ISSUED_CLIENT)
                .await
                .unwrap_err(),
            OAuthError::IdentityMismatch
        );
    }

    let idp = Idp::start().await;
    let target = AuthorizationTarget::Returning(ReturningIdentity {
        client_id: ISSUED_CLIENT.into(),
        issuer: idp.issuer(),
        account_sub: SUB.into(),
        id_token_hint: None,
    });
    let pending = begin_authorization(&idp.endpoints(), &redirect_uri(1), &host_id(), target);
    idp.mount_token(
        200,
        idp.token_body(
            &idp.id_token(idp.claims(pending.nonce())),
            SIWC_REQUESTED_SCOPES,
        ),
    )
    .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let creds = client.exchange(&pending, "c", ISSUED_CLIENT).await.unwrap();
    assert_eq!(creds.account_sub, SUB);
}

#[tokio::test]
async fn revocation_uses_the_discovered_endpoint_and_reports_confirmation() {
    let idp = Idp::start().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .and(body_string_contains(format!("token={CANARY_REFRESH}")))
        .and(body_string_contains(format!("client_id={ISSUED_CLIENT}")))
        .and(body_string_contains("token_type_hint=refresh_token"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    assert_eq!(
        client.revoke(&credentials(&idp.issuer(), 0)).await,
        Revocation::Confirmed
    );
}

#[tokio::test]
async fn unconfirmed_revocation_is_reported_honestly_with_bounded_retries() {
    let idp = Idp::start().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(503))
        .expect(3)
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    assert_eq!(
        client.revoke(&credentials(&idp.issuer(), 0)).await,
        Revocation::LocalOnly
    );

    let idp = Idp::start().await;
    idp.mount_discovery(json!({"revocation_endpoint": "https://attacker.example/revoke"}))
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    assert_eq!(
        client.revoke(&credentials(&idp.issuer(), 0)).await,
        Revocation::LocalOnly,
        "credentials are never sent off the issuer boundary"
    );
}

#[tokio::test]
async fn model_discovery_uses_the_registration_bearer_and_documented_listing() {
    let idp = Idp::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(wiremock::matchers::header(
            "authorization",
            format!("Bearer {CANARY_ACCESS}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"slug": "model-a", "display_name": "Model A", "visibility": "list"},
            {"slug": "hidden", "visibility": "hide"}
        ]})))
        .mount(&idp.server)
        .await;
    let client = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let models = client.list_models(CANARY_ACCESS).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].slug, "model-a");

    let unauthorized = Idp::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&unauthorized.server)
        .await;
    let client = SiwcOAuthClient::new(unauthorized.endpoints()).unwrap();
    assert_eq!(
        client.list_models(CANARY_ACCESS).await.unwrap_err(),
        DiscoveryError::Unauthorized
    );
}

#[test]
fn loopback_endpoints_are_restricted_to_ipv4_loopback_http() {
    assert!(SiwcEndpoints::loopback("http://127.0.0.1:9999").is_ok());
    assert!(SiwcEndpoints::loopback("http://example.com:9999").is_err());
    assert!(SiwcEndpoints::loopback("http://10.0.0.1:9999").is_err());
    assert!(SiwcEndpoints::loopback("https://127.0.0.1:9999").is_err());
}
