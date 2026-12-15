//! The web's `cluster` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/cluster.rs`. Each reaches the caller's own core, so a
//! cluster that is not in the caller's list gives core's answer for it. The connection log
//! and the control plane are read by the page on a timer: they are not activity.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;

use skopos_core::cluster::ConnectionState;

use super::args::{answer, parse_args, to_result};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};
use crate::audit::{AuditTarget, RESULT_FAILED};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: without `desktop` no exec
/// plugin runs, so there is nothing to consent to and no CLI sign-in.
pub const LEFT_OUT: &[&str] = &[
    "cluster_exec_allow",
    "cluster_exec_forget",
    "cluster_exec_request",
    "cluster_exec_request_details",
    "cluster_sign_in",
];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "cluster_connect",
        CommandSpec::new(cluster_connect).audited(connect_audit),
    );
    table.register(
        "cluster_disconnect",
        CommandSpec::new(cluster_disconnect).audited(disconnect_audit),
    );
    table.register("cluster_state", CommandSpec::new(cluster_state));
    table.register(
        "cluster_control_plane",
        CommandSpec::new(cluster_control_plane).without_activity(),
    );
    table.register(
        "cluster_log",
        CommandSpec::new(cluster_log).without_activity(),
    );
}

/// The audit line of `cluster_connect`: the verb and the cluster `id`.
fn connect_audit(args: &Value) -> AuditTarget {
    AuditTarget::verb("connect").cluster_at(args, "/id")
}

/// The audit line of `cluster_disconnect`: the verb and the cluster `id`.
fn disconnect_audit(args: &Value) -> AuditTarget {
    AuditTarget::verb("disconnect").cluster_at(args, "/id")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdArgs {
    id: ClusterId,
}

/// Connects one of the caller's clusters, within `limits.clustersPerUser`. A connection the API
/// server refuses answers `Ok` with a `Failed` state, as on the desktop; its audit line says
/// `Failed`.
async fn cluster_connect(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    let _permit = person.connect_permit(&id)?;
    let state = person.core().cluster_connect(&id).await;
    if matches!(state, Ok(ConnectionState::Failed { .. })) {
        context.audit_result(RESULT_FAILED);
    }
    answer(state)
}

async fn cluster_disconnect(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().cluster_disconnect(&id).await)
}

/// The connection state; `disconnected` for a cluster the caller does not have.
async fn cluster_state(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    to_result(&person.core().cluster_state(&id))
}

/// The API server and the control plane's components, read as the caller.
async fn cluster_control_plane(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().cluster_control_plane(&id).await)
}

/// The steps of the last connection; empty for a cluster the caller does not have.
async fn cluster_log(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    to_result(&person.core().cluster_log(&id))
}
