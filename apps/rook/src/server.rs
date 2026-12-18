// server — HTTP server bootstrap

use std::future::Future;
use std::net::SocketAddr;

use anyhow::Context;
#[cfg(test)]
use laravel::axum::extract::connect_info::IntoMakeServiceWithConnectInfo;
use tokio::net::TcpListener;
use tracing::info;

use super::config::ServerConfig;
use super::di::RookContainer;
use crate::usage_retention::{
    run_startup_usage_retention_sweep, spawn_periodic_usage_retention_sweep,
};

pub fn build_application(container: &RookContainer) -> laravel::Application {
    crate::app::build_application(container)
}

pub async fn run(container: RookContainer, config: ServerConfig) -> anyhow::Result<()> {
    run_with_shutdown(container, config, shutdown_signal()).await
}

async fn run_with_shutdown<F>(
    container: RookContainer,
    config: ServerConfig,
    shutdown: F,
) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    // Run startup retention sweep BEFORE accepting traffic.
    // Failures warn but do not prevent server start.
    let startup_deleted = run_startup_usage_retention_sweep(
        &container.usage_repository,
        container.usage_config.retention_days,
    )
    .await
    .inspect_err(|e| {
        tracing::warn!(error = %e, "startup usage retention sweep failed — continuing without it");
    })
    .unwrap_or(0);
    if startup_deleted > 0 {
        tracing::info!(
            deleted_rows = startup_deleted,
            "startup retention sweep completed before traffic"
        );
    }

    let addr: SocketAddr = match format!("{}:{}", config.host, config.port).parse() {
        Ok(addr) => addr,
        Err(error) => {
            container.shutdown().await?;
            return Err(anyhow::Error::new(error).context("invalid address"));
        }
    };

    info!(addr = %addr, "starting rook server");

    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            container.shutdown().await?;
            return Err(error.into());
        }
    };
    serve_laravel(listener, build_application(&container), container, shutdown).await
}

async fn serve_laravel<F>(
    listener: TcpListener,
    application: laravel::Application,
    container: RookContainer,
    shutdown: F,
) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Err(error) = application.boot().await {
        container.shutdown().await?;
        return Err(anyhow::anyhow!("application boot failed: {error}"));
    }

    let periodic_sweep = spawn_periodic_usage_retention_sweep(
        container.usage_repository.clone(),
        container.usage_config.retention_days,
        container.usage_config.sweep_interval_hours,
    );
    let service = application
        .into_router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server_result = laravel::axum::serve(listener, service)
        .with_graceful_shutdown(shutdown)
        .await
        .context("server error");

    periodic_sweep.abort();
    if let Err(error) = periodic_sweep.await {
        if !error.is_cancelled() {
            tracing::warn!(%error, "periodic usage retention task failed during shutdown");
        }
    }
    container.shutdown().await?;
    server_result?;

    Ok(())
}

#[cfg(test)]
fn build_router(container: &RookContainer) -> laravel::axum::Router {
    use laravel::axum::routing::get;

    transport_axum::router(
        container.usecases.clone(),
        container.authz_config.clone(),
        container.login_rate_limiter.clone(),
        container.ip_rate_limiter.clone(),
        container.api_key_rate_limiter.clone(),
        container.csrf_guard.clone(),
        container.rate_limit_store.clone(),
    )
    .route(
        "/dashboard",
        get(|| async { laravel::axum::response::Redirect::permanent("/dashboard/") }),
    )
    .nest("/dashboard/", crate::dashboard::dashboard_routes())
    // Serve dashboard SPA at root path (/) for convenience
    // This allows accessing the dashboard at http://host/ directly
    .fallback(crate::dashboard::root_handler)
}

#[cfg(test)]
async fn serve<F>(
    listener: TcpListener,
    router: laravel::axum::Router,
    container: RookContainer,
    shutdown: F,
) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let periodic_sweep = spawn_periodic_usage_retention_sweep(
        container.usage_repository.clone(),
        container.usage_config.retention_days,
        container.usage_config.sweep_interval_hours,
    );
    let server_result = laravel::axum::serve(listener, make_service(router))
        .with_graceful_shutdown(shutdown)
        .await
        .context("server error");

    periodic_sweep.abort();
    if let Err(error) = periodic_sweep.await {
        if !error.is_cancelled() {
            tracing::warn!(%error, "periodic usage retention task failed during shutdown");
        }
    }
    container.shutdown().await?;
    server_result?;

    Ok(())
}

#[cfg(test)]
fn make_service(
    router: laravel::axum::Router,
) -> IntoMakeServiceWithConnectInfo<laravel::axum::Router, SocketAddr> {
    router.into_make_service_with_connect_info::<SocketAddr>()
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

async fn shutdown_signal() {
    use tokio::signal;

    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    tracing::info!("shutdown signal received");
}
