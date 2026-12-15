//! The web's `logs` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/logs.rs`. A log session is a stream of the tab that
//! started it: it holds one stream's room under `limits.subscriptionsPerUser` and ends when
//! the tab's socket closes or the person's session ends. Lines arriving are not activity.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::app_core::AppCore;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::sessions::{LogEvent, LogOptions, LogTarget};
use tokio::sync::mpsc;

use super::args::{parse_args, to_result};
use super::streams::ConfirmedStream;
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: `logs_download` writes to a
/// path a save dialog picks on the machine that runs the app; on the web, saving the text is
/// the page's work.
pub const LEFT_OUT: &[&str] = &["logs_download"];

/// Log batches wait here while the tab's socket catches up, as on the desktop.
const LOG_BACKLOG: usize = 16;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register("logs_start", CommandSpec::new(logs_start).streaming());
    table.register("logs_stop", CommandSpec::new(logs_stop));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartArgs {
    cluster_id: ClusterId,
    target: LogTarget,
    options: LogOptions,
}

/// Streams a pod's or a workload's log to `onEvent` and returns the log session's id.
async fn logs_start(context: CallContext, args: Value) -> CommandResult {
    let StartArgs {
        cluster_id,
        target,
        options,
    } = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, rx) = mpsc::channel(LOG_BACKLOG);
    let core = person.core().clone();
    let session = core
        .logs_start(&cluster_id, target, options, tx, &context.window_label)
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.logs_stop(&session))?;
    forward(core, session.clone(), rx, stream);
    to_result(&session)
}

/// Sends the session's events to its tab; the first the tab cannot take stops the session.
/// The stream's room is held until the session's last event.
fn forward(
    core: AppCore,
    session: String,
    mut events: mpsc::Receiver<LogEvent>,
    stream: ConfirmedStream,
) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if !stream.channel().send(&event) {
                core.logs_stop(&session);
                break;
            }
        }
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopArgs {
    session_id: String,
}

async fn logs_stop(context: CallContext, args: Value) -> CommandResult {
    let StopArgs { session_id } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().logs_stop(&session_id);
    to_result(&())
}
