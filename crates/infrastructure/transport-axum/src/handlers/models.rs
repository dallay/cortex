// models — HTTP handler for `GET /api/models`
//
// Returns the list of model ids that the dashboard can expose in the API
// key restriction UI, grouped by active provider connection. Inactive
// provider connections are filtered out, and connections whose provider
// kind is not in the model catalog are dropped (no point exposing an
// empty group).
//
// The pure aggregation logic is extracted into `compute_models_by_provider`
// so it can be unit-tested without a full Axum router.

use std::sync::Arc;

use axum::{extract::State, Json};
use rook_core::{ModelCatalogEntry, ProviderConnection};
use tracing::error;

use super::models_dto::{ListModelsResponse, ProviderModelsGroup};
use crate::HttpError;

type Usecases = Arc<rook_usecases::RookUsecases>;

/// Pure aggregation: cross active connections with the catalog and return
/// one group per active provider kind that has at least one model.
///
/// Extracted from the handler so it can be unit-tested without the
/// Axum stack. The handler below is a thin async wrapper.
pub fn compute_models_by_provider(
    connections: &[ProviderConnection],
    catalog: &[ModelCatalogEntry],
) -> Vec<ProviderModelsGroup> {
    use rook_core::ModelListing;
    let mut groups: Vec<ProviderModelsGroup> = connections
        .iter()
        .filter(|c| c.is_active)
        .map(|conn| {
            // Model listing strategy is descriptor data: deployments expose
            // their default model, supported-models providers expose their
            // declared list, everyone else reads the catalog.
            let models: Vec<String> = match conn.provider.model_listing {
                ModelListing::Deployment => conn
                    .config
                    .default_model
                    .as_ref()
                    .map(ToString::to_string)
                    .into_iter()
                    .collect(),
                ModelListing::SupportedModels => conn
                    .config
                    .supported_models
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                ModelListing::Catalog => catalog
                    .iter()
                    .filter(|entry| entry.provider_id == conn.provider.id)
                    .map(|entry| entry.model_id.clone())
                    .collect(),
            };
            ProviderModelsGroup {
                provider_id: conn.id.to_string(),
                provider_name: conn.name.clone(),
                provider_kind: conn.provider.id.to_string(),
                models,
            }
        })
        .filter(|group| !group.models.is_empty())
        .collect();

    // Stable order: sort by provider_id so the response is deterministic
    // and the dashboard doesn't reorder rows between renders.
    groups.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
    groups
}

async fn list_available_models_internal(
    usecases: &Usecases,
) -> Result<ListModelsResponse, HttpError> {
    // `manage_connections` is optional: when provider CRUD is disabled
    // (`provider_crud.enabled = false`), no `ManageConnections` is wired
    // and the repository isn't reachable. In that case there are no
    // active providers and the response is just an empty list.
    let connections: Vec<ProviderConnection> = match usecases.manage_connections.as_ref() {
        Some(mc) => mc.list().await.map_err(|e| {
            error!("list_available_models: failed to list connections: {e}");
            internal_error()
        })?,
        None => Vec::new(),
    };
    let catalog = usecases.model_catalog.list().await;
    let mut groups = compute_models_by_provider(&connections, &catalog);

    if let Some(codex) = usecases.codex_accounts.as_ref() {
        if let Ok(snapshot) = codex.list().await {
            if snapshot.enabled {
                let codex_models: Vec<String> = rook_core::codex_accounts::DEFAULT_CODEX_MODEL_IDS
                    .iter()
                    .map(|m| (*m).to_string())
                    .collect();
                for account in snapshot.accounts {
                    let label = account
                        .metadata
                        .email
                        .as_deref()
                        .or(account.metadata.name.as_deref())
                        .unwrap_or(account.id.as_str());
                    groups.push(ProviderModelsGroup {
                        provider_id: rook_core::codex_accounts::codex_provider_id_str(&account.id),
                        provider_name: format!("OpenAI Codex ({label})"),
                        provider_kind: "openai-codex".to_string(),
                        models: codex_models.clone(),
                    });
                }
                groups.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
            }
        }
    }

    Ok(ListModelsResponse { models: groups })
}

/// HTTP handler: `GET /api/models`
pub async fn list_available_models(
    State(usecases): State<Usecases>,
) -> Result<Json<ListModelsResponse>, HttpError> {
    let response = list_available_models_internal(&usecases).await?;
    Ok(Json(response))
}

fn internal_error() -> HttpError {
    error!("list_available_models: internal server error");
    HttpError {
        status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        code: "INTERNAL_ERROR",
        message: "internal server error".to_string(),
    }
}

#[cfg(test)]
mod models_aggregation_test;
