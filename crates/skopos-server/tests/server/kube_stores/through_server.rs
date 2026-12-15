//! Both stores behind a running server. Clocks: the server's `ManualClock` for the timed save;
//! the socket's close is read with `support::close_code` (5 s), for what the fake and the watch
//! do at once. The session test greps the cookie value and the tokens of
//! `support::new_session`; the server's own lines may name a session hash, so it does not grep
//! for that.

use std::path::PathBuf;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::TimeDelta;
use serde_json::json;
use skopos_server::sessions::production::record::{secret_name, RECORD_KEY};
use skopos_server::users::production::configmap::config_map_name;

use super::fixture::{fixture, Fixture, NAMESPACE};
use super::logs::{assert_holds_none, capture};
use crate::support::{close_code, wait_until, Setup, TestServer};

const TAB: &str = "tab-0001";
const PROBE: &str = "{\"probe\":1}";

async fn with_settings_of(fixture: &Fixture) -> TestServer {
    let mut setup = Setup::new();
    let store = Arc::new(fixture.settings());
    setup.adjust = Some(Box::new(move |options| options.settings_store = store));
    TestServer::start(setup).await
}

fn config_of(server: &TestServer, user: &str) -> PathBuf {
    server
        .users_root
        .join(server.person_hash(user).as_str())
        .join("config")
}

/// One pass of the timed save after `seconds` more on the server's clock.
async fn pass_after(server: &TestServer, seconds: i64) {
    server.clock.advance(TimeDelta::seconds(seconds));
    server.server.state().users.save_changed_settings().await;
}

#[tokio::test]
async fn deleting_a_session_secret_closes_its_sockets_and_ends_the_session() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let (sessions, _watch) = fixture.watched_sessions().await;
    let mut setup = Setup::new();
    let store = Arc::clone(&sessions);
    setup.adjust = Some(Box::new(move |options| options.session_store = store));
    let server = TestServer::start(setup).await;
    let (cookie, record) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    let name = secret_name(&record.hash).expect("a valid name");
    let secret = fixture
        .secrets()
        .get(&name)
        .await
        .expect("the session's Secret");
    let data = secret.data.unwrap_or_default();
    let encoded = STANDARD.encode(&data[RECORD_KEY].0);
    fixture.fake.delete("secrets", Some(NAMESPACE), &name);
    assert_eq!(close_code(&mut socket).await, 4401);
    // The maintenance tick also closes a tab whose record is gone; only the watch's report,
    // through the forwarder, writes the end with cause `record_deleted`.
    wait_until(|| {
        server
            .audit
            .events()
            .iter()
            .any(|event| event["cause"] == json!("record_deleted"))
    })
    .await;
    assert_eq!(server.api_session(&cookie).await.status, 401);
    let (_, value) = cookie.split_once('=').expect("a cookie pair");
    assert_holds_none(
        &logs.text(),
        &[value, "refresh-token-value", "id-token-value", &encoded],
    );
}

#[tokio::test]
async fn settings_saved_by_the_timed_save_come_back_on_another_server() {
    let fixture = fixture().await;
    let first = with_settings_of(&fixture).await;
    let (alice, _) = first.create_session("alice", &["team-a"]).await;
    assert_eq!(
        first.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    std::fs::write(config_of(&first, "alice").join("probe.json"), PROBE).expect("a change");
    for _ in 0..2 {
        pass_after(&first, 0).await;
        pass_after(&first, 5).await;
    }
    let name = config_map_name(&first.person_hash("alice"));
    let map = fixture
        .config_maps()
        .get(&name)
        .await
        .expect("the ConfigMap");
    let data = map.data.unwrap_or_default();
    assert_eq!(data.get("probe.json").map(String::as_str), Some(PROBE));

    let second = with_settings_of(&fixture).await;
    let (alice, _) = second.create_session("alice", &["team-a"]).await;
    assert_eq!(
        second.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let restored =
        std::fs::read(config_of(&second, "alice").join("probe.json")).expect("the restored file");
    assert_eq!(restored, PROBE.as_bytes());
}
