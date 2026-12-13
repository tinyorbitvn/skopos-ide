use chrono::TimeDelta;
use skopos_server::maintenance::run_maintenance_once;
use skopos_server::transport::tabs::window_label;
use skopos_server::users::settings::SettingsFiles;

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
    let stored = server.settings.get(&hash).expect("saved");
    assert_eq!(
        stored.0.get("probe.json").map(Vec::as_slice),
        Some(&b"{\"probe\":2}"[..])
    );
}
