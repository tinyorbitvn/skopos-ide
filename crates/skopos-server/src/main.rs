//! `skopos-server`: reads the configuration, serves until SIGTERM or Ctrl+C.
//! Logs go to stderr (`SKOPOS_LOG` filter, default `info`); stdout carries only audit lines.

use std::process::ExitCode;

use skopos_server::config;
use skopos_server::production::{self, ProductionEnv};
use skopos_server::server;

const LOG_FILTER_ENV: &str = "SKOPOS_LOG";

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_env(LOG_FILTER_ENV)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    let loaded = match config::load_from_env() {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::error!("configuration refused: {error}");
            return ExitCode::FAILURE;
        }
    };
    let env = ProductionEnv::from_env(&loaded.config);
    let options = match production::server_options(&env).await {
        Ok(options) => options,
        Err(error) => {
            tracing::error!("the server did not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let running = match server::start(loaded, options).await {
        Ok(running) => running,
        Err(error) => {
            tracing::error!("the server did not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(address = %running.local_addr(), "listening");
    wait_for_signal().await;
    if let Err(error) = running.shutdown().await {
        tracing::warn!("shutdown: {error}");
    }
    ExitCode::SUCCESS
}
