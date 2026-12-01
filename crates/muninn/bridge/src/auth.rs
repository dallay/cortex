use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header::AUTHORIZATION, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use muninn_core::auth::{TokenVerificationError, TokenVerifier, VerifiedPrincipal};
use serde_json::json;
use tokio::net::TcpListener;

use crate::{router_with_verifier, BridgeState};

const MIN_STATIC_TOKEN_LENGTH: usize = 16;
const LOCAL_SCOPE: &str = "bridge:local";
pub(crate) const ADMIN_SCOPE: &str = "bridge:admin";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeConfigError {
    MissingAuthentication,
    MissingOwnerIdentifier,
    StaticTokenTooShort,
    BlankOwnerIdentifier,
    StaticTokenRequiresLoopback,
    AdminTokenMustDiffer,
}

impl fmt::Display for BridgeConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MissingAuthentication => "bridge HTTP authentication is required",
            Self::MissingOwnerIdentifier => "bridge owner identifier is required",
            Self::StaticTokenTooShort => {
                "bridge static bearer token must be at least 16 non-whitespace characters"
            }
            Self::BlankOwnerIdentifier => "bridge owner identifier must not be blank",
            Self::StaticTokenRequiresLoopback => {
                "bridge static bearer token is forbidden on non-loopback addresses"
            }
            Self::AdminTokenMustDiffer => {
                "bridge administrator bearer token must differ from the owner token"
            }
        })
    }
}

impl std::error::Error for BridgeConfigError {}

pub struct BridgeStaticToken {
    token: Vec<u8>,
    principal: VerifiedPrincipal,
}

impl BridgeStaticToken {
    pub fn new(
        token: impl Into<String>,
        owner_identifier: impl Into<String>,
    ) -> Result<Self, BridgeConfigError> {
        Self::new_with_scope(token, owner_identifier, LOCAL_SCOPE)
    }

    fn new_with_scope(
        token: impl Into<String>,
        owner_identifier: impl Into<String>,
        scope: &str,
    ) -> Result<Self, BridgeConfigError> {
        let token = token.into();
        let token = token.trim();
        if token.len() < MIN_STATIC_TOKEN_LENGTH {
            return Err(BridgeConfigError::StaticTokenTooShort);
        }
        let owner_identifier = owner_identifier.into();
        if owner_identifier.trim().is_empty() {
            return Err(BridgeConfigError::BlankOwnerIdentifier);
        }
        Ok(Self {
            token: token.as_bytes().to_vec(),
            principal: VerifiedPrincipal {
                subject: owner_identifier,
                scopes: vec![scope.to_owned()],
                issuer: "loopback-local".to_owned(),
                audience: "muninn-bridge".to_owned(),
            },
        })
    }

    fn matches(&self, candidate: &str) -> bool {
        let candidate = candidate.trim().as_bytes();
        constant_time_equal(&self.token, candidate)
    }

    fn has_same_secret(&self, other: &Self) -> bool {
        constant_time_equal(&self.token, &other.token)
    }
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    let maximum = left.len().max(right.len());
    let mut difference = u8::from(left.len() != right.len());
    for index in 0..maximum {
        difference |=
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0);
    }
    difference == 0
}

impl fmt::Debug for BridgeStaticToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BridgeStaticToken")
            .field("token", &"[REDACTED]")
            .field("principal", &self.principal)
            .finish()
    }
}

pub struct BridgeAdminToken(BridgeStaticToken);

impl BridgeAdminToken {
    pub fn new(
        token: impl Into<String>,
        owner_identifier: impl Into<String>,
    ) -> Result<Self, BridgeConfigError> {
        BridgeStaticToken::new_with_scope(token, owner_identifier, ADMIN_SCOPE).map(Self)
    }
}

impl fmt::Debug for BridgeAdminToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BridgeAdminToken")
            .field("token", &"[REDACTED]")
            .field("principal", &self.0.principal)
            .finish()
    }
}

struct ConfiguredBridgeTokens {
    owner: BridgeStaticToken,
    admin: Option<BridgeAdminToken>,
}

#[async_trait::async_trait]
impl TokenVerifier for ConfiguredBridgeTokens {
    async fn verify(
        &self,
        bearer_token: &str,
    ) -> Result<VerifiedPrincipal, TokenVerificationError> {
        if let Some(admin) = self.admin.as_ref() {
            if admin.0.matches(bearer_token) {
                return Ok(admin.0.principal.clone());
            }
        }
        self.owner.verify(bearer_token).await
    }
}

#[async_trait::async_trait]
impl TokenVerifier for BridgeStaticToken {
    async fn verify(
        &self,
        bearer_token: &str,
    ) -> Result<VerifiedPrincipal, TokenVerificationError> {
        self.matches(bearer_token)
            .then(|| self.principal.clone())
            .ok_or(TokenVerificationError)
    }
}

/// A bridge configuration exposes no unbound service router.
///
/// The following cannot compile because a configuration only returns a bound
/// server handle:
///
/// ```compile_fail
/// use axum::Router;
/// use muninn_bridge::{router, BridgeHttpConfig, BridgeState};
/// use std::sync::Arc;
///
/// fn extract_router(state: Arc<BridgeState>, config: BridgeHttpConfig) -> Router {
///     router(state, config).unwrap()
/// }
/// ```
pub struct BridgeHttpConfig {
    pub bind_addr: SocketAddr,
    pub auth: Option<BridgeStaticToken>,
    pub admin_auth: Option<BridgeAdminToken>,
}

/// A bridge server bound to the address validated by [`BridgeHttpConfig`].
///
/// The listener and router are private so callers can only serve the bridge
/// through this handle:
///
/// ```compile_fail
/// use muninn_bridge::BoundBridge;
///
/// fn extract_router(bridge: BoundBridge) {
///     let _router = bridge.app;
/// }
/// ```
pub struct BoundBridge {
    listener: TcpListener,
    app: axum::Router,
}

impl BoundBridge {
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn serve(self) -> std::io::Result<()> {
        axum::serve(self.listener, self.app).await
    }
}

impl BridgeHttpConfig {
    pub fn validate(&self) -> Result<(), BridgeConfigError> {
        if self.auth.is_none() {
            return Err(BridgeConfigError::MissingAuthentication);
        }
        if !self.bind_addr.ip().is_loopback() {
            return Err(BridgeConfigError::StaticTokenRequiresLoopback);
        }
        if self
            .auth
            .as_ref()
            .zip(self.admin_auth.as_ref())
            .is_some_and(|(owner, admin)| owner.has_same_secret(&admin.0))
        {
            return Err(BridgeConfigError::AdminTokenMustDiffer);
        }
        Ok(())
    }

    fn build_router(self, state: Arc<BridgeState>) -> axum::Router {
        let verifier: Arc<dyn TokenVerifier> = Arc::new(ConfiguredBridgeTokens {
            owner: self.auth.expect("bridge HTTP configuration was validated"),
            admin: self.admin_auth,
        });
        router_with_verifier(state, verifier)
    }

    pub async fn bind(self, state: Arc<BridgeState>) -> Result<BoundBridge, BridgeBindError> {
        self.validate().map_err(BridgeBindError::Config)?;
        let bind_addr = self.bind_addr;
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(BridgeBindError::Io)?;
        Ok(BoundBridge {
            listener,
            app: self.build_router(state),
        })
    }
}

#[derive(Debug)]
pub enum BridgeBindError {
    Config(BridgeConfigError),
    Io(std::io::Error),
}

impl fmt::Display for BridgeBindError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => error.fmt(formatter),
            Self::Io(error) => write!(formatter, "bridge listener bind failed: {error}"),
        }
    }
}

impl std::error::Error for BridgeBindError {}

pub(crate) async fn authenticate(
    State(verifier): State<Arc<dyn TokenVerifier>>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let Some(token) = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(verified_bearer)
    else {
        return unauthorized();
    };
    let Ok(principal) = verifier.verify(token).await else {
        return unauthorized();
    };
    if principal.subject.trim().is_empty() {
        return unauthorized();
    }
    request.extensions_mut().insert(principal);
    next.run(request).await
}

fn verified_bearer(header: &HeaderValue) -> Option<&str> {
    let header = header.to_str().ok()?.trim();
    let (scheme, token) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.trim().is_empty() {
        return None;
    }
    Some(token.trim())
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":"unauthorized"})),
    )
        .into_response()
}
