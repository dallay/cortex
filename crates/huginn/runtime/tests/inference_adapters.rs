use async_trait::async_trait;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use huginn_application::{
    composition::model_id,
    providers::{providers_id, ProvidersPlugin},
};
use huginn_core::{
    connections::*, kernel::Supervisor, providers::*, AgentError, CancellationToken, Message,
    ModelDelta, ModelProvider, ModelRequest, ModelService, Role, ToolDefinition,
};
use huginn_runtime::providers::{BuiltinInferencePlugin, InferenceAdapter, ModelCatalog};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const SECRET: &str = "p04-sentinel-secret";
fn material(provider: &str, endpoint: &str) -> ConnectionMaterial {
    ConnectionMaterial {
        origin: None,
        settings: ConnectionSettings {
            provider: provider.into(),
            endpoint: Some(endpoint.into()),
            model: "fixture".into(),
            requires_secret: true,
            allow_loopback_http: true,
            reasoning_effort: None,
        },
        secret: Some(Secret::new(SECRET.into()).unwrap()),
    }
}
fn selection(provider: &str) -> ModelSelection {
    ModelSelection {
        connection: ConnectionIdentity {
            id: "connection".into(),
            revision: 1,
            adapter: ProviderRegistration::new(provider.into(), 1),
        },
        model: "fixture".into(),
        reasoning_effort: None,
    }
}
fn request() -> ModelRequest {
    ModelRequest {
        messages: vec![Message::text(Role::User, "hello")],
        tools: vec![],
        max_tokens: 128,
    }
}
async fn server(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    (
        endpoint,
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        }),
    )
}
fn streaming() -> Body {
    // Split through JSON, UTF-8, SSE boundaries, and tool argument fragments.
    let data = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"héllo\"}}]}\r\n\r\n",
    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call\",\"function\":{\"name\":\"list_files\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\".\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: [DONE]\n\n");
    Body::from_stream(futures::stream::iter(data.as_bytes().iter().map(|byte| {
        Ok::<_, std::convert::Infallible>(bytes::Bytes::from(vec![*byte]))
    })))
}
fn fixture(capture: Arc<Mutex<Vec<(String, Value)>>>, tools: bool) -> Router {
    Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data":[{"id":"fixture"}]})) }))
        .route("/api/tags", get(|| async { Json(json!({"models":[{"name":"fixture"}]})) }))
        .route("/api/show", post(move || async move { Json(json!({"capabilities": if tools { vec!["completion", "tools"] } else { vec!["completion"] }})) }))
        .route("/v1/chat/completions", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let capture = capture.clone();
            async move {
                capture.lock().unwrap().push((headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").into(), body));
                ([("content-type", "text/event-stream")], streaming())
            }
        }))
}

#[tokio::test]
async fn both_adapters_preserve_fragmented_text_tools_and_finish() {
    for provider in ["openai", "ollama"] {
        let capture = Arc::new(Mutex::new(vec![]));
        let (endpoint, task) = server(fixture(capture.clone(), true)).await;
        let endpoint = if provider == "openai" {
            format!("{endpoint}/v1")
        } else {
            endpoint
        };
        let adapter = if provider == "openai" {
            InferenceAdapter::openai_compatible(2)
        } else {
            InferenceAdapter::ollama(2)
        };
        let model = adapter
            .create_connection_model(
                &selection(provider),
                material(provider, &endpoint),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let deltas = model
            .stream(request(), CancellationToken::new())
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(deltas
            .iter()
            .any(|d| matches!(d, Ok(ModelDelta::Text(t)) if t == "héllo")));
        assert!(deltas.iter().any(|d| matches!(d, Ok(ModelDelta::ToolCall(t)) if t.name == "list_files" && t.arguments == json!({"path":"."}))));
        assert!(matches!(deltas.last(), Some(Ok(ModelDelta::Finished))));
        assert_eq!(capture.lock().unwrap()[0].0, format!("Bearer {SECRET}"));
        task.abort();
    }
}

#[tokio::test]
async fn openai_adapter_owns_reasoning_effort_allowlist_validation() {
    use huginn_core::providers::ReasoningEffort;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let router = Router::new().route(
        "/v1/models",
        get(move || {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                Json(json!({"data":[{"id":"gpt-4o"}]}))
            }
        }),
    );
    let (endpoint, task) = server(router).await;
    let adapter = InferenceAdapter::openai_compatible(2);
    let mut selection = selection("openai");
    selection.model = "gpt-4o".into();
    selection.reasoning_effort = Some(ReasoningEffort::High);
    let mut connection = material("openai", &format!("{endpoint}/v1"));
    connection.settings.model = "gpt-4o".into();
    connection.settings.reasoning_effort = Some(ReasoningEffort::High);

    let error = match adapter
        .create_connection_model(&selection, connection, CancellationToken::new())
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("the OpenAI adapter must reject unsupported reasoning effort"),
    };

    assert!(error
        .to_string()
        .contains("reasoning effort is not supported"));
    assert_eq!(
        requests.load(Ordering::SeqCst),
        0,
        "adapter must reject unsupported reasoning effort before network discovery"
    );
    task.abort();
}

#[tokio::test]
async fn missing_failed_and_absent_catalogs_are_explicit_without_inference() {
    for (status, expected) in [
        (StatusCode::NOT_FOUND, ModelCatalog::Unsupported),
        (StatusCode::INTERNAL_SERVER_ERROR, ModelCatalog::Unavailable),
    ] {
        let (endpoint, task) =
            server(Router::new().route("/v1/models", get(move || async move { (status, SECRET) })))
                .await;
        let adapter = InferenceAdapter::openai_compatible(1);
        let endpoint = format!("{endpoint}/v1");
        assert_eq!(
            adapter
                .discover_models(&material("openai", &endpoint), CancellationToken::new())
                .await
                .unwrap(),
            expected
        );
        let result = adapter
            .create_connection_model(
                &selection("openai"),
                material("openai", &endpoint),
                CancellationToken::new(),
            )
            .await;
        if expected == ModelCatalog::Unsupported {
            assert!(
                result.is_ok(),
                "manual Custom model is permitted only for unsupported discovery"
            );
        } else {
            assert!(!result.err().unwrap().to_string().contains(SECRET));
        }
        task.abort();
    }
    let capture = Arc::new(Mutex::new(vec![]));
    let (endpoint, task) = server(fixture(capture.clone(), true)).await;
    let mut missing = selection("openai");
    missing.model = "missing".into();
    let mut connection = material("openai", &format!("{endpoint}/v1"));
    connection.settings.model = "missing".into();
    assert!(InferenceAdapter::openai_compatible(1)
        .create_connection_model(&missing, connection, CancellationToken::new())
        .await
        .is_err());
    assert!(capture.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test]
async fn ollama_show_failure_or_missing_capabilities_fails_cleanly() {
    for (status, body) in [
        (StatusCode::NOT_FOUND, json!({"error": "model not found"})),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "server error"}),
        ),
        (StatusCode::OK, json!({"capabilities": ["tools"]})), // missing "completion"
        (StatusCode::OK, json!({"other": true})),             // missing capabilities entirely
    ] {
        let (endpoint, task) = server(
            Router::new()
                .route(
                    "/api/tags",
                    get(|| async { Json(json!({"models":[{"name":"fixture"}]})) }),
                )
                .route(
                    "/api/show",
                    post(move || async move { (status, Json(body)) }),
                ),
        )
        .await;
        let result = InferenceAdapter::ollama(1)
            .create_connection_model(
                &selection("ollama"),
                material("ollama", &endpoint),
                CancellationToken::new(),
            )
            .await;
        assert!(result.is_err(), "expected error for status {status}");
        task.abort();
    }
}

#[tokio::test]
async fn ollama_without_tool_capability_fails_before_inference() {
    let capture = Arc::new(Mutex::new(vec![]));
    let (endpoint, task) = server(fixture(capture.clone(), false)).await;
    let model = InferenceAdapter::ollama(1)
        .create_connection_model(
            &selection("ollama"),
            material("ollama", &endpoint),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut request = request();
    request.tools.push(ToolDefinition {
        name: "list_files".into(),
        description: "list".into(),
        input_schema: json!({"type":"object"}),
    });
    assert!(model
        .stream(request, CancellationToken::new())
        .await
        .is_err());
    assert!(capture.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test]
async fn redirects_never_send_authorization_to_destination() {
    let received = Arc::new(Mutex::new(0));
    let copy = received.clone();
    let (destination, target) = server(Router::new().fallback(move || {
        let copy = copy.clone();
        async move {
            *copy.lock().unwrap() += 1;
            ""
        }
    }))
    .await;
    let (source, task) = server(Router::new().fallback(move || {
        let destination = destination.clone();
        async move {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", destination)],
                SECRET,
            )
        }
    }))
    .await;
    let model = huginn_runtime::model::OpenAiProvider::with_transport(
        &source,
        "fixture".into(),
        Some(SECRET.into()),
        1,
        true,
    )
    .unwrap();
    let error = model
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert!(!error.to_string().contains(SECRET));
    assert_eq!(*received.lock().unwrap(), 0);
    task.abort();
    target.abort();
}

struct Credentials {
    endpoints: [String; 2],
}
#[async_trait]
impl ConnectionCredentials for Credentials {
    async fn resolve(
        &self,
        identity: &ConnectionIdentity,
        _: CancellationToken,
    ) -> ConnectionResult<ConnectionMaterial> {
        let mut material = material(
            &identity.adapter.provider,
            &self.endpoints[usize::from(identity.id == "b")],
        );
        material.secret = Some(Secret::new(format!("{SECRET}-{}", identity.id)).unwrap());
        Ok(material)
    }
}

#[tokio::test]
async fn router_pins_both_adapters_and_revocation_stops_subsequent_requests() {
    let seen_a = Arc::new(Mutex::new(vec![]));
    let seen_b = Arc::new(Mutex::new(vec![]));
    let (a, task_a) = server(fixture(seen_a.clone(), true)).await;
    let (b, task_b) = server(fixture(seen_b.clone(), true)).await;
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(Arc::new(
            Credentials {
                endpoints: [format!("{a}/v1"), b],
            },
        ))))
        .unwrap();
    supervisor
        .register(Box::new(BuiltinInferencePlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor.start().await.unwrap();
    let management = supervisor
        .resolve::<ProvidersService>(&providers_id())
        .unwrap()
        .0
        .clone();
    let router = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    let mut identities = vec![];
    for (id, provider) in [("a", "openai"), ("b", "ollama")] {
        let adapter = management
            .diagnostic()
            .unwrap()
            .adapters
            .into_iter()
            .find(|(_, d)| d.id == provider)
            .unwrap()
            .0;
        let ProviderActionOutput::Connected(identity) = management
            .execute(
                ProviderAction::Connect {
                    id: id.into(),
                    adapter,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("connect")
        };
        identities.push(identity);
    }
    let select = |identity: ConnectionIdentity| {
        ProviderAction::Select(ModelSelection {
            connection: identity,
            model: "fixture".into(),
            reasoning_effort: None,
        })
    };
    management
        .execute(select(identities[0].clone()), CancellationToken::new())
        .await
        .unwrap();
    let pinned = router
        .pin_turn(CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    management
        .execute(select(identities[1].clone()), CancellationToken::new())
        .await
        .unwrap();
    // Continuation and compaction are repeated inference on the same pinned handle.
    for _ in 0..3 {
        let result = pinned
            .stream(request(), CancellationToken::new())
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(result.iter().all(Result::is_ok));
    }
    assert_eq!(seen_a.lock().unwrap().len(), 3);
    assert!(seen_b.lock().unwrap().is_empty());
    assert!(seen_a
        .lock()
        .unwrap()
        .iter()
        .all(|(auth, _)| auth == &format!("Bearer {SECRET}-a")));
    router
        .stream(request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert_eq!(seen_b.lock().unwrap()[0].0, format!("Bearer {SECRET}-b"));
    management
        .execute(
            ProviderAction::Revoke(identities[0].clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        pinned.stream(request(), CancellationToken::new()).await,
        Err(AgentError::Provider(ProviderError::Revoked))
    ));
    assert_eq!(seen_a.lock().unwrap().len(), 3);
    supervisor.shutdown().await;
    task_a.abort();
    task_b.abort();
}

#[tokio::test]
async fn catalog_timeout_and_cancellation_are_bounded() {
    let (endpoint, task) = server(Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_secs(20)).await;
        ""
    }))
    .await;
    let adapter = InferenceAdapter::openai_compatible(1);
    assert_eq!(
        adapter
            .discover_models(&material("openai", &endpoint), CancellationToken::new())
            .await
            .unwrap(),
        ModelCatalog::Unavailable
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        adapter
            .discover_models(&material("openai", &endpoint), cancel)
            .await,
        Err(AgentError::Cancelled)
    ));
    task.abort();
}

#[tokio::test]
async fn persisted_connection_manager_drives_dynamic_adapter_and_revocation() {
    use huginn_application::{
        connections::{ConnectionAccess, ConnectionManager},
        providers::catalog_id,
    };
    use huginn_runtime::connections::{EphemeralSecrets, SqliteConnections};
    let capture = Arc::new(Mutex::new(vec![]));
    let (endpoint, task) = server(fixture(capture.clone(), true)).await;
    let directory = tempfile::tempdir().unwrap();
    let access = ConnectionAccess::new(Arc::new(EphemeralSecrets::default()));
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::with_credentials(access.clone())))
        .unwrap();
    supervisor
        .register(Box::new(BuiltinInferencePlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor.start().await.unwrap();
    let manager = ConnectionManager::open(
        Arc::new(SqliteConnections::open(&directory.path().join("connections.db")).unwrap()),
        access,
        supervisor
            .resolve::<ProvidersService>(&providers_id())
            .unwrap()
            .0
            .clone(),
        supervisor
            .resolve::<ProviderCatalogService>(&catalog_id())
            .unwrap()
            .0
            .clone(),
    )
    .await
    .unwrap();
    let mut material = material("ollama", &endpoint);
    material.settings.requires_secret = false;
    material.secret = None;
    let record = manager
        .create(material.settings, material.secret)
        .await
        .unwrap();
    manager.select(record.id).await.unwrap();
    let router = supervisor
        .resolve::<ModelService>(&model_id())
        .unwrap()
        .0
        .clone();
    let pinned = router
        .pin_turn(CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert!(pinned
        .stream(request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await
        .iter()
        .all(Result::is_ok));
    manager.revoke(record.id).await.unwrap();
    assert!(pinned
        .stream(request(), CancellationToken::new())
        .await
        .is_err());
    assert_eq!(capture.lock().unwrap().len(), 1);
    supervisor.shutdown().await;
    task.abort();
}

#[tokio::test]
async fn discovery_accepts_large_catalog_and_enforces_entry_limit() {
    for count in [3179, 16_384, 16_385] {
        for ollama in [false, true] {
            let models: Vec<Value> = (0..count)
                .map(|index| {
                    let id = if index == 0 {
                        "coding".to_owned()
                    } else {
                        format!("model-{index}")
                    };
                    if ollama {
                        json!({"name": id})
                    } else {
                        json!({"id": id})
                    }
                })
                .collect();
            let (path, body, adapter, provider) = if ollama {
                (
                    "/api/tags",
                    json!({"models": models}),
                    InferenceAdapter::ollama(2),
                    "ollama",
                )
            } else {
                (
                    "/models",
                    json!({"data": models}),
                    InferenceAdapter::openai_compatible(2),
                    "openai",
                )
            };
            let (endpoint, task) = server(Router::new().route(
                path,
                get(move |headers: HeaderMap| {
                    let body = body.clone();
                    async move {
                        assert_eq!(headers["authorization"], format!("Bearer {SECRET}"));
                        Json(body)
                    }
                }),
            ))
            .await;
            let catalog = adapter
                .discover_models(&material(provider, &endpoint), CancellationToken::new())
                .await
                .unwrap();
            if count <= 16_384 {
                let ModelCatalog::Available(models) = catalog else {
                    panic!("expected a catalog of {count} models; ollama={ollama}");
                };
                assert_eq!(models.len(), count);
                assert!(models.iter().any(|model| model.id == "coding"));
            } else {
                assert_eq!(catalog, ModelCatalog::Invalid);
            }
            task.abort();
        }
    }
}

#[tokio::test]
async fn discovery_accepts_large_catalog_with_realistic_metadata() {
    let models: Vec<Value> = (0..3182)
        .map(|index| {
            json!({
                "id": if index == 0 { "coding".to_owned() } else { format!("model-{index}") },
                "object": "model",
                "created": 1720000000,
                "owned_by": "fixture-provider",
                "name": format!("Fixture coding model {index}"),
                "description": "A model for code generation, analysis and general assistance. ".repeat(4),
                "context_length": 131072,
                "architecture": {"modality": "text->text", "tokenizer": "fixture"},
                "pricing": {"prompt": "0.000001", "completion": "0.000003"}
            })
        })
        .collect();
    let body = serde_json::to_string(&json!({"data": models})).unwrap();
    assert!((1_600_000..1_900_000).contains(&body.len()));
    let (endpoint, task) = server(Router::new().route(
        "/models",
        get(move || {
            let body = body.clone();
            async move { body }
        }),
    ))
    .await;
    let catalog = InferenceAdapter::openai_compatible(5)
        .discover_models(&material("openai", &endpoint), CancellationToken::new())
        .await
        .unwrap();
    let ModelCatalog::Available(models) = catalog else {
        panic!("expected a catalog with large metadata");
    };
    assert_eq!(models.len(), 3182);
    assert!(models.iter().any(|model| model.id == "coding"));
    task.abort();
}

#[tokio::test]
async fn discovery_enforces_response_byte_limit_incrementally() {
    for size in [4 * 1024 * 1024, 4 * 1024 * 1024 + 1] {
        let mut body = r#"{"data":[{"id":"coding"}]}"#.to_owned();
        body.extend(std::iter::repeat_n(' ', size - body.len()));
        let (endpoint, task) = server(Router::new().route(
            "/models",
            get(move || {
                let chunks: Vec<_> = body
                    .as_bytes()
                    .chunks(8192)
                    .map(|chunk| Ok::<_, std::io::Error>(axum::body::Bytes::copy_from_slice(chunk)))
                    .collect();
                async move { Body::from_stream(futures::stream::iter(chunks)) }
            }),
        ))
        .await;
        let catalog = InferenceAdapter::openai_compatible(5)
            .discover_models(&material("openai", &endpoint), CancellationToken::new())
            .await
            .unwrap();
        if size == 4 * 1024 * 1024 {
            let ModelCatalog::Available(models) = catalog else {
                panic!("se esperaba aceptar exactamente 4 MiB");
            };
            assert_eq!(models.len(), 1);
        } else {
            assert_eq!(catalog, ModelCatalog::Invalid);
        }
        task.abort();
    }
}

#[tokio::test]
async fn malformed_and_oversized_catalogs_are_invalid_not_unavailable() {
    for body in ["{".to_owned(), "x".repeat(1_048_577)] {
        let (endpoint, task) = server(Router::new().route(
            "/models",
            get(move || {
                let body = body.clone();
                async move { body }
            }),
        ))
        .await;
        assert_eq!(
            InferenceAdapter::openai_compatible(2)
                .discover_models(&material("openai", &endpoint), CancellationToken::new())
                .await
                .unwrap(),
            ModelCatalog::Invalid
        );
        task.abort();
    }
}

#[tokio::test]
async fn cancellation_precedes_already_buffered_success_deltas() {
    let (endpoint, task) = server(Router::new().route("/chat/completions", post(|| async {
        "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"second\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
    }))).await;
    let provider = huginn_runtime::model::OpenAiProvider::with_transport(
        &endpoint,
        "fixture".into(),
        None,
        2,
        true,
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let mut stream = provider.stream(request(), cancel.clone()).await.unwrap();
    assert!(matches!(stream.next().await, Some(Ok(ModelDelta::Text(_)))));
    cancel.cancel();
    assert!(matches!(
        stream.next().await,
        Some(Err(AgentError::Cancelled))
    ));
    assert!(stream.next().await.is_none());
    task.abort();
}

#[tokio::test]
async fn pinned_selection_can_choose_another_catalog_model_on_same_connection() {
    let capture = Arc::new(Mutex::new(vec![]));
    let (endpoint, task) = server(fixture(capture.clone(), true)).await;
    let endpoint = format!("{endpoint}/v1");
    let mut connection = material("openai", &endpoint);
    connection.settings.model = "previous-default".into();
    let model = InferenceAdapter::openai_compatible(2)
        .create_connection_model(&selection("openai"), connection, CancellationToken::new())
        .await
        .unwrap();
    model
        .stream(request(), CancellationToken::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert_eq!(capture.lock().unwrap()[0].1["model"], "fixture");
    task.abort();
}

#[tokio::test]
async fn fragmented_stream_errors_do_not_reflect_remote_secrets() {
    let data = format!("data: {{\"error\":{{\"message\":\"{SECRET}\"}}}}\n\n");
    let (endpoint, task) = server(Router::new().route(
        "/chat/completions",
        post(move || {
            let data = data.clone();
            async move {
                Body::from_stream(futures::stream::iter(data.into_bytes().into_iter().map(
                    |byte| Ok::<_, std::convert::Infallible>(bytes::Bytes::from(vec![byte])),
                )))
            }
        }),
    ))
    .await;
    let model = huginn_runtime::model::OpenAiProvider::with_transport(
        &endpoint,
        "fixture".into(),
        Some(SECRET.into()),
        2,
        true,
    )
    .unwrap();
    let mut stream = model
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let error = stream.next().await.unwrap().unwrap_err();
    assert!(!format!("{error:?} {error}").contains(SECRET));
    assert!(stream.next().await.is_none());
    task.abort();
}

#[test]
fn builtin_provider_plugins_have_independent_identities_and_authentication() {
    use huginn_core::kernel::Plugin;
    use huginn_runtime::providers::{CustomProviderPlugin, OllamaCloudPlugin, OllamaLocalPlugin};
    let plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(CustomProviderPlugin { timeout_secs: 2 }),
        Box::new(OllamaLocalPlugin { timeout_secs: 2 }),
        Box::new(OllamaCloudPlugin { timeout_secs: 2 }),
    ];
    let ids: std::collections::BTreeSet<_> = plugins.iter().map(|p| p.manifest().id).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(
        InferenceAdapter::ollama(2).onboarding().authentication,
        Some(vec![AuthenticationMethod::None])
    );
    let cloud = InferenceAdapter::ollama_cloud(2).descriptor();
    assert_eq!(cloud.id, "ollama-cloud");
    assert_eq!(cloud.authentication, vec![AuthenticationMethod::ApiKey]);
    assert_eq!(
        InferenceAdapter::openai_compatible(2).descriptor().id,
        "openai"
    );
}

#[tokio::test]
async fn onboarding_defaults_and_cloud_destination_are_explicit() {
    let local = InferenceAdapter::ollama(2);
    assert_eq!(
        local.onboarding().default_endpoint.as_deref(),
        Some("http://127.0.0.1:11434")
    );
    let cloud = InferenceAdapter::ollama_cloud(2);
    assert_eq!(
        cloud.onboarding().default_endpoint.as_deref(),
        Some("https://ollama.com")
    );
    assert!(!cloud.onboarding().allow_endpoint_edit);
    assert!(cloud
        .validate_connection(&material("ollama-cloud", "https://example.com"))
        .is_err());
    assert!(cloud
        .validate_connection(&material("ollama-cloud", "http://127.0.0.1:11434"))
        .is_err());
    assert!(cloud
        .validate_connection(&material("ollama-cloud", "https://ollama.com"))
        .is_ok());
    let mut missing = material("ollama-cloud", "https://ollama.com");
    missing.secret = None;
    assert!(cloud.validate_connection(&missing).is_err());
    assert_eq!(
        InferenceAdapter::openai_compatible(2)
            .onboarding()
            .default_endpoint,
        None
    );
}

#[tokio::test]
async fn custom_without_model_catalog_uses_explicit_model_but_auth_failures_do_not() {
    for status in [
        StatusCode::NOT_FOUND,
        StatusCode::METHOD_NOT_ALLOWED,
        StatusCode::UNAUTHORIZED,
    ] {
        let capture = Arc::new(Mutex::new(vec![]));
        let (endpoint, task) = server(
            Router::new()
                .route("/v1/models", get(move || async move { status }))
                .route(
                    "/v1/chat/completions",
                    post({
                        let capture = capture.clone();
                        move || {
                            let capture = capture.clone();
                            async move {
                                capture.lock().unwrap().push((String::new(), Value::Null));
                                ([("content-type", "text/event-stream")], streaming())
                            }
                        }
                    }),
                ),
        )
        .await;
        let result = InferenceAdapter::openai_compatible(2)
            .create_connection_model(
                &selection("openai"),
                material("openai", &format!("{endpoint}/v1")),
                CancellationToken::new(),
            )
            .await;
        if status == StatusCode::UNAUTHORIZED {
            assert!(result.is_err());
        } else {
            let deltas = result
                .expect("explicit model must work without model discovery")
                .stream(request(), CancellationToken::new())
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await;
            assert!(deltas.iter().all(Result::is_ok));
            assert_eq!(capture.lock().unwrap().len(), 1);
        }
        task.abort();
    }
}

#[tokio::test]
async fn removing_one_core_provider_does_not_revoke_the_others() {
    use huginn_runtime::providers::{CustomProviderPlugin, OllamaCloudPlugin, OllamaLocalPlugin};
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::default()))
        .unwrap();
    supervisor
        .register(Box::new(OllamaLocalPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor
        .register(Box::new(OllamaCloudPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor
        .register(Box::new(CustomProviderPlugin { timeout_secs: 2 }))
        .unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&huginn_application::providers::catalog_id())
        .unwrap()
        .0
        .clone();
    let before = catalog.adapters();
    assert_eq!(before.len(), 3);
    supervisor
        .remove("builtin.inference.ollama-local")
        .await
        .unwrap();
    let after = catalog.adapters();
    assert_eq!(after.len(), 2);
    for (registration, _) in after {
        assert!(before.iter().any(|(old, _)| *old == registration));
    }
    let local = before.iter().find(|(r, _)| r.provider == "ollama").unwrap();
    assert!(catalog.onboarding(&local.0).is_err());
    supervisor.shutdown().await;
}

#[tokio::test]
async fn discovery_is_cancelled_when_its_plugin_is_removed() {
    use huginn_runtime::providers::CustomProviderPlugin;
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let (endpoint, task) = server(Router::new().route(
        "/v1/models",
        get(move || {
            let signal = signal.clone();
            async move {
                signal.notify_one();
                std::future::pending::<StatusCode>().await
            }
        }),
    ))
    .await;
    let mut supervisor = Supervisor::default();
    supervisor
        .register(Box::new(ProvidersPlugin::default()))
        .unwrap();
    supervisor
        .register(Box::new(CustomProviderPlugin { timeout_secs: 30 }))
        .unwrap();
    supervisor.start().await.unwrap();
    let catalog = supervisor
        .resolve::<ProviderCatalogService>(&huginn_application::providers::catalog_id())
        .unwrap()
        .0
        .clone();
    let registration = catalog.adapters()[0].0.clone();
    let caller = CancellationToken::new();
    let cancel = caller.clone();
    let discovery = tokio::spawn(async move {
        catalog
            .discover_models(
                &registration,
                &material("openai", &format!("{endpoint}/v1")),
                cancel,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    supervisor.remove("builtin.inference.custom").await.unwrap();
    let result = tokio::time::timeout(Duration::from_millis(300), discovery)
        .await
        .expect("revocation must stop discovery, not wait for network timeout")
        .unwrap();
    assert!(result.is_err());
    assert!(!caller.is_cancelled());
    supervisor.shutdown().await;
    task.abort();
}

// --- Transient inference transport classification ---------------------------------
//
// Inference has no host effect, so a transport failure that repeating the same request
// can plausibly fix must surface as `AgentError::Inference`: `is_retryable_inference()` is
// the only retry question the loop asks and `max_model_retries` bounds the answers. The
// permanent modes are pinned here as well, because a retry spent on them burns the budget
// without any chance of a different response.

const PARTIAL_TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
const PARTIAL_EVENT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}";

/// The catalog routes an adapter consults before a model becomes usable.
fn catalog(router: Router) -> Router {
    router
        .route(
            "/v1/models",
            get(|| async { Json(json!({"data":[{"id":"fixture"}]})) }),
        )
        .route(
            "/api/tags",
            get(|| async { Json(json!({"models":[{"name":"fixture"}]})) }),
        )
        .route(
            "/api/show",
            post(|| async { Json(json!({"capabilities":["completion","tools"]})) }),
        )
}

/// Builds the production chain: adapter -> capability gate -> transport.
async fn streaming_model(
    provider: &str,
    router: Router,
    timeout_secs: u64,
) -> (Arc<dyn ModelProvider>, tokio::task::JoinHandle<()>) {
    let (endpoint, task) = server(router).await;
    let endpoint = if provider == "openai" {
        format!("{endpoint}/v1")
    } else {
        endpoint
    };
    let adapter = if provider == "openai" {
        InferenceAdapter::openai_compatible(timeout_secs)
    } else {
        InferenceAdapter::ollama(timeout_secs)
    };
    let model = adapter
        .create_connection_model(
            &selection(provider),
            material(provider, &endpoint),
            CancellationToken::new(),
        )
        .await
        .expect("the adapter must build a model for the selected provider");
    (model, task)
}

/// The failure raised before any delta can arrive.
async fn request_error(model: &Arc<dyn ModelProvider>) -> AgentError {
    match model.stream(request(), CancellationToken::new()).await {
        Ok(_) => panic!("the request must fail before any delta"),
        Err(error) => error,
    }
}

/// The failure raised inside the stream, after the response headers arrived.
async fn stream_error(model: &Arc<dyn ModelProvider>) -> AgentError {
    let mut stream = model
        .stream(request(), CancellationToken::new())
        .await
        .expect("the response headers must arrive before the failure under test");
    while let Some(item) = stream.next().await {
        if let Err(error) = item {
            return error;
        }
    }
    panic!("the stream must fail instead of ending cleanly");
}

fn assert_transient(error: &AgentError, mode: &str) {
    assert!(
        matches!(error, AgentError::Inference(_)),
        "{mode} must be a transient inference failure, got {error:?}"
    );
    assert!(error.is_retryable_inference(), "{mode} must be retryable");
}

fn assert_permanent(error: &AgentError, mode: &str) {
    assert!(
        matches!(error, AgentError::Model(_)),
        "{mode} must stay a permanent model failure, got {error:?}"
    );
    assert!(
        !error.is_retryable_inference(),
        "{mode} must never be retryable"
    );
}

#[tokio::test]
async fn server_errors_are_retryable_inference() {
    for provider in ["openai", "ollama"] {
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let router = catalog(Router::new())
                .route("/v1/chat/completions", post(move || async move { status }));
            let (model, task) = streaming_model(provider, router, 2).await;
            assert_transient(
                &request_error(&model).await,
                &format!("{provider} HTTP {status}"),
            );
            task.abort();
        }
    }
}

#[tokio::test]
async fn client_errors_stay_permanent() {
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::UNAUTHORIZED,
        StatusCode::NOT_FOUND,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let router = catalog(Router::new())
            .route("/v1/chat/completions", post(move || async move { status }));
        let (model, task) = streaming_model("openai", router, 2).await;
        assert_permanent(&request_error(&model).await, &format!("HTTP {status}"));
        task.abort();
    }
}

#[tokio::test]
async fn structured_context_overflow_is_typed_and_redacted_for_both_adapters() {
    for provider in ["openai", "ollama"] {
        let router = catalog(Router::new()).route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "code": "context_length_exceeded",
                            "message": format!("private provider detail {SECRET}")
                        }
                    })),
                )
            }),
        );
        let (model, task) = streaming_model(provider, router, 2).await;
        let error = request_error(&model).await;
        assert!(
            error.to_string().contains("context window"),
            "{provider} overflow must be recognizable: {error}"
        );
        assert!(
            !error.to_string().contains(SECRET),
            "{provider} error must not expose the response body"
        );
        assert!(!error.is_retryable_inference());
        task.abort();
    }
}

#[tokio::test]
async fn structured_sse_context_overflow_is_typed_without_exposing_provider_details() {
    for provider in ["openai", "ollama"] {
        let payload = json!({
            "error": {
                "type": "context_length_exceeded",
                "message": format!("private provider detail {SECRET}")
            }
        });
        let body = format!("data: {payload}\n\n");
        let router = catalog(Router::new()).route(
            "/v1/chat/completions",
            post(move || {
                let body = body.clone();
                async move { ([("content-type", "text/event-stream")], body) }
            }),
        );
        let (model, task) = streaming_model(provider, router, 2).await;
        let error = stream_error(&model).await;
        assert!(
            error.to_string().contains("context window"),
            "{provider} SSE overflow must be recognizable: {error}"
        );
        assert!(!error.to_string().contains(SECRET));
        assert!(!error.is_retryable_inference());
        task.abort();
    }
}

#[tokio::test]
async fn unrecognized_error_codes_and_oversized_bodies_stay_permanent() {
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_api_key",
                        "message": "context_length_exceeded"
                    }
                })),
            )
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    let error = request_error(&model).await;
    assert_permanent(&error, "an unrecognized structured error");
    assert!(!error.to_string().contains("context window"));
    task.abort();

    let body = format!(
        "{{\"error\":{{\"message\":\"{}\",\"code\":\"context_length_exceeded\"}}}}",
        "x".repeat(32 * 1024)
    );
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(move || {
            let body = body.clone();
            async move { (StatusCode::BAD_REQUEST, body) }
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    let error = request_error(&model).await;
    assert_permanent(&error, "an oversized error body");
    assert!(!error.to_string().contains("context window"));
    task.abort();
}

#[tokio::test]
async fn header_timeout_is_retryable_inference() {
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            ""
        }),
    );
    let (model, task) = streaming_model("openai", router, 1).await;
    assert_transient(&request_error(&model).await, "an unanswered request");
    task.abort();
}

#[tokio::test]
async fn refused_connection_is_retryable_inference() {
    let router = catalog(Router::new()).route("/v1/chat/completions", post(|| async { "" }));
    let (model, task) = streaming_model("openai", router, 2).await;
    // Aborting and awaiting the serve task drops the listener, so the next connect is
    // refused instead of racing a socket that is still open.
    task.abort();
    let _ = task.await;
    assert_transient(&request_error(&model).await, "a refused connection");
}

#[tokio::test]
async fn incomplete_body_without_finish_marker_is_retryable_inference() {
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                Body::from(PARTIAL_TEXT),
            )
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    assert_transient(
        &stream_error(&model).await,
        "a clean end without a finish marker",
    );
    task.abort();
}

#[tokio::test]
async fn truncated_sse_event_is_retryable_inference() {
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                Body::from(PARTIAL_EVENT),
            )
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    assert_transient(&stream_error(&model).await, "a truncated SSE event");
    task.abort();
}

#[tokio::test]
async fn reset_body_stream_is_retryable_inference() {
    // The reset is released only after the test has read the first delta, so headers and
    // part of the body are known to have arrived: the failure is a body failure.
    let released = Arc::new(tokio::sync::Notify::new());
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post({
            let released = released.clone();
            move || {
                let released = released.clone();
                async move {
                    let first = futures::stream::once(async {
                        Ok::<_, std::io::Error>(bytes::Bytes::from(PARTIAL_TEXT))
                    });
                    let reset = futures::stream::once(async move {
                        released.notified().await;
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "connection reset by peer",
                        ))
                    });
                    (
                        [("content-type", "text/event-stream")],
                        Body::from_stream(futures::StreamExt::chain(first, reset)),
                    )
                }
            }
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    let mut stream = model
        .stream(request(), CancellationToken::new())
        .await
        .expect("the response headers must arrive before the failure under test");
    assert!(
        matches!(stream.next().await, Some(Ok(ModelDelta::Text(text))) if text == "partial"),
        "the first delta must arrive before the reset"
    );
    released.notify_one();
    match stream.next().await {
        Some(Err(error)) => assert_transient(&error, "a reset body stream"),
        other => panic!("the stream must fail with the reset, got {other:?}"),
    }
    task.abort();
}

#[tokio::test]
async fn unsupported_finish_reason_stays_permanent() {
    let body =
        "data: {\"choices\":[{\"delta\":{\"content\":\"cut\"},\"finish_reason\":\"length\"}]}\n\n";
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(move || async move { ([("content-type", "text/event-stream")], Body::from(body)) }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    assert_permanent(&stream_error(&model).await, "an unsupported finish reason");
    task.abort();
}

#[tokio::test]
async fn malformed_stream_json_stays_permanent() {
    let router = catalog(Router::new()).route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                Body::from("data: not json\n\n"),
            )
        }),
    );
    let (model, task) = streaming_model("openai", router, 2).await;
    assert_permanent(&stream_error(&model).await, "a malformed SSE payload");
    task.abort();
}

#[tokio::test]
async fn configuration_errors_are_never_retryable() {
    let error = huginn_runtime::model::OpenAiProvider::with_transport(
        "http://example.com",
        "fixture".into(),
        None,
        2,
        false,
    )
    .err()
    .expect("plain HTTP to a public host must be refused");
    assert!(matches!(error, AgentError::Configuration(_)));
    assert!(!error.is_retryable_inference());
}

#[tokio::test]
async fn cancellation_is_never_retryable() {
    let router = catalog(Router::new()).route("/v1/chat/completions", post(|| async { "" }));
    let (model, task) = streaming_model("openai", router, 2).await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = match model.stream(request(), cancel).await {
        Ok(_) => panic!("a cancelled request must not proceed"),
        Err(error) => error,
    };
    assert!(matches!(error, AgentError::Cancelled));
    assert!(!error.is_retryable_inference());
    task.abort();
}
