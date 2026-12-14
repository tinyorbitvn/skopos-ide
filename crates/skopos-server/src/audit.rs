//! Audit lines (spec 5.16): one JSON object per line on stdout. A line never holds a session id,
//! a token, a cookie, a Secret value or a request body. A command's line holds only the fields
//! its registration declares (`CommandSpec::audited`) and its result's code, never a message.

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
    /// A command that changes something ran (`CommandSpec::audited`).
    Command,
    /// A session stream started: exec, attach or node shell (`CommandSpec::audited_stream`).
    StreamStart,
    /// That stream ended, for any reason.
    StreamEnd,
}

impl AuditEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::SignInRefused => "sign_in_refused",
            Self::SignOut => "sign_out",
            Self::SessionEnd => "session_end",
            Self::Command => "command",
            Self::StreamStart => "stream_start",
            Self::StreamEnd => "stream_end",
        }
    }
}

/// The longest text an audit field keeps, in characters (the limit of a Kubernetes name).
pub const AUDIT_FIELD_MAX: usize = 253;
/// The result of a call or a change that worked.
pub const RESULT_OK: &str = "ok";
/// The result of a change that did not happen: a document `resource_apply` could not apply, a
/// connection the API server refused.
pub const RESULT_FAILED: &str = "Failed";
/// Written in place of a result that is not a code, so a message never reaches a line.
pub const RESULT_INVALID: &str = "InvalidResult";
/// The longest result code, in bytes.
const RESULT_MAX: usize = 64;

/// `result` when it is a code (ASCII letters, digits and `_`, 1 to 64 bytes), else
/// `InvalidResult`.
fn result_code(result: &str) -> String {
    let is_code = !result.is_empty()
        && result.len() <= RESULT_MAX
        && result
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if is_code {
        result.to_string()
    } else {
        RESULT_INVALID.to_string()
    }
}

/// What a command acts on, as its audit line names it. Built from the call's arguments by the
/// command's declared `AuditFields`; each field is optional and cut to `AUDIT_FIELD_MAX`
/// characters. The fields are private, so every value goes through a setter that cuts it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditTarget {
    cluster: Option<String>,
    verb: Option<String>,
    kind: Option<String>,
    namespace: Option<String>,
    name: Option<String>,
}

/// A command's declared audit fields: a function from its arguments to what it acts on. It
/// reads only the arguments it names.
pub type AuditFields = fn(&Value) -> AuditTarget;

/// How a command is audited, declared when it is registered.
#[derive(Clone, Copy)]
pub enum AuditMark {
    /// One `command` line after the handler returns, with its result.
    Command(AuditFields),
    /// `stream_start` when `OpenStream::confirm` succeeds, `stream_end` when the stream ends.
    SessionStream(AuditFields),
}

fn cut(text: &str) -> String {
    text.chars().take(AUDIT_FIELD_MAX).collect()
}

/// The string at `pointer` (`/resource/kind`); `None` when it is missing, empty or not a string.
fn text_at(args: &Value, pointer: &str) -> Option<String> {
    args.pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(cut)
}

impl AuditTarget {
    /// A target that names only its verb (`connect`, `delete`, `exec`).
    pub fn verb(verb: &str) -> Self {
        Self {
            verb: Some(cut(verb)),
            ..Self::default()
        }
    }

    /// The cluster id from the argument at `pointer` (`/id`, `/clusterId`).
    pub fn cluster_at(mut self, args: &Value, pointer: &str) -> Self {
        self.cluster = text_at(args, pointer);
        self
    }

    /// A cluster id the command computed itself.
    pub fn cluster(mut self, cluster: &str) -> Self {
        self.cluster = Some(cut(cluster));
        self
    }

    /// A kind the command always acts on (`ServiceAccount`).
    pub fn kind(mut self, kind: &str) -> Self {
        self.kind = Some(cut(kind));
        self
    }

    /// The kind from the argument at `pointer` (`/resource/kind`).
    pub fn kind_at(mut self, args: &Value, pointer: &str) -> Self {
        self.kind = text_at(args, pointer);
        self
    }

    /// The namespace from the argument at `pointer` (`/namespace`).
    pub fn namespace_at(mut self, args: &Value, pointer: &str) -> Self {
        self.namespace = text_at(args, pointer);
        self
    }

    /// A fixed namespace.
    pub fn namespace(mut self, namespace: &str) -> Self {
        self.namespace = Some(cut(namespace));
        self
    }

    /// The object's name from the argument at `pointer` (`/name`, `/pod`, `/node`).
    pub fn name_at(mut self, args: &Value, pointer: &str) -> Self {
        self.name = text_at(args, pointer);
        self
    }

    /// A fixed name.
    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(cut(name));
        self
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
    /// The command of a `command`, `stream_start` or `stream_end` line.
    pub command: Option<String>,
    /// What that command acts on.
    pub target: AuditTarget,
    /// A `command` line's result: `ok` or a code, never a message.
    pub result: Option<String>,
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
            command: None,
            target: AuditTarget::default(),
            result: None,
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
    /// "cause", "reason", "command", "cluster", "verb", "kind", "namespace", "name",
    /// "result"}`, leaving out the fields that are not set.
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
        let target = event.target;
        let fields = [
            ("replica", self.replica.clone()),
            ("user", event.user),
            ("session", event.session),
            ("client", client.address),
            ("forwardedFor", client.forwarded_for),
            ("cause", event.cause.map(str::to_string)),
            ("reason", event.reason.map(str::to_string)),
            ("command", event.command),
            ("cluster", target.cluster),
            ("verb", target.verb),
            ("kind", target.kind),
            ("namespace", target.namespace),
            ("name", target.name),
            ("result", event.result),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                line.insert(key.to_string(), Value::String(value));
            }
        }
        self.sink.write_line(&Value::Object(line).to_string());
    }
}

/// What every audit line of one call carries: the command, the person, the session's hash and
/// the client. The call path builds it; a handler never does. Clones share the result the
/// call's own line carries when its handler returns `Ok`.
#[derive(Clone)]
pub struct CallAudit {
    audit: Audit,
    command: String,
    user: String,
    session: String,
    client: ClientInfo,
    ok_result: Arc<Mutex<Option<String>>>,
}

impl CallAudit {
    pub fn new(audit: Audit, command: &str, user: &str, session: &str, client: ClientInfo) -> Self {
        Self {
            audit,
            command: command.to_string(),
            user: user.to_string(),
            session: session.to_string(),
            client,
            ok_result: Arc::new(Mutex::new(None)),
        }
    }

    /// The result of the call's own line when its handler returns `Ok`: `ok`, or what the
    /// handler set with `set_ok_result`.
    pub fn ok_result(&self) -> String {
        self.ok_result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| RESULT_OK.to_string())
    }

    /// Sets that result (`Failed` for a connection the API server refused).
    pub fn set_ok_result(&self, result: &str) {
        *self
            .ok_result
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(result_code(result));
    }

    fn write(&self, kind: AuditEventKind, target: AuditTarget, result: Option<String>) {
        let mut event = AuditEvent::new(kind);
        event.user = Some(self.user.clone());
        event.session = Some(self.session.clone());
        event.client = Some(self.client.clone());
        event.command = Some(self.command.clone());
        event.target = target;
        event.result = result;
        self.audit.record(event);
    }

    /// One `command` line with `target` and the result (`ok` or a code; anything else is
    /// written as `InvalidResult`).
    pub fn command(&self, target: AuditTarget, result: &str) {
        self.write(AuditEventKind::Command, target, Some(result_code(result)));
    }

    /// Writes `stream_start` now; the returned guard writes `stream_end` when it is dropped.
    #[must_use = "dropping the guard writes stream_end at once"]
    pub fn stream_start(&self, target: AuditTarget) -> StreamAudit {
        self.write(AuditEventKind::StreamStart, target.clone(), None);
        StreamAudit {
            call: self.clone(),
            target,
        }
    }
}

/// A session stream whose `stream_start` was written; dropping it writes `stream_end`.
pub struct StreamAudit {
    call: CallAudit,
    target: AuditTarget,
}

impl Drop for StreamAudit {
    fn drop(&mut self) {
        let target = std::mem::take(&mut self.target);
        self.call.write(AuditEventKind::StreamEnd, target, None);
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

    #[test]
    fn a_call_writes_its_command_line_and_its_stream_lines() {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(1_796_983_200, 0).expect("time"),
        ));
        let sink = Arc::new(MemorySink::new());
        let audit = Audit::new(sink.clone(), clock, Some("skopos-web-0".to_string()));
        let client = ClientInfo {
            address: Some("10.0.0.7".to_string()),
            forwarded_for: None,
        };
        let call = CallAudit::new(audit, "resource_delete", "alice", "abc123", client);
        let args = serde_json::json!({
            "clusterId": "prod",
            "resource": { "kind": "Pod" },
            "namespace": "web",
            "name": "web-1",
            "yaml": "secret-body"
        });
        let target = AuditTarget::verb("delete")
            .cluster_at(&args, "/clusterId")
            .kind_at(&args, "/resource/kind")
            .namespace_at(&args, "/namespace")
            .name_at(&args, "/name");
        call.command(target.clone(), "NotFound");
        let stream = call.stream_start(target);
        assert_eq!(sink.events().len(), 2, "no end line while the stream lives");
        drop(stream);
        let events = sink.events();
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[0],
            serde_json::json!({
                "time": "2026-12-11T10:00:00.000Z",
                "event": "command",
                "replica": "skopos-web-0",
                "user": "alice",
                "session": "abc123",
                "client": "10.0.0.7",
                "command": "resource_delete",
                "cluster": "prod",
                "verb": "delete",
                "kind": "Pod",
                "namespace": "web",
                "name": "web-1",
                "result": "NotFound"
            })
        );
        assert_eq!(events[1]["event"], serde_json::json!("stream_start"));
        assert_eq!(events[2]["event"], serde_json::json!("stream_end"));
        assert_eq!(events[2]["name"], serde_json::json!("web-1"));
        assert!(events[1].get("result").is_none());
        assert!(sink
            .lines()
            .iter()
            .all(|line| !line.contains("secret-body")));
    }

    #[test]
    fn audit_fields_keep_only_short_non_empty_strings() {
        let long = "a".repeat(AUDIT_FIELD_MAX + 10);
        let args = serde_json::json!({ "id": long, "name": 7, "namespace": "" });
        let target = AuditTarget::verb("connect")
            .cluster_at(&args, "/id")
            .name_at(&args, "/name")
            .namespace_at(&args, "/namespace")
            .kind_at(&args, "/missing");
        assert_eq!(
            target.cluster.map(|cluster| cluster.chars().count()),
            Some(AUDIT_FIELD_MAX)
        );
        assert_eq!(target.name, None);
        assert_eq!(target.namespace, None);
        assert_eq!(target.kind, None);
        let fixed = AuditTarget::verb("create")
            .cluster(&"c".repeat(AUDIT_FIELD_MAX + 1))
            .kind("ServiceAccount")
            .namespace("team-a")
            .name("deployer");
        assert_eq!(
            fixed.cluster.map(|cluster| cluster.len()),
            Some(AUDIT_FIELD_MAX)
        );
        assert_eq!(fixed.kind.as_deref(), Some("ServiceAccount"));
        assert_eq!(fixed.namespace.as_deref(), Some("team-a"));
        assert_eq!(fixed.name.as_deref(), Some("deployer"));
    }

    #[test]
    fn a_result_that_is_not_a_code_never_reaches_a_line() {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(1_796_983_200, 0).expect("time"),
        ));
        let sink = Arc::new(MemorySink::new());
        let call = CallAudit::new(
            Audit::new(sink.clone(), clock, None),
            "resource_apply",
            "alice",
            "abc123",
            ClientInfo::default(),
        );
        call.command(AuditTarget::verb("apply"), "pods \"web\" is forbidden");
        call.command(AuditTarget::verb("apply"), RESULT_FAILED);
        assert_eq!(call.ok_result(), RESULT_OK);
        call.clone().set_ok_result(RESULT_FAILED);
        assert_eq!(
            call.ok_result(),
            RESULT_FAILED,
            "clones share the call's result"
        );
        let events = sink.events();
        assert_eq!(events[0]["result"], serde_json::json!(RESULT_INVALID));
        assert_eq!(events[1]["result"], serde_json::json!("Failed"));
        assert!(sink.lines().iter().all(|line| !line.contains("forbidden")));
    }
}
