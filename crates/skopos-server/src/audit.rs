//! Audit lines (spec 5.16): one JSON object per line on stdout. A line never holds a session id,
//! a token, a cookie, a Secret value or a request body.

use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::SecondsFormat;
use serde_json::{Map, Value};

use crate::client::ClientInfo;
use crate::clock::Clock;

pub trait AuditSink: Send + Sync + 'static {
    fn write_line(&self, line: &str);
}

/// Writes each line to stdout. Logs go to stderr, so stdout holds only audit lines.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdoutSink;

impl AuditSink for StdoutSink {
    fn write_line(&self, line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

/// Keeps lines in memory, for tests.
#[derive(Debug, Default)]
pub struct MemorySink {
    lines: Mutex<Vec<String>>,
}

impl MemorySink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Each line parsed; a line that is not JSON becomes `null`.
    pub fn events(&self) -> Vec<Value> {
        self.lines()
            .iter()
            .map(|line| serde_json::from_str(line).unwrap_or(Value::Null))
            .collect()
    }
}

impl AuditSink for MemorySink {
    fn write_line(&self, line: &str) {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line.to_string());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditEventKind {
    SignIn,
    SignInRefused,
    SignOut,
    SessionEnd,
}

impl AuditEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::SignInRefused => "sign_in_refused",
            Self::SignOut => "sign_out",
            Self::SessionEnd => "session_end",
        }
    }
}

/// One audit event. `session` is the session's hash, never its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub kind: AuditEventKind,
    pub user: Option<String>,
    pub session: Option<String>,
    pub client: Option<ClientInfo>,
    pub cause: Option<&'static str>,
    pub reason: Option<&'static str>,
}

impl AuditEvent {
    pub fn new(kind: AuditEventKind) -> Self {
        Self {
            kind,
            user: None,
            session: None,
            client: None,
            cause: None,
            reason: None,
        }
    }
}

#[derive(Clone)]
pub struct Audit {
    sink: Arc<dyn AuditSink>,
    clock: Arc<dyn Clock>,
    replica: Option<String>,
}

impl Audit {
    pub fn new(sink: Arc<dyn AuditSink>, clock: Arc<dyn Clock>, replica: Option<String>) -> Self {
        Self {
            sink,
            clock,
            replica,
        }
    }

    /// Writes `{"time", "event", "replica", "user", "session", "client", "forwardedFor",
    /// "cause", "reason"}`, leaving out the fields that are not set.
    pub fn record(&self, event: AuditEvent) {
        let mut line = Map::new();
        line.insert(
            "time".to_string(),
            Value::String(
                self.clock
                    .now()
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
            ),
        );
        line.insert(
            "event".to_string(),
            Value::String(event.kind.as_str().to_string()),
        );
        let client = event.client.unwrap_or_default();
        let fields = [
            ("replica", self.replica.clone()),
            ("user", event.user),
            ("session", event.session),
            ("client", client.address),
            ("forwardedFor", client.forwarded_for),
            ("cause", event.cause.map(str::to_string)),
            ("reason", event.reason.map(str::to_string)),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                line.insert(key.to_string(), Value::String(value));
            }
        }
        self.sink.write_line(&Value::Object(line).to_string());
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;
    use crate::clock::ManualClock;

    #[test]
    fn writes_one_json_line_with_the_set_fields() {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(1_796_983_200, 0).expect("time"),
        ));
        let sink = Arc::new(MemorySink::new());
        let audit = Audit::new(sink.clone(), clock, None);
        let mut event = AuditEvent::new(AuditEventKind::SignInRefused);
        event.user = Some("alice".to_string());
        event.reason = Some("not_allowed");
        audit.record(event);
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0],
            serde_json::json!({
                "time": "2026-12-11T10:00:00.000Z",
                "event": "sign_in_refused",
                "user": "alice",
                "reason": "not_allowed"
            })
        );
    }
}
