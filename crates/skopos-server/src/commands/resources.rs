//! The web's `resources` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/resources.rs`. Each handler parses the desktop's
//! arguments, calls the core method the desktop command calls on the caller's own core and
//! returns its result. `resource_replace`, `resource_delete` and `resource_apply` declare
//! their audit lines, and `resource_apply` writes one more line per document.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::app_core::AppCore;
use skopos_core::blocking::blocking;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::resources::{ApplyResult, InvolvedRef, Propagation, ResourceRef, WatchEvent};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::args::{answer, parse_args, to_result};
use super::streams::ConfirmedStream;
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};
use crate::audit::{AuditTarget, RESULT_FAILED, RESULT_OK};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: none, each one works on the
/// caller's own core.
pub const LEFT_OUT: &[&str] = &[];

/// Events wait here while the tab's socket catches up, as on the desktop.
pub const FORWARD_BACKLOG: usize = 64;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register("resources_discover", CommandSpec::new(resources_discover));
    table.register("resources_names", CommandSpec::new(resources_names));
    table.register("resources_list", CommandSpec::new(resources_list));
    table.register(
        "resources_subscribe",
        CommandSpec::new(resources_subscribe).streaming(),
    );
    table.register(
        "resources_unsubscribe",
        CommandSpec::new(resources_unsubscribe),
    );
    table.register(
        "resources_subscribe_object",
        CommandSpec::new(resources_subscribe_object).streaming(),
    );
    table.register(
        "resources_subscribe_node_pods",
        CommandSpec::new(resources_subscribe_node_pods).streaming(),
    );
    table.register("resource_get", CommandSpec::new(resource_get));
    table.register("resource_get_yaml", CommandSpec::new(resource_get_yaml));
    table.register(
        "resource_replace",
        CommandSpec::new(resource_replace).audited(replace_audit),
    );
    table.register(
        "resource_apply",
        CommandSpec::new(resource_apply).audited(apply_audit),
    );
    table.register(
        "resource_delete",
        CommandSpec::new(resource_delete).audited(delete_audit),
    );
    table.register("resource_events", CommandSpec::new(resource_events));
    table.register("api_schema", CommandSpec::new(api_schema));
    table.register("ui_state_get", CommandSpec::new(ui_state_get));
    table.register("ui_state_set", CommandSpec::new(ui_state_set));
}

/// The line of a command on one object: the verb, the cluster, the resource's kind, the
/// namespace and the name. Never the YAML.
fn object_audit(verb: &str, args: &Value) -> AuditTarget {
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind_at(args, "/resource/kind")
        .namespace_at(args, "/namespace")
        .name_at(args, "/name")
}

fn replace_audit(args: &Value) -> AuditTarget {
    object_audit("replace", args)
}

fn delete_audit(args: &Value) -> AuditTarget {
    object_audit("delete", args)
}

/// The call's own line of `resource_apply`: the cluster and the default namespace. Each
/// document gets a line of its own (`document_target`).
fn apply_audit(args: &Value) -> AuditTarget {
    AuditTarget::verb("apply")
        .cluster_at(args, "/clusterId")
        .namespace_at(args, "/defaultNamespace")
}

/// The line of one applied document: what core read from it, never its content.
fn document_target(cluster: &str, result: &ApplyResult) -> AuditTarget {
    let mut target = AuditTarget::verb("apply").cluster(cluster);
    if let Some(kind) = &result.kind {
        target = target.kind(kind);
    }
    if let Some(namespace) = &result.namespace {
        target = target.namespace(namespace);
    }
    if let Some(name) = &result.name {
        target = target.name(name);
    }
    target
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverArgs {
    cluster_id: ClusterId,
    refresh: bool,
}

async fn resources_discover(context: CallContext, args: Value) -> CommandResult {
    let DiscoverArgs {
        cluster_id,
        refresh,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().resources_discover(&cluster_id, refresh).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClusterArgs {
    cluster_id: ClusterId,
}

async fn resources_names(context: CallContext, args: Value) -> CommandResult {
    let ClusterArgs { cluster_id } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().resources_names(&cluster_id).await)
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeObjectArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    name: String,
}

/// Streams one object (a drawer's) to `onEvent` and returns the subscription id.
async fn resources_subscribe_object(context: CallContext, args: Value) -> CommandResult {
    let parsed: SubscribeObjectArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, rx) = mpsc::channel(FORWARD_BACKLOG);
    let core = person.core().clone();
    let id = core
        .resources_subscribe_object(
            &parsed.cluster_id,
            parsed.resource,
            parsed.namespace,
            parsed.name,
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
struct NodePodsArgs {
    cluster_id: ClusterId,
    node: String,
}

/// Streams the Pods bound to one node (a Node's drawer) to `onEvent` and returns the
/// subscription id.
async fn resources_subscribe_node_pods(context: CallContext, args: Value) -> CommandResult {
    let parsed: NodePodsArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, rx) = mpsc::channel(FORWARD_BACKLOG);
    let core = person.core().clone();
    let id = core
        .resources_subscribe_node_pods(&parsed.cluster_id, parsed.node, tx, &context.window_label)
        .await
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.resources_unsubscribe(&id))?;
    forward(core, id.clone(), rx, stream);
    to_result(&id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObjectArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    name: String,
}

async fn resource_get(context: CallContext, args: Value) -> CommandResult {
    let args: ObjectArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resource_get(
                &args.cluster_id,
                &args.resource,
                args.namespace.as_deref(),
                &args.name,
            )
            .await,
    )
}

async fn resource_get_yaml(context: CallContext, args: Value) -> CommandResult {
    let args: ObjectArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resource_get_yaml(
                &args.cluster_id,
                &args.resource,
                args.namespace.as_deref(),
                &args.name,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplaceArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    name: String,
    yaml: String,
    force: bool,
}

async fn resource_replace(context: CallContext, args: Value) -> CommandResult {
    let args: ReplaceArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resource_replace(
                &args.cluster_id,
                &args.resource,
                args.namespace.as_deref(),
                &args.name,
                &args.yaml,
                args.force,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyArgs {
    cluster_id: ClusterId,
    yaml: String,
    default_namespace: String,
}

/// Applies every document of the YAML stream, as on the desktop, and writes one `command`
/// line per document with core's result for it (`ok` or `Failed`). The call's own line says
/// `Failed` when a document failed.
async fn resource_apply(context: CallContext, args: Value) -> CommandResult {
    let args: ApplyArgs = parse_args(&args)?;
    let person = context.person().await?;
    let results = person
        .core()
        .resource_apply(&args.cluster_id, &args.yaml, &args.default_namespace)
        .await;
    if let Ok(results) = &results {
        for result in results {
            let outcome = if result.ok { RESULT_OK } else { RESULT_FAILED };
            context.audit_change(document_target(&args.cluster_id, result), outcome);
        }
        if results.iter().any(|result| !result.ok) {
            context.audit_result(RESULT_FAILED);
        }
    }
    answer(results)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    name: String,
    propagation: Propagation,
}

async fn resource_delete(context: CallContext, args: Value) -> CommandResult {
    let args: DeleteArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resource_delete(
                &args.cluster_id,
                &args.resource,
                args.namespace.as_deref(),
                &args.name,
                args.propagation,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsArgs {
    cluster_id: ClusterId,
    involved: InvolvedRef,
}

async fn resource_events(context: CallContext, args: Value) -> CommandResult {
    let EventsArgs {
        cluster_id,
        involved,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().resource_events(&cluster_id, &involved).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SchemaArgs {
    cluster_id: ClusterId,
    api_version: String,
    kind: String,
}

async fn api_schema(context: CallContext, args: Value) -> CommandResult {
    let SchemaArgs {
        cluster_id,
        api_version,
        kind,
    } = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .api_schema(&cluster_id, &api_version, &kind)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyArgs {
    key: String,
}

/// The person's own view state under `key`; `null` when it was never set.
async fn ui_state_get(context: CallContext, args: Value) -> CommandResult {
    let KeyArgs { key } = parse_args(&args)?;
    let person = context.person().await?;
    to_result(&person.core().ui_state_get(&key))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiStateArgs {
    key: String,
    value: Value,
}

/// Stores the person's own view state off the Tokio workers, as the desktop does. It
/// changes no cluster, so it writes no audit line.
async fn ui_state_set(context: CallContext, args: Value) -> CommandResult {
    let UiStateArgs { key, value } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.ui_state_set(&key, value)).await)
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
