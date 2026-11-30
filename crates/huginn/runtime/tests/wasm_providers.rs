#![cfg(feature = "experimental-wasm")]

use async_trait::async_trait;
use futures::StreamExt;
use huginn_application::{
    composition::model_id,
    providers::{catalog_id, providers_id, ProvidersPlugin},
};
use huginn_core::{
    connections::{
        ConnectionCredentials, ConnectionMaterial, ConnectionResult, ConnectionSettings, Secret,
    },
    kernel::{Plugin, Supervisor},
    providers::{
        ModelSelection, ProviderAction, ProviderActionOutput, ProviderCatalogService,
        ProvidersService,
    },
    CancellationToken, ImageAttachment, Message, ModelDelta, ModelProvider, ModelRequest,
    ModelService, Role, ToolCall, ToolDefinition, UsageSemantics,
};
use huginn_runtime::{
    providers::CustomProviderPlugin,
    wasm::{
        WasmProviderPlugin, DEADLINE_SECS, FUEL, MAX_COMPONENT_BYTES, MEMORY_BYTES, YIELD_FUEL,
    },
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

#[path = "support/wasm_component.rs"]
mod wasm_component;

#[tokio::test]
async fn selected_component_publishes_static_models_without_http_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let component = wasm_component::provider_component();
    let (mut supervisor, _model) =
        selected_model(&component, "fixture-provider", &endpoint, false, None, true).await;

    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let adapters = catalog.adapters();
    assert_eq!(adapters.len(), 1);
    assert_eq!(adapters[0].1.id, "fixture-provider");
    assert_eq!(adapters[0].1.display_name, "Fixture Provider");
    assert_eq!(adapters[0].1.models.len(), 1);
    assert_eq!(adapters[0].1.models[0].id, "fixture-model");
    assert!(adapters[0].1.models[0].supports_tools);

    assert_no_connection(
        &listener,
        "selected provider component load and publication",
    )
    .await;
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_timeout_configuration_accepts_only_one_to_3600_seconds() {
    let component = wasm_component::provider_component();
    for timeout_secs in [1, 120, 3600] {
        assert!(
            WasmProviderPlugin::load_with_timeout_secs(&component, timeout_secs)
                .await
                .is_ok(),
            "valid timeout {timeout_secs} was rejected"
        );
    }
    for timeout_secs in [0, 3601] {
        assert!(
            WasmProviderPlugin::load_with_timeout_secs(&component, timeout_secs)
                .await
                .is_err(),
            "invalid timeout {timeout_secs} was accepted"
        );
    }
}

#[tokio::test]
async fn wasm_provider_total_timeout_stops_a_slow_response_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            let body = axum::body::Body::from_stream(futures::stream::once(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"data: {\"chunk\":true}\n\n"))
            }));
            axum::http::Response::builder()
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .body(body)
                .unwrap()
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model_with_timeout(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
        1,
    )
    .await;
    let mut stream = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();

    let next = tokio::time::timeout(Duration::from_secs(4), stream.next())
        .await
        .expect("timeout test should not hang");
    assert!(
        matches!(next, Some(Err(_))),
        "late stream result was delivered"
    );

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_cancellation_ends_the_stream_without_later_deltas() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            let body = axum::body::Body::from_stream(futures::stream::pending::<
                std::result::Result<bytes::Bytes, std::io::Error>,
            >());
            axum::http::Response::builder()
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .body(body)
                .unwrap()
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model_with_timeout(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
        120,
    )
    .await;
    let cancellation = CancellationToken::new();
    let mut stream = model
        .stream(simple_model_request(), cancellation.clone())
        .await
        .unwrap();
    let cancellation_task = {
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancellation.cancel();
        })
    };

    let first = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("cancelled stream should stop promptly");
    assert!(matches!(
        first,
        Some(Err(huginn_core::AgentError::Cancelled))
    ));
    assert!(
        stream.next().await.is_none(),
        "stream produced a later result"
    );
    cancellation_task.await.unwrap();

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn loader_rejects_incompatible_worlds_and_accepts_only_provider_exports() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for (feature, reason) in [
        ("component-import", "host imports"),
        ("extra-export", "additional exports"),
        ("version-2", "unsupported WIT version"),
    ] {
        let component = wasm_component::provider_component_variant(feature);
        assert!(
            WasmProviderPlugin::load(&component).await.is_err(),
            "loader accepted {reason}"
        );
        assert_no_connection(&listener, reason).await;
    }
    assert!(WasmProviderPlugin::load(&wasm_component::tool_component())
        .await
        .is_err());
    assert_no_connection(&listener, "missing provider export").await;
}

#[tokio::test]
async fn metadata_accepts_inclusive_descriptor_and_catalog_limits() {
    let exact_descriptor = wasm_component::provider_component_variant("descriptor-exact");
    assert!(WasmProviderPlugin::load(&exact_descriptor).await.is_ok());

    let max_identifiers = wasm_component::provider_component_variant("max-identifiers");
    let plugin = WasmProviderPlugin::load(&max_identifiers).await.unwrap();
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::default()))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let adapters = catalog.adapters();
    assert_eq!(adapters.len(), 1);
    assert_eq!(adapters[0].1.id, "p".repeat(256));
    assert_eq!(adapters[0].1.display_name, "D".repeat(256));
    assert_eq!(adapters[0].1.models[0].id, "m".repeat(256));
    supervisor.shutdown().await;

    let max_models = wasm_component::provider_component_variant("max-models");
    let plugin = WasmProviderPlugin::load(&max_models).await.unwrap();
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::default()))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    assert_eq!(catalog.adapters()[0].1.models.len(), 1024);
    supervisor.shutdown().await;
}

#[tokio::test]
async fn metadata_rejects_values_outside_the_contract() {
    let mut accepted = Vec::new();
    for feature in [
        "descriptor-oversized",
        "missing-id",
        "missing-models",
        "too-many-models",
        "overlong-provider-id",
        "overlong-model-id",
        "overlong-display-name",
        "control-display-name",
        "duplicate-model-ids",
        "empty-models",
        "empty-authentication",
        "duplicate-authentication",
        "unknown-authentication",
        "unknown-metadata-field",
    ] {
        let component = wasm_component::provider_component_variant(feature);
        if WasmProviderPlugin::load(&component).await.is_ok() {
            accepted.push(feature);
        }
    }
    assert!(
        accepted.is_empty(),
        "loader accepted invalid metadata: {accepted:?}"
    );
}

#[tokio::test]
async fn component_file_size_limit_is_inclusive() {
    let original = std::fs::read(wasm_component::provider_component()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();

    let mut exact_bytes = original.clone();
    append_custom_section_to_size(&mut exact_bytes, MAX_COMPONENT_BYTES as usize);
    let exact = root.join("exact.wasm");
    std::fs::write(&exact, &exact_bytes).unwrap();
    assert!(WasmProviderPlugin::load(&exact).await.is_ok());

    let mut oversized_bytes = original;
    append_custom_section_to_size(&mut oversized_bytes, MAX_COMPONENT_BYTES as usize + 1);
    let oversized = root.join("oversized.wasm");
    std::fs::write(&oversized, &oversized_bytes).unwrap();
    assert!(WasmProviderPlugin::load(&oversized).await.is_err());
}

#[tokio::test]
async fn guest_load_enforces_confirmed_memory_fuel_yield_and_call_limits() {
    assert_eq!(MEMORY_BYTES, 64 * 1024 * 1024);
    assert_eq!(FUEL, 100_000_000);
    assert_eq!(YIELD_FUEL, 10_000);
    assert_eq!(DEADLINE_SECS, 5);

    let spinning = wasm_component::provider_component_variant("spin-descriptor");
    let started = Instant::now();
    assert!(WasmProviderPlugin::load(&spinning).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(DEADLINE_SECS + 3));

    let allocating = wasm_component::provider_component_variant("allocate-memory");
    assert!(WasmProviderPlugin::load(&allocating).await.is_err());

    let exact_memory = wasm_component::provider_component_variant("memory-boundary");
    assert!(WasmProviderPlugin::load(&exact_memory).await.is_ok());

    let over_limit = wasm_component::provider_component_variant("memory-over-limit");
    assert!(WasmProviderPlugin::load(&over_limit).await.is_err());
}

#[tokio::test]
async fn provider_catalog_collision_does_not_replace_the_existing_adapter() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let credentials = Arc::new(TestCredentials {
        settings: ConnectionSettings {
            provider: "openai".into(),
            endpoint: Some(endpoint),
            model: "fixture-model".into(),
            requires_secret: false,
            allow_loopback_http: true,
            reasoning_effort: None,
        },
        secret: None,
    });
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(credentials)))
        .unwrap();
    supervisor
        .register(Box::new(CustomProviderPlugin { timeout_secs: 5 }))
        .unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let prior = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == "openai")
        .unwrap()
        .1;

    let collision =
        WasmProviderPlugin::load(&wasm_component::provider_component_variant("openai-id"))
            .await
            .unwrap();
    supervisor.register(Box::new(collision)).unwrap();
    assert!(supervisor.start().await.is_err());

    let after = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == "openai")
        .unwrap()
        .1;
    assert_eq!(after.id, prior.id);
    assert_eq!(after.display_name, prior.display_name);
    assert_no_connection(&listener, "provider catalog collision").await;
    supervisor.shutdown().await;
}

#[tokio::test]
async fn relative_route_grammar_is_validated_before_any_socket_is_opened() {
    let mut accepted = Vec::new();
    for feature in [
        "invalid-route",
        "route-dot",
        "route-parent-segment",
        "route-empty-segment",
        "route-encoded-traversal",
        "route-percent",
        "route-backslash",
        "route-leading-slash",
        "route-scheme",
        "route-authority",
        "route-query",
        "route-fragment",
        "route-nonascii",
        "overlong-route",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let component = wasm_component::provider_component_variant(feature);
        if WasmProviderPlugin::load(&component).await.is_ok() {
            accepted.push(feature);
        }
        assert_no_connection(&listener, feature).await;
    }
    assert!(
        accepted.is_empty(),
        "loader accepted invalid routes: {accepted:?}"
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let component = wasm_component::provider_component_variant("max-route");
    let (mut supervisor, model) = selected_model(
        &component,
        "fixture-provider",
        &endpoint,
        true,
        Some("key"),
        true,
    )
    .await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_ok());
    assert_no_connection(&listener, "valid 512-byte route").await;
    supervisor.shutdown().await;
}

#[tokio::test]
async fn endpoint_and_auth_validation_is_host_side_and_does_not_open_a_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let component = wasm_component::provider_component();
    let (mut supervisor, model) = selected_model(
        &component,
        "fixture-provider",
        &endpoint,
        false,
        Some("optional-secret"),
        true,
    )
    .await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_ok());
    assert_no_connection(&listener, "no-auth connection").await;
    supervisor.shutdown().await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (mut supervisor, model) = selected_model(
        &component,
        "fixture-provider",
        &endpoint,
        true,
        Some("host-secret"),
        true,
    )
    .await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_ok());
    assert_no_connection(&listener, "api-key connection preparation").await;
    supervisor.shutdown().await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (mut supervisor, model) =
        selected_model(&component, "fixture-provider", &endpoint, true, None, true).await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_err());
    assert_no_connection(&listener, "missing api key").await;
    supervisor.shutdown().await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let no_auth = wasm_component::provider_component_variant("none-only");
    let (mut supervisor, model) = selected_model(
        &no_auth,
        "fixture-provider",
        &endpoint,
        true,
        Some("key"),
        true,
    )
    .await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_err());
    assert_no_connection(&listener, "none authentication with required secret").await;
    supervisor.shutdown().await;

    for (endpoint, allow_loopback_http) in [
        ("http://192.0.2.1/v1".to_owned(), true),
        ("http://127.0.0.1/v1".to_owned(), false),
    ] {
        let (mut supervisor, model) = selected_model(
            &component,
            "fixture-provider",
            &endpoint,
            false,
            None,
            allow_loopback_http,
        )
        .await;
        assert!(model.pin_turn(CancellationToken::new()).await.is_err());
        supervisor.shutdown().await;
    }

    let https = "https://provider.invalid/v1";
    let (mut supervisor, model) =
        selected_model(&component, "fixture-provider", https, false, None, false).await;
    assert!(model.pin_turn(CancellationToken::new()).await.is_ok());
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_stream_returns_decoded_public_deltas_over_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: {\"chunk\":true}\n\n",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let result = model
        .stream(
            ModelRequest {
                messages: vec![Message::text(Role::User, "hello")],
                tools: vec![],
                max_tokens: 32,
            },
            CancellationToken::new(),
        )
        .await;
    assert!(
        result.is_ok(),
        "expected the selected provider to return a stream"
    );
    let deltas = result.unwrap().collect::<Vec<_>>().await;
    assert!(deltas.iter().any(|delta| {
        matches!(delta, Ok(ModelDelta::Text(text)) if text == "fixture response")
    }));
    assert!(matches!(deltas.last(), Some(Ok(ModelDelta::Finished))));

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_accepts_carriage_return_only_sse_line_endings() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: {\"chunk\":true}\r\r",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let deltas = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(
        deltas.as_slice(),
        [Ok(ModelDelta::Text(text)), Ok(ModelDelta::Finished)] if text == "fixture response"
    ));

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_oversized_content_length_before_streaming_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            let body = axum::body::Body::from_stream(futures::stream::pending::<
                std::result::Result<bytes::Bytes, std::io::Error>,
            >());
            axum::http::Response::builder()
                .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                .header(axum::http::header::CONTENT_LENGTH, 16 * 1024 * 1024 + 1)
                .body(body)
                .unwrap()
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component(),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let result = tokio::time::timeout(
        Duration::from_secs(2),
        model.stream(simple_model_request(), CancellationToken::new()),
    )
    .await
    .expect("the response headers should arrive without consuming the body");
    assert!(
        result.is_err(),
        "reject Content-Length above 16 MiB before returning a stream"
    );

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_preserves_cumulative_usage_deltas() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: {}\n\n",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-usage"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let deltas = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(
        deltas.as_slice(),
        [
            Ok(ModelDelta::Usage {
                input_tokens: Some(10),
                output_tokens: Some(3),
                semantics: UsageSemantics::Cumulative,
            }),
            Ok(ModelDelta::Finished),
        ]
    ));

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_assembles_tool_call_fragments_before_emitting_calls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: {}\n\n",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-tool-fragments"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let deltas = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    match deltas.as_slice() {
        [Ok(ModelDelta::ToolCall(call)), Ok(ModelDelta::Finished)] => {
            assert_eq!(call.id, "call-1");
            assert_eq!(call.name, "lookup");
            assert_eq!(call.arguments, json!({"q": "x"}));
        }
        other => panic!("expected one complete tool call and finish, got {other:?}"),
    }

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_keeps_tool_fragments_isolated_between_interleaved_streams() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let (body_senders, mut body_receivers) = tokio::sync::mpsc::unbounded_channel();
    let captured_senders = body_senders.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_count = captured_count.clone();
            let captured_senders = captured_senders.clone();
            async move {
                let request = captured_count.fetch_add(1, Ordering::SeqCst);
                let label = if request == 0 { "left" } else { "right" };
                let (sender, receiver) = tokio::sync::mpsc::channel::<bytes::Bytes>(8);
                captured_senders.send((label, sender)).unwrap();
                let chunks = futures::stream::unfold(receiver, |mut receiver| async move {
                    receiver
                        .recv()
                        .await
                        .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), receiver))
                });
                axum::http::Response::builder()
                    .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap()
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let component = wasm_component::provider_component_variant("stream-interleave");
    let (mut supervisor, model) =
        selected_model(&component, "fixture-provider", &endpoint, false, None, true).await;

    let mut left = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();
    let (left_label, left_body) = body_receivers.recv().await.unwrap();
    assert_eq!(left_label, "left");
    let mut right = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();
    let (right_label, right_body) = body_receivers.recv().await.unwrap();
    assert_eq!(right_label, "right");

    left_body
        .send(bytes::Bytes::from_static(b"data: \"left-start\"\n\n"))
        .await
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), left.next())
            .await
            .unwrap(),
        Some(Ok(ModelDelta::Text(text))) if text == "left-text"
    ));
    right_body
        .send(bytes::Bytes::from_static(b"data: \"right-start\"\n\n"))
        .await
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), right.next())
            .await
            .unwrap(),
        Some(Ok(ModelDelta::Text(text))) if text == "right-text"
    ));

    left_body
        .send(bytes::Bytes::from_static(
            b"data: \"left-finish\"\n\ndata: [DONE]\n\n",
        ))
        .await
        .unwrap();
    drop(left_body);
    let Some(Ok(ModelDelta::ToolCall(left_call))) =
        tokio::time::timeout(Duration::from_secs(2), left.next())
            .await
            .unwrap()
    else {
        panic!("left stream did not produce its isolated tool call");
    };
    assert_eq!(left_call.id, "left-call");
    assert_eq!(left_call.name, "left-tool");
    assert_eq!(left_call.arguments, json!({"side": "left"}));
    assert!(matches!(left.next().await, Some(Ok(ModelDelta::Finished))));

    right_body
        .send(bytes::Bytes::from_static(
            b"data: \"right-finish\"\n\ndata: [DONE]\n\n",
        ))
        .await
        .unwrap();
    drop(right_body);
    let Some(Ok(ModelDelta::ToolCall(right_call))) =
        tokio::time::timeout(Duration::from_secs(2), right.next())
            .await
            .unwrap()
    else {
        panic!("right stream did not produce its isolated tool call");
    };
    assert_eq!(right_call.id, "right-call");
    assert_eq!(right_call.name, "right-tool");
    assert_eq!(right_call.arguments, json!({"side": "right"}));
    assert!(matches!(right.next().await, Some(Ok(ModelDelta::Finished))));
    assert_eq!(request_count.load(Ordering::SeqCst), 2);

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_stops_after_aggregate_decoder_output_limit() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let fallback_request_count = Arc::new(AtomicUsize::new(0));
    let captured_fallback_count = fallback_request_count.clone();
    let (body_senders, mut body_receivers) = tokio::sync::mpsc::unbounded_channel();
    let captured_senders = body_senders.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_count = captured_count.clone();
            let captured_senders = captured_senders.clone();
            async move {
                captured_count.fetch_add(1, Ordering::SeqCst);
                let (sender, receiver) = tokio::sync::mpsc::channel::<bytes::Bytes>(32);
                captured_senders.send(sender).unwrap();
                let chunks = futures::stream::unfold(receiver, |mut receiver| async move {
                    receiver
                        .recv()
                        .await
                        .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), receiver))
                });
                axum::http::Response::builder()
                    .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap()
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let fallback_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_endpoint = format!("http://{}/v1", fallback_listener.local_addr().unwrap());
    let fallback_app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_fallback_count = captured_fallback_count.clone();
            async move {
                captured_fallback_count.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: [DONE]\n\n",
                )
            }
        }),
    );
    let fallback_server = tokio::spawn(async move {
        axum::serve(fallback_listener, fallback_app).await.unwrap();
    });
    let component = wasm_component::provider_component_variant("stream-amplify");
    let secondary_component = wasm_component::provider_component_variant("secondary-provider-id");
    let credentials = Arc::new(MultiProviderCredentials {
        settings: [
            (
                "fixture-provider".into(),
                ConnectionSettings {
                    provider: "fixture-provider".into(),
                    endpoint: Some(endpoint.clone()),
                    model: "fixture-model".into(),
                    requires_secret: false,
                    allow_loopback_http: true,
                    reasoning_effort: None,
                },
            ),
            (
                "secondary-provider".into(),
                ConnectionSettings {
                    provider: "secondary-provider".into(),
                    endpoint: Some(fallback_endpoint),
                    model: "fixture-model".into(),
                    requires_secret: false,
                    allow_loopback_http: true,
                    reasoning_effort: None,
                },
            ),
        ]
        .into_iter()
        .collect(),
    });
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(credentials)))
        .unwrap();
    supervisor
        .register(Box::new(
            WasmProviderPlugin::load(&component).await.unwrap(),
        ))
        .unwrap();
    supervisor
        .register(Box::new(
            WasmProviderPlugin::load(&secondary_component)
                .await
                .unwrap(),
        ))
        .unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let adapters = catalog.adapters();
    let primary_adapter = adapters
        .iter()
        .find(|(_, descriptor)| descriptor.id == "fixture-provider")
        .unwrap()
        .0
        .clone();
    let fallback_adapter = adapters
        .iter()
        .find(|(_, descriptor)| descriptor.id == "secondary-provider")
        .unwrap()
        .0
        .clone();
    let providers = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let ProviderActionOutput::Connected(primary_connection) = providers
        .execute(
            ProviderAction::Connect {
                id: "primary-connection".into(),
                adapter: primary_adapter,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap()
    else {
        panic!("primary provider was not connected");
    };
    assert!(matches!(
        providers
            .execute(
                ProviderAction::Connect {
                    id: "fallback-connection".into(),
                    adapter: fallback_adapter,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        ProviderActionOutput::Connected(_)
    ));
    providers
        .execute(
            ProviderAction::Select(ModelSelection {
                connection: primary_connection,
                model: "fixture-model".into(),
                reasoning_effort: None,
            }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let model = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    let mut stream = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();
    let body = body_receivers.recv().await.unwrap();
    for index in 0..17 {
        let event = match index {
            15 => "penultimate",
            16 => "overflow",
            _ => "amplify",
        };
        body.send(bytes::Bytes::from(format!("data: \"{event}\"\n\n")))
            .await
            .unwrap();
    }

    for _ in 0..16 {
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .unwrap(),
            Some(Ok(ModelDelta::Text(text))) if text.len() < 1024 * 1024
        ));
    }
    let overflow = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .expect("the aggregate limit must terminate the stream")
        .expect_err("the over-limit decoder output must fail closed");
    assert!(
        format!("{overflow:?}").contains("decoded stream exceeds 16 MiB"),
        "unexpected aggregate-limit error: {overflow:?}"
    );
    assert!(
        stream.next().await.is_none(),
        "no later delta may be emitted"
    );
    tokio::time::timeout(Duration::from_secs(2), body.closed())
        .await
        .expect("the local HTTP body must close after the quota failure");
    assert!(
        body.send(bytes::Bytes::from_static(b"data: late\n\n"))
            .await
            .is_err(),
        "the local HTTP body must be dropped after the quota failure"
    );
    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_request_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        providers
            .diagnostic()
            .unwrap()
            .selection
            .unwrap()
            .connection
            .adapter
            .provider,
        "fixture-provider"
    );

    server.abort();
    fallback_server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_duplicate_stream_terminators() {
    let (body_senders, mut body_receivers) = tokio::sync::mpsc::unbounded_channel();
    let captured_senders = body_senders.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_senders = captured_senders.clone();
            async move {
                let (sender, receiver) = tokio::sync::mpsc::channel::<bytes::Bytes>(1);
                captured_senders.send(sender).unwrap();
                let chunks = futures::stream::unfold(receiver, |mut receiver| async move {
                    receiver
                        .recv()
                        .await
                        .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), receiver))
                });
                axum::http::Response::builder()
                    .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                    .body(axum::body::Body::from_stream(chunks))
                    .unwrap()
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-validation"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let stream = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();
    let body = body_receivers.recv().await.unwrap();
    for chunk in [
        &b"data: \"valid-finish\"\n\n"[..],
        &b"data: [DONE]\n\n"[..],
        &b"data: [DONE]\n\n"[..],
    ] {
        body.send(bytes::Bytes::copy_from_slice(chunk))
            .await
            .unwrap();
    }
    drop(body);

    let deltas = stream.collect::<Vec<_>>().await;
    assert!(
        deltas.iter().any(|delta| delta.is_err()),
        "the duplicate terminator in a later body chunk must fail: {deltas:?}"
    );
    assert!(
        !deltas
            .iter()
            .any(|delta| matches!(delta, Ok(ModelDelta::Finished))),
        "the stream must not complete before validating the full body: {deltas:?}"
    );

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_invalid_sse_json_before_decoding() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: not-json\n\n",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let deltas = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(
        matches!(deltas.as_slice(), [Err(_)]),
        "malformed SSE JSON must fail before guest deltas can be exposed: {deltas:?}"
    );

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_requires_a_valid_finish_and_complete_tool_calls_before_finishing() {
    const RESPONSES: [&str; 6] = [
        "data: \"valid-finish\"\n\n",
        "data: \"missing-finish\"\n\n",
        "data: \"unknown-finish\"\n\n",
        "data: \"post-finish\"\n\n",
        "data: \"incomplete-tool\"\n\n",
        "data: \"valid-finish\"\n\ndata: \"missing-finish\"\n\n",
    ];
    let response_index = Arc::new(AtomicUsize::new(0));
    let captured_index = response_index.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let response_index = captured_index.fetch_add(1, Ordering::SeqCst);
            async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    RESPONSES[response_index],
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-validation"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    for (index, _) in RESPONSES.iter().enumerate() {
        let deltas = model
            .stream(simple_model_request(), CancellationToken::new())
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        if index == 0 {
            assert_eq!(deltas.len(), 1);
            assert!(matches!(deltas.as_slice(), [Ok(ModelDelta::Finished)]));
        } else {
            assert!(
                deltas.iter().any(|delta| delta.is_err()),
                "invalid completion case {index} did not fail: {deltas:?}"
            );
            assert!(
                !deltas.iter().any(|delta| matches!(
                    delta,
                    Ok(ModelDelta::Finished | ModelDelta::ToolCall(_))
                )),
                "invalid completion case {index} exposed a completed response or tool call: {deltas:?}"
            );
        }
    }
    assert_eq!(response_index.load(Ordering::SeqCst), RESPONSES.len());

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_unknown_decoded_delta_fields() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "data: {}\n\n",
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-unknown-delta-field"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let deltas = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(deltas.as_slice(), [Err(_)]));
    assert!(!format!("{deltas:?}").contains("secret-text"));

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_sends_api_key_as_bearer_auth_from_the_host() {
    let authorization = Arc::new(Mutex::new(None));
    let captured_authorization = authorization.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |headers: axum::http::HeaderMap| {
            let captured_authorization = captured_authorization.clone();
            async move {
                *captured_authorization.lock().unwrap() = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component(),
        "fixture-provider",
        &endpoint,
        true,
        Some("host-secret"),
        true,
    )
    .await;

    let stream = model
        .stream(
            ModelRequest {
                messages: vec![Message::text(Role::User, "hello")],
                tools: vec![],
                max_tokens: 32,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drop(stream);

    assert_eq!(
        authorization.lock().unwrap().as_deref(),
        Some("Bearer host-secret")
    );

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_omits_authorization_when_auth_is_none_with_optional_secret() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let authorization = Arc::new(Mutex::new(None));
    let captured_authorization = authorization.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |headers: axum::http::HeaderMap| {
            let captured_count = captured_count.clone();
            let captured_authorization = captured_authorization.clone();
            async move {
                captured_count.fetch_add(1, Ordering::SeqCst);
                *captured_authorization.lock().unwrap() = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("none-only"),
        "fixture-provider",
        &endpoint,
        false,
        Some("optional-secret"),
        true,
    )
    .await;

    let stream = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();
    drop(stream);

    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(authorization.lock().unwrap().as_deref(), None);

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_request_uses_canonical_wire_json_without_host_secrets() {
    let captured = Arc::new(Mutex::new(None));
    let captured_request = captured.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let captured = captured_request.clone();
            async move {
                *captured.lock().unwrap() = Some(body);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("echo-request"),
        "fixture-provider",
        &endpoint,
        true,
        Some("host-secret"),
        true,
    )
    .await;
    let images = vec![
        ImageAttachment::from_bytes(vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a], None)
            .unwrap(),
        ImageAttachment::from_bytes(vec![0xff, 0xd8, 0xff], None).unwrap(),
        ImageAttachment::from_bytes(b"RIFF0000WEBP".to_vec(), None).unwrap(),
    ];
    let stream = model
        .stream(
            ModelRequest {
                messages: vec![
                    Message::text(Role::System, "system context"),
                    Message::user_with_images("question", images),
                    Message {
                        role: Role::Assistant,
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "call-1".into(),
                            name: "list_files".into(),
                            arguments: json!({"path":"."}),
                        }],
                        tool_call_id: None,
                        images: vec![],
                    },
                    Message::tool("call-1".into(), "workspace result".into()),
                ],
                tools: vec![ToolDefinition {
                    name: "list_files".into(),
                    description: "List files".into(),
                    input_schema: json!({"type":"object"}),
                }],
                max_tokens: 32,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drop(stream);

    let body = captured.lock().unwrap().take().unwrap();
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["max_tokens"], 32);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][0]["content"], "system context");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(
        body["messages"][1]["content"][0],
        json!({"type":"text","text":"question"})
    );
    for (index, mime) in ["image/png", "image/jpeg", "image/webp"]
        .into_iter()
        .enumerate()
    {
        let url = body["messages"][1]["content"][index + 1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with(&format!("data:{mime};base64,")));
    }
    assert_eq!(body["messages"][2]["role"], "assistant");
    assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call-1");
    assert_eq!(body["messages"][2]["tool_calls"][0]["type"], "function");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["name"],
        "list_files"
    );
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["arguments"],
        "{\"path\":\".\"}"
    );
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["tool_call_id"], "call-1");
    assert_eq!(body["messages"][3]["content"], "workspace result");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "list_files");
    assert_eq!(body["tools"][0]["function"]["description"], "List files");
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        json!({"type":"object"})
    );
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    for forbidden in ["endpoint", "api_key", "host-secret", "approval"] {
        assert!(!body.to_string().contains(forbidden));
    }

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_non_sse_responses_without_exposing_body() {
    let details = wasm_provider_response_error(
        axum::http::StatusCode::OK,
        "application/json",
        "provider-secret-body",
    )
    .await;
    assert!(!details.contains("provider-secret-body"));
    assert!(details.contains("event stream"));
}

#[tokio::test]
async fn wasm_provider_rejects_content_type_with_an_sse_prefix_only() {
    let details =
        wasm_provider_response_error(axum::http::StatusCode::OK, "text/event-stream-evil", "")
            .await;
    assert!(details.contains("event stream"));
}

#[tokio::test]
async fn wasm_provider_sanitizes_unsuccessful_http_status_errors() {
    let details = wasm_provider_response_error(
        axum::http::StatusCode::UNAUTHORIZED,
        "application/json",
        "provider-secret-body",
    )
    .await;
    assert!(!details.contains("provider-secret-body"));
    assert!(!details.contains("host-secret"));
    assert!(details.contains("unsuccessful HTTP status"));
}

#[tokio::test]
async fn wasm_provider_does_not_follow_redirects() {
    let redirected_requests = Arc::new(AtomicUsize::new(0));
    let captured_requests = redirected_requests.clone();
    let redirect_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_endpoint = format!(
        "http://{}/v1/chat/completions",
        redirect_listener.local_addr().unwrap()
    );
    let redirect_server = tokio::spawn(async move {
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move || {
                let captured_requests = captured_requests.clone();
                async move {
                    captured_requests.fetch_add(1, Ordering::SeqCst);
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        "",
                    )
                }
            }),
        );
        axum::serve(redirect_listener, app).await.unwrap();
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let redirect_endpoint = redirect_endpoint.clone();
            async move {
                (
                    axum::http::StatusCode::TEMPORARY_REDIRECT,
                    [(axum::http::header::LOCATION, redirect_endpoint)],
                    "provider-secret-body",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let result = model
        .stream(simple_model_request(), CancellationToken::new())
        .await;
    assert!(result.is_err());
    assert_eq!(redirected_requests.load(Ordering::SeqCst), 0);

    server.abort();
    redirect_server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_accepts_canonical_requests_of_exactly_24_mib() {
    let received_requests = Arc::new(AtomicUsize::new(0));
    let captured_requests = received_requests.clone();
    let received_body_bytes = Arc::new(AtomicUsize::new(0));
    let captured_body_bytes = received_body_bytes.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |body: axum::body::Bytes| {
                let captured_requests = captured_requests.clone();
                let captured_body_bytes = captured_body_bytes.clone();
                async move {
                    captured_requests.fetch_add(1, Ordering::SeqCst);
                    captured_body_bytes.store(body.len(), Ordering::SeqCst);
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        "",
                    )
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("echo-request"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let stream = model
        .stream(
            model_request_with_canonical_size(24 * 1024 * 1024),
            CancellationToken::new(),
        )
        .await
        .expect("a request exactly at the byte limit should be accepted");
    drop(stream);
    assert_eq!(received_requests.load(Ordering::SeqCst), 1);
    assert_eq!(received_body_bytes.load(Ordering::SeqCst), 24 * 1024 * 1024);

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test]
async fn wasm_provider_rejects_canonical_requests_over_24_mib_before_network() {
    let received_requests = Arc::new(AtomicUsize::new(0));
    let captured_requests = received_requests.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_requests = captured_requests.clone();
            async move {
                captured_requests.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component(),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;

    let result = model
        .stream(
            model_request_with_canonical_size(24 * 1024 * 1024 + 1),
            CancellationToken::new(),
        )
        .await;
    assert!(
        result.is_err(),
        "oversized canonical request reached transport"
    );
    assert_eq!(received_requests.load(Ordering::SeqCst), 0);

    server.abort();
    supervisor.shutdown().await;
}

async fn wasm_provider_response_error(
    status: axum::http::StatusCode,
    content_type: &'static str,
    body: &'static str,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || async move {
            (
                status,
                [(axum::http::header::CONTENT_TYPE, content_type)],
                body,
            )
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut supervisor, model) = selected_model(
        &wasm_component::provider_component_variant("stream-basic"),
        "fixture-provider",
        &endpoint,
        false,
        None,
        true,
    )
    .await;
    let error = match model
        .stream(simple_model_request(), CancellationToken::new())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("expected a sanitized response error"),
    };
    server.abort();
    supervisor.shutdown().await;
    format!("{error:?}")
}

#[tokio::test]
async fn unloading_wasm_provider_cancels_stream_and_does_not_adopt_reloaded_generation() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_count = captured_count.clone();
            async move {
                captured_count.fetch_add(1, Ordering::SeqCst);
                let chunks = futures::stream::once(async {
                    Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(
                        b"data: {\"chunk\":true}\n\n",
                    ))
                })
                .chain(futures::stream::pending::<
                    Result<bytes::Bytes, std::convert::Infallible>,
                >());
                let body = axum::body::Body::from_stream(chunks);
                axum::http::Response::builder()
                    .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                    .body(body)
                    .unwrap()
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let component = wasm_component::provider_component_variant("stream-basic");
    let plugin_id = WasmProviderPlugin::load(&component)
        .await
        .unwrap()
        .manifest()
        .id;
    let (mut supervisor, model) =
        selected_model(&component, "fixture-provider", &endpoint, false, None, true).await;
    let providers = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let initial_selection = providers.diagnostic().unwrap().selection.unwrap();
    let initial_generation = initial_selection.connection.adapter.generation;
    let mut stream = model
        .stream(simple_model_request(), CancellationToken::new())
        .await
        .unwrap();

    assert!(matches!(
        stream.next().await,
        Some(Ok(ModelDelta::Text(text))) if text == "fixture response"
    ));
    supervisor.remove(&plugin_id).await.unwrap();
    let revoked = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("unloading the adapter must interrupt the local SSE stream");
    assert!(matches!(
        revoked,
        Some(Err(huginn_core::AgentError::Provider(
            huginn_core::providers::ProviderError::Revoked
        )))
    ));
    assert!(
        stream.next().await.is_none(),
        "revocation must end the stream"
    );

    let replacement = WasmProviderPlugin::load(&component).await.unwrap();
    assert_eq!(replacement.manifest().id, plugin_id);
    supervisor.register(Box::new(replacement)).unwrap();
    supervisor.start().await.unwrap();
    let replacement_generation = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == "fixture-provider")
        .unwrap()
        .0
        .generation;
    assert_ne!(replacement_generation, initial_generation);
    assert!(providers.diagnostic().unwrap().selection.is_none());
    assert!(matches!(
        model
            .stream(simple_model_request(), CancellationToken::new())
            .await,
        Err(huginn_core::AgentError::Provider(
            huginn_core::providers::ProviderError::Unconfigured
        ))
    ));
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasm_provider_cancellation_interrupts_non_cooperative_guest_decode() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_count = captured_count.clone();
            async move {
                captured_count.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"chunk\":true}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let plugin =
        WasmProviderPlugin::load(&wasm_component::provider_component_variant("spin-decode"))
            .await
            .unwrap();
    let activity = plugin.activity();
    let credentials = Arc::new(TestCredentials {
        settings: ConnectionSettings {
            provider: "fixture-provider".into(),
            endpoint: Some(endpoint),
            model: "fixture-model".into(),
            requires_secret: false,
            allow_loopback_http: true,
            reasoning_effort: None,
        },
        secret: None,
    });
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(credentials)))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let (adapter, _) = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == "fixture-provider")
        .unwrap();
    let providers = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let ProviderActionOutput::Connected(connection) = providers
        .execute(
            ProviderAction::Connect {
                id: "fixture-connection".into(),
                adapter,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap()
    else {
        panic!("provider adapter did not connect");
    };
    providers
        .execute(
            ProviderAction::Select(ModelSelection {
                connection,
                model: "fixture-model".into(),
                reasoning_effort: None,
            }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let model = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    let cancellation = CancellationToken::new();
    let mut stream = model
        .stream(simple_model_request(), cancellation.clone())
        .await
        .unwrap();
    let task = tokio::spawn(async move { stream.next().await });

    tokio::time::timeout(Duration::from_secs(2), async {
        while request_count.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        while activity.active_invocations() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the test must reach the non-cooperative guest decoder");
    assert!(!task.is_finished(), "the guest fixture must stay active");

    cancellation.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancellation must interrupt the guest call")
        .unwrap();
    assert!(matches!(
        result,
        Some(Err(huginn_core::AgentError::Cancelled))
    ));
    assert_eq!(activity.active_invocations(), 0);
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    server.abort();
    supervisor.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasm_provider_rejects_concurrent_calls_to_the_same_guest() {
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_count = request_count.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let captured_count = captured_count.clone();
            async move {
                captured_count.fetch_add(1, Ordering::SeqCst);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"chunk\":true}\n\n",
                )
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let plugin =
        WasmProviderPlugin::load(&wasm_component::provider_component_variant("spin-decode"))
            .await
            .unwrap();
    let activity = plugin.activity();
    let credentials = Arc::new(TestCredentials {
        settings: ConnectionSettings {
            provider: "fixture-provider".into(),
            endpoint: Some(endpoint),
            model: "fixture-model".into(),
            requires_secret: false,
            allow_loopback_http: true,
            reasoning_effort: None,
        },
        secret: None,
    });
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(credentials)))
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let (adapter, _) = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == "fixture-provider")
        .unwrap();
    let providers = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let ProviderActionOutput::Connected(connection) = providers
        .execute(
            ProviderAction::Connect {
                id: "fixture-connection".into(),
                adapter,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap()
    else {
        panic!("provider adapter did not connect");
    };
    providers
        .execute(
            ProviderAction::Select(ModelSelection {
                connection,
                model: "fixture-model".into(),
                reasoning_effort: None,
            }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let model = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    let cancellation = CancellationToken::new();
    let mut first_stream = model
        .stream(simple_model_request(), cancellation.clone())
        .await
        .unwrap();
    let first_task = tokio::spawn(async move { first_stream.next().await });

    tokio::time::timeout(Duration::from_secs(2), async {
        while activity.active_invocations() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the first stream must enter the non-cooperative guest decoder");
    let second_call = model
        .stream(simple_model_request(), CancellationToken::new())
        .await;
    let Err(error) = second_call else {
        panic!("a concurrent call must fail while the guest is active");
    };
    assert!(error.to_string().contains("component is busy"), "{error}");
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    cancellation.cancel();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), first_task)
            .await
            .expect("cancellation must interrupt the first guest call")
            .unwrap(),
        Some(Err(huginn_core::AgentError::Cancelled))
    ));
    assert_eq!(activity.active_invocations(), 0);

    server.abort();
    supervisor.shutdown().await;
}

fn simple_model_request() -> ModelRequest {
    ModelRequest {
        messages: vec![Message::text(Role::User, "hello")],
        tools: vec![],
        max_tokens: 32,
    }
}

fn model_request_with_canonical_size(size: usize) -> ModelRequest {
    let empty_request = json!({
        "model": "fixture-model",
        "messages": [{"role": "user", "content": ""}],
        "max_tokens": 32,
        "stream": true,
        "stream_options": {"include_usage": true},
    })
    .to_string();
    assert!(size >= empty_request.len());
    let content = "x".repeat(size - empty_request.len());
    ModelRequest {
        messages: vec![Message::text(Role::User, content)],
        tools: vec![],
        max_tokens: 32,
    }
}

struct TestCredentials {
    settings: ConnectionSettings,
    secret: Option<String>,
}

struct MultiProviderCredentials {
    settings: std::collections::BTreeMap<String, ConnectionSettings>,
}

#[async_trait]
impl ConnectionCredentials for MultiProviderCredentials {
    async fn resolve(
        &self,
        identity: &huginn_core::providers::ConnectionIdentity,
        _cancel: CancellationToken,
    ) -> ConnectionResult<ConnectionMaterial> {
        let settings = self
            .settings
            .get(&identity.adapter.provider)
            .expect("fixture configures every registered provider")
            .clone();
        Ok(ConnectionMaterial {
            origin: None,
            settings,
            secret: None,
        })
    }
}

#[async_trait]
impl ConnectionCredentials for TestCredentials {
    async fn resolve(
        &self,
        _identity: &huginn_core::providers::ConnectionIdentity,
        _cancel: CancellationToken,
    ) -> ConnectionResult<ConnectionMaterial> {
        Ok(ConnectionMaterial {
            origin: None,
            settings: self.settings.clone(),
            secret: self
                .secret
                .as_ref()
                .map(|secret| Secret::new(secret.clone()).unwrap()),
        })
    }
}

async fn selected_model(
    component: &Path,
    provider_id: &str,
    endpoint: &str,
    requires_secret: bool,
    secret: Option<&str>,
    allow_loopback_http: bool,
) -> (Supervisor, Arc<dyn ModelProvider>) {
    selected_model_with_timeout(
        component,
        provider_id,
        endpoint,
        requires_secret,
        secret,
        allow_loopback_http,
        120,
    )
    .await
}

async fn selected_model_with_timeout(
    component: &Path,
    provider_id: &str,
    endpoint: &str,
    requires_secret: bool,
    secret: Option<&str>,
    allow_loopback_http: bool,
    timeout_secs: u64,
) -> (Supervisor, Arc<dyn ModelProvider>) {
    let settings = ConnectionSettings {
        provider: provider_id.into(),
        endpoint: Some(endpoint.into()),
        model: "fixture-model".into(),
        requires_secret,
        allow_loopback_http,
        reasoning_effort: None,
    };
    let credentials = Arc::new(TestCredentials {
        settings,
        secret: secret.map(str::to_owned),
    });
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(credentials)))
        .unwrap();
    let plugin = WasmProviderPlugin::load_with_timeout_secs(component, timeout_secs)
        .await
        .unwrap();
    supervisor.register(Box::new(plugin)).unwrap();
    supervisor.start().await.unwrap();

    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&catalog_id())
        .unwrap()
        .0
        .clone();
    let (adapter, _) = catalog
        .adapters()
        .into_iter()
        .find(|(_, descriptor)| descriptor.id == provider_id)
        .unwrap();
    let management = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let ProviderActionOutput::Connected(connection) = management
        .execute(
            ProviderAction::Connect {
                id: "fixture-connection".into(),
                adapter,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap()
    else {
        panic!("provider adapter did not connect");
    };
    management
        .execute(
            ProviderAction::Select(ModelSelection {
                connection,
                model: "fixture-model".into(),
                reasoning_effort: None,
            }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let model = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    (supervisor, model)
}

async fn assert_no_connection(listener: &TcpListener, scenario: &str) {
    assert!(
        tokio::time::timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err(),
        "{scenario} opened a network connection"
    );
}

fn append_custom_section_to_size(component: &mut Vec<u8>, target_size: usize) {
    fn encode_uleb(mut value: usize, output: &mut Vec<u8>) {
        while value >= 0x80 {
            output.push((value as u8 & 0x7f) | 0x80);
            value >>= 7;
        }
        output.push(value as u8);
    }

    let mut payload = Vec::new();
    encode_uleb(b"fixture-padding".len(), &mut payload);
    payload.extend_from_slice(b"fixture-padding");
    let base_length = payload.len();
    let mut padding = target_size - component.len() - base_length - 6;
    loop {
        let payload_length = base_length + padding;
        let mut length_bytes = Vec::new();
        encode_uleb(payload_length, &mut length_bytes);
        let actual_size = component.len() + 1 + length_bytes.len() + payload_length;
        match actual_size.cmp(&target_size) {
            std::cmp::Ordering::Less => padding += target_size - actual_size,
            std::cmp::Ordering::Greater => padding -= actual_size - target_size,
            std::cmp::Ordering::Equal => {
                payload.resize(payload_length, 0);
                component.push(0);
                component.extend(length_bytes);
                component.extend(payload);
                return;
            }
        }
    }
}
