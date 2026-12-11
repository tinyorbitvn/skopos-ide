//! Background work: the maintenance tick and the session forwarder.

use tokio::task::JoinHandle;

use crate::state::AppState;

/// Starts the server's background tasks.
pub fn spawn_background(state: &AppState) -> Vec<JoinHandle<()>> {
    vec![
        state.sessions.spawn_removed_forwarder(),
        spawn_maintenance(state.clone()),
    ]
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

/// One maintenance tick: sessions past a limit end (spec 5.5).
pub async fn run_maintenance_once(state: &AppState) {
    if let Err(error) = state.sessions.sweep().await {
        tracing::warn!("ending sessions past their limits failed: {error}");
    }
}
