// transport-axum — HTTP adapter exposing OpenAI-compatible API
//
// Translates between provider wire formats (OpenAI, Anthropic) and the
// internal domain model. All format-specific logic lives here.

pub mod alias_routes;
pub use anthropic_compat_transport as anthropic_adapter;
pub mod api_key_dto;
pub mod authz;
pub mod bootstrap_helpers;
pub mod codex_routes;
pub mod combo_dto;
pub mod combo_routes;
pub mod handlers;
pub mod middleware;
pub mod models_routes;
mod oauth_callback;
pub mod oauth_routes;
pub mod openai_adapter;
pub mod provider_dto;
pub mod provider_routes;
pub use openai_compat_transport::responses_adapter;
mod responses_routes;
pub use openai_compat_transport::responses_stream;
pub mod routes;

pub use middleware::{
    derive_csrf_signing_key, ApiKeyRateLimitExceeded, ApiKeyRateLimiter, CsrfGuard, IpRateLimiter,
    LoginRateLimiter, RateLimitSnapshot,
};
pub use routes::router;

use axum::{http::StatusCode, response::IntoResponse, Json};

/// Wrapper for all errors that can be returned as HTTP responses
#[derive(Debug)]
pub struct HttpError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl IntoResponse for HttpError {
    fn into_response(self) -> axum::response::Response {
        let body = serde_json::json!({
            "error": self.message,
            "code": self.code,
        });
        (self.status, Json(body)).into_response()
    }
}

impl<T: std::fmt::Display> From<T> for HttpError {
    fn from(e: T) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "INTERNAL_ERROR",
            message: e.to_string(),
        }
    }
}
