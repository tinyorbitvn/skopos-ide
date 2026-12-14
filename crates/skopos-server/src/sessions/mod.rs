//! Sessions (spec 5.5 and 5.7): records behind a `SessionStore`, the idle and absolute limits,
//! `sessionsPerUser`, every ending cause, and the broadcast that tells the WebSocket side.

pub mod memory;
pub mod production;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::audit::{Audit, AuditEvent, AuditEventKind};
use crate::client::ClientInfo;
use crate::clock::Clock;
use crate::secret::{random_token, sha256_hex, RandomError, SecretString};
pub use store::{SessionStore, StoreError};

/// Random bytes in a session id (43 base64url characters).
pub const SESSION_ID_BYTES: usize = 32;
/// Activity reaches the store at most once a minute.
pub const ACTIVITY_WRITE_SECONDS: i64 = 60;

/// The value of the session cookie. Only its hash is stored or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionId(String);

impl SessionId {
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self(random_token(SESSION_ID_BYTES)?))
    }

    /// A cookie value that has the shape of a session id.
    pub fn parse(value: &str) -> Option<Self> {
        let well_formed = value.len() == 43
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        well_formed.then(|| Self(value.to_string()))
    }

    /// The cookie value. Never log it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn session_hash(&self) -> SessionHash {
        SessionHash(sha256_hex(self.0.as_bytes()))
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionId([redacted])")
    }
}

/// Lower-case hex SHA-256 of a session id: the record's key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionHash(String);

impl SessionHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A stored session (spec 5.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub hash: SessionHash,
    pub issuer: String,
    pub subject: String,
    pub user_name: String,
    pub groups: Vec<String>,
    pub admin: bool,
    pub sid: Option<String>,
    pub refresh_token: Option<SecretString>,
    pub id_token: SecretString,
    pub created_at: DateTime<Utc>,
    pub last_active_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_at: Option<DateTime<Utc>>,
    pub refresh_failures: u32,
}

/// What sign-in knows when it creates a session.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub issuer: String,
    pub subject: String,
    pub user_name: String,
    pub groups: Vec<String>,
    pub admin: bool,
    pub sid: Option<String>,
    pub refresh_token: Option<SecretString>,
    pub id_token: SecretString,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_at: Option<DateTime<Utc>>,
}

/// Why a session ended (spec 5.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndCause {
    SignOut,
    BackchannelLogout,
    RefreshRefused,
    RefreshFailed,
    IdleLimit,
    AbsoluteLimit,
    RecordDeleted,
    LeftSignInGroups,
    SessionLimit,
}

impl EndCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignOut => "sign_out",
            Self::BackchannelLogout => "backchannel_logout",
            Self::RefreshRefused => "refresh_refused",
            Self::RefreshFailed => "refresh_failed",
            Self::IdleLimit => "idle_limit",
            Self::AbsoluteLimit => "absolute_limit",
            Self::RecordDeleted => "record_deleted",
            Self::LeftSignInGroups => "left_sign_in_groups",
            Self::SessionLimit => "session_limit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnded {
    pub hash: SessionHash,
    pub cause: EndCause,
}

/// A session that was created or refreshed, with its person's groups now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionChanged {
    pub hash: SessionHash,
    pub issuer: String,
    pub user_name: String,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    pub idle: TimeDelta,
    pub absolute: TimeDelta,
    pub per_user: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Random(#[from] RandomError),
}

pub struct Sessions {
    store: Arc<dyn SessionStore>,
    clock: Arc<dyn Clock>,
    audit: Audit,
    limits: SessionLimits,
    ended: broadcast::Sender<SessionEnded>,
    changed: broadcast::Sender<SessionChanged>,
    activity: Mutex<HashMap<SessionHash, DateTime<Utc>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sessions {
    pub fn new(
        store: Arc<dyn SessionStore>,
        clock: Arc<dyn Clock>,
        audit: Audit,
        limits: SessionLimits,
    ) -> Self {
        let (ended, _) = broadcast::channel(256);
        let (changed, _) = broadcast::channel(256);
        Self {
            store,
            clock,
            audit,
            limits,
            ended,
            changed,
            activity: Mutex::new(HashMap::new()),
        }
    }

    pub fn limits(&self) -> SessionLimits {
        self.limits
    }

    /// Every session that ends from now on, with its cause.
    pub fn subscribe_ended(&self) -> broadcast::Receiver<SessionEnded> {
        self.ended.subscribe()
    }

    /// Every session that is created or refreshed from now on.
    pub fn subscribe_changed(&self) -> broadcast::Receiver<SessionChanged> {
        self.changed.subscribe()
    }

    fn announce_changed(&self, record: &SessionRecord) {
        let _ = self.changed.send(SessionChanged {
            hash: record.hash.clone(),
            issuer: record.issuer.clone(),
            user_name: record.user_name.clone(),
            groups: record.groups.clone(),
        });
    }

    /// Creates a session. When the person already has `per_user` sessions, the oldest end
    /// (cause `session_limit`).
    pub async fn create(
        &self,
        new: NewSession,
    ) -> Result<(SessionId, SessionRecord), SessionError> {
        let id = SessionId::generate()?;
        let now = self.clock.now();
        let ends_at = now.checked_add_signed(self.limits.absolute).unwrap_or(now);
        let record = SessionRecord {
            hash: id.session_hash(),
            issuer: new.issuer,
            subject: new.subject,
            user_name: new.user_name,
            groups: new.groups,
            admin: new.admin,
            sid: new.sid,
            refresh_token: new.refresh_token,
            id_token: new.id_token,
            created_at: now,
            last_active_at: now,
            ends_at,
            access_expires_at: new.access_expires_at,
            refresh_at: new.refresh_at,
            refresh_failures: 0,
        };
        let mut same_person: Vec<SessionRecord> = self
            .store
            .list()
            .await?
            .into_iter()
            .filter(|other| other.issuer == record.issuer && other.subject == record.subject)
            .collect();
        same_person.sort_by_key(|other| other.created_at);
        let excess = (same_person.len() + 1).saturating_sub(self.limits.per_user.max(1));
        for old in same_person.into_iter().take(excess) {
            self.end(&old.hash, EndCause::SessionLimit, None).await?;
        }
        self.store.insert(record.clone()).await?;
        self.announce_changed(&record);
        Ok((id, record))
    }

    /// The session of a cookie, ending it first when it passed a limit.
    pub async fn current(&self, id: &SessionId) -> Result<Option<SessionRecord>, SessionError> {
        let hash = id.session_hash();
        let Some(record) = self.store.get(hash.clone()).await? else {
            return Ok(None);
        };
        if let Some(cause) = self.passed_limit(&record) {
            self.end(&hash, cause, None).await?;
            return Ok(None);
        }
        Ok(Some(record))
    }

    pub async fn get(&self, hash: &SessionHash) -> Result<Option<SessionRecord>, SessionError> {
        Ok(self.store.get(hash.clone()).await?)
    }

    pub async fn list(&self) -> Result<Vec<SessionRecord>, SessionError> {
        Ok(self.store.list().await?)
    }

    /// Writes a changed record; `false` when the session ended meanwhile.
    pub async fn save(&self, record: SessionRecord) -> Result<bool, SessionError> {
        Ok(self.store.update(record).await?)
    }

    /// `save` for a refreshed record, whose groups may have changed: announced when saved.
    pub async fn save_refreshed(&self, record: SessionRecord) -> Result<bool, SessionError> {
        let saved = self.store.update(record.clone()).await?;
        if saved {
            self.announce_changed(&record);
        }
        Ok(saved)
    }

    /// The later of the stored and the in-memory last activity.
    pub fn last_active_at(&self, record: &SessionRecord) -> DateTime<Utc> {
        let remembered = lock(&self.activity).get(&record.hash).copied();
        match remembered {
            Some(time) if time > record.last_active_at => time,
            _ => record.last_active_at,
        }
    }

    pub fn idle_ends_at(&self, record: &SessionRecord) -> DateTime<Utc> {
        let last = self.last_active_at(record);
        last.checked_add_signed(self.limits.idle).unwrap_or(last)
    }

    /// Counts activity (a command, terminal input). Kept in memory; written to the store when
    /// the stored time is a minute old or more. The store checks its own time, so parallel
    /// requests holding the same old copy write once, and it writes only that field, so it
    /// never puts back tokens a refresh replaced meanwhile.
    pub async fn touch(&self, record: &SessionRecord) -> Result<(), SessionError> {
        let now = self.clock.now();
        lock(&self.activity).insert(record.hash.clone(), now);
        let min_gap = TimeDelta::seconds(ACTIVITY_WRITE_SECONDS);
        // The caller's copy is never newer than the store, so a recent copy skips the store.
        if now.signed_duration_since(record.last_active_at) >= min_gap {
            self.store
                .record_activity(record.hash.clone(), now, min_gap)
                .await?;
        }
        Ok(())
    }

    fn passed_limit(&self, record: &SessionRecord) -> Option<EndCause> {
        let now = self.clock.now();
        if now >= record.ends_at {
            return Some(EndCause::AbsoluteLimit);
        }
        if now >= self.idle_ends_at(record) {
            return Some(EndCause::IdleLimit);
        }
        if record.refresh_token.is_none() && now >= record.access_expires_at {
            return Some(EndCause::RefreshFailed);
        }
        None
    }

    /// Ends a session: removes the record, writes the audit line and announces it. `false` when
    /// it was already gone.
    pub async fn end(
        &self,
        hash: &SessionHash,
        cause: EndCause,
        client: Option<&ClientInfo>,
    ) -> Result<bool, SessionError> {
        let removed = self.store.remove(hash.clone()).await?;
        lock(&self.activity).remove(hash);
        let Some(record) = removed else {
            return Ok(false);
        };
        self.announce(&record, cause, client);
        Ok(true)
    }

    fn announce(&self, record: &SessionRecord, cause: EndCause, client: Option<&ClientInfo>) {
        let kind = if cause == EndCause::SignOut {
            AuditEventKind::SignOut
        } else {
            AuditEventKind::SessionEnd
        };
        let mut event = AuditEvent::new(kind);
        event.user = Some(record.user_name.clone());
        event.session = Some(record.hash.as_str().to_string());
        event.client = client.cloned();
        event.cause = Some(cause.as_str());
        self.audit.record(event);
        let _ = self.ended.send(SessionEnded {
            hash: record.hash.clone(),
            cause,
        });
    }

    /// Back-channel logout: with `sid`, the sessions of that provider session (and of `subject`
    /// when it is given); without `sid`, every session of `subject`. Returns how many ended.
    pub async fn end_for_logout(
        &self,
        issuer: &str,
        subject: Option<&str>,
        sid: Option<&str>,
    ) -> Result<usize, SessionError> {
        let mut ended = 0;
        for record in self.store.list().await? {
            if record.issuer != issuer {
                continue;
            }
            let matches = match sid {
                Some(sid) => {
                    record.sid.as_deref() == Some(sid)
                        && subject.is_none_or(|subject| record.subject == subject)
                }
                None => subject.is_some_and(|subject| record.subject == subject),
            };
            if matches
                && self
                    .end(&record.hash, EndCause::BackchannelLogout, None)
                    .await?
            {
                ended += 1;
            }
        }
        Ok(ended)
    }

    /// Ends every session past a limit. Returns how many ended.
    pub async fn sweep(&self) -> Result<usize, SessionError> {
        let mut ended = 0;
        for record in self.store.list().await? {
            if let Some(cause) = self.passed_limit(&record) {
                if self.end(&record.hash, cause, None).await? {
                    ended += 1;
                }
            }
        }
        Ok(ended)
    }

    /// Turns records removed elsewhere into ended sessions (cause `record_deleted`).
    pub fn spawn_removed_forwarder(self: &Arc<Self>) -> JoinHandle<()> {
        let mut removed = self.store.removed_elsewhere();
        let sessions = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match removed.recv().await {
                    Ok(record) => {
                        lock(&sessions.activity).remove(&record.hash);
                        sessions.announce(&record, EndCause::RecordDeleted, None);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }
}
