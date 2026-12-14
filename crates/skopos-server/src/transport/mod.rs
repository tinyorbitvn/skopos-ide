//! The WebSocket transport (contracts 2.5, spec 5.4).

pub mod events;
pub mod frames;
pub mod origin_log;
pub mod tabs;
pub mod ws;

use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::sessions::Sessions;
use tabs::{TabRegistry, CLOSE_SESSION_ENDED};

/// Closes the sockets of every session that ends (4401), as the end is announced.
pub fn spawn_session_watcher(sessions: Arc<Sessions>, tabs: TabRegistry) -> JoinHandle<()> {
    let mut ended = sessions.subscribe_ended();
    tokio::spawn(async move {
        loop {
            match ended.recv().await {
                Ok(event) => {
                    tabs.close_session(&event.hash, CLOSE_SESSION_ENDED);
                }
                Err(RecvError::Lagged(_)) => close_tabs_without_session(&sessions, &tabs).await,
                Err(RecvError::Closed) => break,
            }
        }
    })
}

/// Closes the sockets whose session record is gone; the backstop for a missed announcement.
pub async fn close_tabs_without_session(sessions: &Sessions, tabs: &TabRegistry) {
    for hash in tabs.connected_sessions() {
        if let Ok(None) = sessions.get(&hash).await {
            tabs.close_session(&hash, CLOSE_SESSION_ENDED);
        }
    }
}
