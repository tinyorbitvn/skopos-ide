//! The web's `sessions` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/sessions.rs`. A pod shell, a pod attach and a node shell
//! are session streams: each holds one stream's room under `limits.subscriptionsPerUser`,
//! belongs to the tab that started it (core's window), writes `stream_start` once confirmed
//! and `stream_end` when it ends, and ends when its tab's socket closes or the person's
//! session ends. A start that fails after core answered its id, before it started, also
//! writes a `command` line with the failure's code between the two.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::app_core::AppCore;
use skopos_core::error::ErrorCode;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::sessions::{SessionEvent, SessionOutput, TerminalSize};
use tokio::sync::mpsc;

use super::args::{answer, parse_args, to_result};
use super::streams::{channel_arg, ChannelSender, ConfirmedStream, OpenStream};
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};
use crate::audit::{AuditTarget, CallAudit};
use crate::users::person::PersonHandle;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: a local terminal runs a shell
/// on the machine that runs the app, which on the web is the server (core's `desktop`
/// feature).
pub const LEFT_OUT: &[&str] = &["terminal_start"];

/// Output waits here while the tab's socket catches up, as on the desktop.
const OUTPUT_BACKLOG: usize = 32;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "pod_exec_start",
        CommandSpec::new(pod_exec_start).audited_stream(exec_audit),
    );
    table.register(
        "pod_attach_start",
        CommandSpec::new(pod_attach_start).audited_stream(attach_audit),
    );
    table.register(
        "node_shell_start",
        CommandSpec::new(node_shell_start).audited_stream(shell_audit),
    );
    table.register("session_write", CommandSpec::new(session_write));
    table.register("session_resize", CommandSpec::new(session_resize));
    // The page acknowledges output as it arrives; output is not activity.
    table.register(
        "session_ack",
        CommandSpec::new(session_ack).without_activity(),
    );
    table.register("session_stop", CommandSpec::new(session_stop));
}

/// The stream lines of `pod_exec_start`: verb `exec`, the cluster and the pod.
fn exec_audit(args: &Value) -> AuditTarget {
    pod_audit("exec", args)
}

/// The stream lines of `pod_attach_start`: verb `attach`, the cluster and the pod.
fn attach_audit(args: &Value) -> AuditTarget {
    pod_audit("attach", args)
}

fn pod_audit(verb: &str, args: &Value) -> AuditTarget {
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind("Pod")
        .namespace_at(args, "/namespace")
        .name_at(args, "/pod")
}

/// The stream lines of `node_shell_start`: verb `shell`, the cluster and the node.
fn shell_audit(args: &Value) -> AuditTarget {
    AuditTarget::verb("shell")
        .cluster_at(args, "/clusterId")
        .kind("Node")
        .name_at(args, "/node")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PodArgs {
    cluster_id: ClusterId,
    namespace: String,
    pod: String,
    container: Option<String>,
    size: TerminalSize,
}

async fn pod_exec_start(context: CallContext, args: Value) -> CommandResult {
    let PodArgs {
        cluster_id,
        namespace,
        pod,
        container,
        size,
    } = parse_args(&args)?;
    let person = context.person().await?;
    let stream = open(&context, &person, &args)?;
    let (tx, rx) = mpsc::channel(OUTPUT_BACKLOG);
    let core = person.core().clone();
    let session = core
        .pod_exec_start(
            &cluster_id,
            &namespace,
            &pod,
            container,
            size,
            tx,
            &context.window_label,
        )
        .await
        .map_err(CommandFailure::Error)?;
    let target = exec_audit(&args);
    confirm_and_forward(&context, core, session, rx, stream, &args, target)
}

async fn pod_attach_start(context: CallContext, args: Value) -> CommandResult {
    let PodArgs {
        cluster_id,
        namespace,
        pod,
        container,
        size,
    } = parse_args(&args)?;
    let person = context.person().await?;
    let stream = open(&context, &person, &args)?;
    let (tx, rx) = mpsc::channel(OUTPUT_BACKLOG);
    let core = person.core().clone();
    let session = core
        .pod_attach_start(
            &cluster_id,
            &namespace,
            &pod,
            container,
            size,
            tx,
            &context.window_label,
        )
        .await
        .map_err(CommandFailure::Error)?;
    let target = attach_audit(&args);
    confirm_and_forward(&context, core, session, rx, stream, &args, target)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeShellArgs {
    cluster_id: ClusterId,
    node: String,
    size: TerminalSize,
}

/// Core refuses it when the cluster's node shell switch is off.
async fn node_shell_start(context: CallContext, args: Value) -> CommandResult {
    let NodeShellArgs {
        cluster_id,
        node,
        size,
    } = parse_args(&args)?;
    let person = context.person().await?;
    let stream = open(&context, &person, &args)?;
    let (tx, rx) = mpsc::channel(OUTPUT_BACKLOG);
    let core = person.core().clone();
    let session = core
        .node_shell_start(&cluster_id, &node, size, tx, &context.window_label)
        .await
        .map_err(CommandFailure::Error)?;
    let target = shell_audit(&args);
    confirm_and_forward(&context, core, session, rx, stream, &args, target)
}

/// The stream's room on `onEvent`, once `onData` is known to be a channel too, so a bad
/// `onData` is refused before anything starts.
fn open(
    context: &CallContext,
    person: &PersonHandle,
    args: &Value,
) -> Result<OpenStream, CommandFailure> {
    channel_arg(args, "onData")?;
    context.open_stream(person, args, "onEvent")
}

/// Confirms a session core started against its tab (`stream_start`) and forwards its
/// output. When the tab went away meanwhile, the session is stopped and the call answers 409.
/// `target` is the start's audit target, for the line of a refusal that comes later.
fn confirm_and_forward(
    context: &CallContext,
    core: AppCore,
    session: String,
    output: mpsc::Receiver<SessionOutput>,
    stream: OpenStream,
    args: &Value,
    target: AuditTarget,
) -> CommandResult {
    let stream = stream.confirm(context, || core.session_stop(&session))?;
    let data = match stream.also(args, "onData") {
        Ok(data) => data,
        Err(failure) => {
            core.session_stop(&session);
            return Err(failure);
        }
    };
    forward_output(
        core,
        session.clone(),
        output,
        stream,
        data,
        (context.audit.clone(), target),
    );
    to_result(&session)
}

/// Hands a session's output to its two channels: raw bytes to `onData`, events as JSON to
/// `onEvent`. The first frame the tab cannot take stops the session. The last event ends
/// the forwarding, because a process left holding the terminal could keep the output open.
/// A refusal (`StartWatch`) gets its `command` line from `refusal_line`, the call's audit
/// writer and the start's target, before the event goes out. Only the writer is kept, not the
/// call's context with the caller's tokens and the server's state.
fn forward_output(
    core: AppCore,
    session: String,
    mut output: mpsc::Receiver<SessionOutput>,
    stream: ConfirmedStream,
    data: ChannelSender,
    refusal_line: (CallAudit, AuditTarget),
) {
    tokio::spawn(async move {
        let (audit, target) = refusal_line;
        let mut watch = StartWatch::default();
        while let Some(item) = output.recv().await {
            let (sent, last) = match item {
                SessionOutput::Data(bytes) => (data.send_bytes(&bytes), false),
                SessionOutput::Event(event) => {
                    if let Some(code) = watch.refusal(&event) {
                        audit.command(target.clone(), &code);
                    }
                    let last = matches!(
                        event,
                        SessionEvent::Exited { .. } | SessionEvent::Failed { .. }
                    );
                    (stream.channel().send(&event), last)
                }
            };
            if !sent {
                core.session_stop(&session);
                break;
            }
            if last {
                break;
            }
        }
        // `data` goes first: it must not outlive the stream that holds the room.
        drop(data);
        drop(stream);
    });
}

/// Tells a refusal from a session that ran: a `Failed` before any `Started` is a start that
/// failed after core answered its id (an upgrade the API server refused, a node shell pod it
/// would not create or that never ran). It gets one `command` line with its code; a failure
/// after `Started` gets none.
#[derive(Default)]
struct StartWatch {
    settled: bool,
}

impl StartWatch {
    /// The code of the refusal `event` is, once; `None` for every other event.
    fn refusal(&mut self, event: &SessionEvent) -> Option<String> {
        if self.settled {
            return None;
        }
        match event {
            SessionEvent::Started { .. } => {
                self.settled = true;
                None
            }
            SessionEvent::Failed { error, .. } => {
                self.settled = true;
                Some(code_name(error.code))
            }
            _ => None,
        }
    }
}

/// An error code as the page receives it (`NotFound`), as the call's own line writes it
/// (`src/commands/call.rs:35`).
fn code_name(code: ErrorCode) -> String {
    match serde_json::to_value(code) {
        Ok(Value::String(name)) => name,
        _ => "Internal".to_string(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteArgs {
    session_id: String,
    data: Vec<u8>,
}

/// Queues input for one of the caller's terminal sessions; core's error when it has none.
async fn session_write(context: CallContext, args: Value) -> CommandResult {
    let WriteArgs { session_id, data } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().session_write(&session_id, data))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeArgs {
    session_id: String,
    size: TerminalSize,
}

/// A late call, after the session ended, is ignored.
async fn session_resize(context: CallContext, args: Value) -> CommandResult {
    let ResizeArgs { session_id, size } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().session_resize(&session_id, size);
    to_result(&())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AckArgs {
    session_id: String,
    bytes: u64,
}

/// The page has written `bytes` of output; a late call is ignored.
async fn session_ack(context: CallContext, args: Value) -> CommandResult {
    let AckArgs { session_id, bytes } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().session_ack(&session_id, bytes);
    to_result(&())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopArgs {
    session_id: String,
}

/// Stops one of the caller's sessions; an id that is not running is ignored.
async fn session_stop(context: CallContext, args: Value) -> CommandResult {
    let StopArgs { session_id } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().session_stop(&session_id);
    to_result(&())
}

#[cfg(test)]
mod tests {
    use skopos_core::error::{ErrorCode, IpcError};
    use skopos_core::sessions::SessionEvent;

    use super::StartWatch;

    fn failed(code: ErrorCode) -> SessionEvent {
        SessionEvent::Failed {
            error: IpcError::new(code, "refused"),
            pod_events: Vec::new(),
        }
    }

    #[test]
    fn a_failure_before_the_start_is_a_refusal_once() {
        let mut watch = StartWatch::default();
        let status = SessionEvent::Status {
            message: "Creating pod".to_owned(),
        };
        assert_eq!(watch.refusal(&status), None);
        assert_eq!(
            watch.refusal(&failed(ErrorCode::Forbidden)),
            Some("Forbidden".to_owned())
        );
        assert_eq!(watch.refusal(&failed(ErrorCode::Forbidden)), None);
    }

    #[test]
    fn a_session_that_started_gets_no_refusal_line() {
        let mut watch = StartWatch::default();
        assert_eq!(watch.refusal(&SessionEvent::Started { tty: true }), None);
        assert_eq!(watch.refusal(&failed(ErrorCode::Internal)), None);
        assert_eq!(watch.refusal(&SessionEvent::Exited { code: Some(0) }), None);
    }
}
