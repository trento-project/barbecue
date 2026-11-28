// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The controller: the HTTP service that owns the live state of a scenario.

mod routes;
mod soap;
mod state;

use crate::stack::compose::Subnet;
use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use soap::fault as soap_fault;
pub use state::{
    ApiError, CallFilter, CollectRequest, Controller, MetadataOutcome, MetadataRequest,
    ResetRequest, SoapOutcome, reset_model,
};

/// How long a files request waits for a change before it answers with the current files.
pub const LONG_POLL: Duration = Duration::from_secs(25);

pub struct Config {
    pub scenario: PathBuf,
    pub templates: PathBuf,
    pub salt: Option<String>,
    pub listen: SocketAddr,
    pub long_poll: Duration,
    pub scenarios_root: Option<PathBuf>,
    pub token: Option<String>,
    /// The network of the stack. The host IPs of the model move into it, see
    /// `Subnet::relocate`. `None` keeps them as the scenario has them.
    pub subnet: Option<Subnet>,
}

/// Loads the scenario and serves the API on an already bound listener.
pub async fn serve(config: Config, listener: tokio::net::TcpListener) -> Result<()> {
    axum::serve(listener, app(&config)?)
        .await
        .context("serving the controller API")
}

/// Binds the configured address and serves until Ctrl-C or SIGTERM.
pub async fn run(config: Config) -> Result<()> {
    let app = app(&config)?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?;
    tracing::info!("controller listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("serving the controller API")
}

fn app(config: &Config) -> Result<axum::Router> {
    let controller = Controller::load_in_subnet(
        &config.scenario,
        &config.templates,
        config.salt.as_deref(),
        config.scenarios_root.as_deref(),
        config.long_poll,
        config.subnet,
    )?;
    if config.token.is_none() {
        tracing::warn!("the API is unauthenticated: set --token or BARBECUE_TOKEN");
    }
    let controller = Arc::new(controller);
    tokio::spawn(controller.clone().run_timers());
    Ok(routes::router(controller, config.token.clone()))
}

/// Resolves on Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                () = ctrl_c => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    ctrl_c.await;
}
