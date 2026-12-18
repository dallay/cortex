use std::sync::Arc;
use std::time::Duration;

use futures::{stream, StreamExt};
use laravel::config::Env;
use laravel::http::{IntoResponse, Json, Request, Response, Streamed};
use laravel::routing::{Params, Router};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

struct MockProvider {
    stream: Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
}

#[derive(RustEmbed)]
#[folder = "public/build"]
struct DashboardAssets;

const SLOW_READER_CHUNKS: usize = 32;
const SLOW_READER_CHUNK_BYTES: usize = 1024 * 1024;

impl MockProvider {
    fn new(stream: Option<mpsc::Receiver<Vec<u8>>>) -> Self {
        Self {
            stream: Mutex::new(stream),
        }
    }
}

#[derive(Deserialize, laravel::validation::Validate)]
struct ChatRequest {
    #[serde(default)]
    stream: bool,
}

fn test_application(provider: Arc<MockProvider>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(Env::from_iter([("APP_DEBUG", "true")]))
        .with_routing(move |routing, _| {
            let provider = Arc::clone(&provider);
            routing.routes(move |route: &mut Router| {
                route.get("/health", || async { Json(json!({"status": "ok"})) });

                let provider = Arc::clone(&provider);
                route.post("/v1/chat/completions", move |request: Request| {
                    let provider = Arc::clone(&provider);
                    async move {
                        let input: ChatRequest = request.json()?;
                        if !input.stream {
                            return Ok::<Response, laravel::Error>(
                                Json(json!({
                                    "choices": [{
                                        "message": {"content": "mock reply"},
                                        "finish_reason": "stop"
                                    }]
                                }))
                                .into_response(),
                            );
                        }

                        let mut upstream =
                            provider.stream.lock().await.take().ok_or_else(|| {
                                laravel::abort_with(502, "mock stream unavailable")
                            })?;
                        let first_chunk = timeout(Duration::from_millis(250), upstream.recv())
                            .await
                            .map_err(|_| {
                                laravel::abort_with(504, "mock provider first event timed out")
                            })?
                            .ok_or_else(|| {
                                laravel::abort_with(502, "mock provider stream ended")
                            })?;
                        let chunks = stream::unfold(upstream, |mut receiver| async move {
                            receiver.recv().await.map(|chunk| (chunk, receiver))
                        });
                        Ok(
                            Streamed::new(stream::once(async move { first_chunk }).chain(chunks))
                                .content_type("text/event-stream")
                                .into_response(),
                        )
                    }
                });
            });
        })
        .create()
}

fn slow_reader_application(progress: mpsc::UnboundedSender<usize>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(Env::from_iter([("APP_DEBUG", "true")]))
        .with_routing(move |routing, _| {
            let progress = progress.clone();
            routing.routes(move |route: &mut Router| {
                let progress = progress.clone();
                route.get("/stream", move || {
                    let progress = progress.clone();
                    async move {
                        Ok::<Response, laravel::Error>(
                            Streamed::channel(move |sender| async move {
                                for index in 0..SLOW_READER_CHUNKS {
                                    sender
                                        .send(vec![index as u8; SLOW_READER_CHUNK_BYTES])
                                        .await?;
                                    let _ = progress.send(index + 1);
                                }
                                Ok(())
                            })
                            .into_response(),
                        )
                    }
                });
            });
        })
        .create()
}

fn failing_stream_application(release_failure: oneshot::Receiver<()>) -> laravel::Application {
    let release_failure = Arc::new(Mutex::new(Some(release_failure)));
    laravel::Application::configure()
        .replace_env(Env::from_iter([("APP_DEBUG", "true")]))
        .with_routing(move |routing, _| {
            let release_failure = Arc::clone(&release_failure);
            routing.routes(move |route: &mut Router| {
                let release_failure = Arc::clone(&release_failure);
                route.post("/v1/chat/completions", move || {
                    let release_failure = Arc::clone(&release_failure);
                    async move {
                        let release_failure = release_failure
                            .lock()
                            .await
                            .take()
                            .expect("failing stream route is requested once");
                        Ok::<Response, laravel::Error>(
                            Streamed::channel(|sender| async move {
                                sender.send(b"data: first\n\n".to_vec()).await?;
                                let _ = release_failure.await;
                                Err(laravel::abort_with(
                                    502,
                                    "mock provider failed after first event",
                                ))
                            })
                            .content_type("text/event-stream")
                            .into_response(),
                        )
                    }
                });
            });
        })
        .create()
}

fn dashboard_application() -> laravel::Application {
    laravel::Application::configure()
        .replace_env(Env::from_iter([("APP_DEBUG", "true")]))
        .with_routing(|routing, _| {
            routing.routes(|route: &mut Router| {
                route.get("/dashboard", || async {
                    serve_dashboard_asset("index.html")
                });
                route.get("/dashboard/{*path}", || async {
                    serve_dashboard_asset("index.html")
                });
                route.get(
                    "/assets/{*path}",
                    |Params(path): Params<String>| async move {
                        serve_dashboard_asset(&format!("assets/{path}"))
                    },
                );
            });
        })
        .create()
}

fn serve_dashboard_asset(path: &str) -> Response {
    match DashboardAssets::get(path) {
        Some(asset) => (
            laravel::axum::http::StatusCode::OK,
            [(
                laravel::axum::http::header::CONTENT_TYPE,
                mime_guess::from_path(path).first_or_octet_stream().as_ref(),
            )],
            bytes::Bytes::copy_from_slice(&asset.data),
        )
            .into_response(),
        None => (laravel::axum::http::StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}

async fn start_server(
    application: laravel::Application,
) -> (String, JoinHandle<Result<(), std::io::Error>>) {
    application.boot().await.expect("Laravel application boots");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener binds to loopback");
    let address = listener.local_addr().expect("listener has an address");
    let router = application.into_router();
    let server = tokio::spawn(async move { laravel::axum::serve(listener, router).await });
    (format!("http://{address}"), server)
}

async fn start_server_with_shutdown(
    application: laravel::Application,
) -> (
    String,
    JoinHandle<Result<(), std::io::Error>>,
    oneshot::Sender<()>,
) {
    application.boot().await.expect("Laravel application boots");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener binds to loopback");
    let address = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        laravel::axum::serve(listener, application.into_router())
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await
    });
    (format!("http://{address}"), server, shutdown_tx)
}

async fn verify_dashboard_from_current_directory() {
    assert!(DashboardAssets::iter().count() > 1);
    let (base_url, server) = start_server(dashboard_application()).await;
    let client = reqwest::Client::new();
    let deep_link = client
        .get(format!("{base_url}/dashboard/providers/details"))
        .header("host", "localhost")
        .send()
        .await
        .expect("dashboard deep link reaches Laravel over TCP");
    assert_eq!(deep_link.status(), reqwest::StatusCode::OK);
    assert!(deep_link
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html")));
    assert_eq!(
        deep_link.bytes().await.unwrap().as_ref(),
        &DashboardAssets::get("index.html").unwrap().data[..]
    );

    let script_path = DashboardAssets::iter()
        .find(|path| path.starts_with("assets/") && path.ends_with(".js"))
        .expect("dashboard build embeds a JavaScript asset");
    let script = client
        .get(format!("{base_url}/{script_path}"))
        .header("host", "localhost")
        .send()
        .await
        .expect("dashboard asset reaches Laravel over TCP");
    assert_eq!(script.status(), reqwest::StatusCode::OK);
    assert!(!script.bytes().await.unwrap().is_empty());

    let unknown_api = client
        .get(format!("{base_url}/v1/unknown"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unknown API request reaches Laravel over TCP");
    assert_eq!(unknown_api.status(), reqwest::StatusCode::NOT_FOUND);
    assert_ne!(
        unknown_api.bytes().await.unwrap().as_ref(),
        &DashboardAssets::get("index.html").unwrap().data[..]
    );

    server.abort();
    let _ = server.await;
}

async fn read_through(response: &mut reqwest::Response, delimiter: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    timeout(Duration::from_secs(2), async {
        while !body.ends_with(delimiter) {
            let chunk = response
                .chunk()
                .await
                .expect("stream read succeeds")
                .expect("stream remains open until the expected delimiter");
            body.extend_from_slice(&chunk);
        }
    })
    .await
    .expect("streamed data arrives before timeout");
    body
}

#[tokio::test]
async fn dashboard_is_embedded_and_served_from_empty_working_directory() {
    const CHILD_ENV: &str = "ROOK_LARAVEL_DASHBOARD_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        verify_dashboard_from_current_directory().await;
        return;
    }

    let empty_working_directory = tempfile::tempdir().expect("temporary directory is created");
    assert_eq!(
        std::fs::read_dir(empty_working_directory.path())
            .unwrap()
            .count(),
        0
    );
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "dashboard_is_embedded_and_served_from_empty_working_directory",
            "--nocapture",
        ])
        .current_dir(empty_working_directory.path())
        .env(CHILD_ENV, "1")
        .output()
        .await
        .expect("test binary starts from the empty directory");

    assert!(
        output.status.success(),
        "child test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn graceful_shutdown_waits_for_active_stream_and_then_stops_accepting() {
    let (provider_tx, provider_rx) = mpsc::channel(2);
    let (provider_ready_tx, provider_ready_rx) = oneshot::channel();
    let (release_provider_tx, release_provider_rx) = oneshot::channel();
    let provider_task = tokio::spawn(async move {
        provider_tx.send(b"data: first\n\n".to_vec()).await.unwrap();
        let _ = provider_ready_tx.send(());
        release_provider_rx.await.unwrap();
        provider_tx
            .send(b"data: [DONE]\n\n".to_vec())
            .await
            .unwrap();
    });
    let provider = Arc::new(MockProvider::new(Some(provider_rx)));
    let (base_url, mut server, shutdown_tx) =
        start_server_with_shutdown(test_application(provider)).await;
    let client = reqwest::Client::new();
    let mut response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    timeout(Duration::from_secs(2), provider_ready_rx)
        .await
        .expect("provider starts the stream")
        .unwrap();
    assert_eq!(
        read_through(&mut response, b"\n\n").await,
        b"data: first\n\n"
    );

    shutdown_tx
        .send(())
        .expect("server accepts shutdown signal");
    assert!(timeout(Duration::from_millis(100), &mut server)
        .await
        .is_err());

    release_provider_tx
        .send(())
        .expect("test releases provider after graceful shutdown starts");
    assert_eq!(
        read_through(&mut response, b"\n\n").await,
        b"data: [DONE]\n\n"
    );
    assert!(timeout(Duration::from_secs(2), response.chunk())
        .await
        .expect("stream finishes after the final event")
        .unwrap()
        .is_none());
    provider_task.await.unwrap();
    timeout(Duration::from_secs(2), &mut server)
        .await
        .expect("server drains the active response")
        .expect("server task joins")
        .expect("graceful shutdown succeeds");
    assert!(client
        .get(format!("{base_url}/health"))
        .header("host", "localhost")
        .send()
        .await
        .is_err());
}

#[tokio::test]
async fn laravel_health_and_chat_json_are_available_over_tcp() {
    let (base_url, server) =
        start_server(test_application(Arc::new(MockProvider::new(None)))).await;
    let client = reqwest::Client::new();

    let health = client
        .get(format!("{base_url}/health"))
        .header("host", "localhost")
        .send()
        .await
        .expect("health request reaches Laravel over TCP");
    let health_status = health.status();
    let health_body = health.text().await.unwrap();
    assert_eq!(health_status, reqwest::StatusCode::OK, "{health_body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&health_body).unwrap(),
        json!({"status": "ok"})
    );

    let completion = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": false}))
        .send()
        .await
        .expect("chat request reaches Laravel over TCP");
    assert_eq!(completion.status(), reqwest::StatusCode::OK);
    assert_eq!(
        completion.json::<serde_json::Value>().await.unwrap()["choices"][0]["message"]["content"],
        "mock reply"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn unavailable_stream_provider_fails_before_sse_headers_are_sent() {
    let (base_url, server) =
        start_server(test_application(Arc::new(MockProvider::new(None)))).await;
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");

    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert!(!response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream")));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn provider_first_event_timeout_returns_gateway_timeout_before_sse_headers() {
    let (provider_tx, provider_rx) = mpsc::channel(1);
    let provider = Arc::new(MockProvider::new(Some(provider_rx)));
    let (base_url, server) = start_server(test_application(provider)).await;
    let response = reqwest::Client::new()
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    timeout(Duration::from_secs(2), provider_tx.closed())
        .await
        .expect("timeout releases the upstream receiver");

    drop(response);
    server.abort();
    let _ = server.await;

    assert_eq!(status, reqwest::StatusCode::GATEWAY_TIMEOUT);
    assert!(!content_type.starts_with("text/event-stream"));
}

#[tokio::test]
async fn stream_failure_after_partial_output_is_reported_to_tcp_client() {
    let (release_failure_tx, release_failure_rx) = oneshot::channel();
    let (base_url, server) = start_server(failing_stream_application(release_failure_rx)).await;
    let mut response = reqwest::Client::new()
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        timeout(Duration::from_secs(2), response.chunk())
            .await
            .expect("first event arrives")
            .expect("first event is delivered"),
        Some(bytes::Bytes::from_static(b"data: first\n\n"))
    );
    release_failure_tx
        .send(())
        .expect("test releases provider after reading first event");
    assert!(timeout(Duration::from_secs(2), response.chunk())
        .await
        .expect("stream failure is reported promptly")
        .is_err());

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn streamed_chat_preserves_malformed_sse_frames_verbatim() {
    let (provider_tx, provider_rx) = mpsc::channel(1);
    let malformed_frame = b"data: {invalid-json}\n\n".to_vec();
    provider_tx.send(malformed_frame.clone()).await.unwrap();
    drop(provider_tx);

    let provider = Arc::new(MockProvider::new(Some(provider_rx)));
    let (base_url, server) = start_server(test_application(provider)).await;
    let response = reqwest::Client::new()
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        malformed_frame.as_slice()
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn streamed_channel_applies_backpressure_when_its_bounded_buffer_is_full() {
    let (attempted_tx, mut attempted_rx) = mpsc::unbounded_channel();
    let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
    let streamed = Streamed::channel(move |sender| async move {
        for index in 0u8..17 {
            attempted_tx.send(index).unwrap();
            sender.send(vec![index]).await?;
            sent_tx.send(index).unwrap();
        }
        Ok(())
    });
    let mut body = streamed
        .into_response()
        .into_http()
        .into_body()
        .into_data_stream();

    for index in 0u8..16 {
        assert_eq!(
            timeout(Duration::from_secs(2), attempted_rx.recv())
                .await
                .expect("producer attempts each chunk")
                .expect("producer remains active"),
            index
        );
        assert_eq!(
            timeout(Duration::from_secs(2), sent_rx.recv())
                .await
                .expect("bounded buffer accepts up to sixteen chunks")
                .expect("producer sends each buffered chunk"),
            index
        );
    }

    assert_eq!(
        timeout(Duration::from_secs(2), attempted_rx.recv())
            .await
            .expect("producer reaches the seventeenth chunk")
            .expect("producer remains active"),
        16
    );
    assert!(sent_rx.try_recv().is_err());
    assert_eq!(
        body.next()
            .await
            .expect("response contains the first chunk")
            .expect("response stream remains valid"),
        vec![0]
    );
    assert_eq!(
        timeout(Duration::from_secs(2), sent_rx.recv())
            .await
            .expect("reading frees buffer capacity")
            .expect("producer sends the waiting chunk"),
        16
    );
}

#[tokio::test]
async fn streamed_channel_backpressures_slow_tcp_reader_until_response_is_consumed() {
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let (base_url, server) = start_server(slow_reader_application(progress_tx)).await;
    let mut response = reqwest::Client::new()
        .get(format!("{base_url}/stream"))
        .header("host", "localhost")
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");
    assert_eq!(response.status(), reqwest::StatusCode::OK);

    let mut sent_chunks = timeout(Duration::from_secs(2), progress_rx.recv())
        .await
        .expect("stream producer starts")
        .expect("stream producer remains active");
    loop {
        match timeout(Duration::from_secs(2), progress_rx.recv()).await {
            Ok(Some(count)) => {
                sent_chunks = count;
                if sent_chunks == SLOW_READER_CHUNKS {
                    break;
                }
            }
            Ok(None) => panic!("stream producer finishes before the client reads"),
            Err(_) => break,
        }
    }
    assert!(
        sent_chunks < SLOW_READER_CHUNKS,
        "producer sent all chunks while the TCP client was not reading"
    );

    let total_body_bytes = timeout(Duration::from_secs(30), async {
        let mut total = 0;
        while let Some(chunk) = response.chunk().await? {
            total += chunk.len();
        }
        Ok::<usize, reqwest::Error>(total)
    })
    .await
    .expect("response drains after the client starts reading")
    .expect("stream body remains valid");
    assert_eq!(
        total_body_bytes,
        SLOW_READER_CHUNKS * SLOW_READER_CHUNK_BYTES
    );
    while sent_chunks < SLOW_READER_CHUNKS {
        sent_chunks = timeout(Duration::from_secs(2), progress_rx.recv())
            .await
            .expect("producer resumes as the client reads")
            .expect("producer remains active until all chunks are sent");
    }

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn streamed_chat_reaches_tcp_client_before_the_mock_provider_is_released() {
    let (provider_tx, provider_rx) = mpsc::channel(8);
    let (provider_ready_tx, provider_ready_rx) = oneshot::channel();
    let (release_provider_tx, release_provider_rx) = oneshot::channel();
    let provider_task = tokio::spawn(async move {
        for chunk in [
            &b"data: {\"choices\":[{\"delta\":{\"content\":\"caf"[..],
            &b"\xc3"[..],
            &b"\xa9\"}}]}\n"[..],
            &b"\n"[..],
        ] {
            provider_tx.send(chunk.to_vec()).await.unwrap();
        }
        let _ = provider_ready_tx.send(());
        release_provider_rx.await.unwrap();
        provider_tx
            .send(b"data: [DONE]\n\n".to_vec())
            .await
            .unwrap();
    });

    let provider = Arc::new(MockProvider::new(Some(provider_rx)));
    let (base_url, server) = start_server(test_application(provider)).await;
    let client = reqwest::Client::new();
    let mut response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");

    if response.status() != reqwest::StatusCode::OK {
        let status = response.status();
        let body = response.text().await.unwrap();
        panic!("expected stream status 200, got {status}: {body}");
    }
    assert!(response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream")));
    assert_eq!(response.headers().get("x-accel-buffering").unwrap(), "no");
    timeout(Duration::from_secs(2), provider_ready_rx)
        .await
        .expect("mock provider emits its first event")
        .unwrap();

    let first_event = read_through(&mut response, b"\n\n").await;
    assert_eq!(
        first_event,
        b"data: {\"choices\":[{\"delta\":{\"content\":\"caf\xc3\xa9\"}}]}\n\n"
    );
    release_provider_tx
        .send(())
        .expect("test releases provider only after receiving the event");
    assert_eq!(
        read_through(&mut response, b"\n\n").await,
        b"data: [DONE]\n\n"
    );
    provider_task.await.unwrap();

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn disconnecting_the_tcp_client_cancels_the_stream_producer() {
    let (provider_tx, provider_rx) = mpsc::channel(1);
    let (provider_ready_tx, provider_ready_rx) = oneshot::channel();
    let (provider_cancelled_tx, provider_cancelled_rx) = oneshot::channel();
    let provider_task = tokio::spawn(async move {
        provider_tx.send(b"data: first\n\n".to_vec()).await.unwrap();
        let _ = provider_ready_tx.send(());
        provider_tx.closed().await;
        let _ = provider_cancelled_tx.send(());
    });

    let provider = Arc::new(MockProvider::new(Some(provider_rx)));
    let (base_url, server) = start_server(test_application(provider)).await;
    let client = reqwest::Client::new();
    let mut response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("host", "localhost")
        .json(&json!({"model": "synthetic", "stream": true}))
        .send()
        .await
        .expect("stream request reaches Laravel over TCP");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    timeout(Duration::from_secs(2), provider_ready_rx)
        .await
        .expect("mock provider starts")
        .unwrap();
    let first_event = read_through(&mut response, b"\n\n").await;
    assert_eq!(first_event, b"data: first\n\n");

    drop(response);
    timeout(Duration::from_secs(2), provider_cancelled_rx)
        .await
        .expect("disconnect cancels the provider stream")
        .unwrap();
    provider_task.await.unwrap();

    server.abort();
    let _ = server.await;
}
