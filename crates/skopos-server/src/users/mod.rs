//! People (spec 5.6): one per provider issuer and user name, each with a folder of its own
//! and, while they use the server, a core of their own (decision 10 of the F0 brief). A
//! handler reaches a cluster only through its caller's core (decision 4).

pub mod clusters;
pub mod follow;
pub mod person;
pub mod production;
pub mod settings;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use chrono::TimeDelta;
use futures::future::{join_all, BoxFuture};
use skopos_core::app_core::{AppCore, CoreEvent};
use skopos_core::blocking::blocking;
use skopos_core::catalog::source::{ClusterSource, SourceCluster, SourceList};
use skopos_core::error::{ErrorCode, IpcError};
use skopos_core::paths::AppPaths;
use skopos_core::policy::SettingsPolicy;
use skopos_core::secrets::{MemorySecretStore, SecretStore};
use skopos_core::store::StoreWarning;

use crate::clock::Clock;
use crate::commands::CommandFailure;
use crate::config::{FeaturesConfig, LimitsConfig};
use crate::credentials::cache::ProviderCache;
use crate::credentials::CredentialSource;
use crate::registry::{ClusterStore, EntryRules, Registry};
use crate::secret::sha256_hex;
use crate::sessions::{SessionChanged, SessionHash, SessionRecord, Sessions};
use crate::transport::events;
use crate::transport::tabs::{TabCloseHook, TabClosed, TabRegistry};
use clusters::{person_clusters, Prefixes};
use person::{Person, PersonHandle, RunningCore};
use settings::{
    fingerprint, read_files, write_files, Fingerprint, SettingsStore, TimedSave,
    SETTINGS_MAX_BYTES, SETTINGS_TOO_LARGE_MESSAGE, SETTINGS_WARNING_FILE,
};

/// Where every person's folder `<root>/<person hash>/` is kept by default.
pub const DEFAULT_USERS_ROOT: &str = "/var/lib/skopos/users";
/// Hex characters of a person hash: the first 16 bytes of SHA-256.
const HASH_LENGTH: usize = 32;
/// Minutes a core keeps running with no connected tab (decision 10).
pub const IDLE_CORE_MINUTES: i64 = 5;
/// Why a person's core did not start: their saved settings could not be put in place.
pub const SETTINGS_UNAVAILABLE_MESSAGE: &str = "Your saved settings cannot be read right now";

/// The lowercase hex of the first 16 bytes of SHA-256 over `<issuer>\n<user name>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonHash(String);

impl PersonHash {
    pub fn of(issuer: &str, user_name: &str) -> PersonHash {
        let mut hex = sha256_hex(format!("{issuer}\n{user_name}").as_bytes());
        hex.truncate(HASH_LENGTH);
        PersonHash(hex)
    }

    /// The hash a person's folder is named after; `None` for any other name.
    pub fn from_folder_name(name: &str) -> Option<PersonHash> {
        let valid = name.len() == HASH_LENGTH
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        valid.then(|| PersonHash(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What every person's core is made from, besides the stores.
pub struct UsersConfig {
    pub root: PathBuf,
    pub prefixes: Prefixes,
    pub features: FeaturesConfig,
    pub limits: LimitsConfig,
    pub settings_save_timeout: Duration,
    /// See `Timings::settings_quiet`.
    pub settings_quiet: Duration,
    /// See `Timings::settings_check`.
    pub settings_check: Duration,
}

pub struct UsersParts {
    pub config: UsersConfig,
    pub clock: Arc<dyn Clock>,
    pub cluster_store: Arc<dyn ClusterStore>,
    pub entry_rules: EntryRules,
    pub credentials: Arc<dyn CredentialSource>,
    pub settings: Arc<dyn SettingsStore>,
    pub tabs: TabRegistry,
}

/// Every person the server knows, with the registry and the providers they share.
pub struct Users {
    config: UsersConfig,
    clock: Arc<dyn Clock>,
    registry: Arc<Registry>,
    providers: ProviderCache,
    settings: Arc<dyn SettingsStore>,
    tabs: TabRegistry,
    people: People,
}

type People = Arc<Mutex<HashMap<PersonHash, Arc<Person>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn settings_unavailable() -> CommandFailure {
    CommandFailure::Error(IpcError::new(
        ErrorCode::Unreachable,
        SETTINGS_UNAVAILABLE_MESSAGE,
    ))
}

/// Stops what the window `label` started in `core`, in the desktop's order for a window whose
/// page loads again or closes (`crates/skopos-app/src/lib.rs`).
pub fn stop_owned(core: &AppCore, label: &str) {
    core.node_drain_cancel_owned(label);
    core.cert_user_create_cancel_owned(label);
    core.sessions_stop_owned(label);
    core.subscriptions_stop_owned(label);
}

/// What a person's event forwarder calls for a cluster the core reports as unreachable: a
/// recheck in a task of its own, so the forwarder never waits for a source.
fn unreachable_hook(users: Weak<Users>) -> events::UnreachableHook {
    Arc::new(move |cluster: String| {
        let Some(users) = users.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            users.recheck_cluster(&cluster).await;
        });
    })
}

impl Users {
    pub fn new(parts: UsersParts) -> Users {
        Users {
            registry: Registry::new(parts.cluster_store, parts.entry_rules),
            providers: ProviderCache::new(parts.credentials, Arc::clone(&parts.clock)),
            config: parts.config,
            clock: parts.clock,
            settings: parts.settings,
            tabs: parts.tabs,
            people: People::default(),
        }
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// The connections of the registry's entries; package F1's renewal reads it.
    pub fn providers(&self) -> &ProviderCache {
        &self.providers
    }

    pub fn person(&self, hash: &PersonHash) -> Option<Arc<Person>> {
        lock(&self.people).get(hash).cloned()
    }

    pub fn running_core(&self, hash: &PersonHash) -> Option<AppCore> {
        self.person(hash)?.running_core()
    }

    /// How many streams the person holds now; 0 for a person the server does not know.
    pub fn stream_count(&self, hash: &PersonHash) -> usize {
        self.person(hash).map_or(0, |person| person.stream_count())
    }

    /// The person of `record`, known from now on with that session and, when given, the tab
    /// `label`. Starts no core.
    pub fn note_session(&self, record: &SessionRecord, label: Option<&str>) -> Arc<Person> {
        let hash = PersonHash::of(&record.issuer, &record.user_name);
        let person = Arc::clone(lock(&self.people).entry(hash.clone()).or_insert_with(|| {
            Arc::new(Person::new(
                hash,
                record.user_name.clone(),
                record.groups.clone(),
            ))
        }));
        person.note(&record.hash, label);
        person
    }

    /// The caller's person with their running core, which starts now if it does not run.
    pub async fn ensure_core(
        self: &Arc<Self>,
        record: &SessionRecord,
        label: &str,
    ) -> Result<PersonHandle, CommandFailure> {
        loop {
            let person = self.note_session(record, Some(label));
            let _lifecycle = person.lock_lifecycle().await;
            if person.is_retired() {
                continue;
            }
            person.mark_active();
            let core = match person.running_core() {
                Some(core) => core,
                None => self.start_core(&person).await?,
            };
            return Ok(PersonHandle::new(
                Arc::clone(&person),
                core,
                self.config.limits.clone(),
            ));
        }
    }

    /// A tab's socket closed: what that tab started stops; the core keeps running.
    pub fn tab_closed(&self, closed: &TabClosed) {
        let Some(person) = self.person_of_session(&closed.session) else {
            return;
        };
        if let Some(core) = person.running_core() {
            stop_owned(&core, &closed.label);
        }
        person.forget_label(&closed.session, &closed.label);
    }

    /// Shuts down every core that has had no connected tab for [`IDLE_CORE_MINUTES`]. Each
    /// stop runs as its own task, so a slow one delays neither the tick nor the next person.
    pub fn sweep_idle(&self) {
        let now = self.clock.now();
        let limit = TimeDelta::minutes(IDLE_CORE_MINUTES);
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        for person in people {
            if person.running_core().is_none() {
                continue;
            }
            let connected = !self.tabs.senders_of(&person.sessions()).is_empty();
            let Some(since) = person.note_idle(connected, now) else {
                continue;
            };
            if now.signed_duration_since(since) < limit {
                continue;
            }
            // Held: the core is starting or stopping, so the next tick looks again.
            let Some(lifecycle) = person.try_lock_lifecycle() else {
                continue;
            };
            if person.idle_since().is_none() {
                continue;
            }
            if let Some(stopping) = self.stop_core(&person) {
                tokio::spawn(async move {
                    stopping.await;
                    drop(lifecycle);
                });
            }
        }
    }

    /// A session was created or refreshed: its groups are the person's now (decision 2), and
    /// the person's clusters follow.
    ///
    /// Changes and ends come on two channels, so a change can arrive after its session's end.
    /// The session is noted first and the store asked after: an end is announced only once
    /// the record is gone, so a session the store still holds will have its end handled
    /// later, and one it no longer holds ends here again.
    pub async fn session_changed(&self, changed: &SessionChanged, sessions: &Sessions) {
        let hash = PersonHash::of(&changed.issuer, &changed.user_name);
        let Some(person) = self.person(&hash) else {
            return;
        };
        person.note(&changed.hash, None);
        if let Ok(None) = sessions.get(&changed.hash).await {
            self.session_ended(&changed.hash);
            return;
        }
        if person.set_groups(changed.groups.clone()) {
            self.refresh_person(&person).await;
        }
    }

    /// A session ended: what its tabs started stops; when it was the person's last session,
    /// their core shuts down and the person is forgotten. The shutdown runs as its own task,
    /// so the next session's end does not wait for it.
    pub fn session_ended(&self, session: &SessionHash) {
        let Some(person) = self.person_of_session(session) else {
            return;
        };
        let labels = person.forget_session(session);
        if let Some(core) = person.running_core() {
            for label in &labels {
                stop_owned(&core, label);
            }
        }
        if person.has_sessions() {
            return;
        }
        let people = Arc::clone(&self.people);
        let settings = Arc::clone(&self.settings);
        let config_dir = self.paths_of(person.hash()).config;
        let save_timeout = self.config.settings_save_timeout;
        tokio::spawn(async move {
            let _lifecycle = person.lock_lifecycle().await;
            if person.has_sessions() {
                return;
            }
            if let Some(stopping) = stop_core(&person, config_dir, settings, save_timeout) {
                stopping.await;
            }
            person.retire();
            let mut people = lock(&people);
            if people
                .get(person.hash())
                .is_some_and(|known| Arc::ptr_eq(known, &person))
            {
                people.remove(person.hash());
            }
        });
    }

    /// After a registry change: every running core gets its person's list again.
    pub async fn refresh_all(&self) {
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        for person in people {
            self.refresh_person(&person).await;
        }
    }

    /// A person's core reported the cluster `id` (its registry entry's name) as unreachable:
    /// the entry is looked up again (`ProviderCache::recheck`), and every running core gets
    /// its person's list again when its connection changed.
    pub async fn recheck_cluster(&self, id: &str) {
        let entries = self.registry.entries();
        let Some(entry) = entries.iter().find(|entry| entry.name == id) else {
            return;
        };
        self.providers.recheck(entry).await;
        if self.providers.take_recovered() {
            self.refresh_all().await;
        }
    }

    /// Asks again for the connections that failed and are due; it is the only path that does.
    /// When a connection the running cores lack has been stored since the last call (a failed
    /// one works again, or an ask whose callers went away ended), every running core gets its
    /// person's list again. Runs as its own task: a credential source may be slow.
    pub fn retry_failed_connections(self: &Arc<Self>) {
        let due = self.providers.retry_due();
        if !due && !self.providers.has_recovered() {
            return;
        }
        let users = Arc::clone(self);
        tokio::spawn(async move {
            if due {
                let entries = users.registry.entries();
                users.providers.retry_failed(&entries).await;
            }
            if users.providers.take_recovered() {
                users.refresh_all().await;
            }
        });
    }

    /// After missed session changes: each person's groups from their newest session.
    pub async fn resync_groups(&self, sessions: &Sessions) {
        let Ok(records) = sessions.list().await else {
            return;
        };
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        for person in people {
            let newest = records
                .iter()
                .filter(|record| {
                    PersonHash::of(&record.issuer, &record.user_name) == *person.hash()
                })
                .max_by_key(|record| record.access_expires_at);
            if let Some(record) = newest {
                if person.set_groups(record.groups.clone()) {
                    self.refresh_person(&person).await;
                }
            }
        }
    }

    /// After missed session ends: every session that is gone from the store ends here too.
    pub async fn resync_sessions(&self, sessions: &Sessions) {
        let Ok(records) = sessions.list().await else {
            return;
        };
        let live: HashSet<SessionHash> = records.into_iter().map(|record| record.hash).collect();
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        for person in people {
            for session in person.sessions() {
                if !live.contains(&session) {
                    self.session_ended(&session);
                }
            }
        }
    }

    /// At the server's stop: every core shuts down and every person's settings are saved, all
    /// people at the same time, so a store that hangs for one holds up no one else.
    pub async fn shutdown_all(&self) {
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        join_all(people.iter().map(|person| async move {
            let _lifecycle = person.lock_lifecycle().await;
            if let Some(stopping) = self.stop_core(person) {
                stopping.await;
            }
        }))
        .await;
    }

    /// One pass of the timed save (spec 5.8). For each person with a running core whose
    /// settings files differ from the last save and have looked the same for
    /// `Timings::settings_quiet`, saves them as a core's stop does. A person whose lifecycle
    /// lock is held (a core that starts or stops, a command that checks its core) is skipped
    /// until the next pass; the pass holds the lock while it saves that person's files. The
    /// people are saved at the same time, so one slow store holds up no one else's save.
    pub async fn save_changed_settings(&self) {
        let people: Vec<Arc<Person>> = lock(&self.people).values().cloned().collect();
        join_all(people.iter().map(|person| self.save_if_changed(person))).await;
    }

    async fn save_if_changed(&self, person: &Arc<Person>) {
        let Some(_lifecycle) = person.try_lock_lifecycle() else {
            return;
        };
        if person.running_core().is_none() {
            return;
        }
        let config_dir = self.paths_of(person.hash()).config;
        let dir = config_dir.clone();
        let seen = match blocking(move || fingerprint(&dir).map_err(IpcError::from)).await {
            Ok(seen) => seen,
            Err(error) => {
                tracing::warn!("a person's settings were not read: {}", error.message);
                return;
            }
        };
        let now = self.clock.now();
        let quiet = self.config.settings_quiet;
        if person.with_timed_save(|save| save.is_due(&seen, now, quiet)) != Some(true) {
            return;
        }
        let size = seen.total_len();
        if size > SETTINGS_MAX_BYTES as u64 {
            self.too_large(person, &seen, size);
            return;
        }
        let saved = save_settings(
            person.hash(),
            config_dir,
            self.settings.as_ref(),
            self.config.settings_save_timeout,
        )
        .await;
        match saved {
            Saved::Done => {
                person.with_timed_save(|save| save.saved(seen));
            }
            Saved::TooLarge(size) => self.too_large(person, &seen, size as u64),
            Saved::Failed => {
                person.with_timed_save(|save| save.failed(now));
            }
        }
    }

    /// Settings over the cap at the timed save: one warn line and one `store://warning` to
    /// the person's connected tabs, once per fingerprint.
    fn too_large(&self, person: &Person, seen: &Fingerprint, size: u64) {
        if person.with_timed_save(|save| save.warn_once(seen)) != Some(true) {
            return;
        }
        warn_too_large(person.hash(), size);
        let warning = CoreEvent::StoreWarning {
            warning: StoreWarning {
                file: SETTINGS_WARNING_FILE.to_string(),
                message: SETTINGS_TOO_LARGE_MESSAGE.to_string(),
            },
        };
        events::deliver(&warning, &person.sessions(), &self.tabs);
    }

    /// Puts the person's clusters now in their running core's list.
    async fn refresh_person(&self, person: &Arc<Person>) {
        let _lifecycle = person.lock_lifecycle().await;
        let Some(list) = person.running_list() else {
            return;
        };
        let clusters = self.clusters_of(person).await;
        if let Err(error) = list.replace(clusters) {
            tracing::warn!("a person's cluster list was not changed: {}", error.message);
        }
    }

    async fn start_core(self: &Arc<Self>, person: &Arc<Person>) -> Result<AppCore, CommandFailure> {
        let list =
            SourceList::new(self.clusters_of(person).await).map_err(CommandFailure::Error)?;
        let paths = self.paths_of(person.hash());
        let files = self
            .settings
            .restore(person.hash())
            .await
            .map_err(|error| {
                tracing::warn!("a person's settings were not restored: {error}");
                settings_unavailable()
            })?;
        let config_dir = paths.config.clone();
        let restored = blocking(move || {
            write_files(&config_dir, &files)
                .and_then(|()| fingerprint(&config_dir))
                .map_err(IpcError::from)
        })
        .await
        .map_err(|error| {
            tracing::warn!("a person's settings were not written: {}", error.message);
            settings_unavailable()
        })?;
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        let core = AppCore::start_with_source(
            paths,
            secrets,
            ClusterSource::List(list.clone()),
            SettingsPolicy::Web,
        )
        .await
        .map_err(CommandFailure::Error)?;
        let forwarder = events::spawn_forwarder(
            core.clone(),
            person.subscribe_sessions(),
            self.tabs.clone(),
            unreachable_hook(Arc::downgrade(self)),
        );
        person.set_running(RunningCore {
            core: core.clone(),
            forwarder,
            list,
            settings: TimedSave::new(restored),
        });
        Ok(core)
    }

    fn stop_core(&self, person: &Arc<Person>) -> Option<impl Future<Output = ()> + Send> {
        let config_dir = self.paths_of(person.hash()).config;
        let settings = Arc::clone(&self.settings);
        stop_core(
            person,
            config_dir,
            settings,
            self.config.settings_save_timeout,
        )
    }

    async fn clusters_of(&self, person: &Person) -> Vec<SourceCluster> {
        let entries = self.registry.entries();
        let connections = self.providers.connections(&entries).await;
        person_clusters(
            person.user_name(),
            &person.groups(),
            &entries,
            &connections,
            &self.config.prefixes,
            &self.config.features,
        )
    }

    fn person_of_session(&self, session: &SessionHash) -> Option<Arc<Person>> {
        lock(&self.people)
            .values()
            .find(|person| person.has_session(session))
            .cloned()
    }

    fn paths_of(&self, hash: &PersonHash) -> AppPaths {
        let folder = self.config.root.join(hash.as_str());
        AppPaths::under(&folder, &folder.join("home"))
    }
}

/// Stops the person's core, if it runs, and saves their settings. The core is taken before
/// this returns; the future does the rest. Called with the person's lifecycle lock held, which
/// the caller keeps until the future is done.
fn stop_core(
    person: &Arc<Person>,
    config_dir: PathBuf,
    settings: Arc<dyn SettingsStore>,
    save_timeout: Duration,
) -> Option<impl Future<Output = ()> + Send> {
    let running = person.take_running()?;
    running.forwarder.abort();
    for label in person.labels() {
        stop_owned(&running.core, &label);
    }
    let person = Arc::clone(person);
    Some(async move {
        running.core.shutdown().await;
        let saved = save_settings(person.hash(), config_dir, settings.as_ref(), save_timeout).await;
        if let Saved::TooLarge(size) = saved {
            warn_too_large(person.hash(), size as u64);
        }
    })
}

/// How one save of a person's settings ended.
enum Saved {
    Done,
    /// Over [`SETTINGS_MAX_BYTES`], with this many bytes; nothing was saved.
    TooLarge(usize),
    /// Not read, not saved, or not saved in time; the warn line is written.
    Failed,
}

/// Reads the settings files of `config_dir` off the Tokio workers and saves them for `person`
/// within `save_timeout`, unless they are over [`SETTINGS_MAX_BYTES`]. A core's stop and the
/// timed save both save through it.
async fn save_settings(
    person: &PersonHash,
    config_dir: PathBuf,
    settings: &dyn SettingsStore,
    save_timeout: Duration,
) -> Saved {
    let files = match blocking(move || read_files(&config_dir).map_err(IpcError::from)).await {
        Ok(files) => files,
        Err(error) => {
            tracing::warn!("a person's settings were not read: {}", error.message);
            return Saved::Failed;
        }
    };
    let size = files.total_len();
    if size > SETTINGS_MAX_BYTES {
        return Saved::TooLarge(size);
    }
    match tokio::time::timeout(save_timeout, settings.save(person, files)).await {
        Ok(Ok(())) => Saved::Done,
        Ok(Err(error)) => {
            tracing::warn!("a person's settings were not saved: {error}");
            Saved::Failed
        }
        Err(_) => {
            tracing::warn!("a person's settings were not saved within {save_timeout:?}");
            Saved::Failed
        }
    }
}

/// The warn line of settings over the cap: the person's hash and the size, never content.
fn warn_too_large(person: &PersonHash, size: u64) {
    tracing::warn!(
        "the settings of person {} were not saved: {size} bytes are over the limit of {SETTINGS_MAX_BYTES}",
        person.as_str()
    );
}

/// Where the tab close hook finds `Users`, which is made after the tab registry.
pub type UsersSlot = Arc<OnceLock<Weak<Users>>>;

/// The tab registry's close hook: stops what the tab started, then runs `then`.
pub fn tab_close_hook(slot: UsersSlot, then: Option<TabCloseHook>) -> TabCloseHook {
    Arc::new(move |closed: TabClosed| -> BoxFuture<'static, ()> {
        let users = slot.get().and_then(Weak::upgrade);
        let then = then.clone();
        Box::pin(async move {
            if let Some(users) = users {
                users.tab_closed(&closed);
            }
            if let Some(then) = then {
                then(closed).await;
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_their_issuer_and_user_name() {
        assert_eq!(
            PersonHash::of("http://127.0.0.1:9", "alice").as_str(),
            "ae8a468810aaf7fbc4b1b819e0fcb1ef"
        );
        assert_eq!(
            PersonHash::of("https://idp.example", "alice").as_str(),
            "9ac2edb5a830bc9f946a1308498e37c1"
        );
        let hash = PersonHash::of("https://idp.example", "alice");
        assert_eq!(PersonHash::from_folder_name(hash.as_str()), Some(hash));
        assert_eq!(
            PersonHash::from_folder_name("9AC2EDB5A830BC9F946A1308498E37C1"),
            None
        );
        assert_eq!(PersonHash::from_folder_name("9ac2edb5"), None);
        assert_eq!(
            PersonHash::from_folder_name("../../../../../../../../../etc/x"),
            None
        );
    }
}
