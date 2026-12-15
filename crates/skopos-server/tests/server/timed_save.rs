//! The timed settings save (spec 5.8): five quiet seconds after a change, and once; the
//! 256 KiB cap and its warning; the retry after a failed save; the save at a core's stop. The
//! tests run the pass themselves (`Users::save_changed_settings`) and move the server's manual
//! clock: `Setup` sets `Timings::settings_check` to an hour, so the task runs on its own only
//! in the last test.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use futures::future::BoxFuture;
use serde_json::json;
use skopos_core::app_core::CoreEvent;
use skopos_core::store::StoreWarning;
use skopos_server::maintenance::run_maintenance_once;
use skopos_server::transport::events;
use skopos_server::users::settings::{
    MemorySettingsStore, SettingsError, SettingsFiles, SettingsStore, SETTINGS_MAX_BYTES,
    SETTINGS_TOO_LARGE_MESSAGE, SETTINGS_WARNING_FILE,
};
use skopos_server::users::{PersonHash, SETTINGS_UNAVAILABLE_MESSAGE};

use crate::clusters::next_event;
use crate::support::{wait_until, Setup, TestServer};

const TAB: &str = "tab-0001";
const FIRST: &[u8] = b"{\"probe\":1}";
/// One byte longer than `FIRST`, so the change shows in the length whatever the file system's
/// time resolution.
const SECOND: &[u8] = b"{\"probe\":22}";

/// Keeps what was saved and counts every save it was asked for. The next `failures` saves
/// fail; while `unreadable` is set, every restore fails.
#[derive(Default)]
struct CountingStore {
    saved: MemorySettingsStore,
    saves: AtomicUsize,
    failures: AtomicUsize,
    unreadable: AtomicBool,
}

impl CountingStore {
    fn saves(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }

    /// The content of `name` in what was saved for `person`.
    fn saved_file(&self, person: &PersonHash, name: &str) -> Option<Vec<u8>> {
        self.saved.get(person)?.0.get(name).cloned()
    }
}

impl SettingsStore for CountingStore {
    fn restore<'a>(
        &'a self,
        person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async move {
            if self.unreadable.load(Ordering::SeqCst) {
                return Err(SettingsError::Unavailable("the store is down".to_string()));
            }
            Ok(self.saved.get(person).unwrap_or_default())
        })
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        Box::pin(async move {
            self.saves.fetch_add(1, Ordering::SeqCst);
            let left = self.failures.load(Ordering::SeqCst);
            if left > 0 {
                self.failures.store(left - 1, Ordering::SeqCst);
                return Err(SettingsError::Unavailable("the store is down".to_string()));
            }
            self.saved.insert(person, files);
            Ok(())
        })
    }
}

async fn start(setup: Setup, store: &Arc<CountingStore>) -> TestServer {
    let mut setup = setup;
    let adjusted = Arc::clone(store);
    setup.adjust = Some(Box::new(move |options| options.settings_store = adjusted));
    TestServer::start(setup).await
}

fn config_of(server: &TestServer, user: &str) -> PathBuf {
    server
        .users_root
        .join(server.person_hash(user).as_str())
        .join("config")
}

/// Starts alice's core; returns her cookie and her config folder.
async fn alice_core(server: &TestServer) -> (String, PathBuf) {
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    (alice, config_of(server, "alice"))
}

/// One pass after `seconds` more on the server's clock.
async fn pass_after(server: &TestServer, seconds: i64) {
    server.clock.advance(TimeDelta::seconds(seconds));
    server.server.state().users.save_changed_settings().await;
}

/// Lets the timed save take in what the core wrote when it started, so a test begins from a
/// saved state: rounds of a pass and a pass five seconds later, until a round saves nothing.
async fn settle(server: &TestServer, store: &CountingStore) {
    for _ in 0..3 {
        let before = store.saves();
        pass_after(server, 0).await;
        pass_after(server, 5).await;
        if store.saves() == before {
            return;
        }
    }
}

/// Stops alice's core the way five idle minutes do, and waits until its stop is done: the
/// stop holds her lifecycle lock until her settings were saved.
async fn stop_alice(server: &TestServer) {
    let state = server.server.state().clone();
    run_maintenance_once(&state).await;
    server.clock.advance(TimeDelta::minutes(5));
    run_maintenance_once(&state).await;
    assert!(server.running_core("alice").is_none(), "the core stopped");
    let person = server.person("alice").expect("alice");
    drop(person.lock_lifecycle().await);
}

#[tokio::test]
async fn a_change_is_saved_after_five_quiet_seconds_and_only_once() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let before = store.saves();
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    pass_after(&server, 0).await;
    pass_after(&server, 4).await;
    assert_eq!(store.saves(), before, "four quiet seconds are not enough");
    pass_after(&server, 1).await;
    assert_eq!(store.saves(), before + 1, "five are");
    assert_eq!(
        store
            .saved_file(&server.person_hash("alice"), "probe.json")
            .as_deref(),
        Some(FIRST)
    );
    pass_after(&server, 60).await;
    assert_eq!(store.saves(), before + 1, "no change, no second save");
}

#[tokio::test]
async fn a_change_during_the_quiet_seconds_starts_them_again() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let before = store.saves();
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    pass_after(&server, 0).await;
    server.clock.advance(TimeDelta::seconds(3));
    std::fs::write(config.join("probe.json"), SECOND).expect("another change");
    pass_after(&server, 0).await;
    pass_after(&server, 3).await;
    assert_eq!(
        store.saves(),
        before,
        "six seconds after the first change, three after the last"
    );
    pass_after(&server, 2).await;
    assert_eq!(store.saves(), before + 1);
    assert_eq!(
        store
            .saved_file(&server.person_hash("alice"), "probe.json")
            .as_deref(),
        Some(SECOND)
    );
}

#[tokio::test]
async fn settings_over_the_cap_are_not_saved_and_the_tab_is_warned_once() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let config = config_of(&server, "alice");
    settle(&server, &store).await;
    let before = store.saves();
    std::fs::write(config.join("big.json"), vec![b'x'; SETTINGS_MAX_BYTES + 1])
        .expect("a large file");
    pass_after(&server, 0).await;
    pass_after(&server, 5).await;
    pass_after(&server, 1).await;
    pass_after(&server, 1).await;
    assert_eq!(store.saves(), before, "over the cap nothing is saved");
    assert_eq!(
        next_event(&mut socket, "store://warning").await,
        json!({ "file": SETTINGS_WARNING_FILE, "message": SETTINGS_TOO_LARGE_MESSAGE })
    );
    // A marker sent now arrives next only if no second warning was queued before it.
    let person = server.person("alice").expect("alice");
    let marker = CoreEvent::StoreWarning {
        warning: StoreWarning {
            file: "marker".to_string(),
            message: "end".to_string(),
        },
    };
    events::deliver(&marker, &person.sessions(), &server.server.state().tabs);
    assert_eq!(
        next_event(&mut socket, "store://warning").await,
        json!({ "file": "marker", "message": "end" }),
        "one warning, not one per pass"
    );
}

#[tokio::test]
async fn settings_over_the_cap_are_not_saved_when_the_core_stops() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let before = store.saves();
    std::fs::write(config.join("big.json"), vec![b'x'; SETTINGS_MAX_BYTES + 1])
        .expect("a large file");
    stop_alice(&server).await;
    assert_eq!(store.saves(), before, "the stop saves nothing over the cap");
}

#[tokio::test]
async fn a_core_stop_after_a_timed_save_still_saves_the_latest_files() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let hash = server.person_hash("alice");
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    pass_after(&server, 0).await;
    pass_after(&server, 5).await;
    assert_eq!(
        store.saved_file(&hash, "probe.json").as_deref(),
        Some(FIRST)
    );
    std::fs::write(config.join("probe.json"), SECOND).expect("another change");
    stop_alice(&server).await;
    assert_eq!(
        store.saved_file(&hash, "probe.json").as_deref(),
        Some(SECOND)
    );
}

#[tokio::test]
async fn a_failed_save_is_tried_again_after_thirty_seconds_and_not_before() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let hash = server.person_hash("alice");
    let before = store.saves();
    store.failures.store(1, Ordering::SeqCst);
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    pass_after(&server, 0).await;
    pass_after(&server, 5).await;
    assert_eq!(store.saves(), before + 1, "tried");
    assert_eq!(store.saved_file(&hash, "probe.json"), None, "and failed");
    pass_after(&server, 29).await;
    assert_eq!(store.saves(), before + 1, "not before 30 s");
    pass_after(&server, 1).await;
    assert_eq!(store.saves(), before + 2);
    assert_eq!(
        store.saved_file(&hash, "probe.json").as_deref(),
        Some(FIRST)
    );
}

#[tokio::test]
async fn a_person_whose_lifecycle_lock_is_held_is_skipped() {
    let store = Arc::new(CountingStore::default());
    let server = start(Setup::new(), &store).await;
    let (_alice, config) = alice_core(&server).await;
    settle(&server, &store).await;
    let before = store.saves();
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    pass_after(&server, 0).await;
    let person = server.person("alice").expect("alice");
    let held = person.lock_lifecycle().await;
    pass_after(&server, 5).await;
    assert_eq!(store.saves(), before, "skipped while the lock is held");
    drop(held);
    pass_after(&server, 0).await;
    assert_eq!(store.saves(), before + 1, "saved once it is free");
}

#[tokio::test]
async fn a_store_that_cannot_restore_starts_no_core() {
    let store = Arc::new(CountingStore::default());
    store.unreadable.store(true, Ordering::SeqCst);
    let server = start(Setup::new(), &store).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let answer = server.call(&alice, TAB, "catalog_list", "").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let body = answer.json();
    assert_eq!(
        body["error"]["code"],
        json!("Unreachable"),
        "{}",
        answer.body
    );
    assert_eq!(
        body["error"]["message"],
        json!(SETTINGS_UNAVAILABLE_MESSAGE)
    );
    assert!(server.running_core("alice").is_none(), "no core started");
}

#[tokio::test]
async fn the_settings_task_saves_without_a_call() {
    let store = Arc::new(CountingStore::default());
    let mut setup = Setup::new();
    setup.timings.settings_check = Duration::from_millis(50);
    let server = start(setup, &store).await;
    let (_alice, config) = alice_core(&server).await;
    std::fs::write(config.join("probe.json"), FIRST).expect("a change");
    let hash = server.person_hash("alice");
    // Each look moves the server's clock one second; the task's pass runs every 50 ms.
    wait_until(|| {
        server.clock.advance(TimeDelta::seconds(1));
        store.saved_file(&hash, "probe.json").is_some()
    })
    .await;
    assert!(
        server.running_core("alice").is_some(),
        "saved by the timed save, not by a stop"
    );
}
