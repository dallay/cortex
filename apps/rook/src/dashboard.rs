// dashboard — serve embedded Vue SPA static assets
#[cfg(test)]
use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
#[cfg(test)]
use bytes::Bytes;
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "public/build"]
pub(crate) struct DashboardAssets;

pub(crate) fn embedded_vite_asset_tags() -> laravel::view::minijinja::Value {
    let tags = DashboardAssets::get("manifest.json")
        .and_then(|manifest| {
            let manifest: serde_json::Value = serde_json::from_slice(&manifest.data).ok()?;
            let entry = manifest.get("index.html")?;
            let script = entry.get("file")?.as_str()?;
            if !is_safe_vite_asset_path(script) {
                return None;
            }

            let mut tags = Vec::new();
            if let Some(stylesheets) = entry.get("css").and_then(serde_json::Value::as_array) {
                for stylesheet in stylesheets.iter().filter_map(serde_json::Value::as_str) {
                    if is_safe_vite_asset_path(stylesheet) {
                        tags.push(format!(
                            r#"<link rel="stylesheet" crossorigin href="/dashboard/{stylesheet}">"#
                        ));
                    }
                }
            }
            tags.push(format!(
                r#"<script type="module" crossorigin src="/dashboard/{script}"></script>"#
            ));
            Some(tags.join("\n"))
        })
        .unwrap_or_default();

    laravel::view::minijinja::Value::from_safe_string(tags)
}

fn is_safe_vite_asset_path(path: &str) -> bool {
    path.starts_with("assets/")
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/._-@".contains(&byte))
}

#[cfg(test)]
pub fn dashboard_routes() -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/{*path}", get(serve_assets))
}

#[cfg(test)]
async fn serve_index() -> impl IntoResponse {
    serve_dashboard_asset("index.html")
}

#[cfg(test)]
async fn serve_assets(Path(path): Path<String>) -> impl IntoResponse {
    serve_dashboard_asset(&path)
}

/// Root path handler — serves the dashboard SPA at the root URL (/)
/// This allows accessing the dashboard at http://host/ directly instead of /dashboard/
#[cfg(test)]
pub async fn root_handler() -> impl IntoResponse {
    serve_dashboard_asset("index.html")
}

#[cfg(test)]
pub fn serve_dashboard_asset(path: &str) -> impl IntoResponse {
    // Strip leading slash — RustEmbed stores paths without leading slash
    let normalized = path.strip_prefix('/').unwrap_or(path);
    match DashboardAssets::get(normalized) {
        Some(asset) => {
            let mime = mime_guess::from_path(normalized).first_or_octet_stream();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime.as_ref())],
                Bytes::copy_from_slice(&asset.data),
            )
                .into_response()
        }
        None => {
            // Fallback to index.html for SPA routing (Vue Router)
            match DashboardAssets::get("index.html") {
                Some(asset) => (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    Bytes::copy_from_slice(&asset.data),
                )
                    .into_response(),
                None => (StatusCode::NOT_FOUND, "Not found").into_response(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_safe_vite_asset_path;

    #[test]
    fn vite_asset_paths_must_stay_inside_the_embedded_assets_directory() {
        assert!(is_safe_vite_asset_path("assets/index-DJyGE_nt.js"));
        assert!(!is_safe_vite_asset_path("../index.js"));
        assert!(!is_safe_vite_asset_path("assets/../index.js"));
        assert!(!is_safe_vite_asset_path("assets/index\".js"));
    }
}
