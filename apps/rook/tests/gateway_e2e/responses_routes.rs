use super::*;
use serde_json::json;
use shared_kernel::CortexError;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

#[derive(Clone, Copy)]
enum RouteFailure {
    AllProvidersExhausted,
    RoutingSnapshotChurn,
}

impl RouteFailure {
    fn error(self) -> CortexError {
        match self {
            Self::AllProvidersExhausted => CortexError::all_providers_exhausted(),
            Self::RoutingSnapshotChurn => CortexError::routing_snapshot_churn(),
        }
    }
}

struct FailingRouter(RouteFailure);

#[async_trait]
impl RouterPort for FailingRouter {
    async fn select(&self, _: &CompletionRequest) -> CortexResult<Arc<dyn ProviderPort>> {
        Err(self.0.error())
    }

    async fn select_excluding(
        &self,
        _: &CompletionRequest,
        _: &[ProviderId],
    ) -> CortexResult<Arc<dyn ProviderPort>> {
        Err(self.0.error())
    }

    async fn on_failure(&self, _: &ProviderId, _: &CortexError) {}

    fn providers(&self) -> Vec<ProviderId> {
        Vec::new()
    }
}

async fn post_response(
    app: laravel::axum::Router,
    model: &str,
    stream: bool,
) -> laravel::axum::response::Response {
    app.oneshot(
        Request::builder()
            .method(Method::POST)
            .uri("/v1/responses")
            .header("content-type", "application/json")
            .header("authorization", "Bearer e2e-key-1")
            .body(laravel::axum::body::Body::from(
                json!({"model":model,"input":"hello","stream":stream}).to_string(),
            ))
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn post_budgeted_response(
    app: laravel::axum::Router,
    stream: bool,
) -> laravel::axum::response::Response {
    app.oneshot(
        Request::builder()
            .method(Method::POST)
            .uri("/v1/responses")
            .header("content-type", "application/json")
            .header("authorization", "Bearer e2e-key-1")
            .body(laravel::axum::body::Body::from(
                json!({"model":"gpt-4o","input":"hello","stream":stream}).to_string(),
            ))
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn assert_route_failure(
    response: laravel::axum::response::Response,
    status: StatusCode,
    code: &str,
    retry_after: Option<&str>,
) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response
            .headers()
            .get("retry-after")
            .map(|v| v.to_str().unwrap()),
        retry_after
    );
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        body,
        json!({"error":{
            "type":code,
            "code":code,
            "message":"The request could not be completed",
            "param":null
        }})
    );
}

#[tokio::test]
async fn routing_snapshot_churn_maps_to_service_unavailable_for_both_protocols() {
    let error = RouteFailure::RoutingSnapshotChurn;
    for (uri, body) in [
        ("/v1/chat/completions", openai_body("gpt-4o", false)),
        ("/v1/messages", anthropic_body("claude-e2e", false)),
    ] {
        let gateway = build_gateway_with_router(
            vec![],
            UpstreamMock::Json(openai_ok_body()),
            UpstreamMock::Json(fallback_reply_body()),
            Some(Arc::new(FailingRouter(error))),
        )
        .await;
        let response = gateway
            .app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer e2e-key-1")
                    .body(laravel::axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        if uri == "/v1/chat/completions" {
            let json: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(json["error"]["code"], "routing_snapshot_churn");
        } else {
            assert_eq!(body, "Routing snapshot changed");
        }
        assert!(gateway
            .upstreams
            .openai
            .received_requests()
            .await
            .unwrap()
            .is_empty());
        assert!(gateway
            .upstreams
            .anthropic
            .received_requests()
            .await
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn stream_preflight_failures_return_service_unavailable_before_sse() {
    for (error, code) in [
        (
            RouteFailure::AllProvidersExhausted,
            "all_providers_exhausted",
        ),
        (RouteFailure::RoutingSnapshotChurn, "routing_snapshot_churn"),
    ] {
        for (uri, body) in [
            ("/v1/chat/completions", openai_body("gpt-4o", true)),
            ("/v1/messages", anthropic_body("claude-e2e", true)),
        ] {
            let gateway = build_gateway_with_router(
                vec![],
                UpstreamMock::Json(openai_ok_body()),
                UpstreamMock::Json(fallback_reply_body()),
                Some(Arc::new(FailingRouter(error))),
            )
            .await;
            let response = gateway
                .app
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(uri)
                        .header("content-type", "application/json")
                        .header("authorization", "Bearer e2e-key-1")
                        .body(laravel::axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{uri} {code}"
            );
            assert!(!response
                .headers()
                .get(laravel::axum::http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .starts_with("text/event-stream"));
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if uri == "/v1/chat/completions" {
                assert_eq!(payload["error"]["code"], code, "{payload}");
            } else {
                assert_eq!(payload["code"], code, "{payload}");
            }
            assert!(gateway
                .upstreams
                .openai
                .received_requests()
                .await
                .unwrap()
                .is_empty());
            assert!(gateway
                .upstreams
                .anthropic
                .received_requests()
                .await
                .unwrap()
                .is_empty());
        }
    }
}

#[tokio::test]
async fn route_failure_forbidden() {
    for stream in [false, true] {
        let g = build_gateway(vec![], false).await;
        *g.key_repo.allowed_providers.lock().unwrap() = vec![ProviderId::new("other")];
        let response = post_response(g.app, "gpt-4o", stream).await;
        assert_route_failure(response, StatusCode::FORBIDDEN, "permission_denied", None).await;
        assert!(g
            .upstreams
            .openai
            .received_requests()
            .await
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn route_failure_not_found() {
    for stream in [false, true] {
        let g = build_gateway(vec![], false).await;
        let response = post_response(g.app, "rook/missing", stream).await;
        assert_route_failure(response, StatusCode::NOT_FOUND, "model_not_found", None).await;
        assert!(g
            .upstreams
            .openai
            .received_requests()
            .await
            .unwrap()
            .is_empty());
    }
}

async fn gateway_with_upstream_error(status: u16) -> Gateway {
    let g = build_gateway(vec![], false).await;
    g.upstreams.openai.reset().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(status)
                .insert_header("retry-after", "30")
                .set_body_json(json!({"error":{"message":"private upstream detail"}})),
        )
        .expect(1)
        .mount(&g.upstreams.openai)
        .await;
    g
}

#[tokio::test]
async fn route_failure_rate_limited() {
    // Streaming returns the upstream error before opening the SSE response.
    let g = gateway_with_upstream_error(429).await;
    let response = post_response(g.app, "gpt-4o", true).await;
    assert_route_failure(
        response,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limit_exceeded",
        Some("30"),
    )
    .await;
}

#[tokio::test]
async fn route_failure_invalid_request() {
    for stream in [false, true] {
        let g = gateway_with_upstream_error(400).await;
        let response = post_response(g.app, "gpt-4o", stream).await;
        assert_route_failure(
            response,
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            None,
        )
        .await;
    }
}

#[tokio::test]
async fn route_failure_cost_unavailable() {
    for stream in [false, true] {
        let g = build_gateway(vec![], false).await;
        g.key_repo
            .set_spending_budget(Some(rook_core::SpendingBudget {
                api_key_id: ApiKeyId::new("e2e-key-1"),
                amount_micros_usd: 10_000_000,
                request_limit_micros_usd: 1_000_000,
                window: rook_core::SpendingBudgetWindow::Daily,
            }));
        let response = post_budgeted_response(g.app, stream).await;
        assert_route_failure(response, StatusCode::BAD_REQUEST, "COST_UNAVAILABLE", None).await;
    }
}

#[tokio::test]
async fn route_failure_upstream_error() {
    for stream in [false, true] {
        let g = gateway_with_upstream_error(500).await;
        let response = post_response(g.app, "gpt-4o", stream).await;
        assert_route_failure(response, StatusCode::BAD_GATEWAY, "upstream_error", None).await;
    }
}
