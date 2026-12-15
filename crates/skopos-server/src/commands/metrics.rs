//! The web's `metrics` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/metrics.rs`. Every read goes through the caller's core:
//! metrics-server, the kubelet's summary and a Prometheus behind the API server's service
//! proxy are read as the person. The reads the page repeats on a timer are not activity.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::metrics::{MetricsRange, MetricsTarget, UsageOf};

use super::args::{answer, parse_args};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: they keep the password or
/// token of a Prometheus outside the cluster in the desktop's keychain, and the web resets a
/// `remote` provider to `auto`, so there is nothing to keep.
pub const LEFT_OUT: &[&str] = &["metrics_secret_saved", "metrics_secret_set"];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register("metrics_provider", CommandSpec::new(metrics_provider));
    table.register(
        "metrics_query",
        CommandSpec::new(metrics_query).without_activity(),
    );
    table.register(
        "metrics_usage",
        CommandSpec::new(metrics_usage).without_activity(),
    );
    table.register(
        "nodes_disk_usage",
        CommandSpec::new(nodes_disk_usage).without_activity(),
    );
    table.register(
        "volumes_usage",
        CommandSpec::new(volumes_usage).without_activity(),
    );
    table.register(
        "metrics_node_pods_usage",
        CommandSpec::new(metrics_node_pods_usage).without_activity(),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderArgs {
    cluster_id: ClusterId,
    refresh: bool,
}

/// Where the cluster's metrics come from; `refresh` detects again.
async fn metrics_provider(context: CallContext, args: Value) -> CommandResult {
    let ProviderArgs {
        cluster_id,
        refresh,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().metrics_provider(&cluster_id, refresh).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryArgs {
    cluster_id: ClusterId,
    target: MetricsTarget,
    range: MetricsRange,
}

async fn metrics_query(context: CallContext, args: Value) -> CommandResult {
    let QueryArgs {
        cluster_id,
        target,
        range,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .metrics_query(&cluster_id, &target, range)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageArgs {
    cluster_id: ClusterId,
    of: UsageOf,
    namespace: Option<String>,
}

async fn metrics_usage(context: CallContext, args: Value) -> CommandResult {
    let UsageArgs {
        cluster_id,
        of,
        namespace,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .metrics_usage(&cluster_id, of, namespace.as_deref())
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskArgs {
    id: ClusterId,
    names: Vec<String>,
}

async fn nodes_disk_usage(context: CallContext, args: Value) -> CommandResult {
    let DiskArgs { id, names } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().nodes_disk_usage(&id, &names).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VolumesArgs {
    id: ClusterId,
    nodes: Vec<String>,
}

async fn volumes_usage(context: CallContext, args: Value) -> CommandResult {
    let VolumesArgs { id, nodes } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().volumes_usage(&id, &nodes).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodePodsArgs {
    id: ClusterId,
    node: String,
}

async fn metrics_node_pods_usage(context: CallContext, args: Value) -> CommandResult {
    let NodePodsArgs { id, node } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().node_pods_usage(&id, &node).await)
}
