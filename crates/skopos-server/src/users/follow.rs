//! What changes without a request (decision 10 of the F0 brief): sessions created, refreshed
//! or ended, registry entries, and the settings files of running cores (the timed save of
//! spec 5.8).

use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::{interval_at, Instant, MissedTickBehavior};

use super::Users;
use crate::sessions::Sessions;

/// The four tasks that keep `users` in step with `sessions` and the registry, and save the
/// settings that changed.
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
                    Ok(ended) => users.session_ended(&ended.hash),
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!("missed {missed} session ends");
                        users.resync_sessions(&sessions).await;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        })
    };
    let settings_task = {
        let users = Arc::clone(&users);
        tokio::spawn(async move {
            let period = users.config.settings_check;
            let mut ticker = interval_at(Instant::now() + period, period);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                users.save_changed_settings().await;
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
    vec![changes_task, ends_task, settings_task, registry_task]
}
