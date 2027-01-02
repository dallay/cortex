//! HTTP retries of the OpenAI, Anthropic and gateway adapters (user decision
//! Q-1: like the upstream SDKs, `max_retries = 3` by default).

use std::time::{Duration, Instant};

use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{ChatMessage, CompletionOptions, LlmProvider};
use muninn_core::ports::Embedder;
use muninn_core::MemoryError;
use muninn_providers::anthropic::AnthropicChat;
use muninn_providers::embeddings::OpenAiEmbedder;
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use muninn_providers::llm::OpenAiChat;
use muninn_providers::provider_http::RetryPolicy;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Three retries with millisecond delays, so tests stay fast.
const FAST: RetryPolicy = RetryPolicy {
    max_retries: 3,
    base_delay: Duration::from_millis(1),
    max_delay: Duration::from_millis(2),
};

fn openai_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "model": "gpt-4o-mini",
        "choices": [{"message": {"content": "ok"}}]
    }))
}

/// A server answering the first requests with `failures`, in order, and
/// every later one with `success`.
async fn failing_then(failures: Vec<ResponseTemplate>, success: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    for failure in failures {
        // Among equal priorities the first mounted mock with budget left
        // answers, so the failures are served in the listed order.
        Mock::given(method("POST"))
            .respond_with(failure)
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .respond_with(success)
        .with_priority(2)
        .mount(&server)
        .await;
    server
}

async fn request_count(server: &MockServer) -> usize {
    server.received_requests().await.expect("recording").len()
}

fn openai(server: &MockServer, policy: RetryPolicy) -> OpenAiChat {
    OpenAiChat::new(server.uri(), None, "gpt-4o-mini")
        .expect("client")
        .with_retry_policy(policy)
}

async fn openai_chat(server: &MockServer, policy: RetryPolicy) -> Result<String, MemoryError> {
    openai(server, policy)
        .complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
}

#[test]
fn default_policy_matches_the_sdks() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.max_retries, 3);
    assert_eq!(policy.base_delay, Duration::from_millis(500));
    assert_eq!(policy.max_delay, Duration::from_secs(8));
    assert_eq!(RetryPolicy::none().max_retries, 0);
}

#[tokio::test]
async fn retries_rate_limit_then_succeeds() {
    let server = failing_then(vec![ResponseTemplate::new(429)], openai_ok()).await;
    assert_eq!(openai_chat(&server, FAST).await.expect("retried"), "ok");
    assert_eq!(request_count(&server).await, 2);

    let server = failing_then(
        vec![ResponseTemplate::new(429)],
        ResponseTemplate::new(200).set_body_json(json!({
            "model": "claude-x",
            "content": [{"type": "text", "text": "ok"}]
        })),
    )
    .await;
    let reply = AnthropicChat::with_base_url(server.uri(), "key", "claude-x")
        .expect("client")
        .with_retry_policy(FAST)
        .complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("retried");
    assert_eq!(reply, "ok");
    assert_eq!(request_count(&server).await, 2);

    let server = failing_then(
        vec![ResponseTemplate::new(429)],
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [1.0, 0.0]}]
        })),
    )
    .await;
    let vector = OpenAiEmbedder::new(server.uri(), None, "m", 2)
        .expect("embedder")
        .with_retry_policy(FAST)
        .embed("x")
        .await
        .expect("retried");
    assert_eq!(vector, vec![1.0, 0.0]);
    assert_eq!(request_count(&server).await, 2);
}

#[tokio::test]
async fn retries_a_truncated_success_response_body() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let mut attempts = 0;
        while attempts < 2 {
            let accepted =
                tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
            let Ok(Ok((mut stream, _))) = accepted else {
                break;
            };
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await;
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{",
                )
                .await
                .expect("send truncated body");
            attempts += 1;
        }
        attempts
    });

    let error = OpenAiChat::new(format!("http://{address}"), None, "gpt-4o-mini")
        .expect("client")
        .with_timeout(Duration::from_millis(50))
        .with_retry_policy(RetryPolicy {
            max_retries: 1,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
        })
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("truncated response is not valid JSON");
    assert_eq!(
        error.provider_kind(),
        Some(&ProviderErrorKind::Service),
        "{error}"
    );
    assert_eq!(server.await.expect("server"), 2);
}

#[tokio::test]
async fn retries_and_classifies_a_response_body_timeout() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let mut handlers = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(1), listener.accept())
                .await
                .expect("request timeout")
                .expect("accept");
            handlers.push(tokio::spawn(async move {
                let mut request = [0; 1024];
                let _ = stream.read(&mut request).await;
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .expect("send headers");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }));
        }
        for handler in handlers {
            handler.await.expect("response handler");
        }
    });

    let error = OpenAiChat::new(format!("http://{address}"), None, "gpt-4o-mini")
        .expect("client")
        .with_timeout(Duration::from_millis(25))
        .with_retry_policy(RetryPolicy {
            max_retries: 1,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
        })
        .chat(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("body read timed out");
    assert_eq!(
        error.provider_kind(),
        Some(&ProviderErrorKind::Timeout),
        "{error}"
    );
    server.await.expect("server");
}

#[tokio::test]
async fn retry_after_header_sets_the_delay() {
    let server = failing_then(
        vec![ResponseTemplate::new(429).insert_header("retry-after", "0.3")],
        openai_ok(),
    )
    .await;
    let started = Instant::now();
    openai_chat(&server, FAST).await.expect("retried");
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "waited {:?}",
        started.elapsed()
    );
    assert_eq!(request_count(&server).await, 2);

    // A Retry-After above 60 seconds is ignored in favor of the backoff.
    let server = failing_then(
        vec![ResponseTemplate::new(503).insert_header("retry-after", "120")],
        openai_ok(),
    )
    .await;
    let started = Instant::now();
    openai_chat(&server, FAST).await.expect("retried");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn retries_5xx_and_timeouts() {
    let server = failing_then(
        vec![
            ResponseTemplate::new(500),
            ResponseTemplate::new(503),
            ResponseTemplate::new(529),
        ],
        openai_ok(),
    )
    .await;
    openai_chat(&server, FAST).await.expect("retried");
    assert_eq!(request_count(&server).await, 4);

    let server = failing_then(
        vec![openai_ok().set_delay(Duration::from_secs(2))],
        openai_ok(),
    )
    .await;
    openai(&server, FAST)
        .with_timeout(Duration::from_millis(100))
        .complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("the timed-out attempt is retried");
    assert_eq!(request_count(&server).await, 2);

    // The gateway retries a 500 even though LiteLLM's table leaves it
    // unclassified.
    let server = failing_then(vec![ResponseTemplate::new(500)], openai_ok()).await;
    let options = ProviderOptions {
        api_base: Some(server.uri()),
        max_retries: Some(1),
        ..ProviderOptions::default()
    };
    let Resolved::Llm(gateway) =
        from_provider("groq/llama-3.1-8b", ProviderKind::Llm, false, options)
            .await
            .expect("gateway")
    else {
        panic!("an LLM provider");
    };
    gateway
        .complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect("retried");
    assert_eq!(request_count(&server).await, 2);
}

#[tokio::test]
async fn auth_and_invalid_request_are_not_retried() {
    for status in [400, 401, 403, 404, 422] {
        let server = failing_then(vec![ResponseTemplate::new(status)], openai_ok()).await;
        openai_chat(&server, FAST).await.expect_err("not retried");
        assert_eq!(request_count(&server).await, 1, "HTTP {status}");
    }
    // A successful status with a broken body is not retried either.
    let server = failing_then(
        vec![ResponseTemplate::new(200).set_body_string("not json")],
        openai_ok(),
    )
    .await;
    openai_chat(&server, FAST).await.expect_err("not retried");
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test]
async fn max_retries_zero_makes_one_attempt() {
    let server = failing_then(vec![ResponseTemplate::new(503)], openai_ok()).await;
    let error = openai_chat(
        &server,
        RetryPolicy {
            max_retries: 0,
            ..FAST
        },
    )
    .await
    .expect_err("no retry");
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Service));
    assert_eq!(request_count(&server).await, 1);

    // The factory option reaches the adapter.
    let server = failing_then(vec![ResponseTemplate::new(503)], openai_ok()).await;
    let options = ProviderOptions {
        api_base: Some(server.uri()),
        max_retries: Some(0),
        ..ProviderOptions::default()
    };
    let Resolved::Llm(chat) = from_provider("gpt-4o-mini", ProviderKind::Llm, false, options)
        .await
        .expect("openai")
    else {
        panic!("an LLM provider");
    };
    chat.complete(&[ChatMessage::user("hi")], &CompletionOptions::default())
        .await
        .expect_err("no retry");
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test]
async fn gives_up_after_max_retries_with_the_last_error() {
    let server = failing_then(
        vec![
            ResponseTemplate::new(429),
            ResponseTemplate::new(500),
            ResponseTemplate::new(503),
        ],
        openai_ok(),
    )
    .await;
    let error = openai_chat(
        &server,
        RetryPolicy {
            max_retries: 2,
            ..FAST
        },
    )
    .await
    .expect_err("out of retries");
    assert_eq!(error.provider_kind(), Some(&ProviderErrorKind::Service));
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(request_count(&server).await, 3);
}
