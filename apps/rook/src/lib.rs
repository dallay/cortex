// rook — library interface for the AI proxy server

pub mod api_key_rate_limiter;
pub mod app;
pub mod banner;
pub mod cli;
pub mod config;
pub mod csrf;
pub mod dashboard;
pub mod di;
pub mod init;
pub mod login_rate_limiter;
pub mod server;
pub mod siwc_cli;
#[cfg(unix)]
pub mod siwc_connect;
pub mod startup;
pub mod usage_retention;

// Public DI surface
pub use di::{build_provider_from_connection, ProviderBuildError, RookContainer};
