// Integration tests for model alias HTTP API through apps/rook's build_application

use laravel::axum::{
    body::Body,
    http::{Request, StatusCode},
};
use rook_core::ModelAlias;
use serde_json::json;
use shared_kernel::{ModelId, ProviderId, Utc};
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

struct AliasTestApp {
    app: laravel_app::TestApp,
    session: laravel_app::AdminSession,
}

async fn test_app() -> AliasTestApp {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let mut config = laravel_app::default_test_config(&temp_dir.path().join("rook.db"));
    config.model_aliases.auto_seed = false;
    let app = laravel_app::build_test_app_with_config(&config).await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    AliasTestApp { app, session }
}

async fn test_app_with_seeded() -> AliasTestApp {
    let harness = test_app().await;
    let repo = harness
        .app
        .container
        .usecases
        .route_request
        .alias_repository();
    repo.seed(vec![
        ModelAlias {
            alias: ModelId::new("gpt-4o-latest"),
            canonical: ModelId::new("gpt-4o-2024-05-13"),
            provider_id: Some(ProviderId::new("openai")),
            created_at: Utc::now(),
        },
        ModelAlias {
            alias: ModelId::new("claude-opus"),
            canonical: ModelId::new("claude-opus-4-5"),
            provider_id: Some(ProviderId::new("anthropic")),
            created_at: Utc::now(),
        },
    ])
    .await
    .expect("seed aliases");
    harness
}

async fn make_request(
    harness: &AliasTestApp,
    uri: &str,
    method: &str,
    body: Body,
) -> laravel::axum::response::Response {
    let builder = laravel_app::with_admin_auth(
        Request::builder()
            .uri(uri)
            .method(method)
            .header("content-type", "application/json"),
        &harness.session,
    );
    harness
        .app
        .router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

async fn json_body<T: serde::de::DeserializeOwned>(
    response: laravel::axum::response::Response,
) -> T {
    let body = laravel::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn assert_create_error(
    harness: &AliasTestApp,
    payload: serde_json::Value,
    expected_code: &str,
) -> serde_json::Value {
    let response = make_request(
        harness,
        "/api/models/aliases",
        "POST",
        Body::from(serde_json::to_vec(&payload).unwrap()),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let error: serde_json::Value = json_body(response).await;
    assert_eq!(error["error"], expected_code, "{error}");
    error
}

#[tokio::test]
async fn test_get_aliases_empty() {
    let harness = test_app().await;
    let response = make_request(&harness, "/api/models/aliases", "GET", Body::empty()).await;

    assert_eq!(response.status(), StatusCode::OK);

    let aliases: Vec<serde_json::Value> = json_body(response).await;
    assert_eq!(aliases.len(), 0);
}

#[tokio::test]
async fn test_get_aliases_with_builtin() {
    let harness = test_app_with_seeded().await;
    let response = make_request(&harness, "/api/models/aliases", "GET", Body::empty()).await;

    assert_eq!(response.status(), StatusCode::OK);

    let aliases: Vec<serde_json::Value> = json_body(response).await;
    assert_eq!(aliases.len(), 2);

    let gpt4o = aliases
        .iter()
        .find(|a| a["alias"] == "gpt-4o-latest")
        .expect("gpt-4o-latest alias present");
    assert_eq!(gpt4o["canonical"], "gpt-4o-2024-05-13");
    assert_eq!(gpt4o["providerId"], "openai");
    assert!(gpt4o["createdAt"].is_string());
}

#[tokio::test]
async fn test_create_alias_success() {
    let harness = test_app().await;

    let payload = json!({
        "alias": "my-gpt4",
        "canonical": "gpt-4-0613",
        "providerId": "openai"
    });

    let response = make_request(
        &harness,
        "/api/models/aliases",
        "POST",
        Body::from(serde_json::to_vec(&payload).unwrap()),
    )
    .await;

    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_create_alias_rejects_reserved_rook_prefix_case_insensitively() {
    for alias in ["rook/evil", "  rook/evil  ", "ROOK/evil", "Rook/Coding"] {
        let harness = test_app().await;
        let error = assert_create_error(
            &harness,
            json!({
                "alias": alias,
                "canonical": "gpt-4o"
            }),
            "INVALID_ALIAS",
        )
        .await;
        assert!(error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("reserved"));
    }
}

#[tokio::test]
async fn test_create_alias_duplicate() {
    let harness = test_app_with_seeded().await;

    let payload = json!({
        "alias": "gpt-4o-latest",
        "canonical": "gpt-4o-2024-08-06"
    });

    assert_create_error(&harness, payload, "ALIAS_ALREADY_EXISTS").await;
}

#[tokio::test]
async fn test_create_alias_empty_alias() {
    let harness = test_app().await;

    let payload = json!({
        "alias": "",
        "canonical": "gpt-4-0613"
    });
    assert_create_error(&harness, payload, "INVALID_REQUEST").await;

    let whitespace_payload = json!({
        "alias": "   ",
        "canonical": "gpt-4-0613"
    });
    assert_create_error(&harness, whitespace_payload, "INVALID_REQUEST").await;
}

#[tokio::test]
async fn test_create_alias_empty_canonical() {
    let harness = test_app().await;

    let payload = json!({
        "alias": "my-model",
        "canonical": ""
    });
    assert_create_error(&harness, payload, "INVALID_REQUEST").await;

    let whitespace_payload = json!({
        "alias": "my-model",
        "canonical": "   "
    });
    assert_create_error(&harness, whitespace_payload, "INVALID_REQUEST").await;
}

#[tokio::test]
async fn test_create_alias_cycle_detection() {
    let harness = test_app_with_seeded().await;

    let payload = json!({
        "alias": "my-alias",
        "canonical": "gpt-4o-latest"
    });

    let error = assert_create_error(&harness, payload, "ALIAS_CYCLE").await;
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("cannot point to other aliases"));
}

#[tokio::test]
async fn test_delete_alias_success() {
    let harness = test_app_with_seeded().await;
    let response = make_request(
        &harness,
        "/api/models/aliases/gpt-4o-latest",
        "DELETE",
        Body::empty(),
    )
    .await;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn test_delete_alias_not_found() {
    let harness = test_app().await;
    let response = make_request(
        &harness,
        "/api/models/aliases/nonexistent-alias",
        "DELETE",
        Body::empty(),
    )
    .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let error: serde_json::Value = json_body(response).await;
    assert_eq!(error["error"], "ALIAS_NOT_FOUND");
}

#[tokio::test]
async fn test_create_and_list() {
    let harness = test_app().await;

    let payload = json!({
        "alias": "test-alias",
        "canonical": "test-model-v1",
        "providerId": "test-provider"
    });

    let response = make_request(
        &harness,
        "/api/models/aliases",
        "POST",
        Body::from(serde_json::to_vec(&payload).unwrap()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = make_request(&harness, "/api/models/aliases", "GET", Body::empty()).await;
    assert_eq!(response.status(), StatusCode::OK);

    let aliases: Vec<serde_json::Value> = json_body(response).await;
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0]["alias"], "test-alias");
    assert_eq!(aliases[0]["canonical"], "test-model-v1");
    assert_eq!(aliases[0]["providerId"], "test-provider");
}
