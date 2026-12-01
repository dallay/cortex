//! Transport-neutral authentication contracts shared by Muninn adapters.

use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPrincipal {
    pub subject: String,
    pub scopes: Vec<String>,
    pub issuer: String,
    pub audience: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenVerificationError;

#[async_trait]
pub trait TokenVerifier: Send + Sync {
    async fn verify(&self, bearer_token: &str)
        -> Result<VerifiedPrincipal, TokenVerificationError>;
}
