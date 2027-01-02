use providers_gemini::{GeminiProvider, GeminiProviderConfig};
use rook_core::{CompletionRequest, FinishReason, HealthStatus, ModelId, ProviderPort, Role};
use shared_kernel::{ProviderId, RequestId};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// health_check tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gemini_endpoint_policy_blocks_ungranted_and_allows_granted_origins() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1beta/models"))
        .respond_with(wiremock::ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    for blocked in [
        server.uri(),
        "http://10.0.0.12:8080".to_string(),
        "http://169.254.169.254".to_string(),
    ] {
        let result = GeminiProvider::new_with_endpoint_policy(
            GeminiProviderConfig {
                id: ProviderId::new("gemini-blocked"),
                api_key: "test-key".into(),
                base_url: Some(blocked.clone()),
                models: vec![],
                timeout_secs: 5,
            },
            rook_core::EndpointPolicy::default(),
        );
        assert!(result.is_err(), "ungranted origin must fail: {blocked}");
    }

    let granted = GeminiProvider::new_with_endpoint_policy(
        GeminiProviderConfig {
            id: ProviderId::new("gemini-granted"),
            api_key: "test-key".into(),
            base_url: Some(server.uri()),
            models: vec![],
            timeout_secs: 5,
        },
        rook_core::EndpointPolicy {
            allowed_origins: vec![server.uri()],
        },
    )
    .expect("granted origin should build");
    assert!(matches!(
        granted.health_check().await,
        HealthStatus::Healthy { .. }
    ));
}

#[tokio::test]
async fn health_check_returns_healthy_on_2xx() {
    // Gemini's /v1beta/models endpoint accepts x-goog-api-key. A 200
    // response means credentials are valid and the model catalog is
    // available.
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1beta/models"))
        .and(wiremock::matchers::header("x-goog-api-key", "test-key"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    { "name": "models/gemini-2.0-flash" }
                ]
            })),
        )
        .mount(&server)
        .await;

    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "test-key".to_string(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let status = provider.health_check().await;
    assert!(matches!(status, HealthStatus::Healthy { .. }));
}

#[tokio::test]
async fn path_builders_accept_shared_arc_and_keep_health_override_independent() {
    let server = wiremock::MockServer::start().await;
    for endpoint in ["/v1beta/models", "/custom/health"] {
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(endpoint))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
    }
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/custom/generate"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let original = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-paths"),
        api_key: "key".into(),
        base_url: Some(server.uri()),
        models: vec![],
        timeout_secs: 10,
    })
    .unwrap();
    let configured = Arc::clone(&original)
        .with_generate_content_path("/custom/generate")
        .with_health_path("/custom/health");
    configured
        .complete(&CompletionRequest {
            id: RequestId::new(),
            model: ModelId::new("gemini-2.0-flash"),
            messages: vec![rook_core::Message {
                role: Role::User,
                content: rook_core::MessageContent::Text("hello".into()),
                tool_calls: vec![],
            }],
            stream: false,
            max_tokens: Some(8),
            temperature: None,
            tools: None,
            tool_choice: None,
            metadata: rook_core::RequestMetadata {
                origin: "test".into(),
                cacheable: false,
                priority: 0,
                api_key_id: None,
                requested_tier: None,
                combo_id: None,
            },
            restrictions: rook_core::ApiKeyRestrictions::default(),
        })
        .await
        .unwrap();
    assert!(matches!(
        configured.health_check().await,
        HealthStatus::Healthy { .. }
    ));
    assert!(matches!(
        original.health_check().await,
        HealthStatus::Healthy { .. }
    ));
    let mut paths: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        vec!["/custom/generate", "/custom/health", "/v1beta/models"]
    );
}

#[tokio::test]
async fn health_check_returns_warning_on_429() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1beta/models"))
        .respond_with(wiremock::ResponseTemplate::new(429))
        .mount(&server)
        .await;

    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "test-key".to_string(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let status = provider.health_check().await;
    match status {
        HealthStatus::Warning { reason, .. } => {
            assert!(
                reason.to_lowercase().contains("rate limit"),
                "expected reason to mention rate limit, got: {reason}"
            );
        }
        other => panic!("expected Warning, got {other:?}"),
    }
}

#[tokio::test]
async fn health_check_returns_unhealthy_on_401() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1beta/models"))
        .respond_with(wiremock::ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "bad-key".to_string(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let status = provider.health_check().await;
    match status {
        HealthStatus::Unhealthy { error, .. } => {
            assert!(
                error.contains("auth rejected") && error.contains("401"),
                "expected 'auth rejected' and '401' in error, got: {error}"
            );
        }
        other => panic!("expected Unhealthy, got {other:?}"),
    }
}

#[tokio::test]
async fn health_check_returns_unhealthy_on_500() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1beta/models"))
        .respond_with(wiremock::ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "test-key".to_string(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let status = provider.health_check().await;
    match status {
        HealthStatus::Unhealthy { error, .. } => {
            assert!(
                error.contains("500"),
                "expected '500' in error, got: {error}"
            );
        }
        other => panic!("expected Unhealthy, got {other:?}"),
    }
}

#[tokio::test]
async fn health_check_returns_unhealthy_on_network_error() {
    // Port 1 is reserved and refuses connections — network error path.
    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "test-key".to_string(),
        base_url: Some("http://127.0.0.1:1".to_string()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 2,
    })
    .unwrap();

    let status = provider.health_check().await;
    match status {
        HealthStatus::Unhealthy { error, .. } => {
            assert!(
                error.contains("/v1beta/models") || error.contains("failed"),
                "expected error to mention the probe path or 'failed', got: {error}"
            );
        }
        other => panic!("expected Unhealthy, got {other:?}"),
    }
}

#[tokio::test]
async fn health_check_returns_warning_on_no_key() {
    // No API key configured — the probe must short-circuit before
    // touching the network.
    let server = wiremock::MockServer::start().await;
    // No wiremock routes mounted.
    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: String::new(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let status = provider.health_check().await;
    match status {
        HealthStatus::Warning { reason, .. } => {
            assert!(
                reason.to_lowercase().contains("no api key"),
                "expected reason to mention no API key, got: {reason}"
            );
        }
        other => panic!("expected Warning, got {other:?}"),
    }
}

#[tokio::test]
async fn complete_returns_response_with_token_counts() {
    // T5.3: Gemini complete() parses usageMetadata.promptTokenCount and candidatesTokenCount.
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path(
            "/v1beta/models/gemini-2.0-flash:generateContent",
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{ "text": "Hello, world!" }]
                    },
                    "finishReason": "STOP",
                    "index": 0
                }],
                "usageMetadata": {
                    "promptTokenCount": 20,
                    "candidatesTokenCount": 12,
                    "totalTokenCount": 32
                }
            })),
        )
        .mount(&server)
        .await;

    let provider = GeminiProvider::new(GeminiProviderConfig {
        id: ProviderId::new("gemini-test"),
        api_key: "test-key".to_string(),
        base_url: Some(server.uri()),
        models: vec![ModelId::new("gemini-2.0-flash")],
        timeout_secs: 10,
    })
    .unwrap();

    let req = CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new("gemini-2.0-flash"),
        messages: vec![rook_core::Message {
            tool_calls: vec![],
            role: Role::User,
            content: rook_core::MessageContent::Text("Hi".to_string()),
        }],
        stream: false,
        max_tokens: Some(100),
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: rook_core::RequestMetadata {
            origin: "test".to_string(),
            cacheable: true,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: rook_core::ApiKeyRestrictions::default(),
    };

    let result = provider.complete(&req).await;
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.content, "Hello, world!");
    assert_eq!(resp.finish_reason, Some(FinishReason::Stop));
    // T5.3: Gemini parses promptTokenCount and candidatesTokenCount
    assert_eq!(resp.usage.prompt_tokens, 20);
    assert_eq!(resp.usage.completion_tokens, 12);
    // Cache/reasoning tokens not available in Gemini API
    assert_eq!(resp.usage.cache_read_tokens, None);
    assert_eq!(resp.usage.cache_creation_tokens, None);
    assert_eq!(resp.usage.reasoning_tokens, None);
}
