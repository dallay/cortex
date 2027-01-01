// Integration tests for API Key CRUD, rotation, validation, and spending budget HTTP contracts
// through apps/rook's build_application.

use laravel::axum::{
    body::{to_bytes, Body},
    http::{Method, Request, StatusCode},
};
use serde_json::{json, Value};
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

struct ApiKeyTestApp {
    app: laravel_app::TestApp,
    session: laravel_app::AdminSession,
}

async fn test_app() -> ApiKeyTestApp {
    let app = laravel_app::build_test_app_with_customizer(|_| {}).await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    ApiKeyTestApp { app, session }
}

async fn send_json(
    harness: &ApiKeyTestApp,
    method: Method,
    uri: &str,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder =
        laravel_app::with_admin_auth(Request::builder().method(method).uri(uri), &harness.session);
    let body = if let Some(json) = payload {
        builder = builder.header("content-type", "application/json");
        Body::from(json.to_string())
    } else {
        Body::empty()
    };
    let response = harness
        .app
        .router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

#[tokio::test]
async fn test_create_get_update_rotate_and_revoke_api_key() {
    let harness = test_app().await;

    // 1. Create API key
    let (status, created) = send_json(
        &harness,
        Method::POST,
        "/api/api-keys",
        Some(json!({
            "label": "Test Key",
            "scopes": ["chat:read", "chat:write"],
            "tier": "pro",
            "expiresAt": "2030-06-30T00:00:00Z"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let plaintext_key = created["plaintextKey"].as_str().expect("plaintextKey");
    assert!(!plaintext_key.is_empty());
    assert!(
        created["key"]["keyHash"].is_null(),
        "keyHash must not be exposed"
    );
    assert_eq!(created["key"]["label"], "Test Key");
    assert_eq!(created["key"]["tier"], "pro");
    assert_eq!(created["key"]["scopes"], json!(["chat:read", "chat:write"]));
    assert_eq!(created["key"]["isActive"], true);
    assert!(created["key"]["expiresAt"].is_string());
    assert!(created["key"]["createdAt"].is_string());
    let key_id = created["key"]["id"].as_str().expect("key id").to_string();
    let original_prefix = created["key"]["keyPrefix"]
        .as_str()
        .expect("keyPrefix")
        .to_string();

    // 2. Get API key
    let (status, fetched) = send_json(
        &harness,
        Method::GET,
        &format!("/api/api-keys/{key_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["id"], key_id);
    assert_eq!(fetched["label"], "Test Key");
    assert!(fetched["keyHash"].is_null());

    // 3. Update API key
    let (status, updated) = send_json(
        &harness,
        Method::PUT,
        &format!("/api/api-keys/{key_id}"),
        Some(json!({
            "label": "Updated Key",
            "scopes": ["chat:read"],
            "tier": "enterprise",
            "expiresAt": null
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["label"], "Updated Key");
    assert_eq!(updated["scopes"], json!(["chat:read"]));
    assert_eq!(updated["tier"], "enterprise");
    assert!(updated["expiresAt"].is_null());

    // 4. Rotate API key — preserves metadata, issues new plaintextKey + new keyPrefix, hides keyHash
    let (status, rotated) = send_json(
        &harness,
        Method::POST,
        &format!("/api/api-keys/{key_id}/rotate"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    let rotated_plaintext = rotated["plaintextKey"]
        .as_str()
        .expect("rotated plaintextKey");
    assert!(!rotated_plaintext.is_empty());
    assert_ne!(rotated_plaintext, plaintext_key);
    assert!(
        rotated["key"]["keyHash"].is_null(),
        "keyHash must not leak on rotation"
    );
    assert_eq!(rotated["key"]["id"], key_id);
    assert_eq!(rotated["key"]["label"], "Updated Key");
    assert_eq!(rotated["key"]["scopes"], json!(["chat:read"]));
    assert_eq!(rotated["key"]["tier"], "enterprise");
    assert_eq!(rotated["key"]["isActive"], true);
    assert_eq!(rotated["key"]["createdAt"], updated["createdAt"]);
    let rotated_prefix = rotated["key"]["keyPrefix"].as_str().expect("new keyPrefix");
    assert!(
        rotated_plaintext.starts_with(rotated_prefix),
        "rotated keyPrefix must match new plaintext key"
    );
    assert_ne!(
        rotated_prefix, original_prefix,
        "rotated keyPrefix should reflect newly generated credential"
    );

    // 5. Revoke API key
    let (status, _) = send_json(
        &harness,
        Method::DELETE,
        &format!("/api/api-keys/{key_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn test_create_api_key_invalid_scope_and_tier() {
    let harness = test_app().await;

    let (status, _) = send_json(
        &harness,
        Method::POST,
        "/api/api-keys",
        Some(json!({
            "label": "Test",
            "scopes": ["invalid:scope"],
            "tier": "free"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = send_json(
        &harness,
        Method::POST,
        "/api/api-keys",
        Some(json!({
            "label": "Test",
            "scopes": ["chat:read"],
            "tier": "invalid_tier"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_get_api_key_not_found() {
    let harness = test_app().await;
    let (status, _) = send_json(&harness, Method::GET, "/api/api-keys/nonexistent_id", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_spending_budget_round_trip_through_http() {
    let harness = test_app().await;

    let expected_budget = json!({
        "amountMicrosUsd": 25_000_000,
        "requestLimitMicrosUsd": 2_000_000,
        "window": "monthly"
    });

    let (status, created) = send_json(
        &harness,
        Method::POST,
        "/api/api-keys",
        Some(json!({
            "label": "Budgeted Key",
            "scopes": ["chat:read"],
            "tier": "free",
            "spendingBudget": expected_budget
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["key"]["spendingBudget"], expected_budget);
    let key_id = created["key"]["id"].as_str().unwrap().to_string();

    let (status, fetched) = send_json(
        &harness,
        Method::GET,
        &format!("/api/api-keys/{key_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["spendingBudget"], expected_budget);

    // An update that omits spendingBudget keeps the stored budget.
    let (status, updated) = send_json(
        &harness,
        Method::PUT,
        &format!("/api/api-keys/{key_id}"),
        Some(json!({ "label": "Renamed Key" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["spendingBudget"], expected_budget);

    // An explicit null clears the budget.
    let (status, cleared) = send_json(
        &harness,
        Method::PUT,
        &format!("/api/api-keys/{key_id}"),
        Some(json!({ "spendingBudget": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(
        cleared["spendingBudget"].is_null(),
        "explicit null must clear spendingBudget: {cleared}"
    );
}
