use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use chrono::{Duration, Utc};
use laravel::axum::extract::ConnectInfo;
use laravel::axum::http::{HeaderMap, StatusCode};
use laravel::http::{header, HeaderValue, IntoResponse, Json, Middleware, Next, Request, Response};
use laravel::routing::Params;
use laravel::routing::Router;
use rook_core::{HealthPort, HealthStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::csrf::{CsrfGuard, CsrfValidation};
use crate::dashboard::DashboardAssets;
use crate::di::RookContainer;
use crate::login_rate_limiter::LoginRateLimiter;

#[path = "aliases.rs"]
mod aliases;
#[path = "api_keys.rs"]
mod api_keys;
#[path = "cache.rs"]
mod cache;
#[path = "codex.rs"]
mod codex;
#[path = "combos.rs"]
mod combos;
#[path = "connection_helpers.rs"]
mod connection_helpers;
#[path = "gateway.rs"]
mod gateway;
#[path = "messages.rs"]
mod messages;
#[path = "oauth.rs"]
mod oauth;
#[path = "playground.rs"]
mod playground;
#[path = "provider_quota.rs"]
mod provider_quota;
#[path = "providers.rs"]
mod providers;
#[path = "rate_limits.rs"]
pub(crate) mod rate_limits;
#[path = "settings.rs"]
mod settings;
#[path = "siwc.rs"]
mod siwc;
#[path = "telemetry.rs"]
mod telemetry;
#[path = "usage.rs"]
mod usage;

struct RookInertia {
    session_validator: Arc<rook_usecases::ValidateSession>,
}

impl RookInertia {
    fn new(session_validator: Arc<rook_usecases::ValidateSession>) -> Self {
        Self { session_validator }
    }
}

impl laravel::inertia::Middleware for RookInertia {
    async fn share(&self, request: &Request) -> laravel::Result<laravel::inertia::Props> {
        let username = if let Some(token) = cookie_value(request.headers(), "auth_token") {
            self.session_validator
                .execute(&token)
                .await
                .ok()
                .flatten()
                .map(|session| session.username)
        } else {
            None
        };
        Ok(laravel::inertia::props! {
            auth => json!({"username": username})
        })
    }

    fn root_view(
        &self,
        page: &laravel::inertia::RootPage<'_>,
    ) -> laravel::Result<laravel::view::Html> {
        page.view("rook::app").render()
    }
}

pub fn build_application(container: &RookContainer) -> laravel::Application {
    let usecases = container.usecases.clone();
    let csrf_guard = Arc::clone(&container.laravel_csrf_guard);
    let session_validator = Arc::clone(&container.session_validator);
    let login_rate_limiter = Arc::clone(&container.laravel_login_rate_limiter);
    let api_key_rate_limiter = Arc::clone(&container.laravel_api_key_rate_limiter);
    let rate_limit_rules_store = container.laravel_rate_limit_rules_store.clone();
    let runtime_settings = Arc::new(container.runtime_settings.clone());
    laravel::Application::configure()
        .with_views(|views, _| {
            views.namespace("rook", laravel::embed!("resources/views"));
            views.minijinja(|environment| {
                environment.add_function(
                    "rook_dashboard_assets",
                    crate::dashboard::embedded_vite_asset_tags,
                );
            });
        })
        .with_routing(move |routing, _| {
            let usecases = usecases.clone();
            let csrf_guard = Arc::clone(&csrf_guard);
            let session_validator = Arc::clone(&session_validator);
            let login_rate_limiter = Arc::clone(&login_rate_limiter);
            let api_key_rate_limiter = Arc::clone(&api_key_rate_limiter);
            let runtime_settings = Arc::clone(&runtime_settings);
            routing.routes(move |route: &mut Router| {
                let health_usecases = usecases.clone();
                route.get("/health", move || {
                    let usecases = health_usecases.clone();
                    async move { health_response(usecases).await }
                });
                route.get("/", || async { serve_dashboard_asset("index.html") });
                let home_page_usecases = usecases.clone();
                let home_page_validator = Arc::clone(&session_validator);
                let home_page_csrf = Arc::clone(&csrf_guard);
                route
                    .get("/dashboard/", move |request: Request| {
                        let usecases = home_page_usecases.clone();
                        let validator = Arc::clone(&home_page_validator);
                        let csrf = Arc::clone(&home_page_csrf);
                        async move {
                            if request.uri().path() == "/dashboard" {
                                let mut response =
                                    Response::new(laravel::axum::body::Body::empty());
                                *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
                                response.headers_mut().insert(
                                    header::LOCATION,
                                    HeaderValue::from_static("/dashboard/"),
                                );
                                return response;
                            }
                            if !is_inertia_page_request(&request) {
                                return serve_dashboard_asset("index.html");
                            }
                            if !inertia_page_is_authenticated(&request, &validator).await {
                                return inertia_redirect("/login");
                            }

                            let health = response_json_value(
                                health_response(usecases.clone()).await.into_http(),
                            )
                            .await;
                            let api_keys = api_keys::list_api_keys(
                                internal_get_request(&request, "/api/api-keys?limit=1&offset=0"),
                                usecases.clone(),
                                Arc::clone(&validator),
                                Arc::clone(&csrf),
                            )
                            .await
                            .into_http();
                            let api_key_count = response_json_value(api_keys)
                                .await
                                .and_then(|value| value["pagination"]["total"].as_u64());
                            let summary_start = usage_query_uri(
                                "/api/usage/summary",
                                Utc::now() - Duration::hours(24),
                            );
                            let usage = usage::usage_summary(
                                internal_get_request(&request, &summary_start),
                                usecases.clone(),
                                Arc::clone(&validator),
                            )
                            .await
                            .into_http();
                            let usage = response_json_value(usage).await;
                            let cost_start =
                                usage_query_uri("/api/usage/cost", Utc::now() - Duration::days(7));
                            let cost = usage::usage_cost(
                                internal_get_request(&request, &cost_start),
                                usecases,
                                validator,
                            )
                            .await
                            .into_http();
                            let cost = response_json_value(cost).await;

                            laravel::inertia::render(
                                "Home",
                                laravel::inertia::props! {
                                    health => health,
                                    apiKeyCount => api_key_count,
                                    usage => usage,
                                    cost => cost
                                },
                            )
                            .into_response()
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let providers_page_usecases = usecases.clone();
                let providers_page_validator = Arc::clone(&session_validator);
                let providers_page_csrf = Arc::clone(&csrf_guard);
                route
                    .get("/dashboard/providers", move |request: Request| {
                        let usecases = providers_page_usecases.clone();
                        let validator = Arc::clone(&providers_page_validator);
                        let csrf = Arc::clone(&providers_page_csrf);
                        async move {
                            let response =
                                providers::list_providers(request, usecases, validator, csrf).await;
                            if response.status() == StatusCode::UNAUTHORIZED {
                                return inertia_redirect("/login");
                            }
                            if !response.status().is_success() {
                                return response;
                            }

                            let body = match laravel::axum::body::to_bytes(
                                response.into_http().into_body(),
                                1_048_576,
                            )
                            .await
                            {
                                Ok(body) => body,
                                Err(_) => {
                                    return json_response(
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        json!({"error": "dashboard_page_failed"}),
                                    );
                                }
                            };
                            let provider_data = match serde_json::from_slice::<Value>(&body) {
                                Ok(provider_data) => provider_data,
                                Err(_) => {
                                    return json_response(
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        json!({"error": "dashboard_page_failed"}),
                                    );
                                }
                            };
                            laravel::inertia::render(
                                "Providers",
                                laravel::inertia::props! {
                                    providers => provider_data,
                                    providerDescriptors => providers::provider_descriptors()
                                },
                            )
                            .into_response()
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let provider_details_usecases = usecases.clone();
                let quota_page_usecases = usecases.clone();
                let quota_page_validator = Arc::clone(&session_validator);
                let quota_page_csrf = Arc::clone(&csrf_guard);
                route
                    .get("/dashboard/providers/quota", move |request: Request| {
                        let usecases = quota_page_usecases.clone();
                        let validator = Arc::clone(&quota_page_validator);
                        let csrf = Arc::clone(&quota_page_csrf);
                        async move {
                            if !is_inertia_page_request(&request) {
                                return serve_dashboard_asset("index.html");
                            }
                            let response =
                                provider_quota::provider_quota(request, usecases, validator, csrf)
                                    .await;
                            if response.status() == StatusCode::UNAUTHORIZED {
                                return inertia_redirect("/login");
                            }
                            let quota = if response.status().is_success() {
                                let body = match laravel::axum::body::to_bytes(
                                    response.into_http().into_body(),
                                    2_097_152,
                                )
                                .await
                                {
                                    Ok(body) => body,
                                    Err(_) => {
                                        return json_response(
                                            StatusCode::INTERNAL_SERVER_ERROR,
                                            json!({"error": "dashboard_page_failed"}),
                                        );
                                    }
                                };
                                serde_json::from_slice::<Value>(&body).ok()
                            } else {
                                None
                            };
                            let error = quota.is_none().then_some("quota_unavailable");
                            laravel::inertia::render(
                                "ProvidersQuota",
                                laravel::inertia::props! {
                                    quota => quota,
                                    error => error
                                },
                            )
                            .into_response()
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let provider_details_validator = Arc::clone(&session_validator);
                let provider_details_csrf = Arc::clone(&csrf_guard);
                route
                    .get(
                        "/dashboard/providers/{provider_kind}",
                        move |Params(provider_kind): Params<String>, request: Request| {
                            let usecases = provider_details_usecases.clone();
                            let validator = Arc::clone(&provider_details_validator);
                            let csrf = Arc::clone(&provider_details_csrf);
                            async move {
                                if !is_inertia_page_request(&request) {
                                    return serve_dashboard_asset("index.html");
                                }
                                let response =
                                    providers::list_providers(request, usecases, validator, csrf)
                                        .await;
                                if response.status() == StatusCode::UNAUTHORIZED {
                                    return inertia_redirect("/login");
                                }
                                if !response.status().is_success() {
                                    return response;
                                }
                                let body = match laravel::axum::body::to_bytes(
                                    response.into_http().into_body(),
                                    1_048_576,
                                )
                                .await
                                {
                                    Ok(body) => body,
                                    Err(_) => {
                                        return json_response(
                                            StatusCode::INTERNAL_SERVER_ERROR,
                                            json!({"error": "dashboard_page_failed"}),
                                        );
                                    }
                                };
                                let connections = match serde_json::from_slice::<Value>(&body) {
                                    Ok(Value::Array(connections)) => connections,
                                    _ => {
                                        return json_response(
                                            StatusCode::INTERNAL_SERVER_ERROR,
                                            json!({"error": "dashboard_page_failed"}),
                                        );
                                    }
                                };
                                let descriptors = providers::provider_descriptors();
                                if !descriptors.iter().any(|descriptor| {
                                    descriptor["id"].as_str() == Some(&provider_kind)
                                }) {
                                    return inertia_redirect("/dashboard/providers");
                                }
                                let connections = connections
                                    .into_iter()
                                    .filter(|connection| {
                                        connection["providerKind"].as_str() == Some(&provider_kind)
                                    })
                                    .collect::<Vec<_>>();
                                laravel::inertia::render(
                                    "ProviderDetails",
                                    laravel::inertia::props! {
                                        providerKind => provider_kind,
                                        providers => connections,
                                        providerDescriptors => descriptors
                                    },
                                )
                                .into_response()
                            }
                        },
                    )
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));

                let endpoints_page_validator = Arc::clone(&session_validator);
                route
                    .get("/dashboard/endpoints", move |request: Request| {
                        let validator = Arc::clone(&endpoints_page_validator);
                        async move {
                            if !is_inertia_page_request(&request) {
                                return serve_dashboard_asset("index.html");
                            }
                            if !inertia_page_is_authenticated(&request, &validator).await {
                                return inertia_redirect("/login");
                            }
                            laravel::inertia::render("Endpoints", laravel::inertia::props! {})
                                .into_response()
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let settings_page_usecases = usecases.clone();
                let settings_page_validator = Arc::clone(&session_validator);
                let settings_page_runtime = Arc::clone(&runtime_settings);
                route
                    .get("/dashboard/settings", move |request: Request| {
                        let usecases = settings_page_usecases.clone();
                        let validator = Arc::clone(&settings_page_validator);
                        let runtime_settings = Arc::clone(&settings_page_runtime);
                        async move {
                            if !is_inertia_page_request(&request) {
                                return serve_dashboard_asset("index.html");
                            }
                            if !inertia_page_is_authenticated(&request, &validator).await {
                                return inertia_redirect("/login");
                            }
                            let health =
                                response_json_value(health_response(usecases).await.into_http())
                                    .await;
                            laravel::inertia::render(
                                "Settings",
                                laravel::inertia::props! {
                                    health => health,
                                    runtimeSettings => runtime_settings.as_ref()
                                },
                            )
                            .into_response()
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let api_keys_page_usecases = usecases.clone();
                let usage_page_usecases = usecases.clone();
                let usage_page_validator = Arc::clone(&session_validator);
                route
                    .get("/dashboard/usage", move |request: Request| {
                        let usecases = usage_page_usecases.clone();
                        let validator = Arc::clone(&usage_page_validator);
                        async move { usage_page_response(request, usecases, validator).await }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let api_keys_page_validator = Arc::clone(&session_validator);
                let api_keys_page_csrf = Arc::clone(&csrf_guard);
                route
                    .get("/dashboard/api-keys", move |request: Request| {
                        let usecases = api_keys_page_usecases.clone();
                        let validator = Arc::clone(&api_keys_page_validator);
                        let csrf = Arc::clone(&api_keys_page_csrf);
                        async move {
                            api_keys_page_response(request, usecases, validator, csrf, false).await
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let api_keys_new_usecases = usecases.clone();
                let api_keys_new_validator = Arc::clone(&session_validator);
                let api_keys_new_csrf = Arc::clone(&csrf_guard);
                route
                    .get("/dashboard/api-keys/new", move |request: Request| {
                        let usecases = api_keys_new_usecases.clone();
                        let validator = Arc::clone(&api_keys_new_validator);
                        let csrf = Arc::clone(&api_keys_new_csrf);
                        async move {
                            api_keys_page_response(request, usecases, validator, csrf, true).await
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                route.get(
                    "/assets/{*path}",
                    |Params(path): Params<String>| async move {
                        serve_dashboard_asset(&format!("assets/{path}"))
                    },
                );
                route.get(
                    "/dashboard/{*path}",
                    |Params(path): Params<String>| async move {
                        if path.is_empty() {
                            let mut response = Response::new(laravel::axum::body::Body::empty());
                            *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
                            response
                                .headers_mut()
                                .insert(header::LOCATION, HeaderValue::from_static("/dashboard/"));
                            response
                        } else if path.starts_with("assets/")
                            || path
                                .rsplit('/')
                                .next()
                                .is_some_and(|part| part.contains('.'))
                        {
                            serve_dashboard_asset(&path)
                        } else {
                            serve_dashboard_asset("index.html")
                        }
                    },
                );

                let status_usecases = usecases.clone();
                route.get("/api/bootstrap/status", move || {
                    let usecases = status_usecases.clone();
                    async move {
                        match usecases.bootstrap_status.execute().await {
                            Ok(state) => Json(state).into_response(),
                            Err(_) => (
                                laravel::axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({
                                    "error": "bootstrap_status_failed",
                                    "message": "Unable to read bootstrap state."
                                })),
                            )
                                .into_response(),
                        }
                    }
                });

                let login_csrf_guard = Arc::clone(&csrf_guard);
                let login_page_usecases = usecases.clone();
                route
                    .get("/login", move |request: Request| {
                        let csrf_guard = Arc::clone(&login_csrf_guard);
                        let usecases = login_page_usecases.clone();
                        async move {
                            let auth_token = cookie_value(request.headers(), "auth_token");
                            let incoming_csrf = cookie_value(request.headers(), "csrf_token");
                            let token = match csrf_guard
                                .token_for_session(incoming_csrf.as_deref(), auth_token.as_deref())
                            {
                                Ok(token) => token,
                                Err(_) => {
                                    return (
                                        laravel::axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                        Json(json!({
                                            "error": "internal_error",
                                            "message": "Failed to generate CSRF token."
                                        })),
                                    )
                                        .into_response();
                                }
                            };
                            let cookie = csrf_guard.build_cookie_header(&token, is_secure());
                            if is_inertia_page_request(&request) {
                                let bootstrap_required = usecases
                                    .bootstrap_status
                                    .execute()
                                    .await
                                    .is_ok_and(|status| !status.is_initialized);
                                let mut response = laravel::inertia::render(
                                    "Login",
                                    laravel::inertia::props! {
                                        bootstrapRequired => bootstrap_required,
                                        errors => json!({})
                                    },
                                )
                                .into_response();
                                response.headers_mut().insert(
                                    header::SET_COOKIE,
                                    HeaderValue::from_str(&cookie)
                                        .expect("generated CSRF cookie is valid"),
                                );
                                return response;
                            }

                            let mut response = Json(json!({"csrf_token": token})).into_response();
                            response.headers_mut().insert(
                                header::SET_COOKIE,
                                HeaderValue::from_str(&cookie)
                                    .expect("generated CSRF cookie is valid"),
                            );
                            response
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));
                let setup_usecases = usecases.clone();
                let setup_csrf_guard = Arc::clone(&csrf_guard);
                route
                    .post("/api/bootstrap/setup", move |request: Request| {
                        let usecases = setup_usecases.clone();
                        let csrf_guard = Arc::clone(&setup_csrf_guard);
                        async move {
                            let context = match validate_csrf(&request, &csrf_guard, true) {
                                Ok(context) => context,
                                Err(response) => return *response,
                            };
                            let response = setup_response(request, usecases).await;
                            append_csrf_rotation(
                                response,
                                &csrf_guard,
                                context.rotated_token.as_deref(),
                            )
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));

                let login_usecases = usecases.clone();
                let login_csrf_guard = Arc::clone(&csrf_guard);
                let login_limiter = Arc::clone(&login_rate_limiter);
                route
                    .post("/login", move |request: Request| {
                        let usecases = login_usecases.clone();
                        let csrf_guard = Arc::clone(&login_csrf_guard);
                        let limiter = Arc::clone(&login_limiter);
                        async move {
                            if let Err(response) = validate_csrf(&request, &csrf_guard, false) {
                                return *response;
                            }
                            login_response(request, usecases, csrf_guard, limiter).await
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));

                let me_validator = Arc::clone(&session_validator);
                let bootstrap_gate = BootstrapGate::new(usecases.clone());
                route
                    .get("/api/me", move |request: Request| {
                        let validator = Arc::clone(&me_validator);
                        async move { me_response(request, validator).await }
                    })
                    .middleware(bootstrap_gate.clone());

                let logout_usecases = usecases.clone();
                let logout_validator = Arc::clone(&session_validator);
                let logout_csrf_guard = Arc::clone(&csrf_guard);
                route
                    .post("/logout", move |request: Request| {
                        let usecases = logout_usecases.clone();
                        let validator = Arc::clone(&logout_validator);
                        let csrf_guard = Arc::clone(&logout_csrf_guard);
                        async move {
                            if let Err(response) = validate_csrf(&request, &csrf_guard, false) {
                                return *response;
                            }
                            logout_response(request, usecases, validator, csrf_guard).await
                        }
                    })
                    .middleware(laravel::inertia::middleware(RookInertia::new(Arc::clone(
                        &session_validator,
                    ))));

                route.middleware(bootstrap_gate).group(|route| {
                    provider_quota::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );
                    telemetry::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );
                    rate_limits::register(
                        route,
                        rate_limit_rules_store.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    providers::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    api_keys::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                        Arc::clone(&api_key_rate_limiter),
                        rate_limit_rules_store.clone(),
                    );

                    gateway::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&api_key_rate_limiter),
                        rate_limit_rules_store.clone(),
                    );
                    messages::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&api_key_rate_limiter),
                        rate_limit_rules_store.clone(),
                    );

                    usage::register(route, usecases.clone(), Arc::clone(&session_validator));
                    cache::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    oauth::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    codex::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    siwc::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    aliases::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    combos::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    playground::register(
                        route,
                        usecases.clone(),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );

                    settings::register(
                        route,
                        Arc::clone(&runtime_settings),
                        Arc::clone(&session_validator),
                        Arc::clone(&csrf_guard),
                    );
                });
            });
        })
        .create()
}

#[derive(Deserialize)]
struct BootstrapSetupRequest {
    setup_token: String,
    password: String,
}

struct CsrfContext {
    rotated_token: Option<String>,
}

#[derive(Clone)]
struct BootstrapGate {
    usecases: Arc<rook_usecases::RookUsecases>,
}

impl BootstrapGate {
    fn new(usecases: Arc<rook_usecases::RookUsecases>) -> Self {
        Self { usecases }
    }
}

impl Middleware for BootstrapGate {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        match self.usecases.bootstrap_status.execute().await {
            Ok(state) if state.is_initialized => Ok(next.run(request).await),
            Ok(_) => Ok(json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "error": "bootstrap_required",
                    "message": "Rook is in bootstrap mode. Set the admin password before using this endpoint."
                }),
            )),
            Err(_) => Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "bootstrap_status_failed",
                    "message": "Unable to read bootstrap state."
                }),
            )),
        }
    }
}

fn validate_csrf(
    request: &Request,
    guard: &CsrfGuard,
    rotate: bool,
) -> Result<CsrfContext, Box<Response>> {
    let cookie = cookie_value(request.headers(), "csrf_token");
    let auth_token = cookie_value(request.headers(), "auth_token");
    let header = request
        .headers()
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok());
    match guard.validate_for(cookie.as_deref(), header, auth_token.as_deref()) {
        CsrfValidation::Valid => {
            let rotated_token = if rotate {
                Some(
                    guard
                        .generate_token_for(auth_token.as_deref())
                        .map_err(|_| {
                            Box::new(json_response(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({
                                    "error": "internal_error",
                                    "message": "An internal error occurred."
                                }),
                            ))
                        })?,
                )
            } else {
                None
            };
            Ok(CsrfContext { rotated_token })
        }
        CsrfValidation::MissingCookie | CsrfValidation::MissingHeader => {
            Err(Box::new(json_response(
                StatusCode::FORBIDDEN,
                json!({"error": "csrf_missing", "message": "CSRF token required"}),
            )))
        }
        CsrfValidation::Mismatch => Err(Box::new(json_response(
            StatusCode::FORBIDDEN,
            json!({"error": "csrf_mismatch", "message": "CSRF token mismatch"}),
        ))),
    }
}

async fn setup_response(request: Request, usecases: Arc<rook_usecases::RookUsecases>) -> Response {
    let inertia_request = request
        .headers()
        .get("x-inertia")
        .is_some_and(|value| value == "true");
    let body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            if inertia_request {
                return inertia_setup_error(true, "setup_token", "invalid_request");
            }
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "message": "Invalid JSON request body."}),
            );
        }
    };
    let body: BootstrapSetupRequest = match serde_json::from_value(body) {
        Ok(body) => body,
        Err(_) => {
            if inertia_request {
                return inertia_setup_error(true, "setup_token", "invalid_request");
            }
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "message": "Invalid JSON request body."}),
            );
        }
    };
    let Some(expected_setup_token) = usecases.setup_token.read().await.clone() else {
        return match usecases.bootstrap_status.execute().await {
            Ok(state) if state.is_initialized => {
                if inertia_request {
                    inertia_setup_error(false, "setup_token", "already_initialized")
                } else {
                    json_response(
                        StatusCode::CONFLICT,
                        json!({
                            "error": "already_initialized",
                            "message": "Bootstrap has already been completed."
                        }),
                    )
                }
            }
            Ok(_) => {
                if inertia_request {
                    inertia_setup_error(true, "setup_token", "setup_token_missing")
                } else {
                    json_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({
                            "error": "setup_token_missing",
                            "message": "No setup token is active."
                        }),
                    )
                }
            }
            Err(_) => {
                if inertia_request {
                    inertia_setup_error(true, "setup_token", "bootstrap_status_failed")
                } else {
                    json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": "bootstrap_status_failed", "message": "Unable to read bootstrap state."}),
                    )
                }
            }
        };
    };
    let result = usecases
        .bootstrap_status
        .setup(
            rook_usecases::BootstrapSetupInput {
                setup_token: body.setup_token,
                expected_setup_token,
                new_password: body.password,
            },
            &usecases.set_admin_password,
            usecases.manage_api_keys.as_ref(),
        )
        .await;
    match result {
        Ok(output) => {
            *usecases.setup_token.write().await = None;
            if inertia_request {
                laravel::inertia::render(
                    "Login",
                    laravel::inertia::props! {
                        bootstrapRequired => false,
                        errors => json!({})
                    },
                )
                .into_response()
            } else {
                json_response(StatusCode::OK, json!({"api_key": output.api_key}))
            }
        }
        Err(error) => {
            let (status, code, message) = match error {
                rook_usecases::BootstrapSetupError::AlreadyInitialized => {
                    (
                        StatusCode::CONFLICT,
                        "already_initialized",
                        "Bootstrap has already been completed.",
                    )
                }
                rook_usecases::BootstrapSetupError::InvalidSetupToken => {
                    (
                        StatusCode::UNAUTHORIZED,
                        "invalid_setup_token",
                        "The setup token is invalid.",
                    )
                }
                rook_usecases::BootstrapSetupError::AdminUserMissing => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "admin_user_missing",
                    "The admin account is not ready.",
                ),
                rook_usecases::BootstrapSetupError::ApiKeysDisabled => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "api_keys_disabled",
                    "API keys are disabled.",
                ),
                rook_usecases::BootstrapSetupError::SetAdminPassword(
                    rook_usecases::SetAdminPasswordError::WeakPassword,
                ) => (
                    StatusCode::BAD_REQUEST,
                    "weak_password",
                    "Password must be at least 12 characters and include uppercase, lowercase, a number, and a symbol.",
                ),
                rook_usecases::BootstrapSetupError::SetAdminPassword(
                    rook_usecases::SetAdminPasswordError::AdminNotFound,
                ) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "admin_user_missing",
                    "The admin account is not ready.",
                ),
                rook_usecases::BootstrapSetupError::SetAdminPassword(_)
                | rook_usecases::BootstrapSetupError::ManageApiKeys(_)
                | rook_usecases::BootstrapSetupError::UserRepository(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "bootstrap_setup_failed",
                    "Unable to complete bootstrap setup.",
                ),
            };
            if inertia_request {
                let bootstrap_required = code != "already_initialized";
                let field = if code == "weak_password" {
                    "password"
                } else {
                    "setup_token"
                };
                return inertia_setup_error(bootstrap_required, field, code);
            }
            json_response(status, json!({"error": code, "message": message}))
        }
    }
}

fn inertia_setup_error(bootstrap_required: bool, field: &str, error_code: &str) -> Response {
    let mut errors = serde_json::Map::new();
    errors.insert(field.to_owned(), Value::String(error_code.to_owned()));
    laravel::inertia::render(
        "Login",
        laravel::inertia::props! {
            bootstrapRequired => bootstrap_required,
            errors => Value::Object(errors)
        },
    )
    .into_response()
}

fn append_csrf_rotation(
    mut response: Response,
    guard: &CsrfGuard,
    token: Option<&str>,
) -> Response {
    let Some(token) = token else {
        return response;
    };
    let cookie = guard.build_cookie_header(token, is_secure());
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    if let Ok(token) = HeaderValue::from_str(token) {
        response.headers_mut().insert("x-csrf-token", token);
    }
    response
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

async fn login_response(
    request: Request,
    usecases: Arc<rook_usecases::RookUsecases>,
    csrf_guard: Arc<CsrfGuard>,
    limiter: Arc<LoginRateLimiter>,
) -> Response {
    let inertia_request = request
        .headers()
        .get("x-inertia")
        .is_some_and(|value| value == "true");
    let ip = request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(address)| address.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    if let Err(error) = limiter.check(ip).await {
        let mut response = json_response(
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error": "rate_limited", "message": "Too many login attempts."}),
        );
        if let Ok(value) = HeaderValue::from_str(&error.retry_after_secs.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return response;
    }

    let body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "message": "Invalid JSON request body."}),
            );
        }
    };
    let body: LoginRequest = match serde_json::from_value(body) {
        Ok(body) => body,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "message": "Invalid JSON request body."}),
            );
        }
    };

    let output = match usecases
        .login
        .execute(rook_usecases::LoginInput {
            username: body.username,
            password: body.password,
        })
        .await
    {
        Ok(output) => output,
        Err(rook_usecases::LoginError::PasswordNotSet) => {
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({
                    "error": "password_not_set",
                    "message": "Admin password not set. Please set via TUI or first-time setup."
                }),
            );
        }
        Err(rook_usecases::LoginError::InvalidCredentials) => {
            if inertia_request {
                return laravel::inertia::render(
                    "Login",
                    laravel::inertia::props! {
                        bootstrapRequired => false,
                        errors => json!({"password": "invalid_credentials"})
                    },
                )
                .into_response();
            }
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({
                    "error": "invalid_credentials",
                    "message": "Invalid username or password."
                }),
            );
        }
        Err(_) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": "An internal error occurred."}),
            );
        }
    };

    let csrf_token = match csrf_guard.generate_token_for(Some(&output.token)) {
        Ok(token) => token,
        Err(_) => {
            let _ = usecases
                .logout
                .execute(rook_usecases::LogoutInput {
                    session_id: output.session_id.clone(),
                })
                .await;
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": "An internal error occurred."}),
            );
        }
    };
    let mut response = if inertia_request {
        let mut response = Response::new(laravel::axum::body::Body::empty());
        *response.status_mut() = StatusCode::CONFLICT;
        response.headers_mut().insert(
            "x-inertia-location",
            HeaderValue::from_static("/dashboard/"),
        );
        response
    } else {
        json_response(
            StatusCode::OK,
            json!({
                "session_id": output.session_id.to_string(),
                "expires_at": output.expires_at.to_rfc3339(),
                "csrf_token": csrf_token
            }),
        )
    };
    append_set_cookie(
        &mut response,
        &format!(
            "auth_token={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=86400{}",
            output.token,
            if is_secure() { "; Secure" } else { "" }
        ),
    );
    append_set_cookie(
        &mut response,
        &csrf_guard.build_cookie_header(&csrf_token, is_secure()),
    );
    append_header(&mut response, "x-csrf-token", &csrf_token);
    response
}

async fn me_response(request: Request, validator: Arc<rook_usecases::ValidateSession>) -> Response {
    let Some(token) = cookie_value(request.headers(), "auth_token") else {
        return authentication_error_response(
            StatusCode::UNAUTHORIZED,
            "MISSING_AUTH_TOKEN",
            "Missing auth token",
        );
    };
    match validator.execute(&token).await {
        Ok(Some(validated)) => json_response(
            StatusCode::OK,
            json!({"username": validated.username, "displayName": "Rook Admin"}),
        ),
        Ok(None) | Err(rook_usecases::ValidateSessionError::InvalidTokenFormat) => json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error": "invalid_session", "message": "Session is invalid or expired."}),
        ),
        Err(_) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "internal_error", "message": "An internal error occurred."}),
        ),
    }
}

async fn logout_response(
    request: Request,
    usecases: Arc<rook_usecases::RookUsecases>,
    validator: Arc<rook_usecases::ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    let inertia_request = request
        .headers()
        .get("x-inertia")
        .is_some_and(|value| value == "true");
    let Some(token) = cookie_value(request.headers(), "auth_token") else {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error": "missing_token", "message": "No auth token provided."}),
        );
    };
    match validator.execute(&token).await {
        Ok(Some(validated)) => {
            if usecases
                .logout
                .execute(rook_usecases::LogoutInput {
                    session_id: validated.session.id,
                })
                .await
                .is_err()
            {
                return json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "logout_failed", "message": "Unable to revoke session."}),
                );
            }
        }
        Ok(None) => {}
        Err(rook_usecases::ValidateSessionError::InvalidTokenFormat) => {
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({"error": "invalid_token", "message": "Invalid token format."}),
            );
        }
        Err(_) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": "An internal error occurred."}),
            );
        }
    }

    let mut response = if inertia_request {
        let mut response = Response::new(laravel::axum::body::Body::empty());
        *response.status_mut() = StatusCode::CONFLICT;
        response
            .headers_mut()
            .insert("x-inertia-location", HeaderValue::from_static("/login"));
        response
    } else {
        json_response(
            StatusCode::OK,
            json!({"message": "Logged out successfully."}),
        )
    };
    append_set_cookie(
        &mut response,
        &format!(
            "auth_token=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
            if is_secure() { "; Secure" } else { "" }
        ),
    );
    if let Ok(token) = csrf_guard.generate_token() {
        append_set_cookie(
            &mut response,
            &csrf_guard.build_cookie_header(&token, is_secure()),
        );
        append_header(&mut response, "x-csrf-token", &token);
    }
    response
}

fn append_set_cookie(response: &mut Response, cookie: &str) {
    if let Ok(cookie) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
}

fn append_header(response: &mut Response, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().insert(name, value);
    }
}

async fn health_response(usecases: Arc<rook_usecases::RookUsecases>) -> Response {
    let statuses = usecases.health_check.health().await;
    let all_healthy = statuses.iter().all(HealthStatus::is_healthy);
    let status = if statuses.is_empty() {
        "no_providers_configured"
    } else if all_healthy {
        "healthy"
    } else {
        "degraded"
    };

    let circuit_states = usecases.fallback_router.circuit_states();
    let circuit_map: std::collections::HashMap<_, _> = circuit_states.into_iter().collect();
    let cache_stats =
        usecases
            .route_request
            .cache()
            .stats()
            .await
            .unwrap_or(rook_core::CacheStats {
                hits: 0,
                misses: 0,
                evictions: 0,
                entries: 0,
                max_entries: 0,
                token_cache: rook_core::TokenCacheStats::default(),
            });

    Json(json!({
        "status": status,
        "app_name": "Rook",
        "version": env!("CARGO_PKG_VERSION"),
        "providers": statuses.iter().map(|provider_status| {
            let provider_id = provider_status.provider_id();
            let circuit_state = circuit_map.get(provider_id);
            let mut provider_json = json!({
                "id": provider_id.to_string(),
                "healthy": provider_status.is_healthy(),
                "latency_ms": provider_status.latency_ms(),
                "last_error": provider_status.last_error(),
            });

            if let Some(state) = circuit_state {
                provider_json["circuit_state"] = json!(
                    if state.is_open { "open" } else { "closed" }
                );
                provider_json["failure_count"] = json!(state.failures);
                provider_json["cooldown_until"] = json!(state.cooldown_until);
            }

            if let Some(telemetry) = usecases.route_request.telemetry() {
                if let Some(latency_stats) = telemetry.compute_latency_percentiles(provider_id) {
                    provider_json["latency_p95_ms"] = json!(latency_stats.p95);
                    provider_json["latency_avg_ms"] = json!(latency_stats.avg);
                }
            }

            provider_json
        }).collect::<Vec<_>>(),
        "cache_stats": {
            "hits": cache_stats.hits,
            "misses": cache_stats.misses,
            "evictions": cache_stats.evictions,
            "entries": cache_stats.entries,
            "max_entries": cache_stats.max_entries,
            "hit_rate": cache_stats.hit_rate(),
            "utilization": cache_stats.utilization(),
        }
    }))
    .into_response()
}

fn serve_dashboard_asset(path: &str) -> Response {
    let normalized = path.strip_prefix('/').unwrap_or(path);
    if let Some(asset) = DashboardAssets::get(normalized) {
        let content_type = mime_guess::from_path(normalized).first_or_octet_stream();
        let content_type = if content_type.as_ref() == "text/html" {
            "text/html; charset=utf-8"
        } else {
            content_type.as_ref()
        };
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, dashboard_cache_control(normalized)),
            ],
            laravel::axum::body::Bytes::copy_from_slice(&asset.data),
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

fn dashboard_cache_control(path: &str) -> &'static str {
    if path == "index.html" {
        return "no-cache";
    }

    if path.starts_with("assets/") && has_content_hash(path) {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    }
}

fn has_content_hash(path: &str) -> bool {
    let filename = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, extension)) = filename.rsplit_once('.') else {
        return false;
    };
    // Vite's Rollup output uses an eight-character URL-safe hash, which can
    // itself contain the separator. Read the hash from the end of the stem.
    const HASH_LEN: usize = 8;
    let bytes = stem.as_bytes();
    let Some(separator) = bytes.len().checked_sub(HASH_LEN + 1) else {
        return false;
    };
    separator > 0
        && !extension.is_empty()
        && bytes[separator] == b'-'
        && bytes[separator + 1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn authentication_error_response(status: StatusCode, code: &str, message: &str) -> Response {
    json_response(
        status,
        json!({
            "error": {
                "code": code,
                "message": message,
                "retry_after": null
            }
        }),
    )
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookie| {
            cookie.split(';').find_map(|part| {
                let mut pair = part.trim().splitn(2, '=');
                (pair.next() == Some(name)).then(|| pair.next().map(str::to_owned))?
            })
        })
}

fn is_secure() -> bool {
    cfg!(not(debug_assertions)) || std::env::var("ROOK_ENV").ok().as_deref() == Some("production")
}

fn is_inertia_page_request(request: &Request) -> bool {
    request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
        || request
            .headers()
            .get("x-inertia")
            .is_some_and(|value| value == "true")
}

fn inertia_redirect(location: &'static str) -> Response {
    let mut response = Response::new(laravel::axum::body::Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static(location));
    response
}

fn internal_get_request(request: &Request, uri: &str) -> Request {
    let mut internal = laravel::axum::http::Request::new(laravel::axum::body::Body::empty());
    *internal.method_mut() = laravel::axum::http::Method::GET;
    *internal.uri_mut() = uri.parse().expect("internal dashboard URI is valid");
    *internal.headers_mut() = request.headers().clone();
    Request::from_http(internal)
}

async fn response_json_value(response: laravel::axum::response::Response) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    let body = laravel::axum::body::to_bytes(response.into_body(), 2_097_152)
        .await
        .ok()?;
    serde_json::from_slice(&body).ok()
}

async fn inertia_page_is_authenticated(
    request: &Request,
    validator: &rook_usecases::ValidateSession,
) -> bool {
    let Some(token) = cookie_value(request.headers(), "auth_token") else {
        return false;
    };
    matches!(validator.execute(&token).await, Ok(Some(_)))
}

fn usage_query_uri(endpoint: &str, start: chrono::DateTime<Utc>) -> String {
    let start = start.to_rfc3339().replace('+', "%2B").replace(':', "%3A");
    format!("{endpoint}?start={start}")
}

async fn api_keys_page_response(
    request: Request,
    usecases: Arc<rook_usecases::RookUsecases>,
    validator: Arc<rook_usecases::ValidateSession>,
    csrf: Arc<CsrfGuard>,
    open_create_modal: bool,
) -> Response {
    if !is_inertia_page_request(&request) {
        return serve_dashboard_asset("index.html");
    }
    let response = api_keys::list_api_keys(
        internal_get_request(&request, "/api/api-keys?limit=20&offset=0"),
        usecases,
        validator,
        csrf,
    )
    .await;
    if response.status() == StatusCode::UNAUTHORIZED {
        return inertia_redirect("/login");
    }

    let (api_keys, pagination, load_error) = if response.status().is_success() {
        let body = match laravel::axum::body::to_bytes(response.into_http().into_body(), 2_097_152)
            .await
        {
            Ok(body) => body,
            Err(_) => {
                return json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "dashboard_page_failed"}),
                );
            }
        };
        match serde_json::from_slice::<Value>(&body) {
            Ok(data) => (
                data.get("keys").cloned().unwrap_or_else(|| json!([])),
                data.get("pagination")
                    .cloned()
                    .unwrap_or_else(|| json!({"total": 0, "limit": 20, "offset": 0})),
                None,
            ),
            Err(_) => (
                json!([]),
                json!({"total": 0, "limit": 20, "offset": 0}),
                Some("api_keys_unavailable"),
            ),
        }
    } else {
        (
            json!([]),
            json!({"total": 0, "limit": 20, "offset": 0}),
            Some("api_keys_unavailable"),
        )
    };

    laravel::inertia::render(
        "ApiKeys",
        laravel::inertia::props! {
            apiKeys => api_keys,
            pagination => pagination,
            loadError => load_error,
            openCreateModal => open_create_modal
        },
    )
    .into_response()
}

async fn usage_page_response(
    request: Request,
    usecases: Arc<rook_usecases::RookUsecases>,
    validator: Arc<rook_usecases::ValidateSession>,
) -> Response {
    if !is_inertia_page_request(&request) {
        return serve_dashboard_asset("index.html");
    }
    let query = request.uri().query().unwrap_or("limit=25&offset=0");
    let query = format!("?{query}");

    let list = usage::list_usage(
        internal_get_request(&request, &format!("/api/usage{query}")),
        usecases.clone(),
        Arc::clone(&validator),
    )
    .await;
    if list.status() == StatusCode::UNAUTHORIZED {
        return inertia_redirect("/login");
    }
    let list_status = list.status();
    let list = response_json_value(list.into_http()).await;

    let summary = usage::usage_summary(
        internal_get_request(&request, &format!("/api/usage/summary{query}")),
        usecases.clone(),
        Arc::clone(&validator),
    )
    .await;
    let summary_status = summary.status();
    let summary = response_json_value(summary.into_http()).await;

    let cost = usage::usage_cost(
        internal_get_request(&request, &format!("/api/usage/cost{query}")),
        usecases,
        validator,
    )
    .await;
    let cost_status = cost.status();
    let cost = response_json_value(cost.into_http()).await;

    let availability =
        if [list_status, summary_status, cost_status].contains(&StatusCode::SERVICE_UNAVAILABLE) {
            "unavailable"
        } else if list.is_some() && summary.is_some() && cost.is_some() {
            "available"
        } else {
            "error"
        };
    let error = (availability == "error").then_some("usage_load_failed");
    let list = list.unwrap_or_else(|| json!({"entries": [], "total": 0}));
    let initial_state = json!({
        "entries": list["entries"].clone(),
        "total": list["total"].clone(),
        "summary": summary,
        "cost": cost,
        "error": error,
        "availability": availability,
        "query": {
            "offset": list["offset"].as_u64().unwrap_or(0),
            "limit": list["limit"].as_u64().unwrap_or(25)
        }
    });

    laravel::inertia::render("Usage", laravel::inertia::props! { usage => initial_state })
        .into_response()
}

#[cfg(test)]
mod dashboard_cache_tests {
    use super::dashboard_cache_control;

    #[test]
    fn only_vite_fingerprinted_assets_are_immutable() {
        for path in ["assets/index-DJyGE_nt.js", "assets/multi-word-Ab-c_D12.js"] {
            assert_eq!(
                dashboard_cache_control(path),
                "public, max-age=31536000, immutable",
                "{path}"
            );
        }
        for path in [
            "assets/index.js",
            "assets/index-release.js",
            "icons/favicon.ico",
        ] {
            assert_eq!(
                dashboard_cache_control(path),
                "public, max-age=3600",
                "{path}"
            );
        }
        assert_eq!(dashboard_cache_control("index.html"), "no-cache");
    }
}
