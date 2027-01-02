use std::sync::{Arc, Weak};

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use rook_core::{
    AuthType, ConnectionConfig, CredentialEncryptionError, Credentials, DecryptedCredentials,
    EncryptedBlob, EndpointValidation, HealthStatus, KeyManager, ModelId, OAuthTokenPort, Protocol,
    ProviderConnection, ProviderDescriptor, ProviderPort, ProviderRegistryPort,
    ProviderRepositoryPort, RepositoryError, TestStatus, ValidationError,
};
use sha2::{Digest, Sha256};
use shared_kernel::{ConnectionId, ProviderId};
use uuid::Uuid;

#[path = "manage_connections_validation.rs"]
mod manage_connections_validation;
use manage_connections_validation::{
    is_cloud_metadata_host, normalize_api_format, validate_base_fields,
    validate_provider_auth_type, validate_provider_config,
};

#[derive(Debug, thiserror::Error)]
pub enum ManageConnectionsError {
    #[error("validation error: {0}")]
    Validation(#[from] ValidationError),
    #[error("repository error: {0}")]
    Repository(#[from] RepositoryError),
    #[error("encryption error: {0}")]
    Encryption(#[from] CredentialEncryptionError),
    #[error("provider runtime not found: {0}")]
    ProviderRuntimeNotFound(ProviderId),
    #[error("registry update failed: {0}")]
    RegistryUpdateFailed(String),
    #[error("OAuth operation failed: {0}")]
    OAuth(String),
}

pub type ManageConnectionsResult<T> = Result<T, ManageConnectionsError>;

pub struct ManageConnections {
    repo: Arc<dyn ProviderRepositoryPort>,
    registry: Arc<dyn ProviderRegistryPort>,
    key_manager: Arc<dyn KeyManager>,
    builder: Arc<dyn ProviderBuilderPort>,
    oauth_token_manager: Arc<crate::oauth_tokens::OAuthTokenManager>,
    oauth_flows: DashMap<String, Arc<tokio::sync::Mutex<PendingOAuthFlow>>>,
    oauth_states: DashMap<String, String>,
    oauth_http_client: Option<reqwest::Client>,
    oauth_endpoint_overrides: OAuthEndpointOverrides,
    registry_refresh: tokio::sync::Mutex<()>,
    admission_states: DashMap<ConnectionId, Weak<crate::provider_concurrency::AdmissionState>>,
    endpoint_policy: rook_core::EndpointPolicyConfig,
    extra_providers: Option<Arc<dyn rook_core::ExtraProvidersPort>>,
}

/// Code-level test hook for OAuth HTTP endpoints.
///
/// Production uses `OAuthEndpointOverrides::default()` (empty), which keeps
/// the descriptor-declared provider endpoints. Integration tests point
/// entries at local mock servers. Values are never sourced from user input
/// or DTOs. Endpoints are keyed by canonical provider id and endpoint kind
/// (`"token"`, `"device_code"`, or loopback-only `"userinfo"`).
#[derive(Debug, Default, Clone)]
pub struct OAuthEndpointOverrides {
    pub endpoints: std::collections::HashMap<(&'static str, &'static str), String>,
}

impl OAuthEndpointOverrides {
    pub fn with_provider_endpoint(
        mut self,
        provider_id: &'static str,
        endpoint_kind: &'static str,
        url: String,
    ) -> Self {
        self.endpoints.insert((provider_id, endpoint_kind), url);
        self
    }

    fn get(&self, provider_id: &str, endpoint_kind: &str) -> Option<&String> {
        self.endpoints
            .iter()
            .find(|((id, kind), _)| *id == provider_id && *kind == endpoint_kind)
            .map(|(_, url)| url)
    }
}

impl ManageConnections {
    pub fn new(
        repo: Arc<dyn ProviderRepositoryPort>,
        registry: Arc<dyn ProviderRegistryPort>,
        key_manager: Arc<dyn KeyManager>,
        builder: Arc<dyn ProviderBuilderPort>,
    ) -> Self {
        Self::with_oauth_endpoint_overrides(
            repo,
            registry,
            key_manager,
            builder,
            OAuthEndpointOverrides::default(),
        )
    }

    pub fn with_oauth_endpoint_overrides(
        repo: Arc<dyn ProviderRepositoryPort>,
        registry: Arc<dyn ProviderRegistryPort>,
        key_manager: Arc<dyn KeyManager>,
        builder: Arc<dyn ProviderBuilderPort>,
        oauth_endpoint_overrides: OAuthEndpointOverrides,
    ) -> Self {
        let oauth_token_manager = Arc::new(
            crate::oauth_tokens::OAuthTokenManager::with_endpoint_overrides(
                repo.clone(),
                key_manager.clone(),
                crate::oauth_tokens::TokenEndpointOverrides {
                    endpoints: oauth_endpoint_overrides
                        .endpoints
                        .iter()
                        .filter(|((_, kind), _)| *kind == "token")
                        .map(|((provider_id, _), url)| (*provider_id, url.clone()))
                        .collect(),
                },
            ),
        );
        let oauth_http_client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .ok();
        Self {
            repo,
            registry,
            key_manager,
            builder,
            oauth_token_manager,
            oauth_flows: DashMap::new(),
            oauth_states: DashMap::new(),
            oauth_http_client,
            oauth_endpoint_overrides,
            registry_refresh: tokio::sync::Mutex::new(()),
            admission_states: DashMap::new(),
            endpoint_policy: rook_core::EndpointPolicyConfig::default(),
            extra_providers: None,
        }
    }

    pub fn with_endpoint_policy(mut self, policy: rook_core::EndpointPolicyConfig) -> Self {
        self.endpoint_policy = policy;
        self
    }

    pub fn with_extra_providers(
        mut self,
        extra_providers: Arc<dyn rook_core::ExtraProvidersPort>,
    ) -> Self {
        self.extra_providers = Some(extra_providers);
        self
    }

    fn policy_for(&self, id: ConnectionId) -> rook_core::EndpointPolicy {
        self.endpoint_policy.for_connection(&id.to_string())
    }

    pub fn oauth_token_port(&self) -> Arc<dyn OAuthTokenPort> {
        self.oauth_token_manager.clone()
    }

    fn admission_state_for_connection(
        &self,
        connection_id: ConnectionId,
        max_concurrent: u32,
    ) -> Arc<crate::provider_concurrency::AdmissionState> {
        let mut state = self.admission_states.entry(connection_id).or_default();
        if let Some(admission) = state.upgrade() {
            admission
        } else {
            let admission = Arc::new(crate::provider_concurrency::AdmissionState::new(
                max_concurrent,
            ));
            *state = Arc::downgrade(&admission);
            admission
        }
    }

    pub async fn refresh_expiring_oauth_tokens(&self) -> usize {
        self.oauth_token_manager.refresh_expiring().await
    }

    pub fn start_oauth_refresh_task(&self) {
        let manager = self.oauth_token_manager.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(crate::oauth_tokens::refresh_interval());
            interval.tick().await;
            loop {
                interval.tick().await;
                let refreshed = manager.refresh_expiring().await;
                if refreshed > 0 {
                    tracing::info!(refreshed, "refreshed expiring provider OAuth tokens");
                }
            }
        });
    }

    pub async fn start_oauth_flow(
        &self,
        provider: &'static ProviderDescriptor,
        request: StartOAuthFlowRequest,
    ) -> ManageConnectionsResult<OAuthFlowStart> {
        self.prune_oauth_flows().await;
        if provider.oauth.is_none() {
            return Err(ManageConnectionsError::OAuth(
                "OAuth is not supported for this provider".to_string(),
            ));
        }
        let existing_connection = match request.connection_id {
            Some(id) => {
                let connection = self.get(&id).await?.ok_or(RepositoryError::NotFound(id))?;
                if connection.provider.id != provider.id || connection.auth_type != AuthType::OAuth
                {
                    return Err(ManageConnectionsError::OAuth(
                        "connection does not match provider OAuth type".to_string(),
                    ));
                }
                Some(connection)
            }
            None => None,
        };
        let existing_oauth = existing_connection.as_ref().and_then(|connection| {
            if let Credentials::OAuth {
                oauth_client_id,
                oauth_client_secret,
                oauth_tenant_id,
                project_id,
                ..
            } = &connection.credentials
            {
                Some((
                    oauth_client_id,
                    oauth_client_secret,
                    oauth_tenant_id,
                    project_id,
                ))
            } else {
                None
            }
        });
        let provided_client_id = request.client_id.trim().to_string();
        let client_id = if provided_client_id.is_empty() {
            existing_oauth
                .map(|(client_id, ..)| client_id.clone())
                .unwrap_or_default()
        } else {
            provided_client_id
        };
        if client_id.trim().is_empty() {
            return Err(ManageConnectionsError::OAuth(
                "clientId is required".to_string(),
            ));
        }
        validate_base_fields(
            &request.provider_runtime_id,
            &request.name,
            request.priority,
            &request.config,
        )?;
        validate_provider_config(
            provider,
            &request.config,
            &rook_core::EndpointPolicy::default(),
            false,
        )?;
        let project_id = match request
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|project| !project.is_empty())
        {
            Some(project_id) => project_id.to_string(),
            None => match existing_oauth {
                Some((_, _, _, project_id)) => self.key_manager.decrypt(project_id.as_str())?,
                None => String::new(),
            },
        };
        if provider.protocol == Protocol::GeminiGenerateContent && project_id.trim().is_empty() {
            return Err(ManageConnectionsError::OAuth(
                "projectId is required for Gemini OAuth".to_string(),
            ));
        }
        if request.flow_type == OAuthFlowType::AuthorizationCode {
            validate_oauth_redirect_uri(&request.redirect_uri)?;
        }
        if request.flow_type == OAuthFlowType::DeviceCode
            && provider
                .oauth
                .and_then(|oauth| oauth.device_code_endpoint)
                .is_none()
        {
            return Err(ManageConnectionsError::OAuth(
                "Device Code is only supported for Azure OpenAI".to_string(),
            ));
        }
        if self.oauth_flows.len() >= 50 {
            return Err(ManageConnectionsError::OAuth(
                "too many pending OAuth flows".to_string(),
            ));
        }

        let tenant_id = request
            .tenant_id
            .as_deref()
            .map(str::trim)
            .filter(|tenant| !tenant.is_empty())
            .map(str::to_string)
            .or_else(|| existing_oauth.and_then(|(_, _, tenant_id, _)| tenant_id.clone()));
        let client_secret = match request
            .client_secret
            .filter(|secret| !secret.trim().is_empty())
        {
            Some(secret) => Some(secret),
            None => existing_oauth
                .and_then(|(_, secret, _, _)| secret.as_ref())
                .map(|secret| self.key_manager.decrypt(secret.as_str()))
                .transpose()?,
        };
        let scopes = oauth_scopes(provider);
        let flow_id = ConnectionId::new().to_string();
        let state = Uuid::new_v4().simple().to_string();
        let code_verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
        let pending_connection = PendingOAuthConnection {
            provider,
            provider_runtime_id: request.provider_runtime_id,
            name: request.name,
            priority: request.priority,
            is_active: request.is_active,
            config: request.config,
            client_id,
            client_secret: (request.flow_type == OAuthFlowType::AuthorizationCode)
                .then_some(client_secret)
                .flatten(),
            tenant_id,
            redirect_uri: request.redirect_uri,
            project_id,
            scopes,
            existing_connection_id: request.connection_id,
        };
        let mut pending = PendingOAuthFlow {
            flow_id: flow_id.clone(),
            state: state.clone(),
            code_verifier,
            connection: pending_connection,
            flow_type: request.flow_type,
            status: "pending".to_string(),
            message: None,
            expires_at: Utc::now().timestamp() + 600,
            device_code: None,
            poll_interval_secs: 5,
            next_poll_at: 0,
            connection_id: None,
        };

        let (
            authorization_url,
            user_code,
            verification_uri,
            message,
            interval_secs,
            expires_in_secs,
        ) = match request.flow_type {
            OAuthFlowType::AuthorizationCode => (
                Some(build_authorization_url(
                    &pending.connection,
                    &state,
                    &code_challenge,
                )?),
                None,
                None,
                None,
                None,
                600,
            ),
            OAuthFlowType::DeviceCode => {
                let device = self.request_device_code(&pending.connection).await?;
                pending.device_code = Some(device.device_code);
                pending.poll_interval_secs = device.interval.unwrap_or(5).max(1);
                pending.expires_at =
                    Utc::now().timestamp() + i64::try_from(device.expires_in).unwrap_or(600);
                pending.next_poll_at = Utc::now().timestamp() + pending.poll_interval_secs as i64;
                (
                    None,
                    Some(device.user_code),
                    device.verification_uri.or(device.verification_url),
                    device.message,
                    Some(pending.poll_interval_secs),
                    device.expires_in,
                )
            }
        };

        if request.flow_type == OAuthFlowType::AuthorizationCode {
            self.oauth_states.insert(state, flow_id.clone());
        }
        self.oauth_flows
            .insert(flow_id.clone(), Arc::new(tokio::sync::Mutex::new(pending)));
        Ok(OAuthFlowStart {
            flow_id,
            authorization_url,
            user_code,
            verification_uri,
            message,
            interval_secs,
            expires_in_secs,
        })
    }

    pub async fn complete_oauth_authorization(
        &self,
        state: &str,
        code: &str,
    ) -> ManageConnectionsResult<OAuthFlowStatus> {
        let (_, flow_id) = self.oauth_states.remove(state).ok_or_else(|| {
            ManageConnectionsError::OAuth("invalid or expired OAuth state".into())
        })?;
        let flow = self
            .oauth_flows
            .get(&flow_id)
            .map(|entry| entry.value().clone())
            .ok_or_else(|| ManageConnectionsError::OAuth("OAuth flow not found".into()))?;
        let mut flow = flow.lock().await;
        if flow.state != state
            || flow.flow_type != OAuthFlowType::AuthorizationCode
            || flow.status != "pending"
            || flow.expires_at <= Utc::now().timestamp()
        {
            flow.status = "expired".to_string();
            clear_flow_secrets(&mut flow);
            return Err(ManageConnectionsError::OAuth(
                "OAuth flow expired or already used".to_string(),
            ));
        }
        let token = match self.exchange_authorization_code(&flow, code).await {
            Ok(token) => token,
            Err(error) => {
                flow.status = "failed".to_string();
                flow.message = Some("Authorization code exchange failed".to_string());
                clear_flow_secrets(&mut flow);
                return Err(error);
            }
        };
        let connection_id = match self.persist_oauth_connection(&flow, token).await {
            Ok(id) => id,
            Err(error) => {
                flow.status = "failed".to_string();
                flow.message = Some("Provider connection could not be saved".to_string());
                clear_flow_secrets(&mut flow);
                return Err(error);
            }
        };
        flow.status = "connected".to_string();
        flow.message = Some("Provider connected successfully".to_string());
        flow.connection_id = Some(connection_id);
        clear_flow_secrets(&mut flow);
        Ok(flow_status(&flow))
    }

    pub async fn cancel_oauth_authorization(&self, state: &str) {
        let Some((_, flow_id)) = self.oauth_states.remove(state) else {
            return;
        };
        let Some(flow) = self
            .oauth_flows
            .get(&flow_id)
            .map(|entry| entry.value().clone())
        else {
            return;
        };
        let mut flow = flow.lock().await;
        flow.status = "failed".to_string();
        flow.message = Some("Authorization was cancelled".to_string());
        clear_flow_secrets(&mut flow);
    }

    pub async fn oauth_flow_status(
        &self,
        flow_id: &str,
    ) -> ManageConnectionsResult<OAuthFlowStatus> {
        let flow = self
            .oauth_flows
            .get(flow_id)
            .map(|entry| entry.value().clone())
            .ok_or_else(|| ManageConnectionsError::OAuth("OAuth flow not found".to_string()))?;
        let mut flow = flow.lock().await;
        if flow.expires_at <= Utc::now().timestamp() && flow.status == "pending" {
            flow.status = "expired".to_string();
            flow.message = Some("OAuth authorization expired".to_string());
            self.oauth_states.remove(&flow.state);
            clear_flow_secrets(&mut flow);
        } else if flow.flow_type == OAuthFlowType::DeviceCode
            && flow.status == "pending"
            && Utc::now().timestamp() >= flow.next_poll_at
        {
            self.poll_device_code(&mut flow).await;
        }
        Ok(flow_status(&flow))
    }

    pub async fn refresh_oauth_connection(&self, id: &ConnectionId) -> ManageConnectionsResult<()> {
        self.oauth_token_manager
            .access_token(id, true)
            .await
            .map_err(|error| ManageConnectionsError::OAuth(error.to_string()))?;
        self.refresh_registry().await
    }

    pub async fn disconnect_oauth_connection(
        &self,
        id: &ConnectionId,
    ) -> ManageConnectionsResult<()> {
        let connection = self.get(id).await?.ok_or(RepositoryError::NotFound(*id))?;
        if connection.auth_type != AuthType::OAuth {
            return Err(ManageConnectionsError::OAuth(
                "connection is not OAuth-authenticated".to_string(),
            ));
        }
        if connection.provider.protocol == Protocol::GeminiGenerateContent {
            if let Credentials::OAuth { refresh_token, .. } = &connection.credentials {
                if let (Some(client), Ok(token)) = (
                    self.oauth_http_client.as_ref(),
                    self.key_manager.decrypt(refresh_token.as_str()),
                ) {
                    let response = client
                        .post("https://oauth2.googleapis.com/revoke")
                        .form(&[("token", token)])
                        .send()
                        .await;
                    if !matches!(response, Ok(response) if response.status().is_success()) {
                        tracing::warn!(
                            connection_id = %id,
                            "Google OAuth revocation failed; disconnecting locally"
                        );
                    }
                }
            }
        }
        // Microsoft Entra does not expose a per-client token revocation
        // endpoint for this delegated flow; deletion removes Rook's local
        // refresh token and unregisters the provider immediately.
        self.delete(id).await
    }

    async fn request_device_code(
        &self,
        connection: &PendingOAuthConnection,
    ) -> ManageConnectionsResult<DeviceCodeResponse> {
        let endpoint =
            device_code_endpoint_with_overrides(connection, &self.oauth_endpoint_overrides)?;
        let Some(client) = self.oauth_http_client.as_ref() else {
            return Err(ManageConnectionsError::OAuth(
                "OAuth HTTP client unavailable".to_string(),
            ));
        };
        let response = client
            .post(endpoint)
            .form(&[
                ("client_id", connection.client_id.as_str()),
                ("scope", connection.scopes.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                ManageConnectionsError::OAuth("device authorization request failed".into())
            })?;
        if !response.status().is_success() {
            return Err(ManageConnectionsError::OAuth(
                "device authorization request rejected".to_string(),
            ));
        }
        response.json::<DeviceCodeResponse>().await.map_err(|_| {
            ManageConnectionsError::OAuth("device authorization response invalid".into())
        })
    }

    async fn exchange_authorization_code(
        &self,
        flow: &PendingOAuthFlow,
        code: &str,
    ) -> ManageConnectionsResult<OAuthTokenResponse> {
        if code.is_empty() {
            return Err(ManageConnectionsError::OAuth(
                "authorization code missing".into(),
            ));
        }
        let endpoint =
            token_endpoint_with_overrides(&flow.connection, &self.oauth_endpoint_overrides)?;
        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("client_id", flow.connection.client_id.clone()),
            ("code", code.to_string()),
            ("redirect_uri", flow.connection.redirect_uri.clone()),
            ("code_verifier", flow.code_verifier.clone()),
            ("scope", flow.connection.scopes.clone()),
        ];
        if let Some(secret) = &flow.connection.client_secret {
            form.push(("client_secret", secret.clone()));
        }
        let Some(client) = self.oauth_http_client.as_ref() else {
            return Err(ManageConnectionsError::OAuth(
                "OAuth HTTP client unavailable".to_string(),
            ));
        };
        let response = client
            .post(endpoint)
            .form(&form)
            .send()
            .await
            .map_err(|_| ManageConnectionsError::OAuth("token exchange failed".into()))?;
        if !response.status().is_success() {
            return Err(ManageConnectionsError::OAuth(
                "authorization code was rejected".to_string(),
            ));
        }
        parse_token_response(response).await
    }

    async fn poll_device_code(&self, flow: &mut PendingOAuthFlow) {
        let Some(device_code) = flow.device_code.clone() else {
            flow.status = "failed".to_string();
            flow.message = Some("Device authorization data is unavailable".to_string());
            clear_flow_secrets(flow);
            return;
        };
        flow.next_poll_at = Utc::now().timestamp() + flow.poll_interval_secs as i64;
        let endpoint =
            match token_endpoint_with_overrides(&flow.connection, &self.oauth_endpoint_overrides) {
                Ok(endpoint) => endpoint,
                Err(_) => {
                    flow.status = "failed".to_string();
                    flow.message =
                        Some("Device authorization configuration is invalid".to_string());
                    clear_flow_secrets(flow);
                    return;
                }
            };
        let form = vec![
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:device_code".to_string(),
            ),
            ("client_id", flow.connection.client_id.clone()),
            ("device_code", device_code),
        ];
        let Some(client) = self.oauth_http_client.as_ref() else {
            flow.status = "failed".to_string();
            flow.message = Some("OAuth HTTP client unavailable".to_string());
            clear_flow_secrets(flow);
            return;
        };
        let response = match client.post(endpoint).form(&form).send().await {
            Ok(response) => response,
            Err(_) => {
                flow.status = "failed".to_string();
                flow.message = Some("Device token polling failed".to_string());
                clear_flow_secrets(flow);
                return;
            }
        };
        if response.status().is_success() {
            match parse_token_response(response).await {
                Ok(token) => match self.persist_oauth_connection(flow, token).await {
                    Ok(id) => {
                        flow.status = "connected".to_string();
                        flow.message = Some("Provider connected successfully".to_string());
                        flow.connection_id = Some(id);
                    }
                    Err(_) => {
                        flow.status = "failed".to_string();
                        flow.message = Some("Provider connection could not be saved".to_string());
                    }
                },
                Err(_) => {
                    flow.status = "failed".to_string();
                    flow.message = Some("Device token response was invalid".to_string());
                }
            }
            clear_flow_secrets(flow);
            return;
        }
        let oauth_error = response
            .json::<OAuthErrorResponse>()
            .await
            .ok()
            .and_then(|error| error.error);
        match oauth_error.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => {
                flow.poll_interval_secs = flow.poll_interval_secs.saturating_add(5);
                flow.next_poll_at = Utc::now().timestamp() + flow.poll_interval_secs as i64;
            }
            Some("authorization_declined") => {
                flow.status = "failed".to_string();
                flow.message = Some("Authorization was declined".to_string());
            }
            Some("expired_token") => {
                flow.status = "expired".to_string();
                flow.message = Some("Device authorization expired".to_string());
            }
            _ => {
                flow.status = "failed".to_string();
                flow.message = Some("Device authorization failed".to_string());
            }
        }
        if flow.status != "pending" {
            clear_flow_secrets(flow);
        }
    }

    async fn persist_oauth_connection(
        &self,
        flow: &PendingOAuthFlow,
        token: OAuthTokenResponse,
    ) -> ManageConnectionsResult<ConnectionId> {
        if token.access_token.is_empty() || token.expires_in == 0 {
            return Err(ManageConnectionsError::OAuth(
                "token response invalid".into(),
            ));
        }
        let refresh_token = token
            .refresh_token
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                ManageConnectionsError::OAuth(
                    "provider did not issue a refresh token; reauthorize with offline access"
                        .into(),
                )
            })?;
        let email = self
            .fetch_oauth_email(&flow.connection, &token.access_token)
            .await?;
        let now = Utc::now();
        let credentials = CredentialsInput::OAuth {
            email,
            access_token: token.access_token,
            refresh_token,
            expires_at: now
                .timestamp()
                .saturating_add(i64::try_from(token.expires_in).unwrap_or(i64::MAX)),
            scope: token
                .scope
                .unwrap_or_else(|| flow.connection.scopes.clone()),
            id_token: token.id_token.unwrap_or_default(),
            project_id: flow.connection.project_id.clone(),
            oauth_client_id: flow.connection.client_id.clone(),
            oauth_client_secret: flow.connection.client_secret.clone(),
            oauth_tenant_id: flow.connection.tenant_id.clone(),
        };
        if let Some(id) = flow.connection.existing_connection_id {
            let existing = self.get(&id).await?.ok_or(RepositoryError::NotFound(id))?;
            let updated = self
                .update(
                    &id,
                    UpdateConnectionRequest {
                        expected_updated_at: existing.updated_at,
                        provider: Some(flow.connection.provider),
                        provider_runtime_id: Some(flow.connection.provider_runtime_id.clone()),
                        auth_type: Some(AuthType::OAuth),
                        name: Some(flow.connection.name.clone()),
                        priority: Some(flow.connection.priority),
                        is_active: Some(flow.connection.is_active),
                        credentials: Some(credentials),
                        config: Some(flow.connection.config.clone()),
                    },
                )
                .await?;
            Ok(updated.id)
        } else {
            let connection = self
                .create(CreateConnectionRequest {
                    provider: flow.connection.provider,
                    provider_runtime_id: flow.connection.provider_runtime_id.clone(),
                    auth_type: AuthType::OAuth,
                    name: flow.connection.name.clone(),
                    priority: flow.connection.priority,
                    is_active: flow.connection.is_active,
                    credentials,
                    config: flow.connection.config.clone(),
                })
                .await?;
            Ok(connection.id)
        }
    }

    async fn fetch_oauth_email(
        &self,
        connection: &PendingOAuthConnection,
        access_token: &str,
    ) -> ManageConnectionsResult<String> {
        let Some(oauth) = connection.provider.oauth else {
            return Ok(String::new());
        };
        // Carve-out to compile-time HTTPS literals: CodeQL cannot prove the
        // cleartext-transmission invariant through the descriptor lookup, so
        // the bearer token is only sent to these two fixed endpoints. The
        // descriptor table test `every_oauth_endpoint_uses_https` pins that
        // these literals stay equal to the declared `userinfo_endpoint`.
        let expected = oauth.userinfo_endpoint;
        let endpoint = match self
            .oauth_endpoint_overrides
            .get(connection.provider.id, "userinfo")
        {
            Some(endpoint) if crate::oauth_tokens::loopback_http_endpoint_allowed(endpoint) => {
                endpoint.as_str()
            }
            Some(_) => {
                return Err(ManageConnectionsError::OAuth(
                    "userinfo test endpoint must use loopback HTTP".to_string(),
                ));
            }
            None => match (connection.provider.id, expected) {
                ("azure-openai", "https://graph.microsoft.com/oidc/userinfo") => {
                    "https://graph.microsoft.com/oidc/userinfo"
                }
                ("gemini", "https://openidconnect.googleapis.com/v1/userinfo") => {
                    "https://openidconnect.googleapis.com/v1/userinfo"
                }
                _ => return Ok(String::new()),
            },
        };
        let Some(client) = self.oauth_http_client.as_ref() else {
            return Ok(String::new());
        };
        // The endpoint is a compile-time HTTPS literal above (matched against
        // the descriptor-declared userinfo endpoint), so the cleartext
        // invariant is provable without a suppression comment.
        let Ok(response) = client.get(endpoint).bearer_auth(access_token).send().await else {
            return Ok(String::new());
        };
        if !response.status().is_success() {
            return Ok(String::new());
        }
        let Ok(info) = response.json::<UserInfoResponse>().await else {
            return Ok(String::new());
        };
        let email = info.email.or(info.preferred_username).unwrap_or_default();
        Ok(if validate_email(&email).is_ok() {
            email
        } else {
            String::new()
        })
    }

    async fn prune_oauth_flows(&self) {
        let now = Utc::now().timestamp();
        let flows: Vec<(String, Arc<tokio::sync::Mutex<PendingOAuthFlow>>)> = self
            .oauth_flows
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        for (id, flow) in flows {
            let expired_or_finished = {
                let flow = flow.lock().await;
                (flow.expires_at <= now || flow.status != "pending").then(|| flow.state.clone())
            };
            if let Some(state) = expired_or_finished {
                self.oauth_flows.remove(&id);
                self.oauth_states.remove(&state);
            }
        }
    }

    pub async fn list(&self) -> ManageConnectionsResult<Vec<ProviderConnection>> {
        self.repo.list().await.map_err(Into::into)
    }

    pub async fn get(
        &self,
        id: &ConnectionId,
    ) -> ManageConnectionsResult<Option<ProviderConnection>> {
        self.repo.find(id).await.map_err(Into::into)
    }

    pub async fn create(
        &self,
        request: CreateConnectionRequest,
    ) -> ManageConnectionsResult<ProviderConnection> {
        validate_base_fields(
            &request.provider_runtime_id,
            &request.name,
            request.priority,
            &request.config,
        )?;
        if request.provider.endpoint_validation == EndpointValidation::OpenAiEndpointPolicy
            && request.is_active
        {
            return Err(ValidationError::InvalidBaseUrl.into());
        }
        if request.provider.endpoint_validation == EndpointValidation::OpenAiEndpointPolicy
            && request.config.base_url.as_deref().is_some_and(|base_url| {
                reqwest::Url::parse(base_url)
                    .ok()
                    .and_then(|url| url.host_str().map(is_cloud_metadata_host))
                    .unwrap_or(false)
            })
        {
            return Err(ValidationError::InvalidBaseUrl.into());
        }
        validate_provider_config(
            request.provider,
            &request.config,
            &rook_core::EndpointPolicy::default(),
            request.is_active,
        )?;
        validate_provider_auth_type(request.provider, request.auth_type)?;
        let credentials = self.encrypt_credentials(&request.credentials)?;
        validate_credentials_not_expired(&credentials)?;
        if !credentials_matches_auth_type(request.auth_type, &credentials) {
            return Err(ValidationError::AuthTypeCredentialMismatch.into());
        }

        let now = Utc::now();
        let mut config = request.config;
        normalize_api_format(request.provider, &mut config);
        let conn = ProviderConnection {
            id: ConnectionId::new(),
            provider: request.provider,
            provider_runtime_id: request.provider_runtime_id,
            name: request.name.trim().to_string(),
            priority: request.priority,
            is_active: request.is_active,
            auth_type: request.auth_type,
            credentials,
            config,
            adapter_revision: 1,
            test_status: TestStatus::NeverTested,
            created_at: now,
            updated_at: now,
        };

        self.repo.create(&conn).await?;
        self.refresh_registry().await?;
        Ok(conn)
    }

    pub async fn update(
        &self,
        id: &ConnectionId,
        request: UpdateConnectionRequest,
    ) -> ManageConnectionsResult<ProviderConnection> {
        let existing = self
            .repo
            .find(id)
            .await?
            .ok_or(RepositoryError::NotFound(*id))?;

        let auth_type = request.auth_type.unwrap_or(existing.auth_type);
        let credentials_changed = request.credentials.is_some() || auth_type != existing.auth_type;
        let adapter_credentials_changed = if auth_type != existing.auth_type {
            true
        } else if let Some(submitted) = request.credentials.as_ref() {
            !self.adapter_credentials_unchanged(submitted, &existing.credentials)
        } else {
            false
        };
        let credentials = match request.credentials {
            Some(credentials) => {
                let encrypted = self.encrypt_credentials(&credentials)?;
                validate_credentials_not_expired(&encrypted)?;
                encrypted
            }
            None => existing.credentials.clone(),
        };
        if !credentials_matches_auth_type(auth_type, &credentials) {
            return Err(ValidationError::AuthTypeCredentialMismatch.into());
        }

        let provider_runtime_id = request
            .provider_runtime_id
            .unwrap_or_else(|| existing.provider_runtime_id.clone());
        let name = request.name.unwrap_or_else(|| existing.name.clone());
        let priority = request.priority.unwrap_or(existing.priority);
        let config_provided = request.config.is_some();
        let mut config = request.config.unwrap_or_else(|| existing.config.clone());
        let provider = request.provider.unwrap_or(existing.provider);
        if !config_provided && !std::ptr::eq(provider, existing.provider) {
            config.api_format = None;
        }
        normalize_api_format(provider, &mut config);
        let is_active = request.is_active.unwrap_or(existing.is_active);
        validate_base_fields(&provider_runtime_id, &name, priority, &config)?;
        let policy = self.policy_for(existing.id);
        validate_provider_config(provider, &config, &policy, is_active)?;
        validate_provider_auth_type(provider, auth_type)?;

        let adapter_revision = if adapter_configuration_changed(
            &existing,
            provider,
            &provider_runtime_id,
            auth_type,
            adapter_credentials_changed,
            &config,
        ) {
            existing.adapter_revision.checked_add(1).ok_or_else(|| {
                ManageConnectionsError::Repository(RepositoryError::Database(
                    "provider adapter revision overflow".to_string(),
                ))
            })?
        } else {
            existing.adapter_revision
        };

        let updated = ProviderConnection {
            id: existing.id,
            provider,
            provider_runtime_id,
            name: name.trim().to_string(),
            priority,
            is_active,
            auth_type,
            credentials,
            config,
            adapter_revision,
            test_status: if credentials_changed {
                TestStatus::NeverTested
            } else {
                existing.test_status
            },
            created_at: existing.created_at,
            updated_at: Utc::now(),
        };

        self.repo
            .update(&updated, request.expected_updated_at)
            .await?;
        self.refresh_registry().await?;
        Ok(updated)
    }

    pub async fn set_provider_kind_active(
        &self,
        provider_kind: &str,
        is_active: bool,
    ) -> ManageConnectionsResult<Vec<ProviderConnection>> {
        let provider =
            rook_core::descriptor_for(provider_kind).ok_or(ValidationError::InvalidProviderId)?;
        let matching: Vec<ProviderConnection> = self
            .repo
            .list()
            .await?
            .into_iter()
            .filter(|conn| std::ptr::eq(conn.provider, provider))
            .collect();

        // Validate every connection that will transition before mutating any state.
        for conn in &matching {
            if conn.is_active != is_active {
                let policy = self.policy_for(conn.id);
                validate_provider_config(conn.provider, &conn.config, &policy, is_active)?;
            }
        }

        let mut results = Vec::with_capacity(matching.len());
        let mut changed = false;
        for conn in matching {
            if conn.is_active == is_active {
                results.push(conn);
                continue;
            }
            let expected_updated_at = conn.updated_at;
            let mut updated = conn;
            updated.is_active = is_active;
            updated.updated_at = Utc::now();
            self.repo.update(&updated, expected_updated_at).await?;
            changed = true;
            results.push(updated);
        }

        if changed {
            self.refresh_registry().await?;
        }

        Ok(results)
    }

    pub async fn delete(&self, id: &ConnectionId) -> ManageConnectionsResult<()> {
        self.repo
            .delete(id)
            .await
            .map_err(ManageConnectionsError::from)?;
        self.refresh_registry().await?;
        Ok(())
    }

    pub async fn test(&self, id: &ConnectionId) -> ManageConnectionsResult<TestConnectionResult> {
        let mut conn = self
            .repo
            .find(id)
            .await?
            .ok_or(RepositoryError::NotFound(*id))?;

        if let Credentials::OAuth { expires_at, .. } = conn.credentials {
            if expires_at <= Utc::now().timestamp() {
                let expected = conn.updated_at;
                conn.test_status = TestStatus::Expired {
                    last_test_at: Utc::now(),
                    expires_at,
                };
                conn.updated_at = Utc::now();
                self.repo.update(&conn, expected).await?;
                return Ok(TestConnectionResult {
                    valid: false,
                    status: "expired".to_string(),
                    latency_ms: None,
                    error: Some(format!("OAuth token expired at {expires_at}")),
                    warning: None,
                    method: Some("oauth_expired".to_string()),
                });
            }
        }

        let uses_custom_endpoint = conn.provider.endpoint_validation
            == EndpointValidation::OpenAiEndpointPolicy
            || (conn.provider.endpoint_validation == EndpointValidation::None
                && conn.provider.protocol != Protocol::OllamaNative
                && !rook_core::is_canonical_or_default_base_url(
                    conn.provider,
                    conn.config.base_url.as_deref(),
                ));
        if uses_custom_endpoint && !conn.is_active {
            return Err(ValidationError::InvalidBaseUrl.into());
        }
        if uses_custom_endpoint {
            validate_provider_config(
                conn.provider,
                &conn.config,
                &self.policy_for(conn.id),
                conn.is_active,
            )?;
        }
        let registry_id = ProviderId::new(conn.id.to_string());
        let provider = self
            .registry
            .get(&registry_id)
            .ok_or(ManageConnectionsError::ProviderRuntimeNotFound(registry_id))?;
        let health = provider.health_check().await;
        let result = TestConnectionResult::from_health(&health);
        let expected = conn.updated_at;
        conn.test_status = test_status_from_health(health);
        conn.updated_at = Utc::now();
        self.repo.update(&conn, expected).await?;
        Ok(result)
    }

    /// Test credentials without persisting to database.
    /// Builds an ephemeral provider and calls health_check().
    pub async fn test_credentials(
        &self,
        req: TestCredentialsRequest,
    ) -> ManageConnectionsResult<TestConnectionResult> {
        // Validate and encrypt credentials
        if req.provider.endpoint_validation == EndpointValidation::OpenAiEndpointPolicy {
            return Err(ValidationError::InvalidBaseUrl.into());
        }
        validate_provider_config(
            req.provider,
            &req.config,
            &rook_core::EndpointPolicy::default(),
            true,
        )?;
        if req.provider.endpoint_validation == EndpointValidation::None
            && req.provider.protocol != Protocol::OllamaNative
            && !rook_core::is_canonical_or_default_base_url(
                req.provider,
                req.config.base_url.as_deref(),
            )
        {
            return Err(ValidationError::InvalidBaseUrl.into());
        }
        validate_provider_auth_type(req.provider, req.auth_type)?;
        let encrypted = self.encrypt_credentials(&req.credentials)?;
        validate_credentials_not_expired(&encrypted)?;

        if !credentials_matches_auth_type(req.auth_type, &encrypted) {
            return Err(ValidationError::AuthTypeCredentialMismatch.into());
        }

        // Build ephemeral ProviderConnection (not persisted)
        let ephemeral_conn = ProviderConnection {
            id: ConnectionId::new(),
            provider: req.provider,
            provider_runtime_id: req.provider_runtime_id,
            name: "__test__".to_string(), // temporary name
            priority: 100,
            is_active: true,
            auth_type: req.auth_type,
            credentials: encrypted,
            config: req.config,
            adapter_revision: 1,
            test_status: TestStatus::NeverTested,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        // Build provider via ProviderBuilderPort
        let build_input = ProviderBuildInput {
            provider: ephemeral_conn.provider,
            connection_id: ephemeral_conn.id,
            provider_runtime_id: ephemeral_conn.provider_runtime_id.clone(),
            decrypted_credentials: self.decrypt_credentials(&ephemeral_conn.credentials)?,
            base_url: ephemeral_conn.config.base_url.clone(),
            default_model: ephemeral_conn.config.default_model.clone(),
            supported_models: ephemeral_conn.config.supported_models.clone(),
            api_format: ephemeral_conn.config.api_format,
            endpoint_policy: rook_core::EndpointPolicy::default(),
            oauth_token_port: self.oauth_token_manager.clone(),
        };

        let provider = self.builder.build(build_input).await?;

        // Test via health_check
        let health = provider.health_check().await;

        Ok(TestConnectionResult::from_health(&health))
    }

    fn encrypt_credentials(
        &self,
        input: &CredentialsInput,
    ) -> ManageConnectionsResult<Credentials> {
        match input {
            CredentialsInput::ApiKey { api_key } => {
                validate_non_empty(api_key, ValidationError::EmptyCredential)?;
                Ok(Credentials::ApiKey {
                    api_key: self.encrypt_blob(api_key)?,
                })
            }
            CredentialsInput::OAuth {
                email,
                access_token,
                refresh_token,
                expires_at,
                scope,
                id_token,
                project_id,
                oauth_client_id,
                oauth_client_secret,
                oauth_tenant_id,
            } => {
                if !email.trim().is_empty() {
                    validate_email(email)?;
                }
                validate_non_empty(
                    access_token,
                    ValidationError::OAuthFieldMissing("accessToken"),
                )?;
                validate_non_empty(
                    refresh_token,
                    ValidationError::OAuthFieldMissing("refreshToken"),
                )?;
                validate_non_empty(scope, ValidationError::OAuthFieldMissing("scope"))?;
                if *expires_at <= Utc::now().timestamp() {
                    return Err(ValidationError::OAuthExpiresAtPast.into());
                }

                Ok(Credentials::OAuth {
                    email: self.encrypt_blob(email)?,
                    access_token: self.encrypt_blob(access_token)?,
                    refresh_token: self.encrypt_blob(refresh_token)?,
                    expires_at: *expires_at,
                    scope: self.encrypt_blob(scope)?,
                    id_token: self.encrypt_blob(id_token)?,
                    project_id: self.encrypt_blob(project_id)?,
                    oauth_client_id: oauth_client_id.trim().to_string(),
                    oauth_client_secret: oauth_client_secret
                        .as_deref()
                        .filter(|secret| !secret.trim().is_empty())
                        .map(|secret| self.encrypt_blob(secret))
                        .transpose()?,
                    oauth_tenant_id: oauth_tenant_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|tenant| !tenant.is_empty())
                        .map(str::to_string),
                })
            }
        }
    }

    fn adapter_credentials_unchanged(
        &self,
        input: &CredentialsInput,
        current: &Credentials,
    ) -> bool {
        match (input, current) {
            (CredentialsInput::ApiKey { api_key }, Credentials::ApiKey { api_key: stored }) => self
                .key_manager
                .decrypt(stored.as_str())
                .is_ok_and(|stored| api_key.trim() == stored),
            (
                CredentialsInput::OAuth {
                    project_id,
                    oauth_client_id,
                    oauth_client_secret,
                    oauth_tenant_id,
                    ..
                },
                Credentials::OAuth {
                    project_id: stored_project,
                    oauth_client_id: stored_client_id,
                    oauth_client_secret: stored_secret_blob,
                    oauth_tenant_id: stored_tenant,
                    ..
                },
            ) => {
                let Ok(stored_project) = self.key_manager.decrypt(stored_project.as_str()) else {
                    return false;
                };
                let stored_secret = match stored_secret_blob {
                    Some(secret) => match self.key_manager.decrypt(secret.as_str()) {
                        Ok(secret) => Some(secret),
                        Err(_) => return false,
                    },
                    None => None,
                };
                let normalized_secret = oauth_client_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|secret| !secret.is_empty());
                let normalized_tenant = oauth_tenant_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|tenant| !tenant.is_empty());
                project_id.trim() == stored_project
                    && oauth_client_id.trim() == *stored_client_id
                    && normalized_secret == stored_secret.as_deref()
                    && normalized_tenant == stored_tenant.as_deref()
            }
            _ => false,
        }
    }

    fn encrypt_blob(&self, plaintext: &str) -> ManageConnectionsResult<EncryptedBlob> {
        Ok(EncryptedBlob(self.key_manager.encrypt(plaintext.trim())?))
    }

    fn decrypt_credentials(
        &self,
        credentials: &Credentials,
    ) -> ManageConnectionsResult<DecryptedCredentials> {
        match credentials {
            Credentials::ApiKey { api_key } => Ok(DecryptedCredentials::ApiKey {
                api_key: self.key_manager.decrypt(api_key.as_str())?,
            }),
            Credentials::OAuth {
                email,
                access_token,
                refresh_token,
                expires_at,
                scope,
                id_token,
                project_id,
                oauth_client_id,
                oauth_client_secret,
                oauth_tenant_id,
            } => Ok(DecryptedCredentials::OAuth {
                email: self.key_manager.decrypt(email.as_str())?,
                access_token: self.key_manager.decrypt(access_token.as_str())?,
                refresh_token: self.key_manager.decrypt(refresh_token.as_str())?,
                expires_at: *expires_at,
                scope: self.key_manager.decrypt(scope.as_str())?,
                id_token: self.key_manager.decrypt(id_token.as_str())?,
                project_id: self.key_manager.decrypt(project_id.as_str())?,
                oauth_client_id: oauth_client_id.clone(),
                oauth_client_secret: oauth_client_secret
                    .as_ref()
                    .map(|secret| self.key_manager.decrypt(secret.as_str()))
                    .transpose()?,
                oauth_tenant_id: oauth_tenant_id.clone(),
            }),
        }
    }

    /// Refreshes the provider registry from the repository.
    ///
    /// Lists all connections, decrypts credentials for active ones, builds providers,
    /// and replaces the entire registry atomically.
    pub async fn refresh_registry(&self) -> ManageConnectionsResult<()> {
        // Serialize from the repository read through publication so an older
        // build cannot overwrite a newer snapshot or its shared admission cap.
        let _refresh = self.registry_refresh.lock().await;
        let connections = self.repo.list().await.map_err(|e| {
            tracing::error!(error = %e, "failed to list connections for registry refresh");
            ManageConnectionsError::RegistryUpdateFailed(format!("list failed: {e}"))
        })?;

        let mut providers = Vec::new();
        let mut errors = Vec::new();
        let mut admission_updates = Vec::new();
        let mut active_connection_ids = std::collections::HashSet::new();

        for conn in connections.iter().filter(|c| c.is_active) {
            active_connection_ids.insert(conn.id);
            let runtime_id = ProviderId::new(conn.id.to_string());
            if let Err(error) = validate_provider_config(
                conn.provider,
                &conn.config,
                &self.policy_for(conn.id),
                conn.is_active,
            ) {
                tracing::warn!(
                    connection_id = %conn.id,
                    error = %error,
                    "invalid stored provider configuration, skipping provider"
                );
                errors.push(format!("{}: invalid config - {}", conn.id, error));
                if let Some(provider) = self.registry.get(&runtime_id) {
                    providers.push(provider);
                }
                continue;
            }

            let decrypted = match self.decrypt_credentials(&conn.credentials) {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!(
                        connection_id = %conn.id,
                        error = %e,
                        "failed to decrypt credentials, skipping provider"
                    );
                    errors.push(format!("{}: decrypt failed - {}", conn.id, e));
                    if let Some(provider) = self.registry.get(&runtime_id) {
                        providers.push(provider);
                    }
                    continue;
                }
            };

            let input = ProviderBuildInput {
                provider: conn.provider,
                connection_id: conn.id,
                provider_runtime_id: conn.provider_runtime_id.clone(),
                decrypted_credentials: decrypted,
                base_url: conn.config.base_url.clone(),
                default_model: conn.config.default_model.clone(),
                supported_models: conn.config.supported_models.clone(),
                api_format: conn.config.api_format,
                endpoint_policy: self.policy_for(conn.id),
                oauth_token_port: self.oauth_token_manager.clone(),
            };

            match self.builder.build(input).await {
                Ok(provider) => {
                    active_connection_ids.insert(conn.id);
                    tracing::debug!(
                        connection_id = %conn.id,
                        provider_id = %provider.id(),
                        "provider built successfully"
                    );
                    let admission =
                        self.admission_state_for_connection(conn.id, conn.config.max_concurrent);
                    admission_updates.push((admission.clone(), conn.config.max_concurrent));
                    providers.push(Arc::new(
                        crate::provider_concurrency::ConcurrencyLimitedProvider::with_connection_id(
                            provider,
                            admission,
                            conn.id,
                            conn.adapter_revision,
                        ),
                    ) as Arc<dyn ProviderPort>);
                }
                Err(e) => {
                    tracing::warn!(
                        connection_id = %conn.id,
                        error = %e,
                        "failed to build provider"
                    );
                    errors.push(format!("{}: build failed - {}", conn.id, e));
                    if let Some(provider) = self.registry.get(&runtime_id) {
                        providers.push(provider);
                    }
                }
            }
        }

        if !errors.is_empty() {
            tracing::warn!(
                count = errors.len(),
                errors = ?errors,
                "some providers failed during registry refresh"
            );
        }

        if let Some(extra) = &self.extra_providers {
            providers.extend(extra.list_providers().await);
        }

        self.registry.replace_all(providers).map_err(|e| {
            tracing::error!(error = %e, "failed to replace provider registry");
            ManageConnectionsError::RegistryUpdateFailed(format!("replace_all failed: {e}"))
        })?;

        // Publish limits only after replacement succeeds. There are no await
        // points between publication and these updates, including on cancellation.
        for (admission, limit) in admission_updates {
            admission.set_limit(limit);
        }

        self.admission_states
            .retain(|id, state| active_connection_ids.contains(id) || state.strong_count() > 0);

        Ok(())
    }
}

/// Information needed to construct a provider from a connection.
#[derive(Clone)]
pub struct ProviderBuildInput {
    pub provider: &'static ProviderDescriptor,
    pub connection_id: ConnectionId,
    pub provider_runtime_id: ProviderId,
    pub decrypted_credentials: DecryptedCredentials,
    pub base_url: Option<String>,
    pub default_model: Option<ModelId>,
    pub supported_models: Vec<ModelId>,
    pub api_format: Option<rook_core::ApiFormat>,
    pub endpoint_policy: rook_core::EndpointPolicy,
    pub oauth_token_port: Arc<dyn OAuthTokenPort>,
}

/// Port for building providers from connection data.
/// Implementations live in apps/rook where all provider crates are available.
#[async_trait]
pub trait ProviderBuilderPort: Send + Sync {
    async fn build(
        &self,
        input: ProviderBuildInput,
    ) -> ManageConnectionsResult<Arc<dyn ProviderPort>>;
}

#[derive(Debug, Clone)]
pub struct CreateConnectionRequest {
    pub provider: &'static ProviderDescriptor,
    pub provider_runtime_id: ProviderId,
    pub auth_type: AuthType,
    pub name: String,
    pub priority: u8,
    pub is_active: bool,
    pub credentials: CredentialsInput,
    pub config: ConnectionConfig,
}

#[derive(Debug, Clone)]
pub struct UpdateConnectionRequest {
    pub expected_updated_at: DateTime<Utc>,
    pub provider: Option<&'static ProviderDescriptor>,
    pub provider_runtime_id: Option<ProviderId>,
    pub auth_type: Option<AuthType>,
    pub name: Option<String>,
    pub priority: Option<u8>,
    pub is_active: Option<bool>,
    pub credentials: Option<CredentialsInput>,
    pub config: Option<ConnectionConfig>,
}

#[derive(Debug, Clone)]
pub struct TestCredentialsRequest {
    pub provider: &'static ProviderDescriptor,
    pub provider_runtime_id: ProviderId,
    pub auth_type: AuthType,
    pub credentials: CredentialsInput,
    pub config: ConnectionConfig,
}

#[derive(Debug, Clone)]
pub enum CredentialsInput {
    ApiKey {
        api_key: String,
    },
    OAuth {
        email: String,
        access_token: String,
        refresh_token: String,
        expires_at: i64,
        scope: String,
        id_token: String,
        project_id: String,
        oauth_client_id: String,
        oauth_client_secret: Option<String>,
        oauth_tenant_id: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthFlowType {
    AuthorizationCode,
    DeviceCode,
}

#[derive(Debug, Clone)]
pub struct StartOAuthFlowRequest {
    pub flow_type: OAuthFlowType,
    pub connection_id: Option<ConnectionId>,
    pub provider_runtime_id: ProviderId,
    pub name: String,
    pub priority: u8,
    pub is_active: bool,
    pub config: ConnectionConfig,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub tenant_id: Option<String>,
    pub redirect_uri: String,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthFlowStart {
    pub flow_id: String,
    pub authorization_url: Option<String>,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub message: Option<String>,
    pub interval_secs: Option<u64>,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthFlowStatus {
    pub flow_id: String,
    pub provider_id: String,
    pub status: String,
    pub message: Option<String>,
    pub connection_id: Option<ConnectionId>,
}

#[derive(Debug, Clone)]
struct PendingOAuthConnection {
    provider: &'static ProviderDescriptor,
    provider_runtime_id: ProviderId,
    name: String,
    priority: u8,
    is_active: bool,
    config: ConnectionConfig,
    client_id: String,
    client_secret: Option<String>,
    tenant_id: Option<String>,
    redirect_uri: String,
    project_id: String,
    scopes: String,
    existing_connection_id: Option<ConnectionId>,
}

struct PendingOAuthFlow {
    flow_id: String,
    state: String,
    code_verifier: String,
    connection: PendingOAuthConnection,
    flow_type: OAuthFlowType,
    status: String,
    message: Option<String>,
    expires_at: i64,
    device_code: Option<String>,
    poll_interval_secs: u64,
    next_poll_at: i64,
    connection_id: Option<ConnectionId>,
}

#[derive(serde::Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
    id_token: Option<String>,
}

#[derive(serde::Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: Option<String>,
    verification_url: Option<String>,
    message: Option<String>,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(serde::Deserialize)]
struct OAuthErrorResponse {
    error: Option<String>,
}

#[derive(serde::Deserialize)]
struct UserInfoResponse {
    email: Option<String>,
    preferred_username: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestConnectionResult {
    /// Whether the credentials are *usable*: `true` for `Healthy`,
    /// `Warning`, and `Unknown`; `false` for `Unhealthy` and
    /// `Expired`. Replaces the legacy `Option<bool>` (which used `None`
    /// for `Unknown` and made the dashboard's `ok === true` rule
    /// accidentally block Save for unprobed providers like Anthropic).
    pub valid: bool,
    /// One of `"ok" | "warning" | "unhealthy" | "unknown" | "expired"`.
    pub status: String,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
    /// Soft signal surfaced to the dashboard as a yellow alert. Set
    /// when credentials are valid but the probe saw a non-fatal
    /// condition (HTTP 429, no API key configured, etc.). Distinct
    /// from `error`: a warning does not block Save.
    pub warning: Option<String>,
    /// Probe method used to derive this result. Free-form string
    /// (`"models_list"`, `"v1beta_models"`, `"tags_reachability"`,
    /// `"chat_probe"`, `"not_supported"`, `"oauth_expired"`, ...).
    /// Allows operators to audit which probe path produced a given
    /// result without changing the wire schema.
    pub method: Option<String>,
}

impl TestConnectionResult {
    fn from_health(health: &HealthStatus) -> Self {
        match health {
            HealthStatus::Healthy { latency_ms, .. } => Self {
                valid: true,
                status: "ok".to_string(),
                latency_ms: Some(*latency_ms),
                error: None,
                warning: None,
                method: Some("models_list".to_string()),
            },
            HealthStatus::Warning {
                latency_ms, reason, ..
            } => Self {
                valid: true,
                status: "warning".to_string(),
                latency_ms: Some(*latency_ms),
                error: None,
                warning: Some(reason.clone()),
                method: Some("models_list".to_string()),
            },
            HealthStatus::Unhealthy {
                latency_ms, error, ..
            } => Self {
                valid: false,
                status: "unhealthy".to_string(),
                latency_ms: *latency_ms,
                error: Some(error.clone()),
                warning: None,
                method: Some("models_list".to_string()),
            },
            HealthStatus::Unknown { reason, .. } => Self {
                valid: true,
                status: "unknown".to_string(),
                latency_ms: None,
                error: None,
                warning: Some(reason.clone()),
                method: Some("not_supported".to_string()),
            },
        }
    }
}

fn adapter_configuration_changed(
    existing: &ProviderConnection,
    provider: &'static ProviderDescriptor,
    provider_runtime_id: &ProviderId,
    auth_type: AuthType,
    credentials_changed: bool,
    config: &ConnectionConfig,
) -> bool {
    existing.provider.id != provider.id
        || existing.provider_runtime_id != *provider_runtime_id
        || existing.auth_type != auth_type
        || credentials_changed
        || existing.config.max_concurrent != config.max_concurrent
        || existing.config.default_model != config.default_model
        || existing.config.base_url != config.base_url
        || existing.config.supported_models != config.supported_models
        || existing.config.api_format != config.api_format
}

fn test_status_from_health(health: HealthStatus) -> TestStatus {
    let last_test_at = Utc::now();
    match health {
        HealthStatus::Healthy { latency_ms, .. } => TestStatus::Active {
            last_test_at,
            latency_ms,
        },
        // Warnings are transient: the connection itself is Active and
        // usable. Persisting the warning would mix wire-only state
        // into the 5-variant TestStatus enum, which is intentionally
        // orthogonal to the dashboard's yellow-alert semantics.
        HealthStatus::Warning { latency_ms, .. } => TestStatus::Active {
            last_test_at,
            latency_ms,
        },
        HealthStatus::Unhealthy { error, .. } => TestStatus::Unhealthy {
            last_test_at,
            error,
        },
        HealthStatus::Unknown { reason, .. } => TestStatus::Unknown {
            last_test_at,
            reason,
        },
    }
}

fn oauth_scopes(provider: &ProviderDescriptor) -> String {
    provider
        .oauth
        .map(|oauth| oauth.scopes.to_string())
        .unwrap_or_default()
}

fn tenant_segment<'a>(
    connection: &'a PendingOAuthConnection,
    endpoint_template: &str,
) -> ManageConnectionsResult<&'a str> {
    if !endpoint_template.contains("{tenant}") {
        return Ok("common");
    }
    let tenant = connection
        .tenant_id
        .as_deref()
        .filter(|tenant| !tenant.is_empty())
        .unwrap_or("common");
    if !tenant
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
    {
        return Err(ManageConnectionsError::OAuth(
            "tenantId contains invalid characters".to_string(),
        ));
    }
    Ok(tenant)
}

fn authorization_endpoint(connection: &PendingOAuthConnection) -> ManageConnectionsResult<String> {
    let oauth = connection.provider.oauth.ok_or_else(|| {
        ManageConnectionsError::OAuth("OAuth is not supported for this provider".to_string())
    })?;
    Ok(oauth.resolve_endpoint(
        oauth.authorization_endpoint,
        tenant_segment(connection, oauth.authorization_endpoint)?,
    ))
}

fn token_endpoint_with_overrides(
    connection: &PendingOAuthConnection,
    overrides: &OAuthEndpointOverrides,
) -> ManageConnectionsResult<String> {
    let oauth = connection.provider.oauth.ok_or_else(|| {
        ManageConnectionsError::OAuth(
            "OAuth refresh is not supported for this provider".to_string(),
        )
    })?;
    if let Some(override_url) = overrides.get(connection.provider.id, "token") {
        return checked_test_endpoint(override_url.clone());
    }
    Ok(oauth.resolve_endpoint(
        oauth.token_endpoint,
        tenant_segment(connection, oauth.token_endpoint)?,
    ))
}

fn device_code_endpoint_with_overrides(
    connection: &PendingOAuthConnection,
    overrides: &OAuthEndpointOverrides,
) -> ManageConnectionsResult<String> {
    let Some(device_code_endpoint) = connection
        .provider
        .oauth
        .and_then(|oauth| oauth.device_code_endpoint)
    else {
        return Err(ManageConnectionsError::OAuth(
            "Device Code is only supported for Azure OpenAI".to_string(),
        ));
    };
    if let Some(override_url) = overrides.get(connection.provider.id, "device_code") {
        return checked_test_endpoint(override_url.clone());
    }
    Ok(connection
        .provider
        .oauth
        .expect("checked above")
        .resolve_endpoint(
            device_code_endpoint,
            tenant_segment(connection, device_code_endpoint)?,
        ))
}

/// Accept a test endpoint override only over HTTPS or loopback HTTP.
///
/// Shares the policy with [`crate::oauth_tokens::test_endpoint_override_allowed`]:
/// OAuth secrets must never be posted to a remote cleartext URL, even when a
/// test explicitly configures endpoints.
fn checked_test_endpoint(url: String) -> ManageConnectionsResult<String> {
    if crate::oauth_tokens::test_endpoint_override_allowed(&url) {
        Ok(url)
    } else {
        Err(ManageConnectionsError::OAuth(
            "OAuth endpoint override must use HTTPS or loopback HTTP".to_string(),
        ))
    }
}

fn build_authorization_url(
    connection: &PendingOAuthConnection,
    state: &str,
    code_challenge: &str,
) -> ManageConnectionsResult<String> {
    let base = authorization_endpoint(connection)?;
    let mut url = reqwest::Url::parse(&base)
        .map_err(|_| ManageConnectionsError::OAuth("authorization endpoint invalid".into()))?;
    url.query_pairs_mut()
        .append_pair("client_id", &connection.client_id)
        .append_pair("redirect_uri", &connection.redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("response_mode", "query")
        .append_pair("scope", &connection.scopes)
        .append_pair("state", state)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256");
    if let Some(oauth) = connection.provider.oauth {
        for (key, value) in oauth.extra_authorize_params {
            url.query_pairs_mut().append_pair(key, value);
        }
    }
    Ok(url.into())
}

fn validate_oauth_redirect_uri(value: &str) -> ManageConnectionsResult<()> {
    let origins = allowed_oauth_redirect_origins();
    validate_oauth_redirect_uri_with_origins(value, &origins)
}

fn validate_oauth_redirect_uri_with_origins(
    value: &str,
    allowed_origins: &[reqwest::Url],
) -> ManageConnectionsResult<()> {
    let uri = reqwest::Url::parse(value)
        .map_err(|_| ManageConnectionsError::OAuth("redirectUri must be an absolute URL".into()))?;
    let host = uri.host_str().unwrap_or_default().to_ascii_lowercase();
    let is_loopback_host = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]");
    let local_http = uri.scheme() == "http" && is_loopback_host;
    if (uri.scheme() != "https" && !local_http)
        || uri.path() != "/api/oauth/callback"
        || uri.username() != ""
        || uri.password().is_some()
        || uri.fragment().is_some()
        || uri.query().is_some()
    {
        return Err(ManageConnectionsError::OAuth(
            "redirectUri must be HTTPS (or loopback HTTP) and use /api/oauth/callback".into(),
        ));
    }
    // Loopback callbacks (dev) stay usable without allowlist configuration;
    // `localhost` can never exfiltrate an authorization code to an attacker.
    if is_loopback_host {
        return Ok(());
    }
    // Anchor HTTPS callbacks to the operator-configured dashboard origin(s).
    // Reuses the same `ALLOWED_ORIGINS` variable as `CorsConfig::from_env`
    // (transport-axum) so there is a single source of truth; entries are
    // origins (`scheme://host[:port]`), compared by scheme, host, and
    // effective port. A `*` entry never authorizes an arbitrary OAuth origin.
    let is_allowed_origin = allowed_origins.iter().any(|allowed| {
        allowed.scheme() == uri.scheme()
            && allowed
                .host_str()
                .is_some_and(|allowed_host| allowed_host.eq_ignore_ascii_case(&host))
            && allowed.port_or_known_default() == uri.port_or_known_default()
    });
    if !is_allowed_origin {
        return Err(ManageConnectionsError::OAuth(
            "redirectUri origin is not allowed".into(),
        ));
    }
    Ok(())
}

/// Origins derived from `ALLOWED_ORIGINS` (same variable and defaults as
/// `CorsConfig::from_env` in transport-axum, which lives in a downstream
/// crate the application layer cannot import).
fn parse_allowed_oauth_redirect_origins(value: &str) -> Vec<reqwest::Url> {
    value
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .filter_map(|origin| {
            if origin == "*" {
                return None;
            }
            let url = if origin.contains("://") {
                reqwest::Url::parse(origin).ok()?
            } else {
                reqwest::Url::parse(&format!("https://{origin}")).ok()?
            };
            (url.path() == "/"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none())
            .then_some(url)
        })
        .collect()
}

fn allowed_oauth_redirect_origins() -> Vec<reqwest::Url> {
    let value = std::env::var("ALLOWED_ORIGINS").unwrap_or_else(|_| {
        "http://localhost:3000,http://localhost:4747,http://127.0.0.1:3000".to_string()
    });
    parse_allowed_oauth_redirect_origins(&value)
}

async fn parse_token_response(
    response: reqwest::Response,
) -> ManageConnectionsResult<OAuthTokenResponse> {
    response
        .json::<OAuthTokenResponse>()
        .await
        .map_err(|_| ManageConnectionsError::OAuth("OAuth token response invalid".to_string()))
}

fn flow_status(flow: &PendingOAuthFlow) -> OAuthFlowStatus {
    OAuthFlowStatus {
        flow_id: flow.flow_id.clone(),
        provider_id: flow.connection.provider.id.to_string(),
        status: flow.status.clone(),
        message: flow.message.clone(),
        connection_id: flow.connection_id,
    }
}

fn clear_flow_secrets(flow: &mut PendingOAuthFlow) {
    flow.state.clear();
    flow.code_verifier.clear();
    flow.connection.client_secret = None;
    flow.device_code = None;
}

fn validate_non_empty(value: &str, error: ValidationError) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        Err(error)
    } else {
        Ok(())
    }
}

fn validate_email(email: &str) -> Result<(), ValidationError> {
    validate_non_empty(email, ValidationError::OAuthFieldMissing("email"))?;
    let email = email.trim();
    let mut parts = email.split('@');
    let local = parts.next().unwrap_or_default();
    let domain = parts.next().unwrap_or_default();
    if parts.next().is_some() || local.is_empty() || domain.is_empty() || !domain.contains('.') {
        return Err(ValidationError::OAuthEmailInvalid);
    }
    // Reject empty domain labels (e.g., "a@.com", "a@domain.", "a@b..c")
    for label in domain.split('.') {
        if label.is_empty() {
            return Err(ValidationError::OAuthEmailInvalid);
        }
    }
    Ok(())
}

fn validate_credentials_not_expired(credentials: &Credentials) -> Result<(), ValidationError> {
    if let Credentials::OAuth { expires_at, .. } = credentials {
        if *expires_at <= Utc::now().timestamp() {
            return Err(ValidationError::OAuthExpiresAtPast);
        }
    }
    Ok(())
}

fn credentials_matches_auth_type(auth_type: AuthType, credentials: &Credentials) -> bool {
    matches!(
        (auth_type, credentials),
        (AuthType::ApiKey, Credentials::ApiKey { .. })
            | (AuthType::OAuth, Credentials::OAuth { .. })
    )
}

#[cfg(test)]
#[path = "manage_connections/tests/mod.rs"]
mod tests;
