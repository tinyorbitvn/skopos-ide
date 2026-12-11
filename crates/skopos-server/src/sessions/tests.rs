use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;

use super::memory::MemorySessionStore;
use super::*;
use crate::audit::{Audit, MemorySink};
use crate::client::ClientInfo;
use crate::clock::ManualClock;
use crate::secret::SecretString;

const ISSUER: &str = "https://issuer.test";

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_796_979_600, 0).expect("2026-12-11T09:00:00Z")
}

struct Setup {
    sessions: Arc<Sessions>,
    clock: Arc<ManualClock>,
    sink: Arc<MemorySink>,
    store: Arc<MemorySessionStore>,
}

fn setup(per_user: usize) -> Setup {
    let clock = Arc::new(ManualClock::new(start()));
    let sink = Arc::new(MemorySink::new());
    let store = Arc::new(MemorySessionStore::new());
    let audit = Audit::new(sink.clone(), clock.clone(), Some("replica-1".to_string()));
    let limits = SessionLimits {
        idle: TimeDelta::minutes(30),
        absolute: TimeDelta::hours(10),
        per_user,
    };
    let sessions = Arc::new(Sessions::new(store.clone(), clock.clone(), audit, limits));
    Setup {
        sessions,
        clock,
        sink,
        store,
    }
}

fn new_session(subject: &str, sid: &str) -> NewSession {
    NewSession {
        issuer: ISSUER.to_string(),
        subject: subject.to_string(),
        user_name: format!("user-{subject}"),
        groups: vec!["team-a".to_string()],
        admin: false,
        sid: Some(sid.to_string()),
        refresh_token: Some(SecretString::new("refresh-secret")),
        id_token: SecretString::new("id-token-secret"),
        access_expires_at: start() + TimeDelta::hours(24),
        refresh_at: None,
    }
}

#[tokio::test]
async fn a_new_session_has_both_limits_from_its_start() {
    let s = setup(10);
    let (id, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    assert_eq!(record.hash, id.session_hash());
    assert_eq!(id.as_str().len(), 43);
    assert_eq!(record.created_at, start());
    assert_eq!(record.ends_at, start() + TimeDelta::hours(10));
    assert_eq!(
        s.sessions.idle_ends_at(&record),
        start() + TimeDelta::minutes(30)
    );
    assert_eq!(s.sessions.current(&id).await.expect("lookup"), Some(record));
}

#[tokio::test]
async fn idle_sessions_end_and_are_announced() {
    let s = setup(10);
    let mut ended = s.sessions.subscribe_ended();
    let (id, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::minutes(30));
    assert_eq!(s.sessions.current(&id).await.expect("lookup"), None);
    let event = ended.try_recv().expect("announced");
    assert_eq!(
        event,
        SessionEnded {
            hash: record.hash.clone(),
            cause: EndCause::IdleLimit
        }
    );
    let last = s.sink.events().pop().expect("audit line");
    assert_eq!(last["event"], json!("session_end"));
    assert_eq!(last["cause"], json!("idle_limit"));
    assert_eq!(last["session"], json!(record.hash.as_str()));
    assert_eq!(last["replica"], json!("replica-1"));
    assert!(s.store.list().await.expect("list").is_empty());
}

#[tokio::test]
async fn activity_keeps_a_session_and_is_written_at_most_once_a_minute() {
    let s = setup(10);
    let (id, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::seconds(30));
    s.sessions.touch(&record).await.expect("touch");
    let stored = s
        .store
        .get(record.hash.clone())
        .await
        .expect("get")
        .expect("record");
    assert_eq!(
        stored.last_active_at,
        start(),
        "under a minute: memory only"
    );
    assert_eq!(
        s.sessions.idle_ends_at(&stored),
        start() + TimeDelta::seconds(30) + TimeDelta::minutes(30)
    );
    s.clock.advance(TimeDelta::seconds(31));
    s.sessions.touch(&stored).await.expect("touch");
    let stored = s
        .store
        .get(record.hash.clone())
        .await
        .expect("get")
        .expect("record");
    assert_eq!(stored.last_active_at, start() + TimeDelta::seconds(61));
    s.clock.advance(TimeDelta::minutes(29));
    assert!(s.sessions.current(&id).await.expect("lookup").is_some());
}

#[tokio::test]
async fn the_absolute_limit_ends_a_busy_session() {
    let s = setup(10);
    let (id, _) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    for _ in 0..30 {
        s.clock.advance(TimeDelta::minutes(20));
        if let Some(record) = s.sessions.current(&id).await.expect("lookup") {
            s.sessions.touch(&record).await.expect("touch");
        }
    }
    assert_eq!(s.sessions.current(&id).await.expect("lookup"), None);
    let last = s.sink.events().pop().expect("audit line");
    assert_eq!(last["cause"], json!("absolute_limit"));
}

#[tokio::test]
async fn sessions_past_the_per_user_limit_end_the_oldest() {
    let s = setup(2);
    let (first, _) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::seconds(1));
    let (second, _) = s
        .sessions
        .create(new_session("alice", "sid-2"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::seconds(1));
    let (other, _) = s
        .sessions
        .create(new_session("bob", "sid-3"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::seconds(1));
    let (third, _) = s
        .sessions
        .create(new_session("alice", "sid-4"))
        .await
        .expect("create");
    assert_eq!(s.sessions.current(&first).await.expect("lookup"), None);
    assert!(s.sessions.current(&second).await.expect("lookup").is_some());
    assert!(s.sessions.current(&third).await.expect("lookup").is_some());
    assert!(s.sessions.current(&other).await.expect("lookup").is_some());
    assert!(s
        .sink
        .events()
        .iter()
        .any(|event| event["cause"] == json!("session_limit")));
}

#[tokio::test]
async fn logout_ends_sessions_by_sid_or_by_subject() {
    let s = setup(10);
    let (alice_one, _) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    let (alice_two, _) = s
        .sessions
        .create(new_session("alice", "sid-2"))
        .await
        .expect("create");
    let (bob, _) = s
        .sessions
        .create(new_session("bob", "sid-3"))
        .await
        .expect("create");
    let ended = s
        .sessions
        .end_for_logout(ISSUER, None, Some("sid-1"))
        .await
        .expect("logout");
    assert_eq!(ended, 1);
    assert_eq!(s.sessions.current(&alice_one).await.expect("lookup"), None);
    assert!(s
        .sessions
        .current(&alice_two)
        .await
        .expect("lookup")
        .is_some());
    let ended = s
        .sessions
        .end_for_logout(ISSUER, Some("alice"), None)
        .await
        .expect("logout");
    assert_eq!(ended, 1);
    assert_eq!(s.sessions.current(&alice_two).await.expect("lookup"), None);
    let ended = s
        .sessions
        .end_for_logout("https://other.test", Some("bob"), None)
        .await
        .expect("logout");
    assert_eq!(ended, 0);
    assert!(s.sessions.current(&bob).await.expect("lookup").is_some());
    let last = s.sink.events().pop().expect("audit line");
    assert_eq!(last["cause"], json!("backchannel_logout"));
}

#[tokio::test]
async fn sweep_ends_only_sessions_past_a_limit() {
    let s = setup(10);
    let (quiet, _) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    let (busy, busy_record) = s
        .sessions
        .create(new_session("bob", "sid-2"))
        .await
        .expect("create");
    s.clock.advance(TimeDelta::minutes(20));
    s.sessions.touch(&busy_record).await.expect("touch");
    s.clock.advance(TimeDelta::minutes(11));
    assert_eq!(s.sessions.sweep().await.expect("sweep"), 1);
    assert_eq!(
        s.sessions.get(&quiet.session_hash()).await.expect("get"),
        None
    );
    assert!(s
        .sessions
        .get(&busy.session_hash())
        .await
        .expect("get")
        .is_some());
}

#[tokio::test]
async fn a_session_without_refresh_token_ends_with_its_access_token() {
    let s = setup(10);
    let mut session = new_session("alice", "sid-1");
    session.refresh_token = None;
    session.access_expires_at = start() + TimeDelta::minutes(5);
    let (id, _) = s.sessions.create(session).await.expect("create");
    s.clock.advance(TimeDelta::minutes(5));
    assert_eq!(s.sessions.current(&id).await.expect("lookup"), None);
    let last = s.sink.events().pop().expect("audit line");
    assert_eq!(last["cause"], json!("refresh_failed"));
}

#[tokio::test]
async fn a_record_removed_elsewhere_is_announced() {
    let s = setup(10);
    let mut ended = s.sessions.subscribe_ended();
    let forwarder = s.sessions.spawn_removed_forwarder();
    let (_, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    assert!(s.store.remove_externally(&record.hash));
    let event = tokio::time::timeout(Duration::from_secs(5), ended.recv())
        .await
        .expect("in time")
        .expect("event");
    assert_eq!(
        event,
        SessionEnded {
            hash: record.hash.clone(),
            cause: EndCause::RecordDeleted
        }
    );
    forwarder.abort();
}

#[tokio::test]
async fn audit_lines_hold_no_secret() {
    let s = setup(10);
    let (id, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    let client = ClientInfo {
        address: Some("10.0.0.7".to_string()),
        forwarded_for: Some("203.0.113.9".to_string()),
    };
    assert!(s
        .sessions
        .end(&record.hash, EndCause::SignOut, Some(&client))
        .await
        .expect("end"));
    let lines = s.sink.lines();
    let last: serde_json::Value =
        serde_json::from_str(lines.last().expect("line")).expect("JSON line");
    assert_eq!(last["event"], json!("sign_out"));
    assert_eq!(last["cause"], json!("sign_out"));
    assert_eq!(last["user"], json!("user-alice"));
    assert_eq!(last["client"], json!("10.0.0.7"));
    assert_eq!(last["forwardedFor"], json!("203.0.113.9"));
    assert_eq!(last["time"], json!("2026-12-11T09:00:00.000Z"));
    for line in &lines {
        assert!(!line.contains(id.as_str()), "{line}");
        assert!(!line.contains("refresh-secret"), "{line}");
        assert!(!line.contains("id-token-secret"), "{line}");
    }
    assert_eq!(format!("{id:?}"), "SessionId([redacted])");
}
