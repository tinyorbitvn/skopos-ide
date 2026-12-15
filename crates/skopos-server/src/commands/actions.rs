//! The web's `actions` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/actions.rs`: actions on one workload, pod, node, volume
//! claim, ConfigMap, Job or IngressClass of the caller's cluster. Each one that changes the
//! cluster declares its audit line.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::resources::{DataChange, DrainOptions, ResourceRef, SecretChange};
use tokio::sync::mpsc;

use super::args::{answer, parse_args, to_result};
use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};
use crate::audit::AuditTarget;
use crate::secret::SecretString;

/// Commands of this file that the desktop does not have: `service_account_kubeconfig_text`
/// returns the kubeconfig for the page to save as a download.
pub const WEB_ONLY: &[&str] = &["service_account_kubeconfig_text"];
/// Desktop commands of this file that the web never registers:
/// `service_account_kubeconfig_save` writes to a path a save dialog picked on the person's
/// machine; the web returns the text instead (`service_account_kubeconfig_text`).
pub const LEFT_OUT: &[&str] = &["service_account_kubeconfig_save"];

/// A drain's events wait here while the tab's socket catches up, as on the desktop.
pub const DRAIN_BACKLOG: usize = 64;

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "workload_scale",
        CommandSpec::new(workload_scale).audited(scale_audit),
    );
    table.register(
        "workload_restart",
        CommandSpec::new(workload_restart).audited(restart_audit),
    );
    table.register(
        "pvc_resize",
        CommandSpec::new(pvc_resize).audited(resize_audit),
    );
    table.register(
        "pod_evict",
        CommandSpec::new(pod_evict).audited(evict_audit),
    );
    table.register(
        "cronjob_trigger",
        CommandSpec::new(cronjob_trigger).audited(trigger_audit),
    );
    table.register(
        "cronjob_set_suspend",
        CommandSpec::new(cronjob_set_suspend).audited(cronjob_suspend_audit),
    );
    table.register(
        "node_set_unschedulable",
        CommandSpec::new(node_set_unschedulable).audited(unschedulable_audit),
    );
    table.register(
        "configmap_update",
        CommandSpec::new(configmap_update).audited(configmap_update_audit),
    );
    table.register(
        "pod_force_delete",
        CommandSpec::new(pod_force_delete).audited(force_delete_audit),
    );
    table.register(
        "resource_force_finalize",
        CommandSpec::new(resource_force_finalize).audited(force_finalize_audit),
    );
    table.register(
        "job_set_suspend",
        CommandSpec::new(job_set_suspend).audited(job_suspend_audit),
    );
    table.register(
        "ingress_class_set_default",
        CommandSpec::new(ingress_class_set_default).audited(default_class_audit),
    );
    table.register("secret_reveal", CommandSpec::new(secret_reveal));
    table.register(
        "secret_update",
        CommandSpec::new(secret_update).audited(secret_update_audit),
    );
    table.register(
        "node_drain_start",
        CommandSpec::new(node_drain_start)
            .streaming()
            .audited(drain_audit),
    );
    table.register(
        "node_drain_cancel",
        CommandSpec::new(node_drain_cancel).audited(drain_cancel_audit),
    );
    table.register(
        "service_account_kubeconfig_text",
        CommandSpec::new(service_account_kubeconfig_text).audited(kubeconfig_text_audit),
    );
}

/// The line of an action on one object of the kind the command acts on: the verb, the
/// cluster, the kind, the namespace (when the command takes one) and the name.
fn named_audit(verb: &str, kind: &str, args: &Value) -> AuditTarget {
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind(kind)
        .namespace_at(args, "/namespace")
        .name_at(args, "/name")
}

/// The same for a command whose `resource` argument names the kind.
fn resource_audit(verb: &str, args: &Value) -> AuditTarget {
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind_at(args, "/resource/kind")
        .namespace_at(args, "/namespace")
        .name_at(args, "/name")
}

/// `on` when the boolean argument `key` is true, `off` when it is false, `neither` when the
/// call has no such boolean (its line then carries `InvalidInput`).
fn switch_verb(
    args: &Value,
    key: &str,
    on: &'static str,
    off: &'static str,
    neither: &'static str,
) -> &'static str {
    match args.get(key).and_then(Value::as_bool) {
        Some(true) => on,
        Some(false) => off,
        None => neither,
    }
}

fn scale_audit(args: &Value) -> AuditTarget {
    resource_audit("scale", args)
}

fn restart_audit(args: &Value) -> AuditTarget {
    resource_audit("restart", args)
}

fn resize_audit(args: &Value) -> AuditTarget {
    named_audit("resize", "PersistentVolumeClaim", args)
}

fn evict_audit(args: &Value) -> AuditTarget {
    named_audit("evict", "Pod", args)
}

fn trigger_audit(args: &Value) -> AuditTarget {
    named_audit("trigger", "CronJob", args)
}

fn cronjob_suspend_audit(args: &Value) -> AuditTarget {
    let verb = switch_verb(args, "suspend", "suspend", "resume", "set-suspend");
    named_audit(verb, "CronJob", args)
}

fn unschedulable_audit(args: &Value) -> AuditTarget {
    let verb = switch_verb(
        args,
        "unschedulable",
        "cordon",
        "uncordon",
        "set-unschedulable",
    );
    named_audit(verb, "Node", args)
}

fn configmap_update_audit(args: &Value) -> AuditTarget {
    named_audit("update", "ConfigMap", args)
}

fn force_delete_audit(args: &Value) -> AuditTarget {
    named_audit("force-delete", "Pod", args)
}

fn force_finalize_audit(args: &Value) -> AuditTarget {
    resource_audit("force-finalize", args)
}

fn job_suspend_audit(args: &Value) -> AuditTarget {
    let verb = switch_verb(args, "suspend", "suspend", "resume", "set-suspend");
    named_audit(verb, "Job", args)
}

fn default_class_audit(args: &Value) -> AuditTarget {
    named_audit("set-default", "IngressClass", args)
}

/// The line of `secret_update`: the Secret, never a key's value.
fn secret_update_audit(args: &Value) -> AuditTarget {
    named_audit("update", "Secret", args)
}

/// The line of `node_drain_start`: the cluster and the node. Its `ok` says the drain
/// started; how it ended is the stream's `finished` event.
fn drain_audit(args: &Value) -> AuditTarget {
    named_audit("drain", "Node", args)
}

/// The line of `node_drain_cancel`, which names the drain by its id only.
fn drain_cancel_audit(_args: &Value) -> AuditTarget {
    AuditTarget::verb("cancel-drain").kind("Node")
}

/// The line of `service_account_kubeconfig_text`: the ServiceAccount whose token it made.
fn kubeconfig_text_audit(args: &Value) -> AuditTarget {
    named_audit("make-kubeconfig", "ServiceAccount", args)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScaleArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: String,
    name: String,
    replicas: i32,
}

async fn workload_scale(context: CallContext, args: Value) -> CommandResult {
    let args: ScaleArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .workload_scale(
                &args.cluster_id,
                &args.resource,
                &args.namespace,
                &args.name,
                args.replicas,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkloadArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: String,
    name: String,
}

async fn workload_restart(context: CallContext, args: Value) -> CommandResult {
    let args: WorkloadArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .workload_restart(
                &args.cluster_id,
                &args.resource,
                &args.namespace,
                &args.name,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    storage: String,
}

async fn pvc_resize(context: CallContext, args: Value) -> CommandResult {
    let args: ResizeArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .pvc_resize(&args.cluster_id, &args.namespace, &args.name, &args.storage)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamespacedArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
}

async fn pod_evict(context: CallContext, args: Value) -> CommandResult {
    let args: NamespacedArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .pod_evict(&args.cluster_id, &args.namespace, &args.name)
            .await,
    )
}

/// Starts a Job from the CronJob's template and returns the Job's name.
async fn cronjob_trigger(context: CallContext, args: Value) -> CommandResult {
    let args: NamespacedArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .cronjob_trigger(&args.cluster_id, &args.namespace, &args.name)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuspendArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    suspend: bool,
}

async fn cronjob_set_suspend(context: CallContext, args: Value) -> CommandResult {
    let args: SuspendArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .cronjob_set_suspend(&args.cluster_id, &args.namespace, &args.name, args.suspend)
            .await,
    )
}

async fn job_set_suspend(context: CallContext, args: Value) -> CommandResult {
    let args: SuspendArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .job_set_suspend(&args.cluster_id, &args.namespace, &args.name, args.suspend)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnschedulableArgs {
    cluster_id: ClusterId,
    name: String,
    unschedulable: bool,
}

async fn node_set_unschedulable(context: CallContext, args: Value) -> CommandResult {
    let args: UnschedulableArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .node_set_unschedulable(&args.cluster_id, &args.name, args.unschedulable)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigMapUpdateArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    resource_version: String,
    changes: Vec<DataChange>,
}

async fn configmap_update(context: CallContext, args: Value) -> CommandResult {
    let args: ConfigMapUpdateArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .configmap_update(
                &args.cluster_id,
                &args.namespace,
                &args.name,
                &args.resource_version,
                args.changes,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForceDeleteArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    uid: String,
}

async fn pod_force_delete(context: CallContext, args: Value) -> CommandResult {
    let args: ForceDeleteArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .pod_force_delete(&args.cluster_id, &args.namespace, &args.name, &args.uid)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeArgs {
    cluster_id: ClusterId,
    resource: ResourceRef,
    namespace: Option<String>,
    name: String,
}

async fn resource_force_finalize(context: CallContext, args: Value) -> CommandResult {
    let args: FinalizeArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .resource_force_finalize(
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
struct ClusterNameArgs {
    cluster_id: ClusterId,
    name: String,
}

async fn ingress_class_set_default(context: CallContext, args: Value) -> CommandResult {
    let args: ClusterNameArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .ingress_class_set_default(&args.cluster_id, &args.name)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevealArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    key: String,
}

/// One key's value, when the cluster shows Secret values; core refuses it otherwise. A read:
/// it writes no audit line.
async fn secret_reveal(context: CallContext, args: Value) -> CommandResult {
    let args: RevealArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .secret_reveal(&args.cluster_id, &args.namespace, &args.name, &args.key)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SecretUpdateArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    resource_version: String,
    changes: Vec<SecretChange>,
}

async fn secret_update(context: CallContext, args: Value) -> CommandResult {
    let args: SecretUpdateArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .secret_update(
                &args.cluster_id,
                &args.namespace,
                &args.name,
                &args.resource_version,
                args.changes,
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrainArgs {
    cluster_id: ClusterId,
    name: String,
    options: DrainOptions,
}

/// Starts draining the node, streams its events to `onEvent` and returns the drain's id.
/// The drain belongs to the tab and stops when its socket closes (`users::stop_owned`) or
/// a send to it fails.
async fn node_drain_start(context: CallContext, args: Value) -> CommandResult {
    let parsed: DrainArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, mut rx) = mpsc::channel(DRAIN_BACKLOG);
    let core = person.core().clone();
    let id = core
        .node_drain_start(
            &parsed.cluster_id,
            &parsed.name,
            parsed.options,
            tx,
            &context.window_label,
        )
        .await
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.node_drain_cancel(&id))?;
    let drain = id.clone();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if !stream.channel().send(&event) {
                core.node_drain_cancel(&drain);
                break;
            }
        }
    });
    to_result(&id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrainCancelArgs {
    drain_id: String,
}

async fn node_drain_cancel(context: CallContext, args: Value) -> CommandResult {
    let DrainCancelArgs { drain_id } = parse_args(&args)?;
    let person = context.person().await?;
    person.core().node_drain_cancel(&drain_id);
    to_result(&())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KubeconfigTextArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    expiration_seconds: Option<i64>,
}

/// The answer of `service_account_kubeconfig_text`. No `Debug`: it holds a token.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KubeconfigText {
    kubeconfig: SecretString,
    expires_at: String,
}

/// A kubeconfig for the ServiceAccount, as text for the page to save, when the cluster's
/// ServiceAccount kubeconfig switch is on. Core makes it as the desktop's save does (the
/// switch, a new token, the cluster's address without the server's credential) and writes
/// nothing to disk.
async fn service_account_kubeconfig_text(context: CallContext, args: Value) -> CommandResult {
    let args: KubeconfigTextArgs = parse_args(&args)?;
    let person = context.person().await?;
    let (text, saved) = person
        .core()
        .service_account_kubeconfig_text(
            &args.cluster_id,
            &args.namespace,
            &args.name,
            args.expiration_seconds,
        )
        .await
        .map_err(CommandFailure::Error)?;
    to_result(&KubeconfigText {
        kubeconfig: SecretString::new(text),
        expires_at: saved.expires_at,
    })
}
