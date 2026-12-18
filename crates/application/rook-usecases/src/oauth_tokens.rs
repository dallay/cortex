use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::Utc;
use dashmap::DashMap;
use reqwest::Client;
use rook_core::{
    CredentialEncryptionError, Credentials, EncryptedBlob, KeyManager, OAuthTokenPort,
    ProviderConnection, ProviderRepositoryPort, RepositoryError, TestStatus,
};
use shared_kernel::{ConnectionId, CortexError, CortexResult};

const REFRESH_SAFETY_WINDOW_SECS: i64 = 300;

pub fn token_requires_refresh(expires_at: i64, now: i64, safety_window_secs: i64) -> bool {
    expires_at <= now.saturating_add(safety_window_secs)
}

pub struct OAuthTokenManager {
    repository: Arc<dyn ProviderRepositoryPort>,
    key_manager: Arc<dyn KeyManager>,
    client: Option<Client>,
    refresh_locks: DashMap<ConnectionId, Arc<tokio::sync::Mutex<()>>>,
    endpoint_overrides: TokenEndpointOverrides,
}

/// Code-level test hook for OAuth token endpoints.
///
/// Production leaves the map empty, which keeps the descriptor-declared
/// provider endpoints. Integration tests set entries keyed by canonical
/// provider id (for example `"azure-openai"` or `"gemini"`) to local mock
/// servers. The values are never sourced from user input, so the SSRF
/// invariant (no arbitrary user-supplied URLs) is preserved.
/// Additionally, every override must use HTTPS or loopback HTTP (see
/// `test_endpoint_override_allowed`), so OAuth secrets can never be
/// redirected to a remote cleartext endpoint.
#[derive(Debug, Default, Clone)]
pub struct TokenEndpointOverrides {
    pub endpoints: std::collections::HashMap<&'static str, String>,
}

impl TokenEndpointOverrides {
    pub fn with_provider_endpoint(mut self, provider_id: &'static str, url: String) -> Self {
        self.endpoints.insert(provider_id, url);
        self
    }
}

/// Whether a test endpoint override is acceptable.
///
/// Plain HTTP is only allowed against loopback test doubles (wiremock);
/// anything else must use HTTPS. This keeps the `rust/cleartext-transmission`
/// posture: production always uses fixed HTTPS endpoints, and even an
/// explicitly configured override cannot point secrets at a remote
/// cleartext URL.
pub(crate) fn test_endpoint_override_allowed(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };

    if url.scheme() == "https" {
        return true;
    }
    if url.scheme() != "http" {
        return false;
    }

    url.host_str().is_some_and(|host| {
        if host == "localhost" {
            return true;
        }
        let ip_host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        ip_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
    })
}

/// Allow `userinfo` endpoint overrides only for local HTTP test doubles.
pub(crate) fn loopback_http_endpoint_allowed(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    if url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    url.host_str().is_some_and(|host| {
        if host == "localhost" {
            return true;
        }
        let ip_host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        ip_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
    })
}

impl OAuthTokenManager {
    pub fn new(
        repository: Arc<dyn ProviderRepositoryPort>,
        key_manager: Arc<dyn KeyManager>,
    ) -> Self {
        Self {
            repository,
            key_manager,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .ok(),
            refresh_locks: DashMap::new(),
            endpoint_overrides: TokenEndpointOverrides::default(),
        }
    }

    pub fn with_endpoint_overrides(
        repository: Arc<dyn ProviderRepositoryPort>,
        key_manager: Arc<dyn KeyManager>,
        endpoint_overrides: TokenEndpointOverrides,
    ) -> Self {
        Self {
            repository,
            key_manager,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .ok(),
            refresh_locks: DashMap::new(),
            endpoint_overrides,
        }
    }

    /// Resolve the refresh token endpoint from the connection's descriptor,
    /// honoring a test override keyed by provider id. A tenant is validated
    /// only when the token endpoint uses `{tenant}`.
    async fn token_endpoint_for(
        &self,
        connection: &mut ProviderConnection,
        oauth_tenant_id: Option<&str>,
    ) -> CortexResult<String> {
        let Some(oauth) = connection.provider.oauth else {
            self.mark_refresh_failed(connection).await;
            return Err(CortexError::auth_failed(
                "OAuth refresh is not supported for this provider",
            ));
        };
        if let Some(override_url) = self
            .endpoint_overrides
            .endpoints
            .get(connection.provider.id)
        {
            if !test_endpoint_override_allowed(override_url) {
                self.mark_refresh_failed(connection).await;
                return Err(CortexError::auth_failed(
                    "OAuth endpoint override must use HTTPS or loopback HTTP",
                ));
            }
            return Ok(override_url.clone());
        }
        let tenant = match tenant_segment(oauth.token_endpoint, oauth_tenant_id) {
            Ok(tenant) => tenant,
            Err(()) => {
                self.mark_refresh_failed(connection).await;
                return Err(CortexError::auth_failed(
                    "OAuth tenant configuration invalid",
                ));
            }
        };
        Ok(oauth.resolve_endpoint(oauth.token_endpoint, tenant))
    }

    pub async fn refresh_expiring(&self) -> usize {
        let Ok(connections) = self.repository.list().await else {
            return 0;
        };
        let mut refreshed = 0;
        for connection in connections {
            if !connection.is_active {
                continue;
            }
            let Credentials::OAuth { expires_at, .. } = connection.credentials else {
                continue;
            };
            if token_requires_refresh(
                expires_at,
                Utc::now().timestamp(),
                REFRESH_SAFETY_WINDOW_SECS,
            ) {
                if self.access_token(&connection.id, false).await.is_ok() {
                    refreshed += 1;
                } else {
                    tracing::warn!(
                        connection_id = %connection.id,
                        "provider OAuth token refresh failed; reauthorization may be required"
                    );
                }
            }
        }
        refreshed
    }

    async fn refresh_connection(&self, mut connection: ProviderConnection) -> CortexResult<String> {
        let (
            email,
            old_refresh_token,
            old_scope,
            old_id_token,
            project_id,
            oauth_client_id,
            oauth_client_secret,
            oauth_tenant_id,
        ) = match &connection.credentials {
            Credentials::OAuth {
                email,
                refresh_token,
                scope,
                id_token,
                project_id,
                oauth_client_id,
                oauth_client_secret,
                oauth_tenant_id,
                ..
            } => (
                email.clone(),
                refresh_token.clone(),
                scope.clone(),
                id_token.clone(),
                project_id.clone(),
                oauth_client_id.clone(),
                oauth_client_secret.clone(),
                oauth_tenant_id.clone(),
            ),
            Credentials::ApiKey { .. } => {
                return Err(CortexError::auth_failed("OAuth credentials unavailable"));
            }
        };
        if oauth_client_id.trim().is_empty() {
            self.mark_refresh_failed(&mut connection).await;
            return Err(CortexError::auth_failed(
                "OAuth client configuration requires reauthorization",
            ));
        }

        let refresh_token = self
            .decrypt(&old_refresh_token)
            .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"))?;
        let client_secret = oauth_client_secret
            .as_ref()
            .map(|secret| self.decrypt(secret))
            .transpose()
            .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"))?;
        let endpoint = self
            .token_endpoint_for(&mut connection, oauth_tenant_id.as_deref())
            .await?;

        let scope = self
            .decrypt(&old_scope)
            .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"))?;
        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("client_id", oauth_client_id.clone()),
            ("refresh_token", refresh_token),
        ];
        if let Some(secret) = client_secret {
            form.push(("client_secret", secret));
        }
        if !scope.trim().is_empty() {
            form.push(("scope", scope.clone()));
        }

        let Some(client) = self.client.as_ref() else {
            return Err(CortexError::provider("OAuth HTTP client unavailable"));
        };
        let response = client.post(endpoint).form(&form).send().await;
        let response = match response {
            Ok(response) if response.status().is_success() => response,
            _ => {
                self.mark_refresh_failed(&mut connection).await;
                return Err(CortexError::auth_failed(
                    "OAuth refresh failed; reauthorization may be required",
                ));
            }
        };
        let token = match response.json::<RefreshTokenResponse>().await {
            Ok(token) if !token.access_token.is_empty() && token.expires_in > 0 => token,
            _ => {
                self.mark_refresh_failed(&mut connection).await;
                return Err(CortexError::auth_failed("OAuth refresh response invalid"));
            }
        };

        let access_token = self
            .encrypt(&token.access_token)
            .map_err(|_| CortexError::auth_failed("OAuth token persistence failed"))?;
        let rotated_refresh_token = token
            .refresh_token
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|value| self.encrypt(value))
            .transpose()
            .map_err(|_| CortexError::auth_failed("OAuth token persistence failed"))?;
        let updated = Utc::now();
        let expires_at = updated
            .timestamp()
            .saturating_add(i64::try_from(token.expires_in).unwrap_or(i64::MAX));
        let refreshed_scope = token
            .scope
            .filter(|value| !value.is_empty())
            .unwrap_or(scope);
        let refreshed_id_token = match token.id_token.filter(|value| !value.is_empty()) {
            Some(value) => value,
            None => self
                .decrypt(&old_id_token)
                .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"))?,
        };
        let refresh_blob = rotated_refresh_token
            .map(EncryptedBlob)
            .unwrap_or(old_refresh_token);
        connection.credentials = Credentials::OAuth {
            email,
            access_token: EncryptedBlob(access_token),
            refresh_token: refresh_blob,
            expires_at,
            scope: EncryptedBlob(
                self.encrypt(&refreshed_scope)
                    .map_err(|_| CortexError::auth_failed("OAuth token persistence failed"))?,
            ),
            id_token: EncryptedBlob(
                self.encrypt(&refreshed_id_token)
                    .map_err(|_| CortexError::auth_failed("OAuth token persistence failed"))?,
            ),
            project_id,
            oauth_client_id,
            oauth_client_secret,
            oauth_tenant_id,
        };
        connection.test_status = TestStatus::Active {
            last_test_at: updated,
            latency_ms: 0,
        };
        // Advance the row version so a concurrent writer holding a stale
        // snapshot (e.g. ManageConnections::test across its health check)
        // fails with StaleUpdate instead of silently overwriting the
        // rotated credentials.
        let expected_updated_at = connection.updated_at;
        connection.updated_at = updated;
        let raw_token = token.access_token;
        self.repository
            .update(&connection, expected_updated_at)
            .await
            .map_err(repository_error)?;
        Ok(raw_token)
    }

    async fn mark_refresh_failed(&self, connection: &mut ProviderConnection) {
        let expected = connection.updated_at;
        connection.test_status = TestStatus::Unhealthy {
            last_test_at: Utc::now(),
            error: "OAuth token refresh failed; reauthorization may be required".to_string(),
        };
        connection.updated_at = Utc::now();
        let _ = self.repository.update(connection, expected).await;
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        self.key_manager.encrypt(plaintext)
    }

    fn decrypt(&self, encrypted: &EncryptedBlob) -> Result<String, CredentialEncryptionError> {
        self.key_manager.decrypt(encrypted.as_str())
    }
}

#[async_trait]
impl OAuthTokenPort for OAuthTokenManager {
    async fn access_token(
        &self,
        connection_id: &ConnectionId,
        force_refresh: bool,
    ) -> CortexResult<String> {
        let connection = self
            .repository
            .find(connection_id)
            .await
            .map_err(repository_error)?
            .ok_or_else(|| CortexError::auth_failed("OAuth connection not found"))?;
        let Credentials::OAuth {
            access_token,
            expires_at,
            ..
        } = &connection.credentials
        else {
            return Err(CortexError::auth_failed("OAuth credentials unavailable"));
        };
        let observed_expires_at = *expires_at;
        if !force_refresh
            && !token_requires_refresh(
                *expires_at,
                Utc::now().timestamp(),
                REFRESH_SAFETY_WINDOW_SECS,
            )
        {
            return self
                .decrypt(access_token)
                .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"));
        }

        let lock = self
            .refresh_locks
            .entry(*connection_id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;
        let connection = self
            .repository
            .find(connection_id)
            .await
            .map_err(repository_error)?
            .ok_or_else(|| CortexError::auth_failed("OAuth connection not found"))?;
        if force_refresh {
            if let Credentials::OAuth {
                access_token,
                expires_at,
                ..
            } = &connection.credentials
            {
                if *expires_at > observed_expires_at {
                    return self
                        .decrypt(access_token)
                        .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"));
                }
            }
        }
        if !force_refresh {
            if let Credentials::OAuth {
                access_token,
                expires_at,
                ..
            } = &connection.credentials
            {
                if !token_requires_refresh(
                    *expires_at,
                    Utc::now().timestamp(),
                    REFRESH_SAFETY_WINDOW_SECS,
                ) {
                    return self
                        .decrypt(access_token)
                        .map_err(|_| CortexError::auth_failed("OAuth credentials unavailable"));
                }
            }
        }
        self.refresh_connection(connection).await
    }
}

#[derive(serde::Deserialize)]
struct RefreshTokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
    id_token: Option<String>,
}

fn repository_error(error: RepositoryError) -> CortexError {
    match error {
        RepositoryError::NotFound(_) => CortexError::auth_failed("OAuth connection not found"),
        _ => CortexError::provider("OAuth token storage unavailable"),
    }
}

fn tenant_segment<'a>(template: &str, tenant: Option<&'a str>) -> Result<&'a str, ()> {
    if !template.contains("{tenant}") {
        return Ok("common");
    }

    let tenant = tenant
        .filter(|tenant| !tenant.is_empty())
        .unwrap_or("common");
    if tenant
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
    {
        Ok(tenant)
    } else {
        Err(())
    }
}

pub fn refresh_interval() -> Duration {
    Duration::from_secs(60)
}

#[cfg(test)]
mod tests {
    use super::{loopback_http_endpoint_allowed, tenant_segment};

    #[test]
    fn userinfo_test_overrides_are_loopback_http_only() {
        assert!(loopback_http_endpoint_allowed(
            "http://localhost:8080/userinfo"
        ));
        assert!(loopback_http_endpoint_allowed(
            "http://127.0.0.1:8080/userinfo"
        ));
        assert!(loopback_http_endpoint_allowed("http://[::1]:8080/userinfo"));
        assert!(!loopback_http_endpoint_allowed(
            "http://userinfo.example.com/userinfo"
        ));
        assert!(!loopback_http_endpoint_allowed(
            "https://userinfo.example.com/userinfo"
        ));
        assert!(!loopback_http_endpoint_allowed(
            "http://user:password@localhost:8080/userinfo"
        ));
        assert!(!loopback_http_endpoint_allowed(
            "http://localhost:8080/userinfo?access_token=secret"
        ));
    }

    #[test]
    fn tenant_segment_is_validated_only_for_templated_endpoints() {
        assert_eq!(
            tenant_segment("https://oauth.example/token", Some("bad tenant!")),
            Ok("common")
        );
        assert_eq!(
            tenant_segment("https://login.example/{tenant}/token", Some("tenant-1")),
            Ok("tenant-1")
        );
        assert!(
            tenant_segment("https://login.example/{tenant}/token", Some("bad tenant!")).is_err()
        );
    }

    #[test]
    fn gemini_refresh_endpoint_ignores_unused_tenant() {
        let oauth = rook_core::descriptor_by_id("gemini")
            .expect("Gemini descriptor")
            .oauth
            .expect("Gemini OAuth configuration");

        let tenant = tenant_segment(oauth.token_endpoint, Some("not/a/path/tenant"))
            .expect("Gemini token endpoint has no tenant placeholder");

        assert_eq!(
            oauth.resolve_endpoint(oauth.token_endpoint, tenant),
            "https://oauth2.googleapis.com/token"
        );
    }
}
