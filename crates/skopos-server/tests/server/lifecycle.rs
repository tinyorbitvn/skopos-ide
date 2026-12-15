use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeDelta;
use futures::future::BoxFuture;
use serde_json::json;
use skopos_server::maintenance::run_maintenance_once;
use skopos_server::production::{BackgroundTasks, LateParts};
use skopos_server::sessions::{EndCause, SessionChanged};
use skopos_server::transport::tabs::window_label;
use skopos_server::users::settings::{
    MemorySettingsStore, SettingsError, SettingsFiles, SettingsStore,
};
use skopos_server::users::{PersonHash, Users};
use tokio::sync::{mpsc, oneshot, Barrier};

use crate::clusters::{entry_files, fake, next_channel_event, pods_subscribe_body};
use crate::support::{wait_until, Setup, TestServer};

const TAB: &str = "tab-0001";

#[tokio::test]
async fn five_minutes_without_a_tab_stop_the_core_and_a_request_starts_it_again() {
    let server = TestServer::start(Setup::new()).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    assert!(server.running_core("alice").is_some());
    let state = server.server.state().clone();
    run_maintenance_once(&state).await;
    server.clock.advance(TimeDelta::minutes(4));
    run_maintenance_once(&state).await;
    assert!(
        server.running_core("alice").is_some(),
        "four minutes are not enough"
    );
    server.clock.advance(TimeDelta::minutes(1));
    run_maintenance_once(&state).await;
    assert!(
        server.running_core("alice").is_none(),
        "five minutes stop it"
    );
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    assert!(
        server.running_core("alice").is_some(),
        "the next request starts it"
    );
}

#[tokio::test]
async fn a_connected_tab_keeps_the_core_and_its_close_starts_the_five_minutes() {
    let server = TestServer::start(Setup::new()).await;
    let (alice, record) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let state = server.server.state().clone();
    run_maintenance_once(&state).await;
    server.clock.advance(TimeDelta::minutes(10));
    run_maintenance_once(&state).await;
    assert!(
        server.running_core("alice").is_some(),
        "a connected tab keeps the core"
    );
    socket.close(None).await.expect("the socket closes");
    let tabs = state.tabs.clone();
    let label = window_label(&record.hash, TAB);
    wait_until(|| !tabs.is_connected(&label)).await;
    run_maintenance_once(&state).await;
    assert!(
        server.running_core("alice").is_some(),
        "a closed tab does not stop the core"
    );
    server.clock.advance(TimeDelta::minutes(5));
    run_maintenance_once(&state).await;
    assert!(server.running_core("alice").is_none());
}

#[tokio::test]
async fn settings_are_restored_before_the_core_starts_and_saved_after_it_stops() {
    let server = TestServer::start(Setup::new()).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let hash = server.person_hash("alice");
    let mut saved = SettingsFiles::default();
    saved
        .0
        .insert("probe.json".to_string(), b"{\"probe\":1}".to_vec());
    server.settings.insert(&hash, saved);
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let config = server.users_root.join(hash.as_str()).join("config");
    assert_eq!(
        std::fs::read(config.join("probe.json")).expect("restored"),
        b"{\"probe\":1}"
    );
    std::fs::write(config.join("probe.json"), b"{\"probe\":2}").expect("changed");
    let state = server.server.state().clone();
    run_maintenance_once(&state).await;
    server.clock.advance(TimeDelta::minutes(5));
    run_maintenance_once(&state).await;
    assert!(server.running_core("alice").is_none());
    wait_until(|| {
        let stored = server.settings.get(&hash).expect("saved");
        stored.0.get("probe.json").map(Vec::as_slice) == Some(&b"{\"probe\":2}"[..])
    })
    .await;
}

/// A settings store whose saves never end; it counts them.
#[derive(Default)]
struct HangingStore {
    saves: AtomicUsize,
}

impl SettingsStore for HangingStore {
    fn restore<'a>(
        &'a self,
        _person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async { Ok(SettingsFiles::default()) })
    }

    fn save<'a>(
        &'a self,
        _person: &'a PersonHash,
        _files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

async fn with_hanging_store(setup: Setup) -> (TestServer, Arc<HangingStore>) {
    let store = Arc::new(HangingStore::default());
    let mut setup = setup;
    let adjusted = store.clone();
    setup.adjust = Some(Box::new(move |options| options.settings_store = adjusted));
    (TestServer::start(setup).await, store)
}

#[tokio::test]
async fn a_save_that_hangs_delays_neither_the_tick_nor_another_persons_stop() {
    let (server, store) = with_hanging_store(Setup::new()).await;
    let mut cookies = Vec::new();
    for user in ["alice", "bob"] {
        let (cookie, _) = server.create_session(user, &["team-a"]).await;
        assert_eq!(
            server.call(&cookie, TAB, "catalog_list", "").await.status,
            200
        );
        cookies.push(cookie);
    }
    let state = server.server.state().clone();
    let tick = || tokio::time::timeout(Duration::from_secs(2), run_maintenance_once(&state));
    tick().await.expect("the first tick");
    server.clock.advance(TimeDelta::minutes(5));
    tick().await.expect("the tick waits for no save");
    wait_until(|| store.saves.load(Ordering::SeqCst) == 2).await;
    tick().await.expect("the next tick runs too");
}

#[tokio::test]
async fn a_save_that_hangs_is_given_up_so_the_person_gets_a_core_again() {
    let mut setup = Setup::new();
    setup.timings.settings_save_timeout = Duration::from_millis(200);
    let (server, store) = with_hanging_store(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let state = server.server.state().clone();
    run_maintenance_once(&state).await;
    server.clock.advance(TimeDelta::minutes(5));
    run_maintenance_once(&state).await;
    wait_until(|| store.saves.load(Ordering::SeqCst) == 1).await;
    let call = server.call(&alice, TAB, "catalog_list", "");
    let answer = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("the request does not wait for the save for ever");
    assert_eq!(answer.status, 200);
    assert!(server.running_core("alice").is_some());
}

#[tokio::test]
async fn a_save_that_hangs_does_not_hold_up_the_next_session_end() {
    let (server, store) = with_hanging_store(Setup::new()).await;
    let mut records = Vec::new();
    for user in ["alice", "bob"] {
        let (cookie, record) = server.create_session(user, &["team-a"]).await;
        assert_eq!(
            server.call(&cookie, TAB, "catalog_list", "").await.status,
            200
        );
        records.push(record);
    }
    let state = server.server.state().clone();
    for record in &records {
        assert!(state
            .sessions
            .end(&record.hash, EndCause::SignOut, None)
            .await
            .expect("the store answers"));
    }
    wait_until(|| store.saves.load(Ordering::SeqCst) == 2).await;
}

fn alpha_setup(kube: &skopos_fakekube::FakeKube) -> Setup {
    let mut setup = Setup::new();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    setup
}

/// Connects alpha and opens a watch on `tab`'s `channel`; returns once its snapshot arrived.
async fn watch_pods(
    server: &TestServer,
    cookie: &str,
    tab: &str,
    channel: u32,
) -> crate::support::Socket {
    let mut socket = server.connect(cookie, tab).await;
    let connected = server
        .call(cookie, tab, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        connected.json()["ok"]["status"],
        json!("connected"),
        "{}",
        connected.body
    );
    let body = pods_subscribe_body("alpha", channel);
    let subscribed = server.call(cookie, tab, "resources_subscribe", &body).await;
    assert!(subscribed.json()["ok"].is_string(), "{}", subscribed.body);
    next_channel_event(&mut socket, channel, "snapshot").await;
    socket
}

#[tokio::test]
async fn every_way_a_session_ends_stops_its_streams_and_the_last_one_the_core() {
    let kube = fake().await;
    let server = TestServer::start(alpha_setup(&kube)).await;
    let causes = [
        EndCause::SignOut,
        EndCause::BackchannelLogout,
        EndCause::RefreshRefused,
        EndCause::RefreshFailed,
        EndCause::IdleLimit,
        EndCause::AbsoluteLimit,
        EndCause::RecordDeleted,
        EndCause::LeftSignInGroups,
        EndCause::SessionLimit,
    ];
    for cause in causes {
        let (alice, record) = server.create_session("alice", &["team-a"]).await;
        let _socket = watch_pods(&server, &alice, TAB, 7).await;
        let person = server.person("alice").expect("a person");
        assert_eq!(person.stream_count(), 1, "{}", cause.as_str());
        if cause == EndCause::RecordDeleted {
            assert!(server.store.remove_externally(&record.hash));
        } else {
            let ended = server
                .server
                .state()
                .sessions
                .end(&record.hash, cause, None)
                .await
                .expect("the store answers");
            assert!(ended, "{}", cause.as_str());
        }
        wait_until(|| person.stream_count() == 0).await;
        wait_until(|| person.is_retired()).await;
        assert!(person.running_core().is_none(), "{}", cause.as_str());
        assert!(server.running_core("alice").is_none(), "{}", cause.as_str());
    }
}

#[tokio::test]
async fn a_session_that_ends_leaves_the_persons_other_sessions_running() {
    let kube = fake().await;
    let server = TestServer::start(alpha_setup(&kube)).await;
    let (first, record) = server.create_session("alice", &["team-a"]).await;
    let (second, _) = server.create_session("alice", &["team-a"]).await;
    let _one = watch_pods(&server, &first, TAB, 1).await;
    let _two = watch_pods(&server, &second, TAB, 2).await;
    let person = server.person("alice").expect("a person");
    assert_eq!(person.stream_count(), 2);
    server
        .server
        .state()
        .sessions
        .end(&record.hash, EndCause::SignOut, None)
        .await
        .expect("the store answers");
    wait_until(|| person.stream_count() == 1).await;
    assert!(!person.is_retired());
    assert!(
        server.running_core("alice").is_some(),
        "the other session keeps the core"
    );
}

#[tokio::test]
async fn a_change_that_arrives_after_its_sessions_end_does_not_bring_it_back() {
    let server = TestServer::start(Setup::new()).await;
    let (first, record) = server.create_session("alice", &["team-a"]).await;
    let (second, last) = server.create_session("alice", &["team-a"]).await;
    for cookie in [&first, &second] {
        assert_eq!(
            server.call(cookie, TAB, "catalog_list", "").await.status,
            200
        );
    }
    let person = server.person("alice").expect("a person");
    assert_eq!(person.sessions().len(), 2);
    let state = server.server.state().clone();
    assert!(state
        .sessions
        .end(&record.hash, EndCause::BackchannelLogout, None)
        .await
        .expect("the store answers"));
    wait_until(|| !person.sessions().contains(&record.hash)).await;
    assert!(!person.is_retired(), "the second session keeps the person");
    let late = SessionChanged {
        hash: record.hash.clone(),
        issuer: record.issuer.clone(),
        user_name: record.user_name.clone(),
        groups: record.groups.clone(),
    };
    state.users.session_changed(&late, &state.sessions).await;
    assert!(
        !person.sessions().contains(&record.hash),
        "an ended session stays ended"
    );
    assert!(state
        .sessions
        .end(&last.hash, EndCause::SignOut, None)
        .await
        .expect("the store answers"));
    wait_until(|| person.is_retired()).await;
    assert!(server.running_core("alice").is_none());
    assert!(server.person("alice").is_none(), "the person is forgotten");
}

#[tokio::test]
async fn stopping_the_server_saves_every_persons_settings() {
    let server = TestServer::start(Setup::new()).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let hash = server.person_hash("alice");
    let config = server.users_root.join(hash.as_str()).join("config");
    std::fs::write(config.join("probe.json"), b"{\"probe\":3}").expect("written");
    let TestServer {
        server: running,
        settings,
        ..
    } = server;
    running.shutdown().await.expect("the server stops");
    let saved = settings.get(&hash).expect("saved");
    assert_eq!(
        saved.0.get("probe.json").map(Vec::as_slice),
        Some(&b"{\"probe\":3}"[..])
    );
}

/// Sends when it is dropped, as a task's future is when the task is aborted.
struct DropSignal(Option<oneshot::Sender<()>>);

impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(signal) = self.0.take() {
            let _ = signal.send(());
        }
    }
}

#[tokio::test]
async fn a_late_job_gets_the_servers_users_and_stops_with_the_server() {
    let background = BackgroundTasks::new();
    let (users_tx, users_rx) = oneshot::channel::<Arc<Users>>();
    let (dropped_tx, dropped_rx) = oneshot::channel::<()>();
    background.spawn_late(move |parts: LateParts| async move {
        let _signal = DropSignal(Some(dropped_tx));
        let _ = users_tx.send(Arc::clone(&parts.users));
        std::future::pending::<()>().await;
    });
    let registered = background.clone();
    let mut setup = Setup::new();
    setup.adjust = Some(Box::new(move |options| options.background = registered));
    let server = TestServer::start(setup).await;
    let users = tokio::time::timeout(Duration::from_secs(5), users_rx)
        .await
        .expect("the job started with the server")
        .expect("the job sent its users");
    assert!(
        Arc::ptr_eq(&users, &server.server.state().users),
        "the state's own Users"
    );
    drop(users);

    let (later_tx, later_rx) = oneshot::channel::<()>();
    background.spawn_late(move |_parts: LateParts| async move {
        let _ = later_tx.send(());
    });
    tokio::time::timeout(Duration::from_secs(5), later_rx)
        .await
        .expect("a job registered after the start runs at once")
        .expect("it ran");

    let TestServer {
        server: running, ..
    } = server;
    running.shutdown().await.expect("the server stops");
    let aborted = tokio::time::timeout(Duration::from_secs(5), dropped_rx).await;
    assert!(
        matches!(aborted, Ok(Ok(()))),
        "the job was aborted at the stop"
    );

    let (after_tx, after_rx) = oneshot::channel::<()>();
    background.spawn_late(move |_parts: LateParts| async move {
        let _ = after_tx.send(());
    });
    assert!(
        after_rx.await.is_err(),
        "a job registered after the stop never runs"
    );
}

/// One save asked of a store's own writer task.
type SaveRequest = (PersonHash, SettingsFiles, oneshot::Sender<()>);

/// Saves through a task of the production parts, as a store that writes on a task of its own
/// does.
struct RelayStore {
    requests: mpsc::UnboundedSender<SaveRequest>,
}

impl SettingsStore for RelayStore {
    fn restore<'a>(
        &'a self,
        _person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async { Ok(SettingsFiles::default()) })
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        Box::pin(async move {
            let gone = || SettingsError::Unavailable("the writer task is gone".to_string());
            let (done, answer) = oneshot::channel();
            self.requests
                .send((person.clone(), files, done))
                .map_err(|_| gone())?;
            answer.await.map_err(|_| gone())
        })
    }
}

#[tokio::test]
async fn a_store_whose_saves_run_on_a_background_task_still_saves_at_shutdown() {
    let saved = Arc::new(MemorySettingsStore::new());
    let (requests, mut incoming) = mpsc::unbounded_channel::<SaveRequest>();
    let background = BackgroundTasks::new();
    let writer = Arc::clone(&saved);
    background.spawn(async move {
        while let Some((person, files, done)) = incoming.recv().await {
            writer.insert(&person, files);
            let _ = done.send(());
        }
    });
    let store = Arc::new(RelayStore { requests });
    let mut setup = Setup::new();
    setup.adjust = Some(Box::new(move |options| {
        options.background = background;
        options.settings_store = store;
    }));
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let hash = server.person_hash("alice");
    let config = server.users_root.join(hash.as_str()).join("config");
    std::fs::write(config.join("probe.json"), b"{\"probe\":4}").expect("written");
    let TestServer {
        server: running, ..
    } = server;
    running.shutdown().await.expect("the server stops");
    let files = saved.get(&hash).expect("saved through the writer task");
    assert_eq!(
        files.0.get("probe.json").map(Vec::as_slice),
        Some(&b"{\"probe\":4}"[..])
    );
}

/// Each save waits until another save waits too: only saves that run at the same time end.
struct BarrierStore {
    barrier: Barrier,
    saved: MemorySettingsStore,
}

impl SettingsStore for BarrierStore {
    fn restore<'a>(
        &'a self,
        _person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async { Ok(SettingsFiles::default()) })
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        Box::pin(async move {
            self.barrier.wait().await;
            self.saved.insert(person, files);
            Ok(())
        })
    }
}

#[tokio::test]
async fn the_people_are_stopped_at_the_same_time() {
    let store = Arc::new(BarrierStore {
        barrier: Barrier::new(2),
        saved: MemorySettingsStore::new(),
    });
    let adjusted = Arc::clone(&store);
    let mut setup = Setup::new();
    setup.adjust = Some(Box::new(move |options| options.settings_store = adjusted));
    let server = TestServer::start(setup).await;
    for user in ["alice", "bob"] {
        let (cookie, _) = server.create_session(user, &["team-a"]).await;
        assert_eq!(
            server.call(&cookie, TAB, "catalog_list", "").await.status,
            200
        );
    }
    let people = [server.person_hash("alice"), server.person_hash("bob")];
    let TestServer {
        server: running, ..
    } = server;
    running.shutdown().await.expect("the server stops");
    for person in &people {
        assert!(
            store.saved.get(person).is_some(),
            "both saves ran at the same time"
        );
    }
}

/// Saves every person but the one in `hangs`, whose saves never end.
struct OneHangs {
    hangs: Mutex<Option<PersonHash>>,
    saved: MemorySettingsStore,
}

impl SettingsStore for OneHangs {
    fn restore<'a>(
        &'a self,
        _person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async { Ok(SettingsFiles::default()) })
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        let hangs = self.hangs.lock().expect("the hanging person").as_ref() == Some(person);
        if hangs {
            return Box::pin(std::future::pending());
        }
        Box::pin(async move {
            self.saved.insert(person, files);
            Ok(())
        })
    }
}

#[tokio::test]
async fn a_save_that_never_ends_does_not_hold_up_another_persons_save() {
    let store = Arc::new(OneHangs {
        hangs: Mutex::new(None),
        saved: MemorySettingsStore::new(),
    });
    let adjusted = Arc::clone(&store);
    let mut setup = Setup::new();
    setup.adjust = Some(Box::new(move |options| options.settings_store = adjusted));
    let server = TestServer::start(setup).await;
    for user in ["alice", "bob"] {
        let (cookie, _) = server.create_session(user, &["team-a"]).await;
        assert_eq!(
            server.call(&cookie, TAB, "catalog_list", "").await.status,
            200
        );
    }
    *store.hangs.lock().expect("the hanging person") = Some(server.person_hash("alice"));
    let bob = server.person_hash("bob");
    let TestServer {
        server: running, ..
    } = server;
    let stopping = tokio::spawn(running.shutdown());
    wait_until(|| store.saved.get(&bob).is_some()).await;
    stopping.abort();
}
