//! Background work: discovery, the maintenance tick, the session forwarder and the socket
//! watcher.

use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::oidc::{provider, refresh};
use crate::state::AppState;
use crate::transport;
use crate::users::follow;

/// Starts the server's background tasks.
pub fn spawn_background(state: &AppState) -> Vec<JoinHandle<()>> {
    let mut tasks = vec![
        state.sessions.spawn_removed_forwarder(),
        transport::spawn_session_watcher(Arc::clone(&state.sessions), state.tabs.clone()),
        provider::spawn_discovery(state.clone()),
        spawn_maintenance(state.clone()),
    ];
    tasks.extend(follow::spawn(
        Arc::clone(&state.users),
        Arc::clone(&state.sessions),
    ));
    tasks
}

fn spawn_maintenance(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(state.timings.maintenance);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            run_maintenance_once(&state).await;
        }
    })
}

/// One maintenance tick (spec 5.5): sessions past a limit end, sockets of sessions that are gone
/// close, due refreshes start, failed cluster connections are tried again, and cores with no
/// connected tab for five minutes shut down. It waits for none of the shutdowns.
pub async fn run_maintenance_once(state: &AppState) {
    if let Err(error) = state.sessions.sweep().await {
        tracing::warn!("ending sessions past their limits failed: {error}");
    }
    transport::close_tabs_without_session(&state.sessions, &state.tabs).await;
    refresh::refresh_due_sessions(state).await;
    state.users.retry_failed_connections();
    state.users.sweep_idle();
}
