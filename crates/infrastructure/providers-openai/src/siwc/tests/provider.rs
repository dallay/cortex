use std::sync::Arc;

use futures::StreamExt;
use rook_core::siwc::{
    siwc_provider_id, RegistrationId, SiwcAccountError, SiwcAccountsPort, SiwcConnectionState,
    SiwcDisconnectOutcome, SiwcModel, SIWC_REQUEST_ORIGIN,
};
use rook_core::{CompletionRequest, Message, MessageContent, ProviderPort, RequestMetadata, Role};
use serde_json::{json, Value};
use shared_kernel::{ModelId, RequestId};
use wiremock::{
    matchers::{body_json, header, method, path},
    Mock, ResponseTemplate,
};

use super::fixtures::*;
use super::store::{open, private_dir, BlockedRegistrationDirectory};
use crate::siwc::provider::{Decoder, Step};
use crate::siwc::runtime::SiwcRuntime;

fn rid() -> RegistrationId {
    RegistrationId::parse("0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e6f").unwrap()
}

struct Harness {
    idp: Idp,
    runtime: Arc<SiwcRuntime>,
    _dir: tempfile::TempDir,
}

async fn harness_with(expires_at: i64) -> Harness {
    let idp = Idp::start().await;
    let dir = private_dir();
    let store = Arc::new(open(&dir));
    store.ensure_host_id().unwrap();
    store
        .insert(&rid(), "Personal", credentials(&idp.issuer(), expires_at))
        .unwrap();
    store
        .set_models(
            &rid(),
            vec![SiwcModel {
                slug: "model-a".into(),
                display_name: None,
            }],
        )
        .unwrap();
    let runtime = SiwcRuntime::new(store, idp.endpoints()).unwrap();
    Harness {
        idp,
        runtime,
        _dir: dir,
    }
}

async fn harness() -> Harness {
    harness_with(4_000_000_000).await
}

fn provider(h: &Harness) -> Arc<dyn ProviderPort> {
    h.runtime
        .providers()
        .into_iter()
        .find(|p| p.id() == &siwc_provider_id(&rid()))
        .expect("provider for registration")
}

fn request(model: &str) -> CompletionRequest {
    CompletionRequest {
        id: RequestId::new(),
        model: ModelId::new(model),
        messages: vec![
            Message {
                role: Role::System,
                content: MessageContent::Text("Be brief.".into()),
                tool_calls: vec![],
            },
            Message {
                role: Role::User,
                content: MessageContent::Text("Hello".into()),
                tool_calls: vec![],
            },
        ],
        temperature: None,
        max_tokens: None,
        stream: true,
        tools: None,
        tool_choice: None,
        restrictions: Default::default(),
        metadata: RequestMetadata {
            origin: SIWC_REQUEST_ORIGIN.into(),
            cacheable: false,
            priority: 0,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
    }
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

fn completed() -> Value {
    json!({"type": "response.completed", "response": {"usage": {
        "input_tokens": 7, "output_tokens": 2, "total_tokens": 9}}})
}

async fn mount_responses(h: &Harness, status: u16, body: String) {
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(
            ResponseTemplate::new(status)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&h.idp.server)
        .await;
}

#[tokio::test]
async fn streams_text_with_the_minimal_documented_payload() {
    let h = harness().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", format!("Bearer {CANARY_ACCESS}").as_str()))
        .and(body_json(json!({
            "model": "model-a",
            "input": [
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Be brief."}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Hello"}]}
            ],
            "store": false,
            "stream": true
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse(&[
                    json!({"type": "response.output_text.delta", "delta": "Hi"}),
                    json!({"type": "response.output_text.delta", "delta": " there"}),
                    completed(),
                ])),
        )
        .expect(1)
        .mount(&h.idp.server)
        .await;
    let p = provider(&h);
    // Both the bare slug and the advertised provider-qualified id resolve.
    assert!(p.supports_model(&ModelId::new("model-a")));
    let qualified = format!("{}/model-a", siwc_provider_id(&rid()));
    assert!(p.supports_model(&ModelId::new(&qualified)));
    assert!(!p.supports_model(&ModelId::new("model-b")));

    let response = p.complete(&request(&qualified)).await.unwrap();
    assert_eq!(response.content, "Hi there");
    assert_eq!(response.usage.total_tokens, 9);
    assert_eq!(response.usage.estimated_cost_usd, None);
    assert_eq!(p.strict_max_cost_micros_usd(&request("model-a")), None);
}

#[tokio::test]
async fn success_requires_response_completed() {
    let cases = [
        (
            vec![json!({"type": "response.output_text.delta", "delta": "x"})],
            "ended before completion",
        ),
        (
            vec![
                json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}),
            ],
            "incomplete",
        ),
        (
            vec![
                json!({"type": "response.failed", "response": {"error": {"message": CANARY_REFRESH}}}),
            ],
            "failed",
        ),
        (
            vec![json!({"type": "error", "message": CANARY_ACCESS})],
            "error",
        ),
    ];
    for (events, expected) in cases {
        let h = harness().await;
        mount_responses(&h, 200, sse(&events)).await;
        let error = provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains(expected), "{expected}: {text}");
        assert_no_canary(&text);
    }

    // `[DONE]` without `response.completed` is not success either.
    let h = harness().await;
    mount_responses(&h, 200, "data: [DONE]\n\n".into()).await;
    let error = provider(&h)
        .complete(&request("model-a"))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("ended before completion"),
        "{error}"
    );
}

#[tokio::test]
async fn upstream_errors_map_without_retries_or_body_echo() {
    for (status, check) in [
        (429_u16, "rate_limited"),
        (402, "forbidden"),
        (403, "forbidden"),
        (500, "provider"),
        (400, "invalid"),
    ] {
        let h = harness().await;
        mount_responses(
            &h,
            status,
            json!({"error": {"message": CANARY_REFRESH}}).to_string(),
        )
        .await;
        let error = provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap_err();
        match check {
            "rate_limited" => assert!(error.is_rate_limited(), "{status}: {error}"),
            "forbidden" => assert!(error.is_forbidden(), "{status}: {error}"),
            "invalid" => assert!(error.is_invalid_request(), "{status}: {error}"),
            _ => assert!(
                !error.is_forbidden() && !error.is_rate_limited(),
                "{status}"
            ),
        }
        assert_no_canary(&error.to_string());
        // `expect(1)` on the mock verifies no retry on drop.
    }
}

#[tokio::test]
async fn upstream_unauthorized_requires_reauthorization_and_stops_dispatch() {
    let h = harness().await;
    mount_responses(&h, 401, "{}".into()).await;
    let p = provider(&h);
    assert!(p
        .complete(&request("model-a"))
        .await
        .unwrap_err()
        .is_forbidden());
    let reg = h.runtime.store().registration(&rid()).unwrap();
    assert_eq!(reg.state, SiwcConnectionState::ReauthorizationRequired);
    assert!(!p.is_available());
    // Next request is refused locally (the mock's expect(1) proves no call).
    assert!(p
        .complete(&request("model-a"))
        .await
        .unwrap_err()
        .is_forbidden());
}

#[tokio::test]
async fn unsupported_requests_are_rejected_before_any_upstream_io() {
    let h = harness().await;
    let p = provider(&h);
    let mut with_tools = request("model-a");
    with_tools.tools = Some(json!([{"type": "function", "function": {"name": "f"}}]));
    let mut chat = request("model-a");
    chat.metadata.origin = "openai".into();
    let mut temperature = request("model-a");
    temperature.temperature = Some(0.2);
    for req in [with_tools, chat, temperature] {
        assert!(p.check_request(&req).unwrap_err().is_invalid_request());
        assert!(p.complete(&req).await.unwrap_err().is_invalid_request());
    }
    assert!(h.idp.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn non_dispatchable_registrations_never_reach_upstream() {
    let h = harness().await;
    let p = provider(&h);
    for state in [
        SiwcConnectionState::Disabled,
        SiwcConnectionState::TransferPending,
    ] {
        if state == SiwcConnectionState::TransferPending {
            h.runtime
                .store()
                .set_state(&rid(), SiwcConnectionState::Ready)
                .unwrap();
            h.runtime.store().begin_transfer(&rid()).unwrap();
        } else {
            h.runtime.store().set_state(&rid(), state).unwrap();
        }
        assert!(!p.is_available());
        let error = p.complete(&request("model-a")).await.unwrap_err();
        assert!(error.is_forbidden(), "{state:?}: {error}");
    }
    assert!(h.idp.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn expiring_tokens_refresh_once_under_concurrency_before_dispatch() {
    let h = harness_with(0).await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "access_token": "rotated-access",
                    "refresh_token": "rotated-refresh",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
                .set_delay(std::time::Duration::from_millis(100)),
        )
        .expect(1)
        .mount(&h.idp.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", "Bearer rotated-access"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse(&[
                    json!({"type": "response.output_text.delta", "delta": "ok"}),
                    completed(),
                ])),
        )
        .expect(4)
        .mount(&h.idp.server)
        .await;
    let p = provider(&h);
    let results = futures::future::join_all((0..4).map(|_| {
        let p = p.clone();
        async move { p.complete(&request("model-a")).await }
    }))
    .await;
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    let creds = h.runtime.store().credentials(&rid()).unwrap();
    assert_eq!(creds.refresh_token, "rotated-refresh");
}

#[tokio::test]
async fn rejected_or_ambiguous_refresh_fails_closed_without_dispatch() {
    for status in [400_u16, 503] {
        let h = harness_with(0).await;
        h.idp.mount_token(status, json!({"error": "x"})).await;
        let p = provider(&h);
        let error = p.complete(&request("model-a")).await.unwrap_err();
        assert!(error.is_forbidden(), "{status}: {error}");
        assert_eq!(
            h.runtime.store().registration(&rid()).unwrap().state,
            SiwcConnectionState::ReauthorizationRequired
        );
        let calls = h.idp.server.received_requests().await.unwrap();
        assert!(calls.iter().all(|r| r.url.path() != "/v1/responses"));
    }
}

#[tokio::test]
async fn streaming_yields_text_then_a_terminal_chunk() {
    let h = harness().await;
    mount_responses(
        &h,
        200,
        sse(&[
            json!({"type": "response.output_text.delta", "delta": "a"}),
            json!({"type": "response.output_text.delta", "delta": "b"}),
            completed(),
        ]),
    )
    .await;
    let mut stream = provider(&h).stream(&request("model-a")).await.unwrap();
    let mut text = String::new();
    let mut finished = false;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.delta);
        finished |= chunk.finish_reason.is_some();
    }
    assert_eq!(text, "ab");
    assert!(finished);
}

#[tokio::test]
async fn management_port_discovers_toggles_and_disconnects_honestly() {
    let h = harness().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"slug": "model-z", "visibility": "list"}
        ]})))
        .mount(&h.idp.server)
        .await;
    let models = h.runtime.discover_models(&rid()).await.unwrap();
    assert_eq!(models[0].slug, "model-z");
    let snapshot = h.runtime.snapshot().await;
    assert_eq!(snapshot.accounts[0].models[0].slug, "model-z");
    assert_no_canary(&serde_json::to_string(&snapshot).unwrap());

    h.runtime.set_disabled(&rid(), true).await.unwrap();
    assert_eq!(
        h.runtime.snapshot().await.accounts[0].state,
        SiwcConnectionState::Disabled
    );
    h.runtime.set_disabled(&rid(), false).await.unwrap();

    // Revocation endpoint answers 503 three times: local-only cleanup.
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&h.idp.server)
        .await;
    assert_eq!(
        h.runtime.disconnect(&rid()).await.unwrap(),
        SiwcDisconnectOutcome::RevocationUnconfirmed
    );
    assert!(h.runtime.store().registration(&rid()).is_none());
    assert_eq!(
        h.runtime.disconnect(&rid()).await.unwrap_err(),
        SiwcAccountError::NotFound
    );
}

/// Barrier wait that fails the test instead of hanging.
async fn bounded(barrier: &tokio::sync::Barrier, what: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), barrier.wait())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

fn ok_stream() -> String {
    sse(&[
        json!({"type": "response.output_text.delta", "delta": "ok"}),
        completed(),
    ])
}

fn responses_calls(requests: &[wiremock::Request]) -> usize {
    requests
        .iter()
        .filter(|r| r.url.path() == "/v1/responses")
        .count()
}

#[tokio::test]
async fn a_token_obtained_before_disconnect_cannot_initiate_a_request_after_it() {
    let h = harness().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(ok_stream()),
        )
        .mount(&h.idp.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&h.idp.server)
        .await;
    let token_obtained = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    *h.runtime.before_send.lock().unwrap() = Some((token_obtained.clone(), resume.clone()));

    let p = provider(&h);
    let in_flight = tokio::spawn({
        let p = p.clone();
        async move { p.complete(&request("model-a")).await }
    });
    bounded(&token_obtained, "token acquisition").await;
    // The dispatcher holds a token and has not yet sent. Disconnect now.
    let runtime = h.runtime.clone();
    let disconnect = tokio::spawn(async move { runtime.disconnect(&rid()).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !disconnect.is_finished(),
        "disconnect waits for the in-flight initiation"
    );
    *h.runtime.before_send.lock().unwrap() = None;
    bounded(&resume, "resume").await;
    assert!(
        in_flight.await.unwrap().is_ok(),
        "initiated before disconnect"
    );
    assert_eq!(
        disconnect.await.unwrap().unwrap(),
        SiwcDisconnectOutcome::Disconnected
    );
    // After disconnect began, nothing more is initiated.
    let after = p.complete(&request("model-a")).await.unwrap_err();
    assert!(after.is_forbidden(), "{after}");
    let calls = h.idp.server.received_requests().await.unwrap();
    assert_eq!(responses_calls(&calls), 1);
}

#[tokio::test]
async fn disabling_mid_flight_blocks_new_initiations_with_the_same_token() {
    let h = harness().await;
    let token_obtained = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    *h.runtime.before_send.lock().unwrap() = Some((token_obtained.clone(), resume.clone()));
    mount_responses(&h, 200, ok_stream()).await;
    let p = provider(&h);
    let first = tokio::spawn({
        let p = p.clone();
        async move { p.complete(&request("model-a")).await }
    });
    bounded(&token_obtained, "token acquisition").await;
    let runtime = h.runtime.clone();
    let disable = tokio::spawn(async move { runtime.set_disabled(&rid(), true).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!disable.is_finished());
    *h.runtime.before_send.lock().unwrap() = None;
    bounded(&resume, "resume").await;
    first.await.unwrap().unwrap();
    disable.await.unwrap().unwrap();
    assert!(p
        .complete(&request("model-a"))
        .await
        .unwrap_err()
        .is_forbidden());
    // mount_responses expects exactly one call.
}

#[tokio::test]
async fn models_removed_by_rediscovery_are_rejected_before_dispatch() {
    let h = harness().await;
    let p = provider(&h); // built while model-a was listed
    h.runtime
        .store()
        .set_models(
            &rid(),
            vec![SiwcModel {
                slug: "model-b".into(),
                display_name: None,
            }],
        )
        .unwrap();
    let error = p.complete(&request("model-a")).await.unwrap_err();
    assert!(error.is_invalid_request(), "{error}");
    assert!(h.idp.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn sse_frames_lines_and_aggregate_output_are_bounded() {
    // One complete line beyond the per-line bound (single network chunk).
    let huge_line = format!(
        "data: {}\n\n",
        json!({"type": "response.output_text.delta", "delta": "x".repeat(1_100_000)})
    );
    // A frame split over many `data:` lines, each small, beyond the frame bound.
    let mut huge_frame = String::new();
    for _ in 0..300 {
        huge_frame.push_str(&format!("data: {}\n", "y".repeat(4096)));
    }
    huge_frame.push('\n');
    // Many valid small deltas whose total text exceeds the aggregate bound.
    let delta = json!({"type": "response.output_text.delta", "delta": "z".repeat(60_000)});
    let mut aggregate = String::new();
    for _ in 0..300 {
        aggregate.push_str(&format!("data: {delta}\n\n"));
    }
    for (name, body) in [
        ("line", huge_line),
        ("frame", huge_frame),
        ("aggregate", aggregate),
    ] {
        let h = harness().await;
        mount_responses(&h, 200, body).await;
        let error = provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("size limit"), "{name}: {error}");
    }
}

#[tokio::test]
async fn multi_line_data_frames_are_assembled() {
    let h = harness().await;
    let body = format!(
        "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\ndata: \"delta\":\"joined\"}}\n\ndata: {}\n\n",
        completed()
    );
    mount_responses(&h, 200, body).await;
    let response = provider(&h).complete(&request("model-a")).await.unwrap();
    assert_eq!(response.content, "joined");
}

#[tokio::test]
async fn contradictory_and_non_text_events_are_rejected() {
    let cases: Vec<(&str, String)> = vec![
        (
            "completed with failed status",
            sse(&[json!({"type": "response.completed", "response": {"status": "failed"}})]),
        ),
        (
            "completed carrying a tool call",
            sse(&[json!({"type": "response.completed", "response": {
                "status": "completed",
                "output": [{"type": "function_call", "name": "f"}]}})]),
        ),
        (
            "refusal part",
            sse(&[json!({"type": "response.content_part.added",
                "part": {"type": "refusal"}})]),
        ),
        (
            "refusal delta",
            sse(&[json!({"type": "response.refusal.delta", "delta": "no"})]),
        ),
        (
            "tool event",
            sse(&[json!({"type": "response.function_call_arguments.delta", "delta": "{}"})]),
        ),
        (
            "event name mismatch",
            "event: response.completed\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n".into(),
        ),
        (
            "missing type",
            "data: {\"delta\":\"x\"}\n\n".into(),
        ),
    ];
    for (name, body) in cases {
        let h = harness().await;
        mount_responses(&h, 200, body).await;
        assert!(
            provider(&h).complete(&request("model-a")).await.is_err(),
            "{name} must fail"
        );
    }
    // Reasoning items are not surfaced but do not invalidate a text answer.
    let h = harness().await;
    mount_responses(
        &h,
        200,
        sse(&[
            json!({"type": "response.output_item.added", "item": {"type": "reasoning"}}),
            json!({"type": "response.output_item.added", "item": {"type": "message"}}),
            json!({"type": "response.content_part.added", "part": {"type": "output_text"}}),
            json!({"type": "response.output_text.delta", "delta": "fine"}),
            json!({"type": "response.completed", "response": {
                "status": "completed",
                "output": [{"type": "reasoning"}, {"type": "message", "content": [{"type": "output_text", "text": "fine"}]}],
                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}),
        ]),
    )
    .await;
    assert_eq!(
        provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap()
            .content,
        "fine"
    );
}

#[tokio::test]
async fn missing_or_malformed_usage_stays_unknown() {
    for usage in [None, Some(json!({"input_tokens": "7", "output_tokens": 2}))] {
        let mut response = json!({"status": "completed"});
        if let Some(usage) = usage.clone() {
            response["usage"] = usage;
        }
        let body = sse(&[
            json!({"type": "response.output_text.delta", "delta": "x"}),
            json!({"type": "response.completed", "response": response}),
        ]);
        // Streaming: the terminal chunk reports no usage at all.
        let h = harness().await;
        mount_responses(&h, 200, body.clone()).await;
        let mut stream = provider(&h).stream(&request("model-a")).await.unwrap();
        let mut terminal = None;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.unwrap();
            if chunk.finish_reason.is_some() {
                terminal = Some(chunk);
            }
        }
        assert!(
            terminal.expect("terminal chunk").usage.is_none(),
            "{usage:?}"
        );

        // Non-streaming cannot represent unknown usage: fail closed, never zero.
        let h = harness().await;
        mount_responses(&h, 200, body).await;
        let error = provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("usage"), "{error}");
    }
}

#[tokio::test]
async fn observed_usage_is_preserved_on_terminal_failures() {
    let h = harness().await;
    mount_responses(
        &h,
        200,
        sse(&[json!({"type": "response.incomplete", "response": {
            "status": "incomplete",
            "usage": {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8}}})]),
    )
    .await;
    let error = provider(&h)
        .complete(&request("model-a"))
        .await
        .unwrap_err();
    let usage = rook_core::StreamValidationError::usage(&error).expect("usage attached");
    assert_eq!(usage.total_tokens, 8);
}

#[tokio::test]
async fn a_disconnect_that_cannot_be_journaled_revokes_nothing_and_cannot_be_undone() {
    let h = harness().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&h.idp.server)
        .await;
    {
        let _guard = BlockedRegistrationDirectory::new(&h._dir);
        assert_eq!(
            h.runtime.disconnect(&rid()).await.unwrap_err(),
            SiwcAccountError::Unavailable,
            "failed disconnect is reported, never a durable success"
        );
    }
    let calls = h.idp.server.received_requests().await.unwrap();
    assert!(
        calls.iter().all(|r| r.url.path() != "/revoke"),
        "no revocation without a durable tombstone"
    );
    // Enabling cannot resurrect the failed disconnect.
    assert!(h.runtime.set_disabled(&rid(), false).await.is_err());
    assert!(h.runtime.set_disabled(&rid(), true).await.is_err());
    assert!(h.runtime.providers().is_empty());
    assert_eq!(
        h.runtime.store().registration(&rid()).unwrap().state,
        SiwcConnectionState::RevocationUnconfirmed
    );
    // Storage recovered: the retry revokes exactly once and removes the record.
    assert_eq!(
        h.runtime.disconnect(&rid()).await.unwrap(),
        SiwcDisconnectOutcome::Disconnected
    );
    assert!(h.runtime.store().registration(&rid()).is_none());
}

#[tokio::test]
async fn disconnect_cleanup_retry_preserves_revocation_outcome() {
    for (confirmed, state, outcome) in [
        (
            true,
            SiwcConnectionState::Disconnected,
            SiwcDisconnectOutcome::Disconnected,
        ),
        (
            false,
            SiwcConnectionState::RevocationUnconfirmed,
            SiwcDisconnectOutcome::RevocationUnconfirmed,
        ),
    ] {
        let h = harness().await;
        let store = h.runtime.store();
        store.begin_disconnect(&rid()).unwrap();
        {
            let _guard = BlockedRegistrationDirectory::new(&h._dir);
            assert_eq!(
                store.finish_disconnect(&rid(), confirmed).unwrap_err(),
                crate::siwc::store::StoreError::Io
            );
            assert_eq!(
                h.runtime.disconnect(&rid()).await.unwrap_err(),
                SiwcAccountError::Unavailable
            );
            assert_eq!(store.registration(&rid()).unwrap().state, state);
        }

        assert_eq!(h.runtime.disconnect(&rid()).await.unwrap(), outcome);
        assert!(store.registration(&rid()).is_none());
        assert!(h.idp.server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn administrative_enable_cannot_resolve_a_pending_transfer() {
    let h = harness().await;
    h.runtime.store().begin_transfer(&rid()).unwrap();
    for disabled in [false, true] {
        assert_eq!(
            h.runtime.set_disabled(&rid(), disabled).await.unwrap_err(),
            SiwcAccountError::ReauthorizationRequired
        );
    }
    assert_eq!(
        h.runtime.store().registration(&rid()).unwrap().state,
        SiwcConnectionState::TransferPending
    );
    assert!(!provider(&h).is_available());
}

fn decoder() -> Decoder {
    Decoder::new(RequestId::new(), ModelId::new("model-a"))
}

fn steps_end_completed(steps: &[Step]) -> bool {
    matches!(steps.last(), Some(Step::Completed(Some(_))))
}

#[test]
fn decoding_stops_at_completion_even_with_done_in_the_same_chunk() {
    let completion = sse(&[
        json!({"type": "response.output_text.delta", "delta": "ok"}),
        completed(),
    ]);
    // Same chunk: completion immediately followed by `[DONE]`.
    let mut same = decoder();
    let steps = same
        .push(format!("{completion}data: [DONE]\n\n").as_bytes())
        .expect("completion wins over a trailing [DONE]");
    assert!(steps_end_completed(&steps));
    // Split chunks: `[DONE]` arrives after the completion was decoded.
    let mut split = decoder();
    assert!(steps_end_completed(
        &split.push(completion.as_bytes()).unwrap()
    ));
    assert!(split.push(b"data: [DONE]\n\n").unwrap().is_empty());
    // `[DONE]` without completion, and incomplete/failed events, still fail.
    for body in [
        "data: [DONE]\n\n".to_owned(),
        sse(&[json!({"type": "response.incomplete", "response": {}})]),
        sse(&[json!({"type": "response.failed", "response": {}})]),
    ] {
        assert!(decoder().push(body.as_bytes()).is_err(), "{body}");
    }
}

#[tokio::test]
async fn completion_followed_by_done_in_one_body_succeeds() {
    let h = harness().await;
    mount_responses(&h, 200, format!("{}data: [DONE]\n\n", ok_stream())).await;
    let response = provider(&h).complete(&request("model-a")).await.unwrap();
    assert_eq!(response.content, "ok");
    assert_eq!(response.usage.total_tokens, 9);
}

#[tokio::test]
async fn rejected_completions_keep_valid_usage_without_inventing_it() {
    let usage = json!({"input_tokens": 4, "output_tokens": 6, "total_tokens": 10});
    for (name, response, expected) in [
        (
            "contradictory status",
            json!({"status": "failed", "usage": usage}),
            Some(10),
        ),
        (
            "unsupported output",
            json!({"status": "completed", "usage": usage,
                   "output": [{"type": "function_call", "name": "f"}]}),
            Some(10),
        ),
        (
            "contradictory status without usage",
            json!({"status": "failed"}),
            None,
        ),
    ] {
        let h = harness().await;
        mount_responses(
            &h,
            200,
            sse(&[json!({"type": "response.completed", "response": response})]),
        )
        .await;
        let error = provider(&h)
            .complete(&request("model-a"))
            .await
            .unwrap_err();
        assert_eq!(
            rook_core::StreamValidationError::usage(&error).map(|u| u.total_tokens),
            expected,
            "{name}"
        );
    }
}

/// What happens while an upstream 401 obtained with the old token is paused.
#[derive(Clone, Copy, Debug)]
enum Interleave {
    Refresh,
    Disable,
}

async fn interleave(h: &Harness, change: Interleave) {
    match change {
        Interleave::Refresh => {
            let store = h.runtime.store();
            store.begin_refresh(&rid()).unwrap();
            let mut rotated = credentials(&h.idp.issuer(), 4_000_000_000);
            rotated.access_token = "fresh-access".into();
            rotated.refresh_token = "fresh-refresh".into();
            store.complete_refresh(&rid(), rotated).unwrap();
        }
        Interleave::Disable => h.runtime.set_disabled(&rid(), true).await.unwrap(),
    }
}

fn assert_interleaved_state_kept(h: &Harness, change: Interleave) {
    let store = h.runtime.store();
    match change {
        Interleave::Refresh => {
            assert_eq!(
                store.registration(&rid()).unwrap().state,
                SiwcConnectionState::Ready,
                "a stale 401 must not invalidate the fresh refresh"
            );
            assert_eq!(
                store.credentials(&rid()).unwrap().refresh_token,
                "fresh-refresh"
            );
        }
        Interleave::Disable => assert_eq!(
            store.registration(&rid()).unwrap().state,
            SiwcConnectionState::Disabled,
            "a stale 401 must not overwrite the administrator's state"
        ),
    }
}

#[tokio::test]
async fn a_stale_inference_401_only_invalidates_the_credentials_it_used() {
    for change in [Interleave::Refresh, Interleave::Disable] {
        let h = harness().await;
        mount_responses(&h, 401, "{}".into()).await; // expect(1): no retry
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        *h.runtime.before_unauthorized.lock().unwrap() = Some((reached.clone(), resume.clone()));
        let p = provider(&h);
        let request_task = tokio::spawn({
            let p = p.clone();
            async move { p.complete(&request("model-a")).await }
        });
        bounded(&reached, "401 handling").await;
        *h.runtime.before_unauthorized.lock().unwrap() = None;
        interleave(&h, change).await;
        bounded(&resume, "resume").await;
        assert!(request_task.await.unwrap().is_err(), "{change:?}");
        assert_interleaved_state_kept(&h, change);
    }
}

#[tokio::test]
async fn a_stale_discovery_401_only_invalidates_the_credentials_it_used() {
    for change in [Interleave::Refresh, Interleave::Disable] {
        let h = harness().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&h.idp.server)
            .await;
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        *h.runtime.before_unauthorized.lock().unwrap() = Some((reached.clone(), resume.clone()));
        let runtime = h.runtime.clone();
        let discovery = tokio::spawn(async move { runtime.discover_models(&rid()).await });
        bounded(&reached, "401 handling").await;
        *h.runtime.before_unauthorized.lock().unwrap() = None;
        interleave(&h, change).await;
        bounded(&resume, "resume").await;
        assert!(discovery.await.unwrap().is_err(), "{change:?}");
        assert_interleaved_state_kept(&h, change);
    }
}

#[tokio::test]
async fn a_catalog_listed_before_a_queued_change_is_never_published() {
    #[derive(Clone, Copy, Debug)]
    enum Change {
        Refresh,
        Disable,
        Disconnect,
    }
    for change in [Change::Refresh, Change::Disable, Change::Disconnect] {
        let h = harness().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
                {"slug": "stale-model", "visibility": "list"}
            ]})))
            .expect(1)
            .mount(&h.idp.server)
            .await;
        Mock::given(method("POST"))
            .and(path("/revoke"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&h.idp.server)
            .await;
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        *h.runtime.before_models.lock().unwrap() = Some((reached.clone(), resume.clone()));
        let runtime = h.runtime.clone();
        let discovery = tokio::spawn(async move { runtime.discover_models(&rid()).await });
        bounded(&reached, "listed models").await;
        *h.runtime.before_models.lock().unwrap() = None;
        match change {
            Change::Refresh => interleave(&h, Interleave::Refresh).await,
            Change::Disable => interleave(&h, Interleave::Disable).await,
            Change::Disconnect => {
                h.runtime.disconnect(&rid()).await.unwrap();
            }
        }
        bounded(&resume, "resume").await;
        assert!(discovery.await.unwrap().is_err(), "{change:?}");
        if let Some(registration) = h.runtime.store().registration(&rid()) {
            assert_eq!(
                registration.models,
                vec![SiwcModel {
                    slug: "model-a".into(),
                    display_name: None
                }],
                "{change:?}: stale catalog published"
            );
        }
        assert!(
            h.runtime.providers().iter().all(|p| !p
                .supported_models()
                .iter()
                .any(|m| m.as_str() == "stale-model")),
            "{change:?}"
        );
    }
}

/// A persistence gate: each record write reports that it started, then waits
/// until the test releases it. The release wait is bounded only as a
/// fail-safe: a write that was never released records `false`.
struct PersistGate {
    started: tokio::sync::mpsc::UnboundedReceiver<()>,
    release: std::sync::mpsc::Sender<()>,
    released: Arc<std::sync::Mutex<Vec<bool>>>,
}

fn gate_persistence(h: &Harness) -> PersistGate {
    let (started_tx, started) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    let released = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = released.clone();
    *h.runtime.store().before_persist.lock().unwrap() = Some(Arc::new(move || {
        let _ = started_tx.send(());
        let ok = release_rx
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok();
        log.lock().unwrap().push(ok);
    }));
    PersistGate {
        started,
        release,
        released,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_slow_write_blocks_neither_the_worker_nor_request_path_reads() {
    let h = harness().await;
    let mut gate = gate_persistence(&h);
    let p = provider(&h);
    let runtime = h.runtime.clone();
    let disable = tokio::spawn(async move { runtime.set_disabled(&rid(), true).await });
    // Only reachable if the write did not block the single async worker.
    gate.started.recv().await.expect("write started");
    // Request-path and management reads complete while the write is paused.
    assert!(
        p.is_available(),
        "the uncommitted change is not visible yet"
    );
    assert_eq!(
        h.runtime.snapshot().await.accounts[0].state,
        SiwcConnectionState::Ready
    );
    assert!(h.runtime.store().registration(&rid()).is_some());
    gate.release.send(()).unwrap();
    disable.await.unwrap().unwrap();
    *h.runtime.store().before_persist.lock().unwrap() = None;
    assert_eq!(*gate.released.lock().unwrap(), vec![true]);
    assert!(!p.is_available());
}

#[tokio::test(flavor = "current_thread")]
async fn a_cancelled_change_keeps_the_registration_exclusive_until_its_write_ends() {
    let h = harness().await;
    let mut gate = gate_persistence(&h);
    let runtime = h.runtime.clone();
    let disable = tokio::spawn(async move { runtime.set_disabled(&rid(), true).await });
    gate.started.recv().await.expect("write started");
    // The caller goes away while its write is still running.
    disable.abort();
    assert!(disable.await.unwrap_err().is_cancelled());
    // A later change must wait for the cancelled write; it cannot overtake it.
    let runtime = h.runtime.clone();
    let enable = tokio::spawn(async move { runtime.set_disabled(&rid(), false).await });
    tokio::task::yield_now().await;
    assert!(
        gate.started.try_recv().is_err(),
        "the next write cannot start before the cancelled one completes"
    );
    gate.release.send(()).unwrap();
    gate.started.recv().await.expect("second write started");
    gate.release.send(()).unwrap();
    enable.await.unwrap().unwrap();
    *h.runtime.store().before_persist.lock().unwrap() = None;
    assert_eq!(*gate.released.lock().unwrap(), vec![true, true]);
    assert_eq!(
        h.runtime.store().registration(&rid()).unwrap().state,
        SiwcConnectionState::Ready,
        "applied in order: disable, then enable"
    );
}

#[derive(Clone, Copy, Debug)]
enum CancelledNotification {
    Disable,
    Discovery,
    Unauthorized,
}

async fn assert_cancelled_persistence_notifies(change: CancelledNotification) {
    let h = harness().await;
    if matches!(change, CancelledNotification::Discovery) {
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
                {"slug": "discovered-after-cancellation", "visibility": "list"}
            ]})))
            .expect(1)
            .mount(&h.idp.server)
            .await;
    }
    let (_, generation) = h.runtime.store().dispatch_credentials(&rid()).unwrap();
    let mut gate = gate_persistence(&h);
    let (sender, mut changes) = tokio::sync::mpsc::unbounded_channel();
    h.runtime.set_on_change(Arc::new(move || {
        // Match the production registry callback: it schedules a Tokio task.
        let sender = sender.clone();
        tokio::spawn(async move {
            let _ = sender.send(());
        });
    }));
    let runtime = h.runtime.clone();
    let request = tokio::spawn(async move {
        match change {
            CancelledNotification::Disable => {
                let _ = runtime.set_disabled(&rid(), true).await;
            }
            CancelledNotification::Discovery => {
                let _ = runtime.discover_models(&rid()).await;
            }
            CancelledNotification::Unauthorized => {
                runtime.upstream_unauthorized(&rid(), generation).await
            }
        }
    });
    gate.started.recv().await.expect("write started");
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    gate.release.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), changes.recv())
        .await
        .expect("committed mutation must notify even after request cancellation")
        .expect("change notification");
    *h.runtime.store().before_persist.lock().unwrap() = None;
    let row = h.runtime.store().registration(&rid()).unwrap();
    match change {
        CancelledNotification::Disable => assert_eq!(row.state, SiwcConnectionState::Disabled),
        CancelledNotification::Discovery => assert!(row
            .models
            .iter()
            .any(|m| m.slug == "discovered-after-cancellation")),
        CancelledNotification::Unauthorized => {
            assert_eq!(row.state, SiwcConnectionState::ReauthorizationRequired)
        }
    }
    assert_eq!(*gate.released.lock().unwrap(), vec![true]);
    assert!(changes.try_recv().is_err(), "one registry notification");
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_disable_still_notifies_the_registry() {
    assert_cancelled_persistence_notifies(CancelledNotification::Disable).await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_model_discovery_still_notifies_the_registry() {
    assert_cancelled_persistence_notifies(CancelledNotification::Discovery).await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_unauthorized_invalidation_still_notifies_the_registry() {
    assert_cancelled_persistence_notifies(CancelledNotification::Unauthorized).await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_refresh_journal_still_settles_success_transient_and_rejected_grants() {
    for (status, expected) in [
        (200, SiwcConnectionState::Ready),
        (429, SiwcConnectionState::Ready),
        (400, SiwcConnectionState::ReauthorizationRequired),
        (503, SiwcConnectionState::ReauthorizationRequired),
    ] {
        let h = harness_with(0).await;
        let body = if status == 200 {
            json!({"access_token":"rotated-access","refresh_token":"rotated-refresh","token_type":"Bearer","expires_in":3600})
        } else {
            json!({"error":"fixture"})
        };
        h.idp.mount_token(status, body).await;
        let mut gate = gate_persistence(&h);
        let runtime = h.runtime.clone();
        let caller = tokio::spawn(async move { runtime.dispatch(&rid(), None).await });
        gate.started.recv().await.expect("refresh journal started");
        caller.abort();
        assert!(matches!(caller.await, Err(error) if error.is_cancelled()));
        gate.release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), gate.started.recv())
            .await
            .expect("a cancelled refresh must still settle")
            .expect("settlement write started");
        gate.release.send(()).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            h.runtime.wait_until_registration_idle(&rid()),
        )
        .await
        .expect("settlement finished and released the exclusive guard");
        assert_eq!(
            h.runtime.store().registration(&rid()).unwrap().state,
            expected
        );
        *h.runtime.store().before_persist.lock().unwrap() = None;
        assert_eq!(*gate.released.lock().unwrap(), vec![true, true]);
        let calls = h.idp.server.received_requests().await.unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|r| r.url.path() == "/oauth/token")
                .count(),
            1
        );
        if status == 200 {
            assert_eq!(
                h.runtime.store().credentials(&rid()).unwrap().refresh_token,
                "rotated-refresh"
            );
        } else if status == 429 {
            assert_eq!(
                h.runtime.store().credentials(&rid()).unwrap().refresh_token,
                CANARY_REFRESH
            );
        } else {
            assert!(h.runtime.store().credentials(&rid()).is_none());
        }
        assert!(calls.iter().all(|r| r.url.path() != "/v1/responses"));
    }
}

#[tokio::test]
async fn cancelled_refresh_after_upstream_dispatch_still_settles_rotated_credentials() {
    let h = harness_with(0).await;
    let (started, mut reached) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    // Wiremock serves on a dedicated thread. Hold the response until the
    // caller has been cancelled; the timeout only bounds test failure.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(move |_: &wiremock::Request| {
            let _ = started.send(());
            if release_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(5)).is_err() {
                return ResponseTemplate::new(503);
            }
            ResponseTemplate::new(200).set_body_json(json!({"access_token":"rotated-access","refresh_token":"rotated-refresh","token_type":"Bearer","expires_in":3600}))
        })
        .mount(&h.idp.server)
        .await;
    let runtime = h.runtime.clone();
    let caller = tokio::spawn(async move { runtime.dispatch(&rid(), None).await });
    tokio::time::timeout(std::time::Duration::from_secs(3), reached.recv())
        .await
        .unwrap()
        .unwrap();
    caller.abort();
    assert!(matches!(caller.await, Err(error) if error.is_cancelled()));
    release
        .send(())
        .expect("release the token response after cancellation");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        h.runtime.wait_until_registration_idle(&rid()),
    )
    .await
    .expect("rotation must settle despite caller cancellation");
    assert_eq!(
        h.runtime.store().registration(&rid()).unwrap().state,
        SiwcConnectionState::Ready
    );
    assert_eq!(
        h.runtime.store().credentials(&rid()).unwrap().refresh_token,
        "rotated-refresh"
    );
    assert_eq!(
        h.idp
            .server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/oauth/token")
            .count(),
        1
    );
}

#[tokio::test]
async fn confirmed_revocation_reports_disconnected() {
    let h = harness().await;
    Mock::given(method("POST"))
        .and(path("/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&h.idp.server)
        .await;
    assert_eq!(
        h.runtime.disconnect(&rid()).await.unwrap(),
        SiwcDisconnectOutcome::Disconnected
    );
    assert!(h.runtime.providers().is_empty());
}
