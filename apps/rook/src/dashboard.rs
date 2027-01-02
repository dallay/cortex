// dashboard — serve embedded Vue SPA static assets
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
