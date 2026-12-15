//! Starting and stopping the server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::LoadedConfig;
use crate::maintenance;
use crate::oidc::http::OidcHttpError;
use crate::options::ServerOptions;
use crate::production::LateParts;
use crate::routes;
use crate::state::AppState;
use crate::transport::tabs::CLOSE_GOING_AWAY;

/// How long the server's stop waits for every person's core to shut down.
pub const CORES_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("cannot listen on {address}: {reason}")]
    Listen { address: String, reason: String },
    #[error(transparent)]
    Http(#[from] OidcHttpError),
}

pub struct RunningServer {
    address: SocketAddr,
    state: AppState,
    shutdown: Option<oneshot::Sender<()>>,
    serve: Option<JoinHandle<std::io::Result<()>>>,
    background: Vec<JoinHandle<()>>,
}

/// Binds `listen`, serves the router and starts the background tasks.
pub async fn start(
    loaded: LoadedConfig,
    options: ServerOptions,
) -> Result<RunningServer, ServerError> {
    let listen = loaded.config.listen;
    let state = AppState::new(loaded, options)?;
    state.background.start_late(LateParts {
        users: Arc::clone(&state.users),
        clock: Arc::clone(&state.clock),
    });
    let bound = async {
        let listener = TcpListener::bind(listen)
            .await
            .map_err(|error| ServerError::Listen {
                address: listen.to_string(),
                reason: error.to_string(),
            })?;
        let address = listener.local_addr().map_err(|error| ServerError::Listen {
            address: listen.to_string(),
            reason: error.to_string(),
        })?;
        Ok::<_, ServerError>((listener, address))
    }
    .await;
    let (listener, address) = match bound {
        Ok(bound) => bound,
        Err(error) => {
            // The server never runs: its late jobs end with it.
            state.background.stop_late();
            return Err(error);
        }
    };
    let router = routes::build_router(state.clone());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let serve = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let background = maintenance::spawn_background(&state);
    Ok(RunningServer {
        address,
        state,
        shutdown: Some(shutdown_tx),
        serve: Some(serve),
        background,
    })
}

impl RunningServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// Stops the server in this order: closes the tabs; aborts the server's own tasks
    /// (maintenance, the follow tasks with the timed save, discovery, the session forwarders)
    /// and the late jobs; stops the listener and waits up to 5 s for open requests; stops
    /// every person's core at the same time and saves their settings, for up to 20 s in all;
    /// then aborts the production parts' tasks, which a store may need for those last saves.
    pub async fn shutdown(mut self) -> std::io::Result<()> {
        self.state.tabs.close_all(CLOSE_GOING_AWAY);
        self.stop_own_tasks();
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let served = match self.serve.take() {
            None => Ok(()),
            Some(serve) => {
                let abort = serve.abort_handle();
                match tokio::time::timeout(Duration::from_secs(5), serve).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Ok(()),
                    Err(_) => {
                        abort.abort();
                        Ok(())
                    }
                }
            }
        };
        let cores = self.state.users.shutdown_all();
        if tokio::time::timeout(CORES_SHUTDOWN_TIMEOUT, cores)
            .await
            .is_err()
        {
            tracing::warn!("the people's cores did not shut down within 20 s");
        }
        self.state.background.abort_all();
        served
    }

    /// The server's own tasks and the late jobs: nothing that changes a person runs while the
    /// cores stop.
    fn stop_own_tasks(&mut self) {
        for task in self.background.drain(..) {
            task.abort();
        }
        self.state.background.stop_late();
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop_own_tasks();
        self.state.background.abort_all();
        if let Some(serve) = self.serve.take() {
            serve.abort();
        }
    }
}
