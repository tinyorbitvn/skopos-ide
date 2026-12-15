//! One person's state (decision 10 of the F0 brief): their sessions and the tabs of each, their
//! groups, and their core while it runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use skopos_core::app_core::AppCore;
use skopos_core::catalog::source::SourceList;
use skopos_core::cluster::ConnectionState;
use skopos_core::kubeconfig::ClusterId;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::settings::TimedSave;
use super::PersonHash;
use crate::commands::CommandFailure;
use crate::config::LimitsConfig;
use crate::sessions::SessionHash;

/// A running core, the task that sends its events to the person's tabs, and what the timed
/// save knows of its settings files.
pub(crate) struct RunningCore {
    pub(crate) core: AppCore,
    pub(crate) forwarder: JoinHandle<()>,
    pub(crate) list: SourceList,
    pub(crate) settings: TimedSave,
}

struct PersonState {
    /// The groups of the session that signed in or refreshed last (decision 2).
    groups: Vec<String>,
    /// The window labels each session's tabs used.
    labels: BTreeMap<SessionHash, BTreeSet<String>>,
    running: Option<RunningCore>,
    /// The person left the server; a request makes a new `Person`.
    retired: bool,
    /// Since when no tab has been connected while the core ran.
    idle_since: Option<DateTime<Utc>>,
    /// Clusters a `cluster_connect` is connecting now.
    connecting: BTreeSet<String>,
    /// Streams the person holds now (`StreamPermit`s alive).
    streams: usize,
}

pub struct Person {
    hash: PersonHash,
    user_name: String,
    state: Mutex<PersonState>,
    /// The person's sessions this server knows, sorted; the event forwarder reads it.
    sessions: watch::Sender<Vec<SessionHash>>,
    /// Held while the core starts or stops, so one person's starts and stops run in turn.
    /// A stop that runs as its own task holds it until the settings are saved.
    lifecycle: Arc<tokio::sync::Mutex<()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Person {
    pub fn new(hash: PersonHash, user_name: String, groups: Vec<String>) -> Person {
        Person {
            hash,
            user_name,
            state: Mutex::new(PersonState {
                groups,
                labels: BTreeMap::new(),
                running: None,
                retired: false,
                idle_since: None,
                connecting: BTreeSet::new(),
                streams: 0,
            }),
            sessions: watch::Sender::new(Vec::new()),
            lifecycle: Arc::default(),
        }
    }

    pub fn hash(&self) -> &PersonHash {
        &self.hash
    }

    pub fn user_name(&self) -> &str {
        &self.user_name
    }

    pub fn groups(&self) -> Vec<String> {
        lock(&self.state).groups.clone()
    }

    pub fn sessions(&self) -> Vec<SessionHash> {
        self.sessions.borrow().clone()
    }

    pub fn subscribe_sessions(&self) -> watch::Receiver<Vec<SessionHash>> {
        self.sessions.subscribe()
    }

    pub fn has_session(&self, session: &SessionHash) -> bool {
        self.sessions.borrow().contains(session)
    }

    /// Every window label of every session, each once.
    pub fn labels(&self) -> Vec<String> {
        let state = lock(&self.state);
        let labels: BTreeSet<String> = state.labels.values().flatten().cloned().collect();
        labels.into_iter().collect()
    }

    pub fn running_core(&self) -> Option<AppCore> {
        lock(&self.state)
            .running
            .as_ref()
            .map(|running| running.core.clone())
    }

    pub fn is_retired(&self) -> bool {
        lock(&self.state).retired
    }

    pub fn has_sessions(&self) -> bool {
        !self.sessions.borrow().is_empty()
    }

    /// How many streams the person holds now.
    pub fn stream_count(&self) -> usize {
        lock(&self.state).streams
    }

    /// Records `session` and, when given, the tab `label` it used.
    pub(crate) fn note(&self, session: &SessionHash, label: Option<&str>) {
        {
            let mut state = lock(&self.state);
            let labels = state.labels.entry(session.clone()).or_default();
            if let Some(label) = label {
                labels.insert(label.to_string());
            }
        }
        self.sessions.send_if_modified(|sessions| {
            if sessions.contains(session) {
                return false;
            }
            sessions.push(session.clone());
            sessions.sort();
            true
        });
    }

    pub(crate) fn forget_label(&self, session: &SessionHash, label: &str) {
        if let Some(labels) = lock(&self.state).labels.get_mut(session) {
            labels.remove(label);
        }
    }

    /// A request came in: the idle time starts again.
    pub(crate) fn mark_active(&self) {
        lock(&self.state).idle_since = None;
    }

    /// Notes whether a tab is connected now; returns since when none has been.
    pub(crate) fn note_idle(&self, connected: bool, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut state = lock(&self.state);
        if connected {
            state.idle_since = None;
            return None;
        }
        Some(*state.idle_since.get_or_insert(now))
    }

    pub(crate) fn idle_since(&self) -> Option<DateTime<Utc>> {
        lock(&self.state).idle_since
    }

    pub(crate) fn set_running(&self, running: RunningCore) {
        lock(&self.state).running = Some(running);
    }

    pub(crate) fn take_running(&self) -> Option<RunningCore> {
        lock(&self.state).running.take()
    }

    /// Held while the core starts or stops, and while the timed save saves. Public so a test
    /// can hold it and see the timed save skip the person.
    pub async fn lock_lifecycle(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.lifecycle).lock_owned().await
    }

    /// Runs `work` on the running core's timed save; `None` when no core runs.
    pub(crate) fn with_timed_save<R>(&self, work: impl FnOnce(&mut TimedSave) -> R) -> Option<R> {
        lock(&self.state)
            .running
            .as_mut()
            .map(|running| work(&mut running.settings))
    }

    /// The lifecycle lock if nothing holds it now.
    pub(crate) fn try_lock_lifecycle(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        Arc::clone(&self.lifecycle).try_lock_owned().ok()
    }

    fn end_connecting(&self, id: &str) {
        lock(&self.state).connecting.remove(id);
    }

    /// Sets the groups; `true` when they changed.
    pub(crate) fn set_groups(&self, groups: Vec<String>) -> bool {
        let mut state = lock(&self.state);
        if state.groups == groups {
            return false;
        }
        state.groups = groups;
        true
    }

    pub(crate) fn running_list(&self) -> Option<SourceList> {
        lock(&self.state)
            .running
            .as_ref()
            .map(|running| running.list.clone())
    }

    /// Forgets `session`; returns the window labels its tabs used.
    pub(crate) fn forget_session(&self, session: &SessionHash) -> Vec<String> {
        let labels = lock(&self.state).labels.remove(session).unwrap_or_default();
        self.sessions.send_if_modified(|sessions| {
            let before = sessions.len();
            sessions.retain(|known| known != session);
            sessions.len() != before
        });
        labels.into_iter().collect()
    }

    pub(crate) fn retire(&self) {
        lock(&self.state).retired = true;
    }
}

/// A person with their running core: what a command handler gets from `CallContext::person`.
pub struct PersonHandle {
    person: Arc<Person>,
    core: AppCore,
    limits: LimitsConfig,
}

impl PersonHandle {
    pub(crate) fn new(person: Arc<Person>, core: AppCore, limits: LimitsConfig) -> Self {
        Self {
            person,
            core,
            limits,
        }
    }

    pub fn hash(&self) -> &PersonHash {
        self.person.hash()
    }

    /// The person's core: the only way a handler reaches a cluster (decision 4).
    pub fn core(&self) -> &AppCore {
        &self.core
    }

    pub fn person(&self) -> &Arc<Person> {
        &self.person
    }

    /// The right to connect `id` under `limits.clustersPerUser`: refused with
    /// `CommandFailure::Limit("<n> clusters")` when that many other clusters are connected or
    /// connecting. A cluster already connected or connecting needs no new room.
    pub fn connect_permit(&self, id: &ClusterId) -> Result<ConnectPermit, CommandFailure> {
        let limit = usize::try_from(self.limits.clusters_per_user).unwrap_or(usize::MAX);
        let in_use: BTreeSet<String> = self
            .core
            .catalog_list()
            .into_iter()
            .map(|entry| entry.id)
            .filter(|cluster| {
                matches!(
                    self.core.cluster_state(cluster),
                    ConnectionState::Connecting | ConnectionState::Connected { .. }
                )
            })
            .collect();
        let mut state = lock(&self.person.state);
        if in_use.contains(id) || state.connecting.contains(id) {
            return Ok(ConnectPermit {
                person: Arc::clone(&self.person),
                id: None,
            });
        }
        if in_use.union(&state.connecting).count() >= limit {
            return Err(CommandFailure::Limit(format!("{limit} clusters")));
        }
        state.connecting.insert(id.clone());
        drop(state);
        Ok(ConnectPermit {
            person: Arc::clone(&self.person),
            id: Some(id.clone()),
        })
    }

    /// One stream's room under `limits.subscriptionsPerUser`: refused with
    /// `CommandFailure::Limit("<n> subscriptions")` when every room is taken.
    pub fn stream_permit(&self) -> Result<StreamPermit, CommandFailure> {
        let limit = usize::try_from(self.limits.subscriptions_per_user).unwrap_or(usize::MAX);
        let mut state = lock(&self.person.state);
        if state.streams >= limit {
            return Err(CommandFailure::Limit(format!("{limit} subscriptions")));
        }
        state.streams += 1;
        drop(state);
        Ok(StreamPermit {
            person: Arc::clone(&self.person),
        })
    }
}

/// Holds one cluster's room under `clustersPerUser` while it connects.
pub struct ConnectPermit {
    person: Arc<Person>,
    id: Option<String>,
}

impl Drop for ConnectPermit {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.person.end_connecting(&id);
        }
    }
}

/// Holds one stream's room under `subscriptionsPerUser` until dropped.
pub struct StreamPermit {
    person: Arc<Person>,
}

impl Drop for StreamPermit {
    fn drop(&mut self) {
        let mut state = lock(&self.person.state);
        state.streams = state.streams.saturating_sub(1);
    }
}
