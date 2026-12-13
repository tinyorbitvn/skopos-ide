use std::time::Duration;

use chrono::TimeDelta;
use serde_json::json;
use skopos_fakeoidc::{FakeOidc, FakePerson};
use skopos_server::options::ServerOptions;
use skopos_server::readiness::{Readiness, GATE_REGISTRY};
use skopos_server::sessions::SessionStore;

use crate::support::{new_session, wait_until, Setup, TestServer};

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

#[tokio::test]
async fn readiness_waits_for_every_gate() {
    let fake = FakeOidc::start(FakePerson::new("alice", &["team-a"]))
        .await
        .expect("the fake provider starts");
    let readiness = Readiness::new();
    let gate = readiness.gate(GATE_REGISTRY);
    let mut setup = Setup::new();
    setup.issuer = fake.issuer();
    setup.adjust = Some(Box::new(move |options: &mut ServerOptions| {
        options.readiness = readiness;
    }));
    let server = TestServer::start(setup).await;
    let state = server.server.state().clone();
    wait_until(|| state.provider.get().is_some()).await;
    assert_eq!(
        server.get("/readyz").await.status,
        503,
        "the registry gate is pending"
    );
    gate.set_ready();
    assert_eq!(server.get("/readyz").await.status, 200);
    gate.set_pending();
    assert_eq!(server.get("/readyz").await.status, 503);
}
