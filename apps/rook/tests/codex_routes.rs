// Integration tests for Codex account HTTP endpoints through apps/rook's build_application.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use laravel::axum::{
    body::{to_bytes, Body},
    http::{header::CACHE_CONTROL, Request, StatusCode},
};
use rook_core::codex_accounts::{
    CodexAccountError, CodexAccounts, CodexAccountsPort, CodexCallback, CodexLogin,
};
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

#[derive(Default)]
struct TestAccounts(Mutex<Vec<String>>);

#[async_trait]
impl CodexAccountsPort for TestAccounts {
    async fn list(&self) -> Result<CodexAccounts, CodexAccountError> {
        Ok(CodexAccounts {
            enabled: true,
            accounts: vec![],
            attempt: None,
        })
    }

    async fn start(&self) -> Result<CodexLogin, CodexAccountError> {
        Err(CodexAccountError::CallbackBusy)
    }

    async fn reauthenticate(&self, id: &str) -> Result<CodexLogin, CodexAccountError> {
        self.0.lock().unwrap().push(format!("reauth:{id}"));
        Ok(CodexLogin {
            id: "reauth-attempt".into(),
            auth_url: "https://auth.openai.com/oauth/authorize?state=synthetic".into(),
        })
    }

    async fn callback(&self, _: &str, _: CodexCallback) -> Result<(), CodexAccountError> {
        Err(CodexAccountError::Unavailable)
    }

    async fn cancel(&self, _: &str) -> Result<(), CodexAccountError> {
        Err(CodexAccountError::Unavailable)
    }

    async fn disconnect(&self, id: &str) -> Result<(), CodexAccountError> {
        self.0.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    async fn shutdown(&self) {}
}

async fn build_codex_app(
    accounts: Arc<TestAccounts>,
) -> (laravel_app::TestApp, laravel_app::AdminSession) {
    let app = laravel_app::build_test_app_with_customizer(move |container| {
        Arc::get_mut(&mut container.usecases)
            .expect("unique usecases before build_application")
            .codex_accounts = Some(accounts as Arc<dyn CodexAccountsPort>);
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    (app, session)
}

#[tokio::test]
async fn busy_callback_port_returns_an_actionable_conflict() {
    let (app, session) = build_codex_app(Arc::new(TestAccounts::default())).await;
    let request = laravel_app::with_admin_auth(Request::post("/api/codex/login"), &session)
        .body(Body::empty())
        .unwrap();
    let response = app.router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["code"], "CODEX_CALLBACK_BUSY");
    assert!(body["error"].as_str().unwrap().contains("127.0.0.1:1455"));
}

#[tokio::test]
async fn account_disconnect_routes_the_specific_id_to_the_port() {
    let accounts = Arc::new(TestAccounts::default());
    let (app, session) = build_codex_app(accounts.clone()).await;
    let request =
        laravel_app::with_admin_auth(Request::delete("/api/codex/accounts/profile-1"), &session)
            .body(Body::empty())
            .unwrap();
    let response = app.router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(*accounts.0.lock().unwrap(), ["profile-1"]);
}

#[tokio::test]
async fn account_reauthentication_routes_the_specific_id_to_the_port() {
    let accounts = Arc::new(TestAccounts::default());
    let (app, session) = build_codex_app(accounts.clone()).await;
    let request = laravel_app::with_admin_auth(
        Request::post("/api/codex/accounts/profile-1/reauth"),
        &session,
    )
    .body(Body::empty())
    .unwrap();
    let response = app.router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(*accounts.0.lock().unwrap(), ["reauth:profile-1"]);
}
