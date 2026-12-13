//! What changes without a request (decision 10 of the F0 brief): sessions created, refreshed
//! or ended, and registry entries.

use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use super::Users;
use crate::sessions::Sessions;

/// The three tasks that keep `users` in step with `sessions` and the registry.
pub fn spawn(users: Arc<Users>, sessions: Arc<Sessions>) -> Vec<JoinHandle<()>> {
    let mut changes = sessions.subscribe_changed();
    let mut ends = sessions.subscribe_ended();
    let mut files = users.registry().watch_files();
    let changes_task = {
        let users = Arc::clone(&users);
        let sessions = Arc::clone(&sessions);
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(changed) => users.session_changed(&changed, &sessions).await,
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!("missed {missed} session changes");
                        users.resync_groups(&sessions).await;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        })
    };
    let ends_task = {
        let users = Arc::clone(&users);
        tokio::spawn(async move {
            loop {
                match ends.recv().await {
                    Ok(ended) => users.session_ended(&ended.hash).await,
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!("missed {missed} session ends");
                        users.resync_sessions(&sessions).await;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        })
    };
    let registry_task = tokio::spawn(async move {
        loop {
            if users.registry().reload() {
                users.refresh_all().await;
            }
            if files.changed().await.is_err() {
                break;
            }
        }
    });
    vec![changes_task, ends_task, registry_task]
}
