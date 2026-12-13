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

/// Where a tab's socket is in its life. Only an `Open` tab counts as connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabPhase {
    Open,
    /// The socket loop ended; the close hook has not started.
    Closing,
    /// One party (the socket's own task or a newer socket that stopped waiting) runs the close
    /// hook. Nobody else may run it for this generation.
    Finishing,
}

struct TabEntry {
    generation: u64,
    session: SessionHash,
    phase: TabPhase,
    outbound: mpsc::Sender<Outbound>,
    close: Arc<watch::Sender<Option<u16>>>,
    /// Never sent on: dropped with the entry, which wakes every socket waiting for the label.
    removed: watch::Sender<()>,
}

impl TabEntry {
    /// Open and not asked to close.
    fn is_live(&self) -> bool {
        self.phase == TabPhase::Open && self.close.borrow().is_none()
    }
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

/// Marks this generation's entry as closing, so it no longer counts as connected.
fn mark_closing(shared: &Shared, label: &str, generation: u64) {
    if let Some(entry) = lock(&shared.entries).get_mut(label) {
        if entry.generation == generation && entry.phase == TabPhase::Open {
            entry.phase = TabPhase::Closing;
        }
    }
}

/// The right to run one generation's close hook. Dropping it frees the label, whichever way the
/// run ends (done, timed out, panicked or cancelled), so a waiting socket is never stuck.
struct HookClaim {
    shared: Arc<Shared>,
    label: String,
    generation: u64,
}

impl Drop for HookClaim {
    fn drop(&mut self) {
        remove_entry(&self.shared, &self.label, self.generation);
    }
}

/// Claims the right to run this generation's close hook. Succeeds once per generation, and only
/// while that generation still owns the label.
fn claim_hook(
    shared: &Arc<Shared>,
    label: &str,
    generation: u64,
) -> Option<(HookClaim, SessionHash, Option<u16>)> {
    let mut entries = lock(&shared.entries);
    let entry = entries.get_mut(label)?;
    if entry.generation != generation || entry.phase == TabPhase::Finishing {
        return None;
    }
    entry.phase = TabPhase::Finishing;
    let code = *entry.close.borrow();
    let session = entry.session.clone();
    drop(entries);
    let claim = HookClaim {
        shared: Arc::clone(shared),
        label: label.to_string(),
        generation,
    };
    Some((claim, session, code))
}

/// Runs the close hook (bounded by the hook timeout), then frees the label.
async fn run_hook(claim: HookClaim, session: SessionHash, code: Option<u16>) {
    if let Some(hook) = claim.shared.hook.clone() {
        let closed = TabClosed {
            label: claim.label.clone(),
            session,
            code,
        };
        if tokio::time::timeout(claim.shared.hook_timeout, hook(closed))
            .await
            .is_err()
        {
            tracing::warn!("the close hook of a tab did not finish in time");
        }
    }
    drop(claim);
}

/// The socket's own end: runs the hook unless a newer socket that stopped waiting already ran
/// it. Then the label may belong to that socket, and running the hook again would stop what it
/// set up.
async fn finish_tab(shared: Arc<Shared>, label: String, generation: u64) {
    if let Some((claim, session, code)) = claim_hook(&shared, &label, generation) {
        run_hook(claim, session, code).await;
    }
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
    /// The socket this sender writes to; a newer socket of the same label has another.
    generation: u64,
}

fn sender_of(entry: &TabEntry) -> TabSender {
    TabSender {
        outbound: entry.outbound.clone(),
        close: Arc::clone(&entry.close),
        generation: entry.generation,
    }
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
    generation: u64,
    outbound: mpsc::Receiver<Outbound>,
    close: watch::Receiver<Option<u16>>,
    /// False once `finish` ran or the drop started it.
    pending: bool,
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

    /// The socket loop ended: from now on the tab no longer counts as connected.
    pub fn mark_closing(&self) {
        mark_closing(&self.shared, &self.label, self.generation);
    }

    /// Runs the close hook, then frees the label.
    pub async fn finish(mut self) {
        if std::mem::take(&mut self.pending) {
            finish_tab(
                Arc::clone(&self.shared),
                self.label.clone(),
                self.generation,
            )
            .await;
        }
    }
}

impl Drop for TabLease {
    fn drop(&mut self) {
        if !std::mem::take(&mut self.pending) {
            return;
        }
        mark_closing(&self.shared, &self.label, self.generation);
        let shared = Arc::clone(&self.shared);
        let label = self.label.clone();
        let generation = self.generation;
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(finish_tab(shared, label, generation));
            }
            Err(_) => remove_entry(&shared, &label, generation),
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
    /// this waits until its close hook has finished. When the older socket does not finish
    /// within the hook timeout, this runs its hook itself (bounded) before registering.
    pub async fn connect(&self, label: String, session: SessionHash) -> TabLease {
        loop {
            let (generation, mut removed) = {
                let mut entries = lock(&self.shared.entries);
                match entries.get(&label) {
                    Some(existing) => {
                        existing.close.send_replace(Some(CLOSE_REPLACED));
                        (existing.generation, existing.removed.subscribe())
                    }
                    None => {
                        let generation =
                            self.shared.next_generation.fetch_add(1, Ordering::Relaxed);
                        let (outbound_tx, outbound_rx) = mpsc::channel(OUTBOUND_QUEUE);
                        let (close_tx, close_rx) = watch::channel(None);
                        let (removed, _) = watch::channel(());
                        entries.insert(
                            label.clone(),
                            TabEntry {
                                generation,
                                session,
                                phase: TabPhase::Open,
                                outbound: outbound_tx,
                                close: Arc::new(close_tx),
                                removed,
                            },
                        );
                        return TabLease {
                            shared: Arc::clone(&self.shared),
                            label,
                            generation,
                            outbound: outbound_rx,
                            close: close_rx,
                            pending: true,
                        };
                    }
                }
            };
            // Wait until the older entry is gone, whoever removes it. `changed` only fails, when
            // the entry and its sender are dropped.
            if tokio::time::timeout(self.shared.hook_timeout, removed.changed())
                .await
                .is_ok()
            {
                continue;
            }
            // The older socket is slow to finish. When its hook has not started, run it here, so
            // it ends before this socket registers and can never stop what this socket sets up;
            // its own task then skips the hook. When its hook already runs, wait again: that run
            // is bounded by the hook timeout, and its claim frees the label however it ends. A
            // task, so a dropped request cannot cut the hook short.
            if let Some((claim, old_session, code)) = claim_hook(&self.shared, &label, generation) {
                let _ = tokio::spawn(run_hook(claim, old_session, code)).await;
            }
        }
    }

    /// True while the tab has an open socket that is not closing.
    pub fn is_connected(&self, label: &str) -> bool {
        lock(&self.shared.entries)
            .get(label)
            .is_some_and(TabEntry::is_live)
    }

    /// The tab's sender, while it is connected (see [`Self::is_connected`]).
    pub fn sender(&self, label: &str) -> Option<TabSender> {
        lock(&self.shared.entries)
            .get(label)
            .filter(|entry| entry.is_live())
            .map(sender_of)
    }

    /// Whether `sender` still writes to the label's open socket: the tab is connected and has
    /// not opened a newer socket since the sender was taken.
    pub fn is_open(&self, label: &str, sender: &TabSender) -> bool {
        lock(&self.shared.entries)
            .get(label)
            .is_some_and(|entry| entry.is_live() && entry.generation == sender.generation)
    }

    /// The connected tabs of `sessions`, by label, in label order.
    pub fn senders_of(&self, sessions: &[SessionHash]) -> Vec<(String, TabSender)> {
        let mut senders: Vec<(String, TabSender)> = lock(&self.shared.entries)
            .iter()
            .filter(|(_, entry)| entry.is_live() && sessions.contains(&entry.session))
            .map(|(label, entry)| (label.clone(), sender_of(entry)))
            .collect();
        senders.sort_by(|left, right| left.0.cmp(&right.0));
        senders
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

    type TimedLog = Arc<Mutex<Vec<(TabClosed, std::time::Instant)>>>;

    /// Records each close after `delay`, with the time the hook finished.
    fn slow_hook(log: TimedLog, delay: Duration) -> TabCloseHook {
        Arc::new(move |event: TabClosed| -> BoxFuture<'static, ()> {
            let log = Arc::clone(&log);
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((event, std::time::Instant::now()));
            })
        })
    }

    fn entries(log: &TimedLog) -> Vec<(TabClosed, std::time::Instant)> {
        log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    #[tokio::test]
    async fn a_closing_tab_is_not_connected() {
        let log: TimedLog = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(slow_hook(Arc::clone(&log), Duration::from_millis(300))),
            Duration::from_secs(2),
        );
        let lease = registry.connect("w-a-tab".to_string(), test_hash()).await;
        assert!(registry.is_connected("w-a-tab"));
        assert!(registry.sender("w-a-tab").is_some());
        lease.mark_closing();
        assert!(!registry.is_connected("w-a-tab"));
        assert!(registry.sender("w-a-tab").is_none());
        let finishing = tokio::spawn(lease.finish());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(entries(&log).is_empty(), "the hook still runs");
        assert!(!registry.is_connected("w-a-tab"));
        assert!(registry.sender("w-a-tab").is_none());
        finishing.await.expect("joined");
        assert_eq!(entries(&log).len(), 1);

        let dropped = registry.connect("w-a-tab".to_string(), test_hash()).await;
        assert!(registry.is_connected("w-a-tab"));
        drop(dropped);
        assert!(
            !registry.is_connected("w-a-tab"),
            "closing from the drop on"
        );
        assert!(registry.sender("w-a-tab").is_none());
    }

    #[tokio::test]
    async fn a_tab_asked_to_close_is_not_connected() {
        let registry = TabRegistry::new(None, Duration::from_secs(1));
        let _lease = registry.connect("w-a-tab".to_string(), test_hash()).await;
        assert_eq!(registry.close_session(&test_hash(), CLOSE_SESSION_ENDED), 1);
        assert!(!registry.is_connected("w-a-tab"));
        assert!(registry.sender("w-a-tab").is_none());
    }

    #[tokio::test]
    async fn a_slow_older_socket_is_evicted_and_its_hook_runs_once() {
        let log: TimedLog = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(slow_hook(Arc::clone(&log), Duration::ZERO)),
            Duration::from_millis(200),
        );
        // The older socket never finishes on its own while the newer one waits.
        let first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let mut second = tokio::time::timeout(
            Duration::from_secs(2),
            registry.connect("w-a-tab".to_string(), test_hash()),
        )
        .await
        .expect("the newer socket registers after the hook timeout");
        let returned_at = std::time::Instant::now();
        let closed = entries(&log);
        assert_eq!(closed.len(), 1, "the waiter ran the older socket's hook");
        assert_eq!(closed[0].0.code, Some(CLOSE_REPLACED));
        assert!(closed[0].1 <= returned_at);
        assert!(registry.is_connected("w-a-tab"));

        // The older socket ends late: its hook must not run again for the label.
        first.finish().await;
        assert_eq!(entries(&log).len(), 1);
        assert!(registry.is_connected("w-a-tab"));
        let sender = registry.sender("w-a-tab").expect("connected");
        assert!(sender.send(Outbound::Text("x".to_string())));
        let (outbound, _) = second.parts();
        assert_eq!(
            outbound.try_recv().ok(),
            Some(Outbound::Text("x".to_string()))
        );
    }

    #[tokio::test]
    async fn a_newer_lease_waits_for_an_older_hook_that_started_late() {
        let log: TimedLog = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(slow_hook(Arc::clone(&log), Duration::from_millis(500))),
            Duration::from_millis(1000),
        );
        let first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let other = registry.clone();
        let second =
            tokio::spawn(async move { other.connect("w-a-tab".to_string(), test_hash()).await });
        // The older hook starts at about 700 ms and ends at about 1200 ms, after the waiter's
        // first 1000 ms wait ran out; it has 500 ms to spare before its own timeout.
        tokio::time::sleep(Duration::from_millis(700)).await;
        let finishing = tokio::spawn(first.finish());
        let second = tokio::time::timeout(Duration::from_secs(3), second)
            .await
            .expect("in time")
            .expect("joined");
        let returned_at = std::time::Instant::now();
        finishing.await.expect("joined");
        let closed = entries(&log);
        assert_eq!(closed.len(), 1, "the hook ran once");
        assert!(
            closed[0].1 <= returned_at,
            "the newer socket registered after the older hook finished"
        );
        assert_eq!(second.label(), "w-a-tab");
        assert!(registry.is_connected("w-a-tab"));
    }

    #[tokio::test]
    async fn a_panicking_hook_still_frees_the_label() {
        let hook: TabCloseHook = Arc::new(|_: TabClosed| -> BoxFuture<'static, ()> {
            Box::pin(async { panic!("hook failed") })
        });
        let registry = TabRegistry::new(Some(hook), Duration::from_millis(200));
        let first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let other = registry.clone();
        let second =
            tokio::spawn(async move { other.connect("w-a-tab".to_string(), test_hash()).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            tokio::spawn(first.finish()).await.is_err(),
            "the hook panicked"
        );
        let second = tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .expect("the newer socket registers")
            .expect("joined");
        assert_eq!(second.label(), "w-a-tab");
        assert!(registry.is_connected("w-a-tab"));
    }

    #[tokio::test]
    async fn a_third_socket_waits_for_the_hook_a_cancelled_waiter_started() {
        let log: TimedLog = Arc::new(Mutex::new(Vec::new()));
        let registry = TabRegistry::new(
            Some(slow_hook(Arc::clone(&log), Duration::from_millis(300))),
            Duration::from_millis(400),
        );
        let first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let other = registry.clone();
        let waiter =
            tokio::spawn(async move { other.connect("w-a-tab".to_string(), test_hash()).await });
        // The waiter gives up at 400 ms and runs the older hook (about 400 to 700 ms); its
        // request then goes away, and the older socket ends while that hook runs.
        tokio::time::sleep(Duration::from_millis(500)).await;
        waiter.abort();
        first.finish().await;
        assert!(entries(&log).is_empty(), "the hook still runs");
        assert!(!registry.is_connected("w-a-tab"));
        let third = tokio::time::timeout(
            Duration::from_secs(3),
            registry.connect("w-a-tab".to_string(), test_hash()),
        )
        .await
        .expect("the third socket registers");
        let returned_at = std::time::Instant::now();
        let closed = entries(&log);
        assert_eq!(closed.len(), 1, "the older hook ran once");
        assert!(closed[0].1 <= returned_at);
        assert_eq!(third.label(), "w-a-tab");
        assert!(registry.is_connected("w-a-tab"));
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
        // `is_connected` turns false at the drop; the label is freed after the hook.
        let has_entry = || lock(&registry.shared.entries).contains_key("w-a-tab");
        for _ in 0..100 {
            if !has_entry() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!has_entry());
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

    fn other_hash() -> SessionHash {
        SessionId::parse(&"b".repeat(43))
            .expect("id")
            .session_hash()
    }

    #[tokio::test]
    async fn senders_of_lists_the_live_tabs_of_the_sessions() {
        let registry = TabRegistry::new(None, Duration::from_secs(1));
        let _first = registry.connect("w-a-one".to_string(), test_hash()).await;
        let second = registry.connect("w-a-two".to_string(), test_hash()).await;
        let _stranger = registry.connect("w-b-one".to_string(), other_hash()).await;
        let labels = |registry: &TabRegistry| -> Vec<String> {
            registry
                .senders_of(&[test_hash()])
                .into_iter()
                .map(|(label, _)| label)
                .collect()
        };
        assert_eq!(labels(&registry), ["w-a-one", "w-a-two"]);
        second.mark_closing();
        assert_eq!(labels(&registry), ["w-a-one"]);
        assert!(registry.senders_of(&[]).is_empty());
    }

    #[tokio::test]
    async fn a_sender_of_an_older_socket_is_not_open() {
        let registry = TabRegistry::new(None, Duration::from_secs(1));
        let first = registry.connect("w-a-tab".to_string(), test_hash()).await;
        let sender = registry.sender("w-a-tab").expect("connected");
        assert!(registry.is_open("w-a-tab", &sender));
        drop(first);
        let _second = registry.connect("w-a-tab".to_string(), test_hash()).await;
        assert!(registry.is_connected("w-a-tab"));
        assert!(
            !registry.is_open("w-a-tab", &sender),
            "the sender writes to the old socket"
        );
        let current = registry.sender("w-a-tab").expect("connected");
        assert!(registry.is_open("w-a-tab", &current));
    }
}
