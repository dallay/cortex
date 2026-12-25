use std::sync::{Arc, Mutex};
use std::time::Duration;

use rook_core::siwc::{RegistrationId, SiwcConnectionState, SIWC_REQUESTED_SCOPES};
use serde_json::json;
use wiremock::{
    matchers::{body_string_contains, method, path},
    Mock, ResponseTemplate,
};

use super::fixtures::*;
use super::store::{open, private_dir};
use crate::siwc::login::{sign_in, SignInError, SignInRequest};
use crate::siwc::oauth::SiwcOAuthClient;
use crate::siwc::transfer::{
    import_bundle, transfer, ImportReport, TransferError, TransferOutcome, IMPORT_CONFIRMATION,
};

fn no_redirects() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// Simulated browser: receives only the one-time loopback launch URL, follows
/// its redirect to the authorization URL, then calls the loopback callback
/// (no real browser or provider is involved). Records what the launcher saw.
fn browser(
    code: &'static str,
    client_id: Option<&'static str>,
    seen: Arc<Mutex<Option<String>>>,
    launcher_input: Arc<Mutex<Option<String>>>,
) -> impl FnOnce(&str) -> std::io::Result<()> + Send + 'static {
    move |launch_url: &str| {
        *launcher_input.lock().unwrap() = Some(launch_url.to_owned());
        let launch = launch_url.to_owned();
        tokio::spawn(async move {
            let client = no_redirects();
            let response = client.get(&launch).send().await.unwrap();
            assert_eq!(response.status(), 302);
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(response.headers()["referrer-policy"], "no-referrer");
            let authorize_url = response.headers()["location"].to_str().unwrap().to_owned();
            // The launch path is single-use.
            let replay = client.get(&launch).send().await.unwrap();
            assert_ne!(replay.status(), 302);
            *seen.lock().unwrap() = Some(authorize_url.clone());
            let url = reqwest::Url::parse(&authorize_url).unwrap();
            let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            let mut callback = reqwest::Url::parse(&query["redirect_uri"]).unwrap();
            callback
                .query_pairs_mut()
                .append_pair("code", code)
                .append_pair("state", &query["state"]);
            if let Some(client_id) = client_id {
                callback
                    .query_pairs_mut()
                    .append_pair("client_id", client_id);
            }
            let _ = client.get(callback).send().await;
        });
        Ok(())
    }
}

/// The launcher input must be a bare loopback URL with an opaque path.
fn assert_safe_launch(launch: &str) {
    let url = reqwest::Url::parse(launch).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    // Messages never echo the launcher URL or a secret value.
    assert!(url.query().is_none(), "no parameters in launcher input");
    for (kind, secret) in [
        ("id_token_hint", "id_token_hint"),
        ("state", "state"),
        ("nonce", "nonce"),
        ("code_challenge", "code_challenge"),
        ("ID token canary", CANARY_ID_TOKEN_MARK),
    ] {
        assert!(
            !launch.contains(secret),
            "{kind} leaked into launcher input"
        );
    }
}

async fn mount_exchange(idp: &Idp, seen: Arc<Mutex<Option<String>>>, sub: &'static str) {
    // The nonce is only known once the browser opened the URL.
    let key = idp.key.clone();
    let issuer = idp.issuer();
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .respond_with(move |_: &wiremock::Request| {
            let url = seen.lock().unwrap().clone().unwrap();
            let url = reqwest::Url::parse(&url).unwrap();
            let nonce = url
                .query_pairs()
                .find(|(k, _)| k == "nonce")
                .unwrap()
                .1
                .into_owned();
            let claims = json!({
                "iss": issuer, "aud": ISSUED_CLIENT, "sub": sub,
                "exp": chrono::Utc::now().timestamp() + 600, "nonce": nonce,
            });
            let token = sign_with(&key, &claims);
            ResponseTemplate::new(200).set_body_json(json!({
                "access_token": CANARY_ACCESS, "refresh_token": CANARY_REFRESH,
                "id_token": token, "token_type": "Bearer", "expires_in": 3600,
                "scope": SIWC_REQUESTED_SCOPES,
            }))
        })
        .mount(&idp.server)
        .await;
}

fn sign_with(key: &ring::signature::Ed25519KeyPair, claims: &serde_json::Value) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let head = URL_SAFE_NO_PAD.encode(json!({"alg": "EdDSA", "kid": KID}).to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let input = format!("{head}.{body}");
    let sig = URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).as_ref());
    format!("{input}.{sig}")
}

#[tokio::test]
async fn first_sign_in_creates_a_ready_registration_with_the_local_host_id() {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = open(&dir);
    let seen = Arc::new(Mutex::new(None));
    let launched = Arc::new(Mutex::new(None));
    mount_exchange(&idp, seen.clone(), SUB).await;
    let oauth = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let id = sign_in(
        &store,
        &oauth,
        SignInRequest::New {
            label: "Personal".into(),
        },
        browser(
            "code-1",
            Some(ISSUED_CLIENT),
            seen.clone(),
            launched.clone(),
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_safe_launch(&launched.lock().unwrap().clone().unwrap());
    let host = store
        .host_id()
        .expect("local host ID created on first sign-in");
    let url = seen.lock().unwrap().clone().unwrap();
    assert!(url.contains("agent_name_hint=Rook"));
    assert!(url.contains(&format!("ext_agent_host_id={}", urlencode(host.as_str()))));
    let registration = store.registration(&id).unwrap();
    assert_eq!(registration.state, SiwcConnectionState::Ready);
    assert_eq!(store.credentials(&id).unwrap().authorized_host_id, host);
}

fn urlencode(value: &str) -> String {
    reqwest::Url::parse_with_params("http://x/", &[("v", value)])
        .unwrap()
        .query()
        .unwrap()
        .trim_start_matches("v=")
        .to_owned()
}

#[tokio::test]
async fn returning_sign_in_restores_the_same_registration_only() {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    store
        .insert(&id, "Personal", credentials(&idp.issuer(), 0))
        .unwrap();
    store.require_reauthorization(&id).unwrap();

    let seen = Arc::new(Mutex::new(None));
    let launched = Arc::new(Mutex::new(None));
    mount_exchange(&idp, seen.clone(), SUB).await;
    let oauth = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let restored = sign_in(
        &store,
        &oauth,
        SignInRequest::Returning { id: id.clone() },
        browser("code-2", None, seen.clone(), launched.clone()),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(restored, id);
    let url = seen.lock().unwrap().clone().unwrap();
    assert!(
        !url.contains("agent_name_hint"),
        "issued client omits the hint"
    );
    assert!(url.contains(&format!("client_id={ISSUED_CLIENT}")));
    assert!(
        url.contains("id_token_hint=") && url.contains(CANARY_ID_TOKEN_MARK),
        "retained hint reaches the authorization endpoint"
    );
    assert!(
        url.starts_with(&idp.server.uri()),
        "only the authorization endpoint"
    );
    assert_safe_launch(&launched.lock().unwrap().clone().unwrap());
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

#[tokio::test]
async fn returning_sign_in_as_another_account_changes_nothing() {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    store
        .insert(&id, "Personal", credentials(&idp.issuer(), 0))
        .unwrap();
    store.require_reauthorization(&id).unwrap();
    let seen = Arc::new(Mutex::new(None));
    mount_exchange(&idp, seen.clone(), "someone-else").await;
    let oauth = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let error = sign_in(
        &store,
        &oauth,
        SignInRequest::Returning { id: id.clone() },
        browser("code-3", None, seen, Arc::new(Mutex::new(None))),
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(error, SignInError::IdentityMismatch);
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::ReauthorizationRequired
    );
    assert!(store.credentials(&id).is_none());
}

#[tokio::test]
async fn abandoned_sign_in_expires_without_state() {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = open(&dir);
    let oauth = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let error = sign_in(
        &store,
        &oauth,
        SignInRequest::New { label: "x".into() },
        |_: &str| Ok(()),
        Duration::from_millis(100),
    )
    .await
    .unwrap_err();
    assert_eq!(error, SignInError::Expired);
    assert!(store.registrations().is_empty());
}

#[tokio::test]
async fn a_browser_that_cannot_be_launched_fails_without_state_or_secrets() {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    store
        .insert(&id, "Personal", credentials(&idp.issuer(), 0))
        .unwrap();
    store.require_reauthorization(&id).unwrap();
    let oauth = SiwcOAuthClient::new(idp.endpoints()).unwrap();
    let launched = Arc::new(Mutex::new(None));
    let seen = launched.clone();
    let error = sign_in(
        &store,
        &oauth,
        SignInRequest::Returning { id: id.clone() },
        move |launch: &str| {
            *seen.lock().unwrap() = Some(launch.to_owned());
            Err(std::io::Error::other("no browser"))
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(error, SignInError::BrowserLaunch);
    assert_safe_launch(&launched.lock().unwrap().clone().unwrap());
    assert_no_canary(&error.to_string());
    assert_no_canary(&format!("{error:?}"));
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::ReauthorizationRequired
    );
}

#[tokio::test]
async fn the_loopback_launch_rejects_wrong_paths_without_revealing_the_target() {
    use crate::siwc::oauth::{bind_loopback_callback, serve_loopback_sign_in, LaunchRedirect};
    let listener = bind_loopback_callback().await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let target = format!("https://auth.example/authorize?id_token_hint={CANARY_ID_TOKEN_MARK}");
    let launch = LaunchRedirect::new(target);
    let launch_url = launch.url(port);
    let wrong = format!("http://127.0.0.1:{port}/auth/launch/not-the-token");
    let serve = tokio::spawn(serve_loopback_sign_in(
        listener,
        "expected-state".into(),
        Some(launch),
        Duration::from_secs(2),
    ));
    let client = no_redirects();
    let response = client.get(&wrong).send().await.unwrap();
    assert_eq!(response.status(), 400);
    let body = response.text().await.unwrap();
    assert_no_canary(&body);
    assert_eq!(client.get(&launch_url).send().await.unwrap().status(), 302);
    assert_eq!(client.get(&launch_url).send().await.unwrap().status(), 400);
    serve.abort();
    assert!(
        !format!("{:?}", LaunchRedirect::new("x?id_token_hint=secret".into())).contains("secret")
    );
}

// ---------------------------------------------------------------- transfer

fn ready_store(
    issuer: &str,
) -> (
    tempfile::TempDir,
    crate::siwc::store::SiwcStore,
    RegistrationId,
) {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    store
        .insert(&id, "Personal", credentials(issuer, 4_000_000_000))
        .unwrap();
    (dir, store, id)
}

#[tokio::test]
async fn confirmed_transfer_removes_the_local_copy_without_revocation() {
    let (_dir, store, id) = ready_store("https://issuer.example");
    let remote_dir = private_dir();
    let remote = open(&remote_dir);
    remote.ensure_host_id().unwrap();
    let outcome = transfer(&store, &id, |bundle: &str| {
        // The channel only ever sees the bundle on "stdin".
        assert!(bundle.contains(CANARY_REFRESH));
        let report = import_bundle(&remote, bundle);
        TransferOutcome::from_remote(report.exit_code(), &report.to_string())
    })
    .unwrap();
    assert_eq!(outcome, TransferOutcome::Imported);
    assert!(store.registration(&id).is_none(), "single refresh owner");
    assert_eq!(
        remote.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

#[tokio::test]
async fn rejected_transfer_returns_the_local_copy_to_ready() {
    let (_dir, store, id) = ready_store("https://issuer.example");
    let outcome = transfer(&store, &id, |_: &str| {
        TransferOutcome::from_remote(Some(3), "rook-siwc-import: rejected host_id_missing\n")
    })
    .unwrap();
    assert_eq!(outcome, TransferOutcome::Rejected);
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
}

#[tokio::test]
async fn ambiguous_transfer_leaves_the_registration_pending_and_unusable() {
    for (code, output) in [
        (None, ""),                    // killed / no exit status
        (Some(255), ""),               // ssh failure
        (Some(0), "something else\n"), // success without confirmation
        (
            Some(0),
            "rook-siwc-import: imported 00000000-0000-4000-8000-000000000000\n",
        ), // wrong id
        (Some(3), ""),                 // rejection without the marker
    ] {
        let (_dir, store, id) = ready_store("https://issuer.example");
        let outcome = transfer(&store, &id, |_: &str| {
            TransferOutcome::from_remote(code, output)
        });
        let outcome = outcome.unwrap();
        assert_eq!(outcome, TransferOutcome::Unknown, "{code:?} {output:?}");
        assert_eq!(
            store.registration(&id).unwrap().state,
            SiwcConnectionState::TransferPending
        );
        assert!(
            store.credentials(&id).is_none(),
            "no dispatch or refresh while pending"
        );
    }
}

#[test]
fn imported_confirmation_must_name_the_transferred_registration() {
    let id = RegistrationId::generate();
    let line = format!("{IMPORT_CONFIRMATION} {}\n", id.as_str());
    assert_eq!(
        TransferOutcome::from_remote(Some(0), &line).resolve(&id),
        TransferOutcome::Imported
    );
}

#[tokio::test]
async fn only_ready_registrations_can_be_transferred() {
    let (_dir, store, id) = ready_store("https://issuer.example");
    store.set_state(&id, SiwcConnectionState::Disabled).unwrap();
    let error = transfer(&store, &id, |_: &str| unreachable!("nothing is sent")).unwrap_err();
    assert_eq!(error, TransferError::NotReady);
}

#[tokio::test]
async fn import_report_is_one_line_and_never_echoes_secrets() {
    let dir = private_dir();
    let remote = open(&dir);
    let report = import_bundle(&remote, &format!("{{\"x\":\"{CANARY_REFRESH}\"}}"));
    assert!(matches!(report, ImportReport::Rejected(_)));
    assert_eq!(report.exit_code(), Some(3));
    let text = report.to_string();
    assert_eq!(text.lines().count(), 1);
    assert_no_canary(&text);
}

#[tokio::test]
async fn a_bundle_rejected_before_sending_restores_ready_durably() {
    let dir = private_dir();
    let store = open(&dir);
    store.ensure_host_id().unwrap();
    let id = RegistrationId::generate();
    let mut oversized = credentials("https://issuer.example", 4_000_000_000);
    // Fits a store record, but not a transfer bundle.
    oversized.access_token = "a".repeat(rook_core::siwc::MAX_BUNDLE_BYTES + 1);
    store.insert(&id, "Personal", oversized).unwrap();
    let sends = std::sync::atomic::AtomicUsize::new(0);
    let error = transfer(&store, &id, |_: &str| {
        sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        TransferOutcome::Unknown
    })
    .unwrap_err();
    assert_eq!(error, TransferError::Journal);
    assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready
    );
    drop(store);
    let store = open(&dir);
    assert_eq!(
        store.registration(&id).unwrap().state,
        SiwcConnectionState::Ready,
        "restoration was persisted"
    );
}
