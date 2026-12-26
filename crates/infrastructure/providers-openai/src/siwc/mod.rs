//! Sign in with ChatGPT (SIWC) adapters for private self-hosted Rook runtimes.
//!
//! Distinct from the OpenAI API-key provider and from the legacy Codex
//! integration: its own OAuth registration, host identity, protected storage
//! and Responses SSE adapter. See `docs/rook/adr/0002-siwc-private-self-hosted-runtime.md`.

pub mod connect;
pub mod local_key;
pub mod login;
pub mod oauth;
pub mod provider;
pub mod runtime;
pub mod store;
pub mod transfer;

#[cfg(test)]
mod tests;
