//! The web's `network` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/network.rs`: one namespace's reachability under its
//! network policies, streamed to the tab that asks.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;
use tokio::sync::mpsc;

use super::args::{parse_args, to_result};
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: none.
pub const LEFT_OUT: &[&str] = &[];

/// Snapshots wait here while the tab's socket catches up, as on the desktop.
pub const FORWARD_BACKLOG: usize = 8;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "network_reachability_subscribe",
        CommandSpec::new(network_reachability_subscribe).streaming(),
    );
    table.register(
        "network_reachability_unsubscribe",
        CommandSpec::new(network_reachability_unsubscribe),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeArgs {
    cluster_id: ClusterId,
    namespace: String,
}

/// Streams the reachability of `namespace` to `onEvent` and returns the subscription id. It
/// belongs to the tab and ends when its socket closes or a send to it fails.
async fn network_reachability_subscribe(context: CallContext, args: Value) -> CommandResult {
    let parsed: SubscribeArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, mut rx) = mpsc::channel(FORWARD_BACKLOG);
    let core = person.core().clone();
    let id = core
        .network_reachability_subscribe(
            &parsed.cluster_id,
            parsed.namespace,
            tx,
            &context.window_label,
        )
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.network_reachability_unsubscribe(&id))?;
    let subscription = id.clone();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if !stream.channel().send(&*event) {
                core.network_reachability_unsubscribe(&subscription);
                break;
            }
        }
    });
    to_result(&id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnsubscribeArgs {
    subscription_id: String,
}

async fn network_reachability_unsubscribe(context: CallContext, args: Value) -> CommandResult {
    let UnsubscribeArgs { subscription_id } = parse_args(&args)?;
    let person = context.person().await?;
    person
        .core()
        .network_reachability_unsubscribe(&subscription_id);
    to_result(&())
}
