use std::time::Duration;

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_fakeoidc::{FakePerson, RefreshBehavior};
use skopos_server::sessions::{SessionRecord, SessionStore};

use crate::support::{start_time, wait_until, with_provider, Setup, TestServer};

fn alice(groups: &[&str]) -> FakePerson {
    FakePerson::new("alice", groups)
}

async fn stored(server: &TestServer) -> Option<SessionRecord> {
    server.store.list().await.expect("list").into_iter().next()
}

/// Waits up to 5 s for the stored session to satisfy `check`.
async fn wait_for_record(
    server: &TestServer,
    check: impl Fn(&SessionRecord) -> bool,
) -> SessionRecord {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(record) = stored(server).await {
            if check(&record) {
                return record;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session did not change within 5 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits up to 5 s for the session to end; returns its `session_end` audit line.
async fn wait_for_end(server: &TestServer) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while stored(server).await.is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session did not end within 5 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server
        .audit
        .events()
        .into_iter()
        .find(|event| event["event"] == json!("session_end"))
        .expect("a session_end line")
}

#[tokio::test]
async fn refresh_rotates_tokens_and_rereads_groups() {
    let mut setup = Setup::new();
    setup.admin_groups = vec!["team-b".to_string()];
    let (fake, server) = with_provider(setup, alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    let first = stored(&server).await.expect("a session");
    assert_eq!(
        first.access_expires_at,
        start_time() + TimeDelta::seconds(300)
    );
    assert_eq!(
        first.refresh_at,
        Some(start_time() + TimeDelta::seconds(200))
    );
    assert!(!first.admin);

    fake.set_person(alice(&["team-a", "team-b"]));
    server.clock.advance(TimeDelta::seconds(201));
    let refreshed = wait_for_record(&server, |record| record.groups.len() == 2).await;
    assert_eq!(
        refreshed.groups,
        vec!["team-a".to_string(), "team-b".to_string()]
    );
    assert!(refreshed.admin);
    assert_ne!(refreshed.refresh_token, first.refresh_token);
    assert_ne!(refreshed.id_token, first.id_token);
    assert_eq!(
        refreshed.access_expires_at,
        start_time() + TimeDelta::seconds(501)
    );
    assert_eq!(
        refreshed.refresh_at,
        Some(start_time() + TimeDelta::seconds(401))
    );
    assert_eq!(refreshed.refresh_failures, 0);
    assert_eq!(fake.refresh_requests(), 1);

    fake.set_id_token_on_refresh(false);
    fake.set_person(alice(&["team-a"]));
    server.clock.advance(TimeDelta::seconds(201));
    let reread = wait_for_record(&server, |record| record.groups.len() == 1).await;
    assert_eq!(reread.groups, vec!["team-a".to_string()]);
    assert!(!reread.admin);
    assert_eq!(
        reread.id_token, refreshed.id_token,
        "without a new ID token the old one stays"
    );
    assert_eq!(reread.user_name, "alice");
    let info = server.api_session(&cookie).await.json();
    assert_eq!(info["ok"]["user"]["groups"], json!(["team-a"]));
}

#[tokio::test]
async fn a_refused_refresh_ends_the_session() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    fake.set_refresh_behavior(RefreshBehavior::Refuse);
    server.clock.advance(TimeDelta::seconds(201));
    let ended = wait_for_end(&server).await;
    assert_eq!(ended["cause"], json!("refresh_refused"));
    assert_eq!(fake.refresh_requests(), 1);
    assert_eq!(server.api_session(&cookie).await.status, 401);
}

#[tokio::test]
async fn network_failures_retry_with_backoff_until_the_token_expires() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    fake.set_refresh_behavior(RefreshBehavior::Drop);
    server.clock.advance(TimeDelta::seconds(201));
    let once = wait_for_record(&server, |record| record.refresh_failures == 1).await;
    assert_eq!(
        once.refresh_at,
        Some(start_time() + TimeDelta::seconds(206))
    );
    assert_eq!(
        server.api_session(&cookie).await.status,
        200,
        "the session stays while retrying"
    );

    server.clock.advance(TimeDelta::seconds(5));
    let twice = wait_for_record(&server, |record| record.refresh_failures == 2).await;
    assert_eq!(
        twice.refresh_at,
        Some(start_time() + TimeDelta::seconds(216))
    );
    assert_eq!(fake.refresh_requests(), 2);

    server.clock.advance(TimeDelta::seconds(100));
    let ended = wait_for_end(&server).await;
    assert_eq!(ended["cause"], json!("refresh_failed"));
    assert_eq!(fake.refresh_requests(), 3);
}

#[tokio::test]
async fn one_refresh_runs_at_a_time() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let _cookie = server.sign_in().await;
    fake.set_refresh_behavior(RefreshBehavior::Hang);
    server.clock.advance(TimeDelta::seconds(201));
    wait_until(|| fake.refresh_requests() == 1).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        fake.refresh_requests(),
        1,
        "ticks during a refresh start no second one"
    );
    let failed = wait_for_record(&server, |record| record.refresh_failures == 1).await;
    assert_eq!(
        failed.refresh_at,
        Some(start_time() + TimeDelta::seconds(206))
    );
}

#[tokio::test]
async fn leaving_the_sign_in_groups_ends_the_session() {
    let mut setup = Setup::new();
    setup.sign_in_groups = vec!["team-a".to_string()];
    let (fake, server) = with_provider(setup, alice(&["team-a"])).await;
    let _cookie = server.sign_in().await;
    fake.set_person(alice(&["team-b"]));
    server.clock.advance(TimeDelta::seconds(201));
    let ended = wait_for_end(&server).await;
    assert_eq!(ended["cause"], json!("left_sign_in_groups"));
}

#[tokio::test]
async fn a_refresh_after_a_key_rotation_keeps_the_session() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    let first = stored(&server).await.expect("a session");
    let before = fake.jwks_requests();
    fake.rotate_key().expect("rotate");
    server.clock.advance(TimeDelta::seconds(201));
    let refreshed = wait_for_record(&server, |record| record.id_token != first.id_token).await;
    assert_eq!(refreshed.refresh_failures, 0);
    assert_eq!(fake.refresh_requests(), 1);
    assert_eq!(
        fake.jwks_requests(),
        before + 1,
        "the unknown key id read the keys once"
    );
    assert_eq!(server.api_session(&cookie).await.status, 200);
    assert!(server
        .audit
        .events()
        .iter()
        .all(|event| event["event"] != json!("session_end")));
}

fn no_session_end(server: &TestServer) -> bool {
    server
        .audit
        .events()
        .iter()
        .all(|event| event["event"] != json!("session_end"))
}

#[tokio::test]
async fn unreadable_claims_retry_with_the_rotated_token() {
    let mut setup = Setup::new();
    setup.sign_in_groups = vec!["team-a".to_string()];
    let (fake, server) = with_provider(setup, alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    let first = stored(&server).await.expect("a session");
    fake.set_id_token_on_refresh(false);
    fake.set_userinfo_fails(true);
    fake.set_person(alice(&["team-b"]));
    server.clock.advance(TimeDelta::seconds(201));
    let failed = wait_for_record(&server, |record| record.refresh_failures == 1).await;
    assert_eq!(
        failed.refresh_at,
        Some(start_time() + TimeDelta::seconds(206))
    );
    assert_eq!(
        failed.access_expires_at, first.access_expires_at,
        "no new expiry without the groups read again"
    );
    assert_eq!(failed.groups, first.groups);
    assert_ne!(
        failed.refresh_token, first.refresh_token,
        "the rotated refresh token is kept"
    );
    assert_eq!(server.api_session(&cookie).await.status, 200);

    fake.set_userinfo_fails(false);
    server.clock.advance(TimeDelta::seconds(5));
    let ended = wait_for_end(&server).await;
    assert_eq!(ended["cause"], json!("left_sign_in_groups"));
    assert_eq!(fake.refresh_requests(), 2);
}

#[tokio::test]
async fn unreadable_claims_end_the_session_at_the_access_expiry() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let _cookie = server.sign_in().await;
    fake.set_id_token_on_refresh(false);
    fake.set_userinfo_fails(true);
    server.clock.advance(TimeDelta::seconds(201));
    wait_for_record(&server, |record| record.refresh_failures == 1).await;
    server.clock.advance(TimeDelta::seconds(100));
    let ended = wait_for_end(&server).await;
    assert_eq!(ended["cause"], json!("refresh_failed"));
}

#[tokio::test]
async fn a_failed_key_reread_retries_the_refresh() {
    let (fake, server) = with_provider(Setup::new(), alice(&["team-a"])).await;
    let cookie = server.sign_in().await;
    let first = stored(&server).await.expect("a session");
    let before = fake.jwks_requests();
    fake.rotate_key().expect("rotate");
    fake.set_jwks_fails(true);
    server.clock.advance(TimeDelta::seconds(201));
    let failed = wait_for_record(&server, |record| record.refresh_failures == 1).await;
    assert_eq!(fake.jwks_requests(), before + 1);
    assert_eq!(failed.id_token, first.id_token);
    assert_eq!(failed.access_expires_at, first.access_expires_at);
    assert_ne!(
        failed.refresh_token, first.refresh_token,
        "the rotated refresh token is kept"
    );
    assert!(no_session_end(&server));
    assert_eq!(server.api_session(&cookie).await.status, 200);

    fake.set_jwks_fails(false);
    server.clock.advance(TimeDelta::seconds(61));
    let refreshed = wait_for_record(&server, |record| record.id_token != first.id_token).await;
    assert_eq!(refreshed.refresh_failures, 0);
    assert_eq!(
        refreshed.access_expires_at,
        start_time() + TimeDelta::seconds(562)
    );
    assert_eq!(fake.refresh_requests(), 2);
    assert!(no_session_end(&server));
}
