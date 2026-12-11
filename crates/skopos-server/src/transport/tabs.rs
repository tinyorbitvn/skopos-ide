//! Connected tabs (contracts 2.5): one socket per tab, replaced by a newer one, and a hook that
//! runs when a tab's socket closes (wave 2 stops what the tab owned there).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{mpsc, watch};

use super::frames::Outbound;
use crate::sessions::SessionHash;

/// Frames waiting for one socket.
pub const OUTBOUND_QUEUE: usize = 1024;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_TRY_AGAIN_LATER: u16 = 1013;
pub const CLOSE_SESSION_ENDED: u16 = 4401;
pub const CLOSE_REFUSED: u16 = 4403;
pub const CLOSE_REPLACED: u16 = 4409;

/// A tab whose socket closed. `code` is the close the server asked for, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabClosed {
    pub label: String,
    pub session: SessionHash,
    pub code: Option<u16>,
}

pub type TabCloseHook = Arc<dyn Fn(TabClosed) -> BoxFuture<'static, ()> + Send + Sync>;

/// `w-<session hash>-<tab id>` (spec 5.4).
pub fn window_label(session: &SessionHash, tab: &str) -> String {
    format!("w-{}-{tab}", session.as_str())
}

struct TabEntry {
    generation: u64,
    session: SessionHash,
    outbound: mpsc::Sender<Outbound>,
    close: Arc<watch::Sender<Option<u16>>>,
    finished: watch::Receiver<bool>,
}

struct Shared {
    entries: Mutex<HashMap<String, TabEntry>>,
    next_generation: AtomicU64,
    hook: Option<TabCloseHook>,
    hook_timeout: Duration,
}

fn lock(entries: &Mutex<HashMap<String, TabEntry>>) -> MutexGuard<'_, HashMap<String, TabEntry>> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

fn remove_entry(shared: &Shared, label: &str, generation: u64) {
    let mut entries = lock(&shared.entries);
    if entries
        .get(label)
        .is_some_and(|entry| entry.generation == generation)
    {
        entries.remove(label);
    }
}

async fn finish_tab(
    shared: Arc<Shared>,
    label: String,
    session: SessionHash,
    generation: u64,
    code: Option<u16>,
    finished: watch::Sender<bool>,
) {
    if let Some(hook) = shared.hook.clone() {
        let closed = TabClosed {
            label: label.clone(),
            session,
            code,
        };
        if tokio::time::timeout(shared.hook_timeout, hook(closed))
            .await
            .is_err()
        {
            tracing::warn!("the close hook of a tab did not finish in time");
        }
    }
    remove_entry(&shared, &label, generation);
    finished.send_replace(true);
}

#[derive(Clone)]
pub struct TabRegistry {
    shared: Arc<Shared>,
}

/// Sends frames to one tab.
#[derive(Clone)]
pub struct TabSender {
    outbound: mpsc::Sender<Outbound>,
    close: Arc<watch::Sender<Option<u16>>>,
}

impl TabSender {
    /// Queues a frame. A full queue closes the tab (1013), so the page reconnects and loads again.
    pub fn send(&self, frame: Outbound) -> bool {
        match self.outbound.try_send(frame) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.close.send_replace(Some(CLOSE_TRY_AGAIN_LATER));
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

/// A connected tab, held by its socket task. Finishing or dropping it runs the close hook and
/// frees the label.
pub struct TabLease {
    shared: Arc<Shared>,
    label: String,
    session: SessionHash,
    generation: u64,
    outbound: mpsc::Receiver<Outbound>,
    close: watch::Receiver<Option<u16>>,
    finished: Option<watch::Sender<bool>>,
}

impl TabLease {
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The frames to send and the close requests, for the socket loop.
    pub fn parts(
        &mut self,
    ) -> (
        &mut mpsc::Receiver<Outbound>,
        &mut watch::Receiver<Option<u16>>,
    ) {
        (&mut self.outbound, &mut self.close)
    }

    /// Runs the close hook, then frees the label.
    pub async fn finish(mut self) {
        if let Some(finished) = self.finished.take() {
            let code = *self.close.borrow();
            finish_tab(
                Arc::clone(&self.shared),
                self.label.clone(),
                self.session.clone(),
                self.generation,
                code,
                finished,
            )
            .await;
        }
    }
}

impl Drop for TabLease {
    fn drop(&mut self) {
        let Some(finished) = self.finished.take() else {
            return;
        };
        let code = *self.close.borrow();
        let shared = Arc::clone(&self.shared);
        let label = self.label.clone();
        let session = self.session.clone();
        let generation = self.generation;
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(finish_tab(
                    shared, label, session, generation, code, finished,
                ));
            }
            Err(_) => {
                remove_entry(&shared, &label, generation);
                finished.send_replace(true);
            }
        }
    }
}

impl TabRegistry {
    pub fn new(hook: Option<TabCloseHook>, hook_timeout: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                entries: Mutex::new(HashMap::new()),
                next_generation: AtomicU64::new(1),
                hook,
                hook_timeout,
            }),
        }
    }

    /// Registers a tab's socket. An older socket of the same tab is asked to close (4409), and
    /// this waits until its close hook has finished (at most the hook timeout).
    pub async fn connect(&self, label: String, session: SessionHash) -> TabLease {
        loop {
            let (generation, mut finished) = {
                let mut entries = lock(&self.shared.entries);
                match entries.get(&label) {
                    Some(existing) => {
                        existing.close.send_replace(Some(CLOSE_REPLACED));
                        (existing.generation, existing.finished.clone())
                    }
                    None => {
                        let generation =
                            self.shared.next_generation.fetch_add(1, Ordering::Relaxed);
                        let (outbound_tx, outbound_rx) = mpsc::channel(OUTBOUND_QUEUE);
                        let (close_tx, close_rx) = watch::channel(None);
                        let (finished_tx, finished_rx) = watch::channel(false);
                        entries.insert(
                            label.clone(),
                            TabEntry {
                                generation,
                                session: session.clone(),
                                outbound: outbound_tx,
                                close: Arc::new(close_tx),
                                finished: finished_rx,
                            },
                        );
                        return TabLease {
                            shared: Arc::clone(&self.shared),
                            label,
                            session,
                            generation,
                            outbound: outbound_rx,
                            close: close_rx,
                            finished: Some(finished_tx),
                        };
                    }
                }
            };
            let finished_in_time = matches!(
                tokio::time::timeout(self.shared.hook_timeout, finished.wait_for(|done| *done))
                    .await,
                Ok(Ok(_))
            );
            if !finished_in_time {
                remove_entry(&self.shared, &label, generation);
            }
        }
    }

    pub fn is_connected(&self, label: &str) -> bool {
        lock(&self.shared.entries).contains_key(label)
    }

    pub fn sender(&self, label: &str) -> Option<TabSender> {
        lock(&self.shared.entries)
            .get(label)
            .map(|entry| TabSender {
                outbound: entry.outbound.clone(),
                close: Arc::clone(&entry.close),
            })
    }

    /// Asks every socket of `session` to close with `code`; returns how many.
    pub fn close_session(&self, session: &SessionHash, code: u16) -> usize {
        let entries = lock(&self.shared.entries);
        let mut closed = 0;
        for entry in entries.values().filter(|entry| &entry.session == session) {
            entry.close.send_replace(Some(code));
            closed += 1;
        }
        closed
    }

    pub fn close_all(&self, code: u16) {
        for entry in lock(&self.shared.entries).values() {
            entry.close.send_replace(Some(code));
        }
    }

    /// The sessions with a connected tab, each once.
    pub fn connected_sessions(&self) -> Vec<SessionHash> {
        let mut sessions: Vec<SessionHash> = lock(&self.shared.entries)
            .values()
            .map(|entry| entry.session.clone())
            .collect();
        sessions.sort();
        sessions.dedup();
        sessions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SessionId;

    fn test_hash() -> SessionHash {
        SessionId::parse(&"a".repeat(43))
            .expect("id")
            .session_hash()
    }

    fn recording_hook(closed: Arc<Mutex<Vec<TabClosed>>>) -> TabCloseHook {
        Arc::new(move |event: TabClosed| -> BoxFuture<'static, ()> {
            let closed = Arc::clone(&closed);
            Box::pin(async move {
                closed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(event);
            })
        })
    }

    #[tokio::test]
    async fn a_newer_lease_waits_for_the_older_one() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(recording_hook(Arc::clone(&closed))),
            Duration::from_secs(2),
        );
        let mut first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let other = registry.clone();
        let second =
            tokio::spawn(async move { other.connect("w-a-tab".to_string(), test_hash()).await });
        let (_, close) = first.parts();
        let code = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let requested = *close.borrow_and_update();
                if let Some(code) = requested {
                    break code;
                }
                close.changed().await.expect("open");
            }
        })
        .await
        .expect("in time");
        assert_eq!(code, CLOSE_REPLACED);
        assert!(!second.is_finished());
        first.finish().await;
        let second = tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .expect("in time")
            .expect("joined");
        assert_eq!(second.label(), "w-a-tab");
        assert!(registry.is_connected("w-a-tab"));
        let closed = closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].code, Some(CLOSE_REPLACED));
    }

    #[tokio::test]
    async fn dropping_a_lease_runs_the_hook_and_frees_the_label() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(recording_hook(Arc::clone(&closed))),
            Duration::from_secs(2),
        );
        let lease = registry.connect("w-a-tab".to_string(), test_hash()).await;
        drop(lease);
        for _ in 0..100 {
            if !registry.is_connected("w-a-tab") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!registry.is_connected("w-a-tab"));
        let closed = closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].code, None);
    }

    #[tokio::test]
    async fn a_full_queue_closes_the_tab() {
        let registry = TabRegistry::new(None, Duration::from_secs(1));
        let mut lease = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let sender = registry.sender("w-a-tab").expect("connected");
        for _ in 0..OUTBOUND_QUEUE {
            assert!(sender.send(Outbound::Text("x".to_string())));
        }
        assert!(!sender.send(Outbound::Text("x".to_string())));
        let (_, close) = lease.parts();
        assert_eq!(*close.borrow(), Some(CLOSE_TRY_AGAIN_LATER));
        assert_eq!(registry.close_session(&test_hash(), CLOSE_SESSION_ENDED), 1);
        assert_eq!(*close.borrow(), Some(CLOSE_SESSION_ENDED));
        assert_eq!(registry.connected_sessions(), vec![test_hash()]);
    }
}
