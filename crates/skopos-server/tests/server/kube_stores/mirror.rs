//! The twelve tests of `src/sessions/tests.rs`, run through `Sessions` on the Secret store
//! and the fake in place of the memory store. Clock: the tests' `ManualClock` for every
//! session limit; only `a_record_removed_elsewhere_is_announced` waits in real time, for the
//! watch (10 s at most).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;
use serde_json::json;
use skopos_server::audit::{Audit, MemorySink};
use skopos_server::client::ClientInfo;
use skopos_server::clock::ManualClock;
use skopos_server::secret::SecretString;
use skopos_server::sessions::production::record::secret_name;
use skopos_server::sessions::production::secrets::SecretSessionStore;
use skopos_server::sessions::store::{SessionStore, StoreError};
use skopos_server::sessions::{
    EndCause, NewSession, SessionEnded, SessionHash, SessionLimits, SessionRecord, Sessions,
};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use super::fixture::{fixture, start, Fixture, ISSUER, NAMESPACE};

struct Mirror {
    sessions: Arc<Sessions>,
    clock: Arc<ManualClock>,
    sink: Arc<MemorySink>,
    store: Arc<SecretSessionStore>,
    fixture: Fixture,
    _watch: JoinHandle<()>,
}

fn limits(per_user: usize) -> SessionLimits {
    SessionLimits {
        idle: TimeDelta::minutes(30),
        absolute: TimeDelta::hours(10),
        per_user,
    }
}

async fn setup(per_user: usize) -> Mirror {
    let fixture = fixture().await;
    let (store, watch) = fixture.watched_sessions().await;
    let clock = Arc::new(ManualClock::new(start()));
    let sink = Arc::new(MemorySink::new());
    let audit = Audit::new(sink.clone(), clock.clone(), Some("replica-1".to_string()));
    let sessions = Arc::new(Sessions::new(
        store.clone(),
        clock.clone(),
        audit,
        limits(per_user),
    ));
    Mirror {
        sessions,
        clock,
        sink,
        store,
        fixture,
        _watch: watch,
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
    let s = setup(10).await;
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
    let s = setup(10).await;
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
    let s = setup(10).await;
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
async fn touches_holding_the_same_old_copy_write_once_a_minute() {
    let s = setup(10).await;
    let (_, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    // Two requests of one page load both got this copy from `current` after a quiet minute.
    s.clock.advance(TimeDelta::seconds(61));
    s.sessions.touch(&record).await.expect("first touch");
    s.clock.advance(TimeDelta::seconds(1));
    s.sessions.touch(&record).await.expect("second touch");
    let stored = s
        .store
        .get(record.hash.clone())
        .await
        .expect("get")
        .expect("record");
    assert_eq!(
        stored.last_active_at,
        start() + TimeDelta::seconds(61),
        "the second touch is inside the minute of the first write"
    );
    assert_eq!(
        s.sessions.idle_ends_at(&stored),
        start() + TimeDelta::seconds(62) + TimeDelta::minutes(30),
        "the second touch still counts in memory"
    );
}

/// Saves a refreshed record (rotated tokens) the moment `touch` reaches the store, the way a
/// refresh on another request can land between a read and a write.
struct RefreshDuringTouch {
    inner: Arc<SecretSessionStore>,
    armed: AtomicBool,
}

impl RefreshDuringTouch {
    async fn refresh_once(&self, hash: &SessionHash) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut record = self
            .inner
            .get(hash.clone())
            .await
            .expect("get")
            .expect("record");
        record.refresh_token = Some(SecretString::new("rotated-refresh"));
        record.id_token = SecretString::new("rotated-id-token");
        assert!(self.inner.update(record).await.expect("refresh save"));
    }
}

impl SessionStore for RefreshDuringTouch {
    fn insert(&self, record: SessionRecord) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.insert(record)
    }

    fn get(&self, hash: SessionHash) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        Box::pin(async move {
            let found = self.inner.get(hash.clone()).await?;
            self.refresh_once(&hash).await;
            Ok(found)
        })
    }

    fn update(&self, record: SessionRecord) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.update(record)
    }

    fn record_activity(
        &self,
        hash: SessionHash,
        at: DateTime<Utc>,
        min_gap: TimeDelta,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.refresh_once(&hash).await;
            self.inner.record_activity(hash, at, min_gap).await
        })
    }

    fn remove(
        &self,
        hash: SessionHash,
    ) -> BoxFuture<'_, Result<Option<SessionRecord>, StoreError>> {
        self.inner.remove(hash)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionRecord>, StoreError>> {
        self.inner.list()
    }

    fn removed_elsewhere(&self) -> broadcast::Receiver<SessionRecord> {
        self.inner.removed_elsewhere()
    }
}

#[tokio::test]
async fn activity_never_puts_back_tokens_a_refresh_replaced() {
    let fixture = fixture().await;
    let (inner, _watch) = fixture.watched_sessions().await;
    let clock = Arc::new(ManualClock::new(start()));
    let store = Arc::new(RefreshDuringTouch {
        inner,
        armed: AtomicBool::new(false),
    });
    let audit = Audit::new(Arc::new(MemorySink::new()), clock.clone(), None);
    let sessions = Sessions::new(store.clone(), clock.clone(), audit, limits(10));
    let (_, record) = sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    clock.advance(TimeDelta::seconds(61));
    store.armed.store(true, Ordering::SeqCst);
    sessions.touch(&record).await.expect("touch");
    assert!(
        !store.armed.load(Ordering::SeqCst),
        "the refresh landed during the touch"
    );
    let stored = store
        .inner
        .get(record.hash.clone())
        .await
        .expect("get")
        .expect("record");
    assert_eq!(
        stored.refresh_token.as_ref().map(SecretString::expose),
        Some("rotated-refresh")
    );
    assert_eq!(stored.id_token.expose(), "rotated-id-token");
    assert_eq!(stored.last_active_at, start() + TimeDelta::seconds(61));
}

#[tokio::test]
async fn the_absolute_limit_ends_a_busy_session() {
    let s = setup(10).await;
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
    let s = setup(2).await;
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
    let s = setup(10).await;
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
    let s = setup(10).await;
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
    let s = setup(10).await;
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
    let s = setup(10).await;
    let mut ended = s.sessions.subscribe_ended();
    let forwarder = s.sessions.spawn_removed_forwarder();
    let (_, record) = s
        .sessions
        .create(new_session("alice", "sid-1"))
        .await
        .expect("create");
    let name = secret_name(&record.hash).expect("a valid name");
    s.fixture.fake.delete("secrets", Some(NAMESPACE), &name);
    let event = tokio::time::timeout(Duration::from_secs(10), ended.recv())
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
    let s = setup(10).await;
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
