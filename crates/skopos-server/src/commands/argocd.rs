//! The web's `argocd` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/argocd.rs`: the Application actions, which core writes
//! through the Kubernetes API of the caller's cluster. Each declares its audit line.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::resources::{ArgoRollbackOptions, ArgoSyncOptions};

use super::args::{answer, parse_args};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};
use crate::audit::AuditTarget;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: none.
pub const LEFT_OUT: &[&str] = &[];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "argocd_sync",
        CommandSpec::new(argocd_sync).audited(sync_audit),
    );
    table.register(
        "argocd_rollback",
        CommandSpec::new(argocd_rollback).audited(rollback_audit),
    );
    table.register(
        "argocd_terminate",
        CommandSpec::new(argocd_terminate).audited(terminate_audit),
    );
    table.register(
        "argocd_refresh",
        CommandSpec::new(argocd_refresh).audited(refresh_audit),
    );
    table.register(
        "argocd_delete",
        CommandSpec::new(argocd_delete).audited(delete_audit),
    );
}

/// The line of an action on one Application: the verb, the cluster, the namespace and the
/// name. Never the options.
fn application_audit(verb: &str, args: &Value) -> AuditTarget {
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind("Application")
        .namespace_at(args, "/namespace")
        .name_at(args, "/name")
}

fn sync_audit(args: &Value) -> AuditTarget {
    application_audit("sync", args)
}

fn rollback_audit(args: &Value) -> AuditTarget {
    application_audit("rollback", args)
}

fn terminate_audit(args: &Value) -> AuditTarget {
    application_audit("terminate", args)
}

fn refresh_audit(args: &Value) -> AuditTarget {
    application_audit("refresh", args)
}

fn delete_audit(args: &Value) -> AuditTarget {
    application_audit("delete", args)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    options: ArgoSyncOptions,
}

async fn argocd_sync(context: CallContext, args: Value) -> CommandResult {
    let args: SyncArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .argocd_sync(&args.cluster_id, &args.namespace, &args.name, &args.options)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RollbackArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    options: ArgoRollbackOptions,
}

async fn argocd_rollback(context: CallContext, args: Value) -> CommandResult {
    let args: RollbackArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .argocd_rollback(&args.cluster_id, &args.namespace, &args.name, &args.options)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplicationArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
}

async fn argocd_terminate(context: CallContext, args: Value) -> CommandResult {
    let args: ApplicationArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .argocd_terminate(&args.cluster_id, &args.namespace, &args.name)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    hard: bool,
}

async fn argocd_refresh(context: CallContext, args: Value) -> CommandResult {
    let args: RefreshArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .argocd_refresh(&args.cluster_id, &args.namespace, &args.name, args.hard)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArgs {
    cluster_id: ClusterId,
    namespace: String,
    name: String,
    cascade: bool,
}

async fn argocd_delete(context: CallContext, args: Value) -> CommandResult {
    let args: DeleteArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .argocd_delete(&args.cluster_id, &args.namespace, &args.name, args.cascade)
            .await,
    )
}
