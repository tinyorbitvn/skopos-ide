//! Azure through the `az` CLI (spec §6.2): the signed-in account, the wizard's `az login`, the
//! subscriptions and AKS discovery. Every value from the window or the CLI passes `validate`
//! before it reaches a command line; display names never do. Core never reads the CLI's token
//! cache.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::aws::os_args;
use super::cli::{cap, capture, succeeded, Cli};
use super::import::{self, AksUser};
use super::runs::{RunCommand, RunKind};
use super::{
    validate, AzureSubscription, AzureSubscriptionRef, CloudCluster, CloudProvider, CloudTool,
    Discovery, LocationFailure, PreparedCredential, SignInStatus,
};
use crate::error::{sanitize_text, CoreResult, ErrorCode, IpcError};
use crate::process::ProcessOutput;

/// How long one `az` run other than `az login` may take.
pub(crate) const AZ_TIMEOUT: Duration = Duration::from_secs(60);

/// The resource group in an ARM id, in any case. The CLI's own `resourceGroup` comes from the
/// id the same way (facts §1).
static RESOURCE_GROUP_IN_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^/subscriptions/[^/]+/resourcegroups/([^/]+)").expect("a valid pattern")
});

/// An AKS cluster's identity: its resource id in lowercase (plan deviation 21).
pub(crate) fn identity(subscription: &str, resource_group: &str, name: &str) -> String {
    format!(
        "/subscriptions/{subscription}/resourcegroups/{resource_group}/providers/microsoft.containerservice/managedclusters/{name}"
    )
    .to_lowercase()
}

fn resource_group_from_id(id: &str) -> Option<String> {
    RESOURCE_GROUP_IN_ID
        .captures(id)?
        .get(1)
        .map(|group| group.as_str().to_owned())
}

fn text(item: &Value, key: &str) -> Option<String> {
    item.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// A value the rules refused, as a message may quote it.
fn shown(value: &str) -> String {
    cap(&sanitize_text(value), 100)
}

/// Runs `az` with the config folder core uses. A run that exits with an error is still `Ok`.
pub(crate) async fn run_az(cli: &Cli, args: &[&str]) -> CoreResult<ProcessOutput> {
    let program = cli.require(CloudTool::Az)?;
    capture(
        &program,
        os_args(args),
        cli.azure_env(),
        AZ_TIMEOUT,
        CancellationToken::new(),
    )
    .await
}

/// Signed in when `az account show` exits 0 (spec §6.2); the account is its `user.name`
/// (plan deviation 25). A CLI that cannot run at all is an error.
pub(crate) async fn status(cli: &Cli) -> CoreResult<SignInStatus> {
    let output = run_az(cli, &["account", "show", "--output", "json"]).await?;
    if !output.success() {
        return Ok(SignInStatus {
            signed_in: false,
            expires_at: None,
            account: None,
        });
    }
    Ok(SignInStatus {
        signed_in: true,
        expires_at: None,
        account: account_name(&output.stdout),
    })
}

/// `user.name` of `az account show`'s JSON (azure-cli `profile.py`: `_USER_ENTITY`,
/// `_USER_NAME`).
fn account_name(stdout: &[u8]) -> Option<String> {
    let account: Value = serde_json::from_slice(stdout).ok()?;
    let name = account.get("user")?.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| cap(&sanitize_text(name), 200))
}

/// The wizard's `az login`. The subscription selector is off, since the run has no terminal to
/// answer it (phase 1 deviation 17).
pub(crate) fn sign_in_command(cli: &Cli) -> CoreResult<RunCommand> {
    let mut env = cli.azure_env();
    env.push(("AZURE_CORE_LOGIN_EXPERIENCE_V2".into(), "off".into()));
    Ok(RunCommand {
        program: cli.require(CloudTool::Az)?,
        args: os_args(&["login"]),
        env,
        tool: "az login".to_owned(),
        kind: RunKind::SignIn,
    })
}

/// The enabled subscriptions the CLI is signed in to (plan deviation 26). Signed out, the CLI
/// prints `[]` (facts §4), which is an empty list.
pub(crate) async fn subscriptions(cli: &Cli) -> CoreResult<Vec<AzureSubscription>> {
    let output = run_az(cli, &["account", "list", "--output", "json"])
        .await
        .and_then(|output| succeeded("az", output))?;
    parse_subscriptions(&output.stdout)
        .map_err(|message| IpcError::new(ErrorCode::Internal, message))
}

/// Entries whose `state` is `Enabled` and whose `id` is a GUID, once each, by name. The field
/// names are azure-cli `profile.py`'s (`id`, `name`, `tenantId`, `isDefault`, `state`).
fn parse_subscriptions(stdout: &[u8]) -> Result<Vec<AzureSubscription>, String> {
    let items: Vec<Value> = serde_json::from_slice(stdout)
        .map_err(|_| "az account list printed something other than its JSON answer.".to_owned())?;
    let mut found: Vec<AzureSubscription> = Vec::new();
    for item in &items {
        if text(item, "state").as_deref() != Some("Enabled") {
            continue;
        }
        let Some(id) = text(item, "id").map(|id| id.to_ascii_lowercase()) else {
            continue;
        };
        if validate::azure_subscription_id(&id).is_err() || found.iter().any(|s| s.id == id) {
            continue;
        }
        let name = text(item, "name")
            .map(|name| cap(&sanitize_text(name.trim()), 100))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
        found.push(AzureSubscription {
            tenant_id: text(item, "tenantId")
                .map(|tenant| cap(&sanitize_text(&tenant), 64))
                .unwrap_or_default(),
            is_default: item
                .get("isDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            name,
            id,
        });
    }
    found.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
    Ok(found)
}

/// The AKS clusters in each subscription (spec §6.2), one `az aks list` at a time (plan
/// deviation 26). `subscriptions` are checked and in lowercase already; `added` holds the
/// identities already in the catalog.
pub(crate) async fn discover(
    cli: &Cli,
    subscriptions: Vec<AzureSubscriptionRef>,
    added: &HashSet<String>,
) -> CoreResult<Discovery> {
    let program = cli.require(CloudTool::Az)?;
    let env = cli.azure_env();
    let mut clusters = Vec::new();
    let mut failures = Vec::new();
    for subscription in subscriptions {
        let args = os_args(&[
            "aks",
            "list",
            "--subscription",
            &subscription.id,
            "--output",
            "json",
        ]);
        let listed = capture(
            &program,
            args,
            env.clone(),
            AZ_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .and_then(|output| succeeded("az", output))
        .map_err(|error| error.message)
        .and_then(|output| parse_listing(&output.stdout));
        let items = match listed {
            Ok(items) => items,
            Err(message) => {
                failures.push(LocationFailure {
                    location: subscription.id.clone(),
                    message,
                });
                continue;
            }
        };
        for item in &items {
            match listed_cluster(&subscription, item, added) {
                Ok(cluster) => clusters.push(cluster),
                Err(message) => failures.push(LocationFailure {
                    location: subscription.id.clone(),
                    message,
                }),
            }
        }
    }
    clusters.sort_by(|a, b| {
        (&a.profile, &a.name, &a.identity).cmp(&(&b.profile, &b.name, &b.identity))
    });
    failures.sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
    Ok(Discovery { clusters, failures })
}

fn parse_listing(stdout: &[u8]) -> Result<Vec<Value>, String> {
    serde_json::from_slice(stdout)
        .map_err(|_| "az aks list printed something other than its JSON answer.".to_owned())
}

/// One `az aks list` entry, if every value passes the rules. Only `name`, `resourceGroup`,
/// `location` and `id` are read (spec §6.2).
fn listed_cluster(
    subscription: &AzureSubscriptionRef,
    item: &Value,
    added: &HashSet<String>,
) -> Result<CloudCluster, String> {
    let name = text(item, "name").unwrap_or_default();
    if validate::aks_cluster_name(&name).is_err() {
        return Err(format!(
            "The CLI listed a cluster whose name is not valid: {}",
            shown(&name)
        ));
    }
    let id = text(item, "id").unwrap_or_default();
    let group = text(item, "resourceGroup")
        .or_else(|| resource_group_from_id(&id))
        .unwrap_or_default();
    if validate::azure_resource_group(&group).is_err() {
        return Err(format!(
            "The CLI listed the cluster {name} with a resource group that is not valid: {}",
            shown(&group)
        ));
    }
    let location = text(item, "location").unwrap_or_default();
    if validate::azure_location(&location).is_err() {
        return Err(format!(
            "The CLI listed the cluster {name} with a location that is not valid: {}",
            shown(&location)
        ));
    }
    let identity = identity(&subscription.id, &group, &name);
    if id.to_lowercase() != identity {
        return Err(format!(
            "The CLI listed the cluster {name} with a resource ID outside its subscription and \
             resource group."
        ));
    }
    let segment = validate::context_segment(&subscription.name);
    let prefix = if segment.is_empty() {
        subscription.id.clone()
    } else {
        segment
    };
    Ok(CloudCluster {
        provider: CloudProvider::Azure,
        already_added: added.contains(&identity),
        identity,
        context_name: format!("{prefix}/{name}"),
        location,
        profile: subscription.id.clone(),
        resource_group: Some(group),
        project: None,
        name,
    })
}

/// Writes `cluster`'s kubeconfig to `file` with `az aks get-credentials`, converts its user to
/// the Azure CLI's sign-in when needed, then renames and checks it (spec §6.2, §7.2, plan
/// deviation 27). `cluster` passed `check_cluster`; its subscription is in lowercase.
pub(crate) async fn prepare(
    cli: &Cli,
    az: &Path,
    kubelogin: &Path,
    cluster: &CloudCluster,
    context_name: &str,
    file: &Path,
) -> Result<PreparedCredential, String> {
    let group = cluster.resource_group.as_deref().unwrap_or_default();
    let mut args = os_args(&[
        "aks",
        "get-credentials",
        "--subscription",
        &cluster.profile,
        "--resource-group",
        group,
        "--name",
        &cluster.name,
        "--file",
    ]);
    args.push(file.as_os_str().to_owned());
    capture(
        az,
        args,
        cli.azure_env(),
        AZ_TIMEOUT,
        CancellationToken::new(),
    )
    .await
    .and_then(|output| succeeded("az", output))
    .map_err(|error| error.message)?;

    let staged = file.to_path_buf();
    let user = crate::blocking::blocking(move || Ok(import::aks_user_in(&staged)))
        .await
        .map_err(|error| error.message)??;
    if user == AksUser::Convert {
        let mut args = os_args(&["convert-kubeconfig", "-l", "azurecli", "--kubeconfig"]);
        args.push(file.as_os_str().to_owned());
        capture(
            kubelogin,
            args,
            Vec::new(),
            AZ_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .and_then(|output| succeeded("kubelogin", output))
        .map_err(|error| error.message)?;
    }

    let (file, name) = (file.to_path_buf(), context_name.to_owned());
    crate::blocking::blocking(move || Ok(import::post_process(&file, &name, CloudProvider::Azure)))
        .await
        .map_err(|error| error.message)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_is_the_user_name() {
        let shown = br#"{"id":"0b1f6471-1bf0-4dda-aec3-111122223333","user":{"name":"dev@example.com","type":"user"}}"#;
        assert_eq!(account_name(shown).as_deref(), Some("dev@example.com"));
        assert_eq!(account_name(br#"{"user":{"name":"  "}}"#), None);
        assert_eq!(account_name(br#"{"id":"x"}"#), None);
        assert_eq!(account_name(b"not json"), None);
    }

    #[test]
    fn identities_ignore_case() {
        let id = identity(
            "0B1F6471-1BF0-4DDA-AEC3-111122223333",
            "RG-Web(Prod)",
            "AKS-Web",
        );
        assert_eq!(
            id,
            "/subscriptions/0b1f6471-1bf0-4dda-aec3-111122223333/resourcegroups/rg-web(prod)/providers/microsoft.containerservice/managedclusters/aks-web"
        );
        assert_eq!(
            identity(
                "0b1f6471-1bf0-4dda-aec3-111122223333",
                "rg-web(prod)",
                "aks-web"
            ),
            id
        );
    }

    #[test]
    fn resource_groups_come_from_the_id_in_any_case() {
        assert_eq!(
            resource_group_from_id(
                "/subscriptions/s/resourceGroups/rg-Web/providers/p/managedClusters/a"
            )
            .as_deref(),
            Some("rg-Web")
        );
        assert_eq!(
            resource_group_from_id("/SUBSCRIPTIONS/s/RESOURCEGROUPS/rg/providers/p").as_deref(),
            Some("rg")
        );
        assert_eq!(resource_group_from_id("/subscriptions/s"), None);
    }

    #[test]
    fn subscriptions_keep_enabled_guids_once() {
        let listed = br#"[
          {"id":"0B1F6471-1BF0-4DDA-AEC3-111122223333","name":"Prod","tenantId":"t","isDefault":true,"state":"Enabled"},
          {"id":"0b1f6471-1bf0-4dda-aec3-111122223333","name":"Prod again","state":"Enabled"},
          {"id":"00000000-0000-0000-0000-000000000003","name":"Old","state":"Disabled"},
          {"id":"00000000-0000-0000-0000-000000000004","name":"Late","state":"Warned"},
          {"id":"not-a-guid","name":"Odd","state":"Enabled"},
          {"id":"00000000-0000-0000-0000-000000000005","state":"Enabled","isDefault":"yes"},
          "not an object"
        ]"#;
        let found = parse_subscriptions(listed).unwrap();
        assert_eq!(
            found,
            [
                AzureSubscription {
                    id: "00000000-0000-0000-0000-000000000005".into(),
                    name: "00000000-0000-0000-0000-000000000005".into(),
                    tenant_id: String::new(),
                    is_default: false,
                },
                AzureSubscription {
                    id: "0b1f6471-1bf0-4dda-aec3-111122223333".into(),
                    name: "Prod".into(),
                    tenant_id: "t".into(),
                    is_default: true,
                },
            ]
        );
        assert!(parse_subscriptions(b"[]").unwrap().is_empty());
        assert!(parse_subscriptions(b"{}").is_err());
    }

    #[test]
    fn listed_clusters_pass_the_rules() {
        let prod = AzureSubscriptionRef {
            id: "0b1f6471-1bf0-4dda-aec3-111122223333".into(),
            name: "测试".into(),
        };
        let id = "/subscriptions/0B1F6471-1BF0-4DDA-AEC3-111122223333/resourceGroups/RG-Web(prod)/providers/Microsoft.ContainerService/managedClusters/aks-web";
        let added: HashSet<String> = [id.to_lowercase()].into();
        let item = serde_json::json!({ "name": "aks-web", "location": "westeurope", "id": id });
        let cluster = listed_cluster(&prod, &item, &added).unwrap();
        assert_eq!(cluster.resource_group.as_deref(), Some("RG-Web(prod)"));
        // A subscription name with nothing left falls back to its id.
        assert_eq!(
            cluster.context_name,
            "0b1f6471-1bf0-4dda-aec3-111122223333/aks-web"
        );
        assert!(cluster.already_added);
        let moved = serde_json::json!({ "name": "aks-web", "resourceGroup": "rg-other", "location": "westeurope", "id": id });
        assert!(listed_cluster(&prod, &moved, &added)
            .unwrap_err()
            .contains("resource ID"));
        let dot = serde_json::json!({ "name": "aks-web", "resourceGroup": "rg.", "location": "westeurope", "id": id });
        assert!(listed_cluster(&prod, &dot, &added)
            .unwrap_err()
            .contains("rg."));
        let nowhere = serde_json::json!({ "name": "aks-web", "resourceGroup": "RG-Web(prod)", "location": "../x", "id": id });
        assert!(listed_cluster(&prod, &nowhere, &added).is_err());
    }
}
