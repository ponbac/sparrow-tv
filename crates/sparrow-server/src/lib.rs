#![forbid(unsafe_code)]

//! Hosted, same-origin HTTP composition for Zippa.

mod api;
mod auth;
mod config;
mod memory_snapshot_store;
mod static_app;

use std::{path::PathBuf, sync::Arc};

use axum::{Router, middleware, response::Redirect, routing::get};
use serde::Serialize;
use sparrow_core::{CoreAdapters, SourceConfiguration, SparrowCore, SystemClock};
use sparrow_source_http::{HttpPlaybackAccess, HttpSourceAccess};
use thiserror::Error;

use crate::{
    api::AppState, auth::DeploymentCredential, config::HostedConfig,
    memory_snapshot_store::MemorySnapshotStore,
};

const BIND_ADDRESS: &str = "0.0.0.0:33733";

/// Builds the complete hosted router around one shared catalog core.
///
/// `/health` and the root redirect are public. Authentication is applied once
/// around both same-origin interfaces: `/app` and `/api/v1`, using the default
/// username `sparrow`. The deployment entry point also accepts a configured username.
pub fn router(
    core: Arc<SparrowCore>,
    password: impl AsRef<[u8]>,
    app_root: impl Into<PathBuf>,
) -> Result<Router, RouterBuildError> {
    let credential = DeploymentCredential::new(password.as_ref())?;
    let playback = HttpPlaybackAccess::new().map_err(|_| RouterBuildError::PlaybackAdapter)?;
    Ok(hosted_router(core, playback, credential, app_root.into()))
}

fn hosted_router(
    core: Arc<SparrowCore>,
    playback: HttpPlaybackAccess,
    credential: DeploymentCredential,
    app_root: PathBuf,
) -> Router {
    let interfaces = Router::new()
        .nest("/api/v1", api::router())
        .nest_service("/app", static_app::service(app_root))
        .layer(middleware::from_fn_with_state(
            credential,
            auth::require_authentication,
        ))
        .with_state(AppState::new(core, playback));

    Router::new()
        .route("/health", get(health))
        .route("/", get(|| async { Redirect::permanent("/app/") }))
        .merge(interfaces)
}

/// Loads deployment configuration, composes the production adapters, and
/// serves on `0.0.0.0:33733` while the first download runs.
pub async fn run() -> Result<(), StartupError> {
    let HostedConfig {
        authentication,
        source: configuration,
        app_root,
    } = HostedConfig::load()?;
    let source = Arc::new(HttpSourceAccess::new().map_err(|_| StartupError::SourceAdapter)?);
    let playback = HttpPlaybackAccess::new().map_err(|_| StartupError::PlaybackAdapter)?;
    let snapshots = Arc::new(MemorySnapshotStore::default());
    let adapters = CoreAdapters::new(source, snapshots, Arc::new(SystemClock));
    // Before the Core starts, so that a taken port costs the provider nothing.
    let listener = tokio::net::TcpListener::bind(BIND_ADDRESS)
        .await
        .map_err(|_| StartupError::Bind)?;
    let core = start_core(configuration, adapters).await?;
    let app = hosted_router(core, playback, authentication, app_root);
    axum::serve(listener, app)
        .await
        .map_err(|_| StartupError::Serve)
}

/// Starts the Core without waiting for a provider: the first download runs in
/// the background, and Channels are published before the guide has arrived.
async fn start_core(
    configuration: SourceConfiguration,
    adapters: CoreAdapters,
) -> Result<Arc<SparrowCore>, StartupError> {
    let core = SparrowCore::bootstrap_from_snapshots(Some(configuration), adapters)
        .await
        .map_err(|_| StartupError::Core)?;
    core.activate_automation();
    Ok(Arc::new(core))
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

/// Says that the process serves, not that it has a catalog: `/api/v1/status`
/// reports that.
async fn health() -> axum::Json<Health> {
    axum::Json(Health { status: "ok" })
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum RouterBuildError {
    #[error("the deployment username is invalid")]
    InvalidUsername,
    #[error("the deployment password is required")]
    MissingPassword,
    #[error("the deployment password exceeds the supported size")]
    PasswordTooLong,
    #[error("the hosted playback adapter could not be initialized")]
    PlaybackAdapter,
}

/// Startup errors deliberately discard environment, provider, filesystem, and
/// socket diagnostics because those values may contain deployment secrets.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum StartupError {
    #[error("deployment configuration is unavailable")]
    Configuration,
    #[error("the source adapter could not be initialized")]
    SourceAdapter,
    #[error("the playback adapter could not be initialized")]
    PlaybackAdapter,
    #[error("the catalog core could not be initialized")]
    Core,
    #[error("the hosted listener could not bind")]
    Bind,
    #[error("the hosted listener stopped unexpectedly")]
    Serve,
}

#[cfg(test)]
mod tests;
