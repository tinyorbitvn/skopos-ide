//! The web's `resources` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/resources.rs`. This file registers `resources_list`,
//! `resources_subscribe` and `resources_unsubscribe`; package F3a registers the rest.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::app_core::AppCore;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::resources::{ResourceRef, WatchEvent};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::args::{answer, parse_args, to_result};
use super::streams::ConfirmedStream;
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers.
pub const LEFT_OUT: &[&str] = &[];

/// Events wait here while the tab's socket catches up, as on the desktop.
pub const FORWARD_BACKLOG: usize = 64;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register("resources_list", CommandSpec::new(resources_list));
    table.register(
        "resources_subscribe",
        CommandSpec::new(resources_subscribe).streaming(),
    );
    table.register(
        "resources_unsubscribe",
        CommandSpec::new(resources_unsubscribe),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    label_selector: Option<String>,
    field_selector: Option<String>,
}

async fn resources_list(context: CallContext, args: Value) -> CommandResult {
    let args: ListArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resources_list(
                &args.cluster_id,
                &args.resource,
                args.namespace.as_deref(),
                args.label_selector.as_deref(),
                args.field_selector.as_deref(),
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespaces: Vec<String>,
}

/// Streams the rows of one resource to `onEvent` and returns the subscription id.
async fn resources_subscribe(context: CallContext, args: Value) -> CommandResult {
    let parsed: SubscribeArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, rx) = mpsc::channel(FORWARD_BACKLOG);
    let core = person.core().clone();
    let id = core
        .resources_subscribe(
            &parsed.cluster_id,
            parsed.resource,
            parsed.namespaces,
            tx,
            &context.window_label,
        )
        .await
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.resources_unsubscribe(&id))?;
    forward(core, id.clone(), rx, stream);
    to_result(&id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnsubscribeArgs {
    subscription_id: String,
}

async fn resources_unsubscribe(context: CallContext, args: Value) -> CommandResult {
    let UnsubscribeArgs { subscription_id } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().resources_unsubscribe(&subscription_id);
    to_result(&())
}

/// Sends what the subscription delivers to the tab, a large snapshot in parts, and ends the
/// subscription when the tab is gone. The stream's room is held until the subscription ends.
pub fn forward(
    core: AppCore,
    subscription: String,
    mut rx: mpsc::Receiver<WatchEvent>,
    stream: ConfirmedStream,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let sent = event
                .into_parts()
                .into_iter()
                .all(|part| stream.channel().send(&part));
            if !sent {
                core.resources_unsubscribe(&subscription);
                break;
            }
        }
    })
}
