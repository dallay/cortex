// Integration test verifying real peer IP drives login rate limiting despite spoofed proxy headers
// through apps/rook's build_application and axum ConnectInfo.

use std::{net::IpAddr, sync::Arc};

use laravel::axum::http::StatusCode;
use rook::login_rate_limiter::LoginRateLimiter;
use rook_usecases::SetAdminPasswordInput;

#[path = "support/laravel_app.rs"]
mod laravel_app;

struct RunningLoginServer {
    login_url: String,
    csrf_token: String,
    handle: tokio::task::JoinHandle<()>,
    _app: laravel_app::TestApp,
}

async fn start_login_server(bind: &str, limiter: Arc<LoginRateLimiter>) -> RunningLoginServer {
    let app = laravel_app::build_test_app_with_customizer(move |container| {
        container.laravel_login_rate_limiter = limiter;
    })
    .await;
    app.container
        .usecases
        .ensure_admin_user
        .execute()
        .await
        .expect("admin user exists");
    app.container
        .usecases
        .set_admin_password
        .execute(SetAdminPasswordInput {
            new_password: format!("Aa1!RateLimitPass-{}", uuid::Uuid::new_v4()),
        })
        .await
        .expect("admin password set");
    let csrf_token = app
        .container
        .laravel_csrf_guard
        .generate_token_for(None)
        .expect("anonymous csrf token");

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .expect("bind test listener");
    let address = listener.local_addr().expect("listener address");
    let router = app.router.clone();
    let handle = tokio::spawn(async move {
        laravel::axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .expect("serve test router");
    });

    RunningLoginServer {
        login_url: format!("http://{address}/login"),
        csrf_token,
        handle,
        _app: app,
    }
}

fn client_from(local_ip: IpAddr) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .local_address(local_ip)
        .build()
        .expect("test HTTP client")
}

async fn post_login(
    client: &reqwest::Client,
    server: &RunningLoginServer,
    forwarded_for: &str,
    real_ip: &str,
) -> StatusCode {
    client
        .post(&server.login_url)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("cookie", format!("csrf_token={}", server.csrf_token))
        .header("x-csrf-token", &server.csrf_token)
        .header("x-forwarded-for", forwarded_for)
        .header("x-real-ip", real_ip)
        .body(r#"{"username":"admin","password":"wrong-password"}"#)
        .send()
        .await
        .expect("login response")
        .status()
}

#[tokio::test]
async fn real_peer_ip_drives_login_limit_despite_spoofed_proxy_headers() {
    let limiter = Arc::new(LoginRateLimiter::new());
    let first_server = start_login_server("127.0.0.1:0", limiter.clone()).await;
    let second_server = start_login_server("[::1]:0", limiter).await;
    let first_peer = client_from("127.0.0.1".parse().unwrap());
    let second_peer = client_from("::1".parse().unwrap());

    for attempt in 0..5 {
        let status = post_login(
            &first_peer,
            &first_server,
            &format!("198.51.100.{}", attempt + 1),
            &format!("203.0.113.{}", attempt + 1),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {} should reach auth (not 429)",
            attempt + 1
        );
    }
    assert_eq!(
        post_login(&first_peer, &first_server, "198.51.100.99", "203.0.113.99").await,
        StatusCode::TOO_MANY_REQUESTS
    );

    assert_eq!(
        post_login(
            &second_peer,
            &second_server,
            "198.51.100.99",
            "203.0.113.99"
        )
        .await,
        StatusCode::UNAUTHORIZED,
        "a distinct TCP peer must get its own bucket even when proxy headers match"
    );

    for _ in 1..5 {
        assert_eq!(
            post_login(
                &second_peer,
                &second_server,
                "198.51.100.99",
                "203.0.113.99"
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        post_login(
            &second_peer,
            &second_server,
            "198.51.100.100",
            "203.0.113.100"
        )
        .await,
        StatusCode::TOO_MANY_REQUESTS
    );

    first_server.handle.abort();
    second_server.handle.abort();
}
