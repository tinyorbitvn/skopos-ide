//! One connection per registry entry for the life of the process (program map section 7):
//! a new one only when the inputs it was made from change, so an unchanged entry keeps every
//! person's connection. The list path (`connections`) asks the source only for an entry with
//! no outcome for its current inputs. A connection that could not be made is asked for again
//! only by the retry path (`retry_failed`, each maintenance tick), after
//! [`RETRY_AFTER_SECONDS`].
//!
//! The lock is a `std::sync::Mutex` that no code holds across an `.await`. Each source call
//! runs on a task of its own until it ends, whoever waits for it, and stores its own outcome,
//! by ask id, only while the slot still waits for that ask; callers wait on the ask's `watch`
//! channel.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::join_all;
use tokio::sync::watch;

use super::{ClusterConnection, CredentialError, CredentialSource};
use crate::clock::Clock;
use crate::registry::{CredentialSpec, EntryRefusal, RegistryEntry};
use crate::secret::SecretString;

/// How long an unavailable connection stays cached before it is asked for again.
pub const RETRY_AFTER_SECONDS: i64 = 30;

/// The failure stored for an ask whose task ended without an outcome: the source panicked, or
/// the task was dropped (the runtime stops). It holds nothing of the panic.
const ASK_ENDED: &str = "the credential source ended without an answer";

/// What a connection is made from. The display name, groups, features and proxy are not: they
/// are read at each list change and need no new provider.
#[derive(PartialEq, Eq)]
struct ConnectionInputs {
    server: Option<String>,
    ca_pem: Option<Vec<u8>>,
    credential: CredentialSpec,
    token: Option<SecretString>,
}

impl ConnectionInputs {
    fn of(entry: &RegistryEntry) -> ConnectionInputs {
        ConnectionInputs {
            server: entry.server.clone(),
            ca_pem: entry.ca_pem.clone(),
            credential: entry.credential.clone(),
            token: entry.token.clone(),
        }
    }
}

type Outcome = Result<Arc<ClusterConnection>, CredentialError>;

/// One source call that runs, as its slot sees it.
struct Asking {
    /// Never reused: an outcome is stored only for the ask its slot waits for.
    id: u64,
    /// `Some` once the ask's task stored its outcome.
    done: watch::Receiver<Option<Outcome>>,
    /// The `connections` calls that wait for this first ask. Changed and read only under the
    /// lock.
    waiting: usize,
}

enum State {
    /// The first ask for these inputs runs.
    First(Asking),
    /// The retry path asks again for a connection that failed with `failed`.
    Retrying {
        asking: Asking,
        failed: CredentialError,
    },
    /// The last outcome, kept until the inputs change; a failure until the retry path asks.
    Known {
        outcome: Outcome,
        asked_at: DateTime<Utc>,
    },
}

struct Slot {
    inputs: ConnectionInputs,
    state: State,
    /// When `recheck` last looked this entry up again.
    rechecked_at: Option<DateTime<Utc>>,
    /// The ask id of the recheck that runs, if one does.
    rechecking: Option<u64>,
}

/// How an ask's outcome is stored.
enum Rule {
    /// The first ask for an entry's inputs: stored while its slot is `First` with this id.
    First,
    /// The retry path's ask: stored while its slot is `Retrying` with this id.
    Retry,
    /// A recheck of the cached connection `held` (`ProviderCache::recheck`).
    Recheck { held: Arc<ClusterConnection> },
}

/// What an ask's task needs to store its outcome.
struct AskEnd {
    name: String,
    id: u64,
    asked_at: DateTime<Utc>,
    rule: Rule,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a failure is to be asked for again at `now`. An unsupported kind stays one.
fn is_due(error: &CredentialError, asked_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    matches!(error, CredentialError::Unavailable(_))
        && now.signed_duration_since(asked_at) >= TimeDelta::seconds(RETRY_AFTER_SECONDS)
}

/// The state the cache shares with the tasks of its asks.
struct Inner {
    source: Arc<dyn CredentialSource>,
    clock: Arc<dyn Clock>,
    slots: Mutex<BTreeMap<String, Slot>>,
    next_ask: AtomicU64,
    /// A connection reached the cache that the lists made before lack: a failed entry works
    /// again, or a first ask stored a connection no `connections` call was waiting for.
    recovered: AtomicBool,
}

impl Inner {
    /// Stores `outcome` by the rule of `end` if the slot still waits for that ask, sets
    /// `recovered` when the running cores lack the connection, and logs a failure that
    /// differs from the one before.
    fn settle(&self, end: &AskEnd, outcome: &Outcome) {
        if let Rule::Recheck { held } = &end.rule {
            self.settle_recheck(end, held, outcome);
            return;
        }
        let refusal = {
            let mut slots = lock(&self.slots);
            let Some(slot) = slots.get_mut(&end.name) else {
                return;
            };
            let before = match (&end.rule, &slot.state) {
                (Rule::First, State::First(asking)) if asking.id == end.id => {
                    if outcome.is_ok() && asking.waiting == 0 {
                        self.recovered.store(true, Ordering::SeqCst);
                    }
                    None
                }
                (Rule::Retry, State::Retrying { asking, failed }) if asking.id == end.id => {
                    if outcome.is_ok() {
                        self.recovered.store(true, Ordering::SeqCst);
                    }
                    Some(failed.clone())
                }
                _ => return,
            };
            slot.state = State::Known {
                outcome: outcome.clone(),
                asked_at: end.asked_at,
            };
            match outcome {
                Err(error) if before.as_ref() != Some(error) => Some(EntryRefusal {
                    name: end.name.clone(),
                    reason: error.to_string(),
                }),
                _ => None,
            }
        };
        if let Some(refusal) = refusal {
            tracing::warn!("{refusal}");
        }
    }

    /// The end of a recheck: the same `server` and `ca_pem` keep the cached `Arc`, so no
    /// person's connection changes; another one replaces it, if the slot still holds the very
    /// connection the recheck started from, and sets `recovered`; a failure keeps it and logs
    /// one line (the entry and the error, never a token).
    fn settle_recheck(&self, end: &AskEnd, held: &Arc<ClusterConnection>, outcome: &Outcome) {
        {
            let mut slots = lock(&self.slots);
            if let Some(slot) = slots.get_mut(&end.name) {
                if slot.rechecking == Some(end.id) {
                    slot.rechecking = None;
                }
                if let Ok(made) = outcome {
                    let moved = made.server != held.server || made.ca_pem != held.ca_pem;
                    let still_held = matches!(
                        &slot.state,
                        State::Known { outcome: Ok(connection), .. } if Arc::ptr_eq(connection, held)
                    );
                    if moved && still_held {
                        slot.state = State::Known {
                            outcome: Ok(Arc::clone(made)),
                            asked_at: end.asked_at,
                        };
                        self.recovered.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
        if let Err(error) = outcome {
            tracing::warn!(
                "the connection of registry entry {:?} was looked up again and failed: {error}",
                end.name
            );
        }
    }
}

/// The end of one ask, owned by its task: stores the outcome, then sends it to the waiters.
/// Dropped before `finish` (the source panicked, the task was aborted, the runtime stops), it
/// stores [`ASK_ENDED`] the same way, so a slot never stays asking.
struct Settling {
    inner: Arc<Inner>,
    end: AskEnd,
    done: watch::Sender<Option<Outcome>>,
    finished: bool,
}

impl Settling {
    fn finish(&mut self, outcome: Outcome) {
        self.finished = true;
        self.inner.settle(&self.end, &outcome);
        self.done.send_replace(Some(outcome));
    }
}

impl Drop for Settling {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Err(CredentialError::Unavailable(ASK_ENDED.to_string())));
        }
    }
}

/// An ask made under the lock, started once the lock is released.
struct Start {
    source: Arc<dyn CredentialSource>,
    entry: RegistryEntry,
    settling: Settling,
}

impl Start {
    /// Runs the source call on a task of its own: it ends whoever waits for it.
    fn spawn(self) {
        let Start {
            source,
            entry,
            mut settling,
        } = self;
        tokio::spawn(async move {
            let outcome = source.connection(&entry).await.map(Arc::new);
            settling.finish(outcome);
        });
    }
}

/// One `connections` call that waits for a first ask. Dropped before it took the outcome (its
/// call was cancelled), it is no longer counted, or, if the ask already stored a connection,
/// it sets `recovered`, so the connection still reaches the running cores.
struct Waiter<'a> {
    inner: &'a Inner,
    name: String,
    id: u64,
    done: watch::Receiver<Option<Outcome>>,
    delivered: bool,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.delivered {
            return;
        }
        let stored = {
            let mut slots = lock(&self.inner.slots);
            match slots.get_mut(&self.name).map(|slot| &mut slot.state) {
                Some(State::First(asking)) if asking.id == self.id => {
                    asking.waiting = asking.waiting.saturating_sub(1);
                    false
                }
                Some(State::Known { outcome: Ok(_), .. }) => true,
                _ => false,
            }
        };
        if stored {
            self.inner.recovered.store(true, Ordering::SeqCst);
        }
    }
}

/// Waits until the ask's task sent its outcome; `None` if it ended without one.
async fn outcome_of(mut done: watch::Receiver<Option<Outcome>>) -> Option<Outcome> {
    loop {
        let current = done.borrow_and_update().clone();
        if current.is_some() {
            return current;
        }
        done.changed().await.ok()?;
    }
}

pub struct ProviderCache {
    inner: Arc<Inner>,
}

impl ProviderCache {
    pub fn new(source: Arc<dyn CredentialSource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            inner: Arc::new(Inner {
                source,
                clock,
                slots: Mutex::new(BTreeMap::new()),
                next_ask: AtomicU64::new(0),
                recovered: AtomicBool::new(false),
            }),
        }
    }

    /// The connection of every entry that has one, by entry name. Forgets the entries that are
    /// gone. Asks the source, at the same time and each on a task of its own, for each entry
    /// with no outcome for its current inputs, and waits for such an ask another caller
    /// started. Never asks for an entry that failed: `retry_failed` does. Logs an entry whose
    /// connection fails, once per change of its inputs or error.
    pub async fn connections(
        &self,
        entries: &[RegistryEntry],
    ) -> BTreeMap<String, Arc<ClusterConnection>> {
        let inner: &Inner = &self.inner;
        for entry in entries {
            inner.source.seen(entry);
        }
        let mut connections = BTreeMap::new();
        let mut waits: Vec<Waiter<'_>> = Vec::new();
        let mut starts: Vec<Start> = Vec::new();
        {
            let mut slots = lock(&inner.slots);
            slots.retain(|name, _| entries.iter().any(|entry| &entry.name == name));
            for entry in entries {
                let inputs = ConnectionInputs::of(entry);
                let state = slots
                    .get_mut(&entry.name)
                    .filter(|slot| slot.inputs == inputs)
                    .map(|slot| &mut slot.state);
                match state {
                    Some(State::Known {
                        outcome: Ok(connection),
                        ..
                    }) => {
                        connections.insert(entry.name.clone(), Arc::clone(connection));
                    }
                    Some(State::First(asking)) => {
                        asking.waiting += 1;
                        waits.push(Waiter {
                            inner,
                            name: entry.name.clone(),
                            id: asking.id,
                            done: asking.done.clone(),
                            delivered: false,
                        });
                    }
                    // A failure waits for the retry path.
                    Some(
                        State::Known {
                            outcome: Err(_), ..
                        }
                        | State::Retrying { .. },
                    ) => {}
                    None => {
                        let (mut asking, start) = self.prepare(entry, Rule::First);
                        starts.push(start);
                        asking.waiting = 1;
                        waits.push(Waiter {
                            inner,
                            name: entry.name.clone(),
                            id: asking.id,
                            done: asking.done.clone(),
                            delivered: false,
                        });
                        slots.insert(
                            entry.name.clone(),
                            Slot {
                                inputs,
                                state: State::First(asking),
                                rechecked_at: None,
                                rechecking: None,
                            },
                        );
                    }
                }
            }
        }
        for start in starts {
            start.spawn();
        }
        let outcomes = join_all(waits.iter().map(|waiter| outcome_of(waiter.done.clone()))).await;
        for (waiter, outcome) in waits.iter_mut().zip(outcomes) {
            waiter.delivered = true;
            if let Some(Ok(connection)) = outcome {
                connections.insert(waiter.name.clone(), connection);
            }
        }
        connections
    }

    /// Asks again, at the same time and each on a task of its own, for each of `entries` whose
    /// connection failed as unavailable [`RETRY_AFTER_SECONDS`] ago or more, and waits for
    /// those asks. Forgets the entries that are gone and a failure for inputs its entry no
    /// longer has. An ask that runs already is not made again, so two passes never ask one
    /// entry twice; a pass that is dropped leaves its asks running, and each stores its own
    /// outcome. Sets `recovered` when one that had failed now works.
    pub async fn retry_failed(&self, entries: &[RegistryEntry]) {
        let now = self.inner.clock.now();
        let mut waits = Vec::new();
        let mut starts: Vec<Start> = Vec::new();
        {
            let mut slots = lock(&self.inner.slots);
            slots.retain(|name, _| entries.iter().any(|entry| &entry.name == name));
            for entry in entries {
                let Some(slot) = slots.get_mut(&entry.name) else {
                    continue;
                };
                if slot.inputs != ConnectionInputs::of(entry) {
                    // A failure for inputs the entry no longer has: the next list call asks
                    // for the new ones, and nothing stays due here until then.
                    if matches!(
                        &slot.state,
                        State::Known {
                            outcome: Err(_),
                            ..
                        }
                    ) {
                        slots.remove(&entry.name);
                    }
                    continue;
                }
                let failed = match &slot.state {
                    State::Known {
                        outcome: Err(error),
                        asked_at,
                    } if is_due(error, *asked_at, now) => error.clone(),
                    _ => continue,
                };
                let (asking, start) = self.prepare(entry, Rule::Retry);
                starts.push(start);
                waits.push(asking.done.clone());
                slot.state = State::Retrying { asking, failed };
            }
        }
        for start in starts {
            start.spawn();
        }
        join_all(waits.into_iter().map(outcome_of)).await;
    }

    /// Whether `retry_failed` has work: a failure that is due. An ask that runs is not.
    pub fn retry_due(&self) -> bool {
        let now = self.inner.clock.now();
        lock(&self.inner.slots).values().any(|slot| {
            matches!(
                &slot.state,
                State::Known {
                    outcome: Err(error),
                    asked_at,
                } if is_due(error, *asked_at, now)
            )
        })
    }

    /// Whether a connection the running cores lack has been stored since `take_recovered`.
    pub fn has_recovered(&self) -> bool {
        self.inner.recovered.load(Ordering::SeqCst)
    }

    /// [`Self::has_recovered`], and forgets it.
    pub fn take_recovered(&self) -> bool {
        self.inner.recovered.swap(false, Ordering::SeqCst)
    }

    /// The connection last made for `name`, if it worked. Never waits for a source.
    pub async fn cached(&self, name: &str) -> Option<Arc<ClusterConnection>> {
        let slots = lock(&self.inner.slots);
        match &slots.get(name)?.state {
            State::Known {
                outcome: Ok(connection),
                ..
            } => Some(Arc::clone(connection)),
            _ => None,
        }
    }

    /// A person's core found the cluster of `entry` unreachable: its address or CA may have
    /// moved. Does nothing unless the entry has a connection for its current inputs that was
    /// not rechecked in the last [`RETRY_AFTER_SECONDS`] and no recheck of it runs. Otherwise
    /// drops what the source looked up for it (`CredentialSource::forget`) and asks again on a
    /// task of its own, which stores by the recheck's rule (`Inner::settle_recheck`) whether
    /// or not this call still waits; waits for it.
    pub async fn recheck(&self, entry: &RegistryEntry) {
        let inputs = ConnectionInputs::of(entry);
        let now = self.inner.clock.now();
        let (done, start) = {
            let mut slots = lock(&self.inner.slots);
            let Some(slot) = slots.get_mut(&entry.name) else {
                return;
            };
            if slot.inputs != inputs || slot.rechecking.is_some() {
                return;
            }
            let State::Known {
                outcome: Ok(connection),
                ..
            } = &slot.state
            else {
                return;
            };
            let recent = slot.rechecked_at.is_some_and(|at| {
                now.signed_duration_since(at) < TimeDelta::seconds(RETRY_AFTER_SECONDS)
            });
            if recent {
                return;
            }
            let held = Arc::clone(connection);
            let (asking, start) = self.prepare(entry, Rule::Recheck { held });
            slot.rechecked_at = Some(now);
            slot.rechecking = Some(asking.id);
            (asking.done, start)
        };
        self.inner.source.forget(entry);
        start.spawn();
        outcome_of(done).await;
    }

    /// A new ask for `entry`, made under the lock: the slot's side (`Asking`) and the task's
    /// side (`Start`), which the caller pushes to its list at once and spawns once the lock is
    /// released.
    fn prepare(&self, entry: &RegistryEntry, rule: Rule) -> (Asking, Start) {
        let (sender, done) = watch::channel(None);
        let id = self.inner.next_ask.fetch_add(1, Ordering::SeqCst);
        let settling = Settling {
            inner: Arc::clone(&self.inner),
            end: AskEnd {
                name: entry.name.clone(),
                id,
                asked_at: self.inner.clock.now(),
                rule,
            },
            done: sender,
            finished: false,
        };
        let start = Start {
            source: Arc::clone(&self.inner.source),
            entry: entry.clone(),
            settling,
        };
        (
            Asking {
                id,
                done,
                waiting: 0,
            },
            start,
        )
    }
}
#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures::future::BoxFuture;
    use futures::FutureExt;
    use skopos_core::auth_providers::StaticToken;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::clock::ManualClock;
    use crate::credentials::CredentialError;
    use crate::registry::{CredentialSpec, FeatureOverrides};
    use crate::secret::SecretString;

    #[derive(Default)]
    struct Counting {
        calls: AtomicUsize,
        /// How many of the next calls find the connection unavailable.
        failures: AtomicUsize,
    }

    fn clock() -> Arc<ManualClock> {
        Arc::new(ManualClock::new(DateTime::UNIX_EPOCH))
    }

    impl CredentialSource for Counting {
        fn connection<'a>(
            &'a self,
            entry: &'a RegistryEntry,
        ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if entry.credential.kind() == "aws" {
                    return Err(CredentialError::Unsupported("aws"));
                }
                let left = self.failures.load(Ordering::SeqCst);
                if left > 0 {
                    self.failures.store(left - 1, Ordering::SeqCst);
                    return Err(CredentialError::Unavailable("throttled".to_string()));
                }
                Ok(ClusterConnection {
                    server: entry.server.clone().unwrap_or_default(),
                    ca_pem: entry.ca_pem.clone(),
                    token: Arc::new(StaticToken::new("token")),
                })
            })
        }
    }

    /// `<name>:<token>`: the gate an ask passes, so two asks of one entry with other inputs
    /// wait at gates of their own.
    fn gate_key(entry: &RegistryEntry) -> String {
        format!(
            "{}:{}",
            entry.name,
            entry.token.as_ref().map_or("", SecretString::expose)
        )
    }

    /// Gates by `gate_key`; a gate the test has not set yet is `open_by_default`.
    struct Gates {
        open_by_default: bool,
        gates: Mutex<BTreeMap<String, watch::Sender<bool>>>,
    }

    impl Gates {
        fn new(open_by_default: bool) -> Gates {
            Gates {
                open_by_default,
                gates: Mutex::new(BTreeMap::new()),
            }
        }

        fn set(&self, key: &str, open: bool) {
            lock(&self.gates)
                .entry(key.to_string())
                .or_insert_with(|| watch::Sender::new(self.open_by_default))
                .send_replace(open);
        }

        /// Returns once the gate of `entry` is open.
        async fn pass(&self, entry: &RegistryEntry) {
            let mut gate = lock(&self.gates)
                .entry(gate_key(entry))
                .or_insert_with(|| watch::Sender::new(self.open_by_default))
                .subscribe();
            while !*gate.borrow_and_update() {
                if gate.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    fn count(counts: &Mutex<BTreeMap<String, usize>>, name: &str) -> usize {
        lock(counts).get(name).copied().unwrap_or(0)
    }

    /// Each ask passes its gate first. Counts each entry's started and ended calls and
    /// records each `seen`. An entry in `failing` is unavailable; one in `panicking` panics.
    struct Gated {
        gates: Gates,
        started: Mutex<BTreeMap<String, usize>>,
        ended: Mutex<BTreeMap<String, usize>>,
        seen: Mutex<Vec<String>>,
        failing: Mutex<BTreeSet<String>>,
        panicking: Mutex<BTreeSet<String>>,
    }

    impl Gated {
        fn new(open_by_default: bool) -> Arc<Gated> {
            Arc::new(Gated {
                gates: Gates::new(open_by_default),
                started: Mutex::new(BTreeMap::new()),
                ended: Mutex::new(BTreeMap::new()),
                seen: Mutex::new(Vec::new()),
                failing: Mutex::new(BTreeSet::new()),
                panicking: Mutex::new(BTreeSet::new()),
            })
        }

        fn started(&self, name: &str) -> usize {
            count(&self.started, name)
        }

        fn ended(&self, name: &str) -> usize {
            count(&self.ended, name)
        }
    }

    impl CredentialSource for Gated {
        fn connection<'a>(
            &'a self,
            entry: &'a RegistryEntry,
        ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
            Box::pin(async move {
                *lock(&self.started).entry(entry.name.clone()).or_default() += 1;
                self.gates.pass(entry).await;
                *lock(&self.ended).entry(entry.name.clone()).or_default() += 1;
                if lock(&self.panicking).contains(&entry.name) {
                    panic!("the test source panics on purpose");
                }
                if lock(&self.failing).contains(&entry.name) {
                    return Err(CredentialError::Unavailable("throttled".to_string()));
                }
                Ok(ClusterConnection {
                    server: entry.server.clone().unwrap_or_default(),
                    ca_pem: entry.ca_pem.clone(),
                    token: Arc::new(StaticToken::new("token")),
                })
            })
        }

        fn seen(&self, entry: &RegistryEntry) {
            lock(&self.seen).push(entry.name.clone());
        }
    }

    /// Gives the address `server` holds when its ask passes its gate (`gate_key`, open until
    /// the test closes it), as a cloud entry's look-up gives its cluster's address. Counts the
    /// asks and the `forget` calls; `fail` makes the asks fail.
    struct Moving {
        server: Mutex<String>,
        fail: AtomicBool,
        asks: AtomicUsize,
        forgets: AtomicUsize,
        gates: Gates,
    }

    impl Moving {
        fn new() -> Arc<Moving> {
            Arc::new(Moving {
                server: Mutex::new("https://10.0.0.1:6443".to_string()),
                fail: AtomicBool::new(false),
                asks: AtomicUsize::new(0),
                forgets: AtomicUsize::new(0),
                gates: Gates::new(true),
            })
        }

        /// The asks, then the `forget` calls.
        fn counts(&self) -> (usize, usize) {
            (
                self.asks.load(Ordering::SeqCst),
                self.forgets.load(Ordering::SeqCst),
            )
        }
    }

    impl CredentialSource for Moving {
        fn connection<'a>(
            &'a self,
            entry: &'a RegistryEntry,
        ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
            Box::pin(async move {
                self.asks.fetch_add(1, Ordering::SeqCst);
                self.gates.pass(entry).await;
                if self.fail.load(Ordering::SeqCst) {
                    return Err(CredentialError::Unavailable(
                        "the cloud did not answer".to_string(),
                    ));
                }
                Ok(ClusterConnection {
                    server: lock(&self.server).clone(),
                    ca_pem: entry.ca_pem.clone(),
                    token: Arc::new(StaticToken::new("token")),
                })
            })
        }

        fn forget(&self, _entry: &RegistryEntry) {
            self.forgets.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn entry(name: &str, display_name: &str, token: &str) -> RegistryEntry {
        RegistryEntry {
            name: name.to_string(),
            display_name: display_name.to_string(),
            server: Some("https://10.0.0.1:6443".to_string()),
            proxy_url: None,
            credential: CredentialSpec::ServiceAccountToken,
            groups: Vec::new(),
            features: FeatureOverrides::default(),
            ca_pem: Some(b"ca".to_vec()),
            token: Some(SecretString::new(token)),
            renewed_token: None,
        }
    }

    /// Waits until `condition` holds, for at most 5 s; the cache's tasks run meanwhile.
    async fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the condition did not hold within 5 s"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The `connections` calls that wait for the first ask of `name`.
    fn waiting(cache: &ProviderCache, name: &str) -> usize {
        match lock(&cache.inner.slots).get(name).map(|slot| &slot.state) {
            Some(State::First(asking)) => asking.waiting,
            _ => 0,
        }
    }

    /// What `cached` gives now; it never waits.
    fn cached_now(cache: &ProviderCache, name: &str) -> Option<Arc<ClusterConnection>> {
        cache
            .cached(name)
            .now_or_never()
            .expect("cached never waits")
    }

    /// A `connections` call on a task of its own, so the test can drop it or wait for it.
    fn list(
        cache: &Arc<ProviderCache>,
        entries: &[RegistryEntry],
    ) -> JoinHandle<BTreeMap<String, Arc<ClusterConnection>>> {
        let cache = Arc::clone(cache);
        let entries = entries.to_vec();
        tokio::spawn(async move { cache.connections(&entries).await })
    }

    #[tokio::test]
    async fn the_same_inputs_keep_the_same_provider() {
        let source = Arc::new(Counting::default());
        let cache = ProviderCache::new(source.clone(), clock());
        let first = cache
            .connections(&[entry("prod", "Production", "t1")])
            .await;
        let renamed = cache
            .connections(&[entry("prod", "Production EU", "t1")])
            .await;
        assert!(Arc::ptr_eq(&first["prod"].token, &renamed["prod"].token));
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
        let rotated = cache
            .connections(&[entry("prod", "Production EU", "t2")])
            .await;
        assert!(!Arc::ptr_eq(&first["prod"].token, &rotated["prod"].token));
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        let cached = cache.cached("prod").await.expect("cached");
        assert!(Arc::ptr_eq(&cached.token, &rotated["prod"].token));
    }

    #[tokio::test]
    async fn a_removed_entry_leaves_the_cache_and_a_failure_is_asked_once() {
        let source = Arc::new(Counting::default());
        let cache = ProviderCache::new(source.clone(), clock());
        let mut cloud = entry("cloud", "Cloud", "t");
        cloud.credential = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod".to_string(),
            role_arn: None,
        };
        cloud.server = None;
        cloud.ca_pem = None;
        cloud.token = None;
        let both = cache
            .connections(&[entry("prod", "Production", "t1"), cloud.clone()])
            .await;
        assert_eq!(both.keys().cloned().collect::<Vec<_>>(), ["prod"]);
        let again = cache
            .connections(&[entry("prod", "Production", "t1"), cloud])
            .await;
        assert_eq!(again.len(), 1);
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        let none = cache.connections(&[]).await;
        assert!(none.is_empty());
        assert!(cache.cached("prod").await.is_none());
    }

    #[tokio::test]
    async fn only_the_retry_path_asks_a_failed_entry_again() {
        let source = Arc::new(Counting::default());
        source.failures.store(1, Ordering::SeqCst);
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        let mut cloud = entry("cloud", "Cloud", "t");
        cloud.credential = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod".to_string(),
            role_arn: None,
        };
        let entries = [entry("prod", "Production", "t1"), cloud];
        assert!(cache.connections(&entries).await.is_empty());
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        assert!(!cache.retry_due());
        assert!(!cache.has_recovered(), "a first failure");

        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS - 1));
        assert!(!cache.retry_due());
        cache.retry_failed(&entries).await;
        assert_eq!(source.calls.load(Ordering::SeqCst), 2, "not due yet");

        clock.advance(TimeDelta::seconds(1));
        assert!(
            cache.connections(&entries).await.is_empty(),
            "the list path never asks a failed entry again"
        );
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        assert!(cache.retry_due());
        cache.retry_failed(&entries).await;
        assert_eq!(
            source.calls.load(Ordering::SeqCst),
            3,
            "only prod again: an unsupported kind stays one"
        );
        assert!(!cache.retry_due());
        assert!(cache.take_recovered());
        assert!(!cache.has_recovered());
        assert_eq!(cache.connections(&entries).await.len(), 1);
        assert_eq!(source.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn cached_and_retry_due_answer_while_an_ask_runs() {
        let source = Gated::new(true);
        lock(&source.failing).insert("down".to_string());
        let clock = clock();
        let cache = Arc::new(ProviderCache::new(source.clone(), clock.clone()));
        let first = [
            entry("prod", "Production", "t1"),
            entry("down", "Down", "t1"),
        ];
        assert_eq!(cache.connections(&first).await.len(), 1);
        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));

        source.gates.set("next:t1", false);
        let more = [
            entry("prod", "Production", "t1"),
            entry("down", "Down", "t1"),
            entry("next", "Next", "t1"),
        ];
        let listing = list(&cache, &more);
        wait_until(|| source.started("next") == 1).await;
        assert!(
            cached_now(&cache, "prod").is_some(),
            "cached answers while next is being asked"
        );
        assert!(cache.retry_due(), "down is due while next is being asked");

        source.gates.set("next:t1", true);
        let listed = listing.await.expect("the list call");
        assert_eq!(listed.keys().cloned().collect::<Vec<_>>(), ["next", "prod"]);
        assert_eq!(
            source.started("down"),
            1,
            "the list path does not ask a failed entry again"
        );
    }

    #[tokio::test]
    async fn two_callers_of_one_new_entry_share_its_ask() {
        let source = Gated::new(false);
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let entries = [entry("prod", "Production", "t1")];
        let first = list(&cache, &entries);
        wait_until(|| source.started("prod") == 1).await;
        let second = list(&cache, &entries);
        wait_until(|| waiting(&cache, "prod") == 2).await;
        assert_eq!(
            source.started("prod"),
            1,
            "the second caller waits for the first ask"
        );

        source.gates.set("prod:t1", true);
        let first = first.await.expect("the first list call");
        let second = second.await.expect("the second list call");
        assert!(Arc::ptr_eq(&first["prod"].token, &second["prod"].token));
        assert_eq!(source.started("prod"), 1);
        assert!(!cache.has_recovered(), "both callers took it");
    }

    #[tokio::test]
    async fn the_new_entries_of_one_call_are_asked_at_the_same_time() {
        let source = Gated::new(false);
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let entries = [
            entry("a", "A", "t1"),
            entry("b", "B", "t1"),
            entry("c", "C", "t1"),
        ];
        let listing = list(&cache, &entries);
        wait_until(|| ["a", "b", "c"].iter().all(|name| source.started(name) == 1)).await;
        assert!(
            ["a", "b", "c"].iter().all(|name| source.ended(name) == 0),
            "three asks in flight at once"
        );
        for key in ["a:t1", "b:t1", "c:t1"] {
            source.gates.set(key, true);
        }
        assert_eq!(listing.await.expect("the list call").len(), 3);
    }

    #[tokio::test]
    async fn an_outcome_for_inputs_that_changed_meanwhile_is_not_stored() {
        let source = Gated::new(false);
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let old = [entry("prod", "Production", "t1")];
        let new = [entry("prod", "Production", "t2")];
        let asked_old = list(&cache, &old);
        wait_until(|| source.started("prod") == 1).await;
        let asked_new = list(&cache, &new);
        wait_until(|| source.started("prod") == 2).await;

        source.gates.set("prod:t2", true);
        let from_new = asked_new.await.expect("the new list call");
        let stored = cached_now(&cache, "prod").expect("the new inputs' connection");
        assert!(Arc::ptr_eq(&stored, &from_new["prod"]));

        source.gates.set("prod:t1", true);
        wait_until(|| source.ended("prod") == 2).await;
        let from_old = asked_old.await.expect("the old list call");
        assert!(
            !Arc::ptr_eq(&from_old["prod"], &from_new["prod"]),
            "the old caller got the old ask's outcome"
        );
        let kept = cached_now(&cache, "prod").expect("the new inputs' connection");
        assert!(
            Arc::ptr_eq(&kept, &from_new["prod"]),
            "the old inputs' outcome is not stored"
        );
        assert!(!cache.has_recovered());
    }

    #[tokio::test]
    async fn seen_runs_once_per_entry_per_call() {
        let source = Gated::new(true);
        let cache = ProviderCache::new(source.clone(), clock());
        let entries = [entry("a", "A", "t1"), entry("b", "B", "t1")];
        cache.connections(&entries).await;
        cache.connections(&entries).await;
        assert_eq!(*lock(&source.seen), ["a", "b", "a", "b"]);
        assert_eq!(
            source.started("a"),
            1,
            "the kept connection is not asked again"
        );
    }

    #[tokio::test]
    async fn a_retry_runs_to_its_end_and_is_never_asked_twice_at_once() {
        let source = Gated::new(true);
        lock(&source.failing).insert("down".to_string());
        let clock = clock();
        let cache = Arc::new(ProviderCache::new(source.clone(), clock.clone()));
        let entries = [entry("down", "Down", "t1")];
        assert!(cache.connections(&entries).await.is_empty());
        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));
        lock(&source.failing).clear();
        source.gates.set("down:t1", false);
        assert!(cache.retry_due());

        let pass = {
            let cache = Arc::clone(&cache);
            let entries = entries.to_vec();
            tokio::spawn(async move { cache.retry_failed(&entries).await })
        };
        wait_until(|| source.started("down") == 2).await;
        assert!(!cache.retry_due(), "an ask that runs is not due");
        assert_eq!(
            cache.retry_failed(&entries).now_or_never(),
            Some(()),
            "a second pass has nothing to do"
        );
        assert_eq!(
            source.started("down"),
            2,
            "never asked twice at the same time"
        );

        pass.abort();
        assert!(pass.await.is_err(), "the pass was dropped");
        source.gates.set("down:t1", true);
        wait_until(|| cached_now(&cache, "down").is_some()).await;
        assert_eq!(source.started("down"), 2);
        assert!(cache.take_recovered(), "the ask stored its own outcome");
        assert!(!cache.retry_due());
    }

    #[tokio::test]
    async fn an_entry_that_left_the_registry_leaves_the_cache_on_the_retry_path() {
        let source = Gated::new(true);
        lock(&source.failing).insert("down".to_string());
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        assert!(cache
            .connections(&[entry("down", "Down", "t1")])
            .await
            .is_empty());
        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));
        assert!(cache.retry_due());
        cache.retry_failed(&[]).await;
        assert!(!cache.retry_due(), "the entry left the cache");
        assert_eq!(source.started("down"), 1);
    }

    #[tokio::test]
    async fn a_failure_whose_inputs_changed_leaves_the_cache_on_the_retry_path() {
        let source = Gated::new(true);
        lock(&source.failing).insert("down".to_string());
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        assert!(cache
            .connections(&[entry("down", "Down", "t1")])
            .await
            .is_empty());
        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));
        assert!(cache.retry_due());
        cache.retry_failed(&[entry("down", "Down", "t2")]).await;
        assert!(
            !cache.retry_due(),
            "the failure of the old token left the cache"
        );
        assert_eq!(source.started("down"), 1, "the retry path asked nothing");
    }

    #[tokio::test]
    async fn a_first_ask_whose_caller_went_away_stores_its_connection() {
        let source = Gated::new(false);
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let entries = [entry("prod", "Production", "t1")];
        let listing = list(&cache, &entries);
        wait_until(|| source.started("prod") == 1).await;
        listing.abort();
        assert!(listing.await.is_err(), "the list call was dropped");
        assert_eq!(waiting(&cache, "prod"), 0);

        source.gates.set("prod:t1", true);
        wait_until(|| cached_now(&cache, "prod").is_some()).await;
        assert_eq!(source.started("prod"), 1);
        assert!(
            cache.has_recovered(),
            "the running cores get it at the next tick"
        );
        assert_eq!(cache.connections(&entries).await.len(), 1);
        assert_eq!(source.started("prod"), 1, "the next list call asks nothing");
    }

    #[tokio::test]
    async fn a_caller_that_went_away_while_another_waits_marks_nothing_recovered() {
        let source = Gated::new(false);
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let entries = [entry("prod", "Production", "t1")];
        let gone = list(&cache, &entries);
        wait_until(|| source.started("prod") == 1).await;
        let staying = list(&cache, &entries);
        wait_until(|| waiting(&cache, "prod") == 2).await;
        gone.abort();
        assert!(gone.await.is_err(), "the first list call was dropped");
        assert_eq!(waiting(&cache, "prod"), 1);

        source.gates.set("prod:t1", true);
        let listed = staying.await.expect("the second list call");
        assert_eq!(listed.len(), 1);
        assert!(!cache.has_recovered(), "the waiting call took it");
        assert_eq!(source.started("prod"), 1);
    }

    #[tokio::test]
    async fn a_source_that_panics_is_stored_as_a_failure_and_retried() {
        let source = Gated::new(true);
        lock(&source.panicking).insert("prod".to_string());
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        let entries = [entry("prod", "Production", "t1")];
        assert!(
            cache.connections(&entries).await.is_empty(),
            "no connection from a call that panicked"
        );
        let stored = matches!(
            lock(&cache.inner.slots).get("prod").map(|slot| &slot.state),
            Some(State::Known {
                outcome: Err(CredentialError::Unavailable(reason)),
                ..
            }) if reason == ASK_ENDED
        );
        assert!(stored, "the slot is a failure with the fixed text");
        assert!(!cache.retry_due());

        lock(&source.panicking).clear();
        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));
        assert!(cache.retry_due());
        cache.retry_failed(&entries).await;
        assert_eq!(source.started("prod"), 2);
        assert!(cache.take_recovered());
        assert_eq!(cache.connections(&entries).await.len(), 1);
    }

    #[tokio::test]
    async fn an_unreachable_entry_is_looked_up_again_once_per_interval() {
        let source = Moving::new();
        let clock = clock();
        let cache = ProviderCache::new(source.clone(), clock.clone());
        let prod = entry("prod", "Production", "t1");
        let before = cache.connections(std::slice::from_ref(&prod)).await;
        cache.recheck(&prod).await;
        assert_eq!(source.counts(), (2, 1), "one forget, one ask");
        let kept = cache.cached("prod").await.expect("a connection");
        assert!(
            Arc::ptr_eq(&kept, &before["prod"]),
            "the same address and CA keep the same Arc"
        );
        assert!(!cache.has_recovered());

        clock.advance(TimeDelta::seconds(RETRY_AFTER_SECONDS - 1));
        cache.recheck(&prod).await;
        assert_eq!(
            source.counts(),
            (2, 1),
            "a second failure within 30 s asks nothing"
        );

        clock.advance(TimeDelta::seconds(1));
        cache.recheck(&prod).await;
        assert_eq!(source.counts(), (3, 2));
    }

    #[tokio::test]
    async fn a_moved_address_replaces_the_connection_and_marks_it_recovered() {
        let source = Moving::new();
        let cache = ProviderCache::new(source.clone(), clock());
        let prod = entry("prod", "Production", "t1");
        let before = cache.connections(std::slice::from_ref(&prod)).await;
        *lock(&source.server) = "https://10.0.0.2:6443".to_string();
        cache.recheck(&prod).await;
        let moved = cache.cached("prod").await.expect("a connection");
        assert_eq!(moved.server, "https://10.0.0.2:6443");
        assert!(!Arc::ptr_eq(&moved, &before["prod"]));
        assert!(
            cache.take_recovered(),
            "every running core gets its list again"
        );
        let listed = cache.connections(&[prod]).await;
        assert!(Arc::ptr_eq(&listed["prod"], &moved));
        assert_eq!(source.counts(), (2, 1), "the list path asks nothing more");
    }

    #[tokio::test]
    async fn a_failed_look_up_keeps_the_connection() {
        let source = Moving::new();
        let cache = ProviderCache::new(source.clone(), clock());
        let prod = entry("prod", "Production", "t1");
        let before = cache.connections(std::slice::from_ref(&prod)).await;
        source.fail.store(true, Ordering::SeqCst);
        cache.recheck(&prod).await;
        assert_eq!(source.counts(), (2, 1));
        let kept = cache.cached("prod").await.expect("the old connection");
        assert!(Arc::ptr_eq(&kept, &before["prod"]));
        assert!(!cache.has_recovered());
    }

    #[tokio::test]
    async fn only_a_connection_for_the_current_inputs_is_looked_up_again() {
        let failing = Moving::new();
        failing.fail.store(true, Ordering::SeqCst);
        let cache = ProviderCache::new(failing.clone(), clock());
        let prod = entry("prod", "Production", "t1");
        assert!(cache
            .connections(std::slice::from_ref(&prod))
            .await
            .is_empty());
        cache.recheck(&prod).await;
        assert_eq!(
            failing.counts(),
            (1, 0),
            "a failed entry waits for the retry path"
        );

        let source = Moving::new();
        let cache = ProviderCache::new(source.clone(), clock());
        cache.connections(&[prod]).await;
        cache.recheck(&entry("prod", "Production", "t2")).await;
        assert_eq!(source.counts(), (1, 0), "a connection for other inputs");
        cache.recheck(&entry("gone", "Gone", "t1")).await;
        assert_eq!(source.counts(), (1, 0), "an entry the cache does not know");
    }

    #[tokio::test]
    async fn a_recheck_replaces_nothing_when_the_inputs_changed_while_it_asked() {
        let source = Moving::new();
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let old = entry("prod", "Production", "t1");
        cache.connections(std::slice::from_ref(&old)).await;
        *lock(&source.server) = "https://10.0.0.2:6443".to_string();
        source.gates.set("prod:t1", false);
        let rechecking = {
            let cache = Arc::clone(&cache);
            let old = old.clone();
            tokio::spawn(async move { cache.recheck(&old).await })
        };
        wait_until(|| source.counts() == (2, 1)).await;
        let listed = cache
            .connections(&[entry("prod", "Production", "t2")])
            .await;
        let new = Arc::clone(&listed["prod"]);

        source.gates.set("prod:t1", true);
        rechecking.await.expect("the recheck");
        let kept = cached_now(&cache, "prod").expect("the new inputs' connection");
        assert!(Arc::ptr_eq(&kept, &new), "the recheck replaced nothing");
        assert!(!cache.has_recovered());
    }

    #[tokio::test]
    async fn a_recheck_whose_caller_went_away_still_replaces_a_moved_address() {
        let source = Moving::new();
        let cache = Arc::new(ProviderCache::new(source.clone(), clock()));
        let prod = entry("prod", "Production", "t1");
        let before = cache.connections(std::slice::from_ref(&prod)).await;
        *lock(&source.server) = "https://10.0.0.2:6443".to_string();
        source.gates.set("prod:t1", false);
        let rechecking = {
            let cache = Arc::clone(&cache);
            let prod = prod.clone();
            tokio::spawn(async move { cache.recheck(&prod).await })
        };
        wait_until(|| source.counts() == (2, 1)).await;
        rechecking.abort();
        assert!(rechecking.await.is_err(), "the recheck's caller went away");

        source.gates.set("prod:t1", true);
        wait_until(|| {
            cached_now(&cache, "prod")
                .is_some_and(|connection| connection.server == "https://10.0.0.2:6443")
        })
        .await;
        let moved = cached_now(&cache, "prod").expect("a connection");
        assert!(!Arc::ptr_eq(&moved, &before["prod"]));
        assert!(
            cache.take_recovered(),
            "the next tick gives every running core its list again"
        );
    }
}
