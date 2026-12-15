//! The web's `access` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/access.rs`: removing a subject from bindings, and reviewing
//! and deciding a certificate signing request, on the caller's own core.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::resources::{
    certificate_request_describe as describe, BindingRef, CsrDecision, RemovalOutcome, SubjectRef,
};

use super::args::{answer, parse_args};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};
use crate::audit::{AuditTarget, RESULT_FAILED};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: `cert_user_create_start`
/// saves the new user's kubeconfig through a save dialog, and client-certificate users are
/// not in the beta (spec 5.14); `cert_user_create_cancel` only cancels such a run.
pub const LEFT_OUT: &[&str] = &["cert_user_create_start", "cert_user_create_cancel"];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "access_subject_remove",
        CommandSpec::new(access_subject_remove).audited(subject_remove_audit),
    );
    table.register("csr_review", CommandSpec::new(csr_review));
    table.register(
        "csr_set_approval",
        CommandSpec::new(csr_set_approval).audited(approval_audit),
    );
    table.register(
        "certificate_request_describe",
        CommandSpec::new(certificate_request_describe),
    );
}

/// The line of `access_subject_remove`: the cluster and the subject (its kind, `User` or
/// `Group`, and its name). The bindings it changed are in the answer, not the line.
fn subject_remove_audit(args: &Value) -> AuditTarget {
    AuditTarget::verb("remove-subject")
        .cluster_at(args, "/clusterId")
        .kind_at(args, "/subject/kind")
        .name_at(args, "/subject/name")
}

/// The line of `csr_set_approval`: `approve` or `deny`, the cluster and the request's name.
fn approval_audit(args: &Value) -> AuditTarget {
    let verb = match args.get("decision").and_then(Value::as_str) {
        Some("Approve") => "approve",
        Some("Deny") => "deny",
        _ => "set-approval",
    };
    AuditTarget::verb(verb)
        .cluster_at(args, "/clusterId")
        .kind("CertificateSigningRequest")
        .name_at(args, "/name")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubjectRemoveArgs {
    cluster_id: ClusterId,
    subject: SubjectRef,
    bindings: Vec<BindingRef>,
}

/// Removes the subject from each binding the person saw, as on the desktop. The call's line
/// says `Failed` when a binding was left as it was (a conflict or an error).
async fn access_subject_remove(context: CallContext, args: Value) -> CommandResult {
    let SubjectRemoveArgs {
        cluster_id,
        subject,
        bindings,
    } = parse_args(&args)?;
    let person = context.person().await?;
    let removals = person
        .core()
        .access_subject_remove(&cluster_id, &subject, &bindings)
        .await;
    if let Ok(removals) = &removals {
        let all_changed = removals.iter().all(|removal| {
            matches!(
                removal.outcome,
                RemovalOutcome::Updated | RemovalOutcome::Deleted
            )
        });
        if !all_changed {
            context.audit_result(RESULT_FAILED);
        }
    }
    answer(removals)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewArgs {
    cluster_id: ClusterId,
    name: String,
}

async fn csr_review(context: CallContext, args: Value) -> CommandResult {
    let ReviewArgs { cluster_id, name } = parse_args(&args)?;
    let person = context.person().await?;
    answer(person.core().csr_review(&cluster_id, &name).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalArgs {
    cluster_id: ClusterId,
    name: String,
    uid: String,
    decision: CsrDecision,
}

async fn csr_set_approval(context: CallContext, args: Value) -> CommandResult {
    let args: ApprovalArgs = parse_args(&args)?;
    let person = context.person().await?;
    answer(
        person
            .core()
            .csr_set_approval(&args.cluster_id, &args.name, &args.uid, args.decision)
            .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribeArgs {
    request: String,
    certificate: Option<String>,
}

/// Reads a certificate signing request (and its certificate, once issued) that the page
/// holds. It parses text only and reaches no cluster, so it does not start the person's core.
async fn certificate_request_describe(_context: CallContext, args: Value) -> CommandResult {
    let DescribeArgs {
        request,
        certificate,
    } = parse_args(&args)?;
    answer(describe(&request, certificate.as_deref()))
}
