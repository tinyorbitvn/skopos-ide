//! The web's `cluster` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/cluster.rs`. This file registers `cluster_connect` and
//! `cluster_disconnect`; package F3b registers the rest.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;

use super::args::{answer, parse_args};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};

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
    table.register("cluster_connect", CommandSpec::new(cluster_connect));
    table.register("cluster_disconnect", CommandSpec::new(cluster_disconnect));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdArgs {
    id: ClusterId,
}

/// Connects one of the caller's clusters, within `limits.clustersPerUser`.
async fn cluster_connect(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    let _permit = person.connect_permit(&id)?;
    answer(person.core().cluster_connect(&id).await)
}

async fn cluster_disconnect(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().cluster_disconnect(&id).await)
}
