use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Response};
use rook_core::{ConnectionId, RepositoryError};
use rook_usecases::manage_connections::ManageConnectionsError;
use rook_usecases::{ManageConnections, RookUsecases};
use serde_json::json;

pub(super) type RouteResult<T> = Result<T, Box<Response>>;

pub(super) fn manage_connections<'a>(
    usecases: &'a RookUsecases,
    missing_message: &str,
) -> RouteResult<&'a ManageConnections> {
    usecases
        .manage_connections
        .as_ref()
        .ok_or_else(|| Box::new(not_found(missing_message)))
}

pub(super) fn parse_connection_id(id: &str, invalid_message: &str) -> RouteResult<ConnectionId> {
    ConnectionId::parse_str(id).map_err(|_| Box::new(validation_error(invalid_message)))
}

pub(super) fn map_error(error: ManageConnectionsError) -> Response {
    match error {
        ManageConnectionsError::Validation(error) => validation_error(error.to_string()),
        ManageConnectionsError::OAuth(_) => api_error(
            StatusCode::BAD_REQUEST,
            "OAUTH_ERROR",
            "OAuth operation failed",
        ),
        ManageConnectionsError::Repository(RepositoryError::NotFound(_))
        | ManageConnectionsError::ProviderRuntimeNotFound(_) => not_found("connection not found"),
        ManageConnectionsError::Repository(RepositoryError::DuplicateConnection(_))
        | ManageConnectionsError::Repository(RepositoryError::DuplicateId(_))
        | ManageConnectionsError::Repository(RepositoryError::StaleUpdate) => {
            api_error(StatusCode::CONFLICT, "CONFLICT", "connection conflict")
        }
        ManageConnectionsError::Repository(_)
        | ManageConnectionsError::Encryption(_)
        | ManageConnectionsError::RegistryUpdateFailed(_) => internal_error(),
    }
}

pub(super) fn validation_error(message: impl AsRef<str>) -> Response {
    api_error(
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
        message.as_ref(),
    )
}

pub(super) fn not_found(message: &str) -> Response {
    api_error(StatusCode::NOT_FOUND, "NOT_FOUND", message)
}

pub(super) fn internal_error() -> Response {
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "internal server error",
    )
}

pub(super) fn api_error(status: StatusCode, code: &'static str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}
