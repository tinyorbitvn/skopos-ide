use std::time::Duration;

use chrono::TimeDelta;
use serde_json::json;
use skopos_server::sessions::SessionStore;

use crate::support::{new_session, Setup, TestServer};

#[tokio::test]
async fn health_answers_and_readiness_waits_for_discovery() {
    let server = TestServer::start(Setup::new()).await;
    let health = server.get("/healthz").await;
    assert_eq!((health.status, health.body.as_str()), (200, "ok"));
    let ready = server.get("/readyz").await;
    assert_eq!(ready.status, 503);
    assert!(server.audit.lines().is_empty());
}

#[tokio::test]
async fn the_maintenance_tick_ends_sessions_past_their_limit() {
    let server = TestServer::start(Setup::new()).await;
    let (_, record) = server
        .server
        .state()
        .sessions
        .create(new_session("alice", &["team-a"]))
        .await
        .expect("create");
    server.clock.advance(TimeDelta::minutes(31));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server
        .store
        .list()
        .await
        .expect("list")
        .iter()
        .any(|stored| stored.hash == record.hash)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session did not end"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let last = server.audit.events().pop().expect("audit line");
    assert_eq!(last["event"], json!("session_end"));
    assert_eq!(last["cause"], json!("idle_limit"));
}
