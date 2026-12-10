//! Regions and EKS clusters through the `aws` CLI (spec §6.1.6). The CLI's answers pass the
//! same checks as the window's input before any of them reaches another command line.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{os_args, run_aws};
use crate::cloud::cli::{cap, capture, succeeded, Cli};
use crate::cloud::{
    validate, AwsProfile, CloudCluster, CloudProvider, CloudTool, Discovery, LocationFailure,
};
use crate::error::{sanitize_text, CoreResult, ErrorCode, IpcError};

/// How long one listing or one `update-kubeconfig` may take.
pub(crate) const UPDATE_TIMEOUT: Duration = Duration::from_secs(60);
/// Regions listed at once.
const PARALLEL: usize = 4;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Regions {
    regions: Vec<RegionItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RegionItem {
    region_name: String,
}

#[derive(Deserialize)]
struct Clusters {
    clusters: Vec<String>,
}

pub(crate) fn partition(region: &str) -> &'static str {
    if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

pub(crate) fn identity(region: &str, account: &str, name: &str) -> String {
    format!(
        "arn:{}:eks:{region}:{account}:cluster/{name}",
        partition(region)
    )
}

/// Where a profile's account-wide calls go: its own region, else its SSO region.
pub(crate) fn home_region(profile: &AwsProfile) -> String {
    [profile.region.as_deref(), Some(profile.sso_region.as_str())]
        .into_iter()
        .flatten()
        .find(|region| validate::aws_region(region).is_ok())
        .unwrap_or("us-east-1")
        .to_owned()
}

fn parse_regions(stdout: &[u8]) -> CoreResult<Vec<String>> {
    let parsed: Regions = serde_json::from_slice(stdout).map_err(|_| {
        IpcError::new(
            ErrorCode::Internal,
            "aws ec2 describe-regions printed something other than its JSON answer.",
        )
    })?;
    let mut regions: Vec<String> = parsed
        .regions
        .into_iter()
        .map(|item| item.region_name)
        .filter(|region| validate::aws_region(region).is_ok())
        .collect();
    regions.sort();
    regions.dedup();
    Ok(regions)
}

fn parse_clusters(stdout: &[u8]) -> Result<Vec<String>, String> {
    serde_json::from_slice::<Clusters>(stdout)
        .map(|parsed| parsed.clusters)
        .map_err(|_| {
            "aws eks list-clusters printed something other than its JSON answer.".to_owned()
        })
}

/// The regions enabled for the profile's account.
pub(crate) async fn regions(cli: &Cli, profile: &AwsProfile) -> CoreResult<Vec<String>> {
    let region = home_region(profile);
    let args = os_args(&[
        "ec2",
        "describe-regions",
        "--profile",
        &profile.name,
        "--region",
        &region,
        "--output",
        "json",
    ]);
    let output = run_aws(cli, args, UPDATE_TIMEOUT, CancellationToken::new()).await?;
    parse_regions(&output.stdout)
}

/// The EKS clusters in `regions`, four regions at a time. `added` holds the identities the
/// catalog already has from an earlier import.
pub(crate) async fn discover(
    cli: &Cli,
    profile: &AwsProfile,
    regions: Vec<String>,
    added: &HashSet<String>,
) -> CoreResult<Discovery> {
    let program = cli.require(CloudTool::Aws)?;
    let env = cli.aws_env();
    let gate = Arc::new(Semaphore::new(PARALLEL));
    let mut tasks = JoinSet::new();
    for region in regions {
        // Owned values only: the tasks outlive this borrow of `cli` and `profile`.
        let (program, env, gate, name) = (
            program.clone(),
            env.clone(),
            gate.clone(),
            profile.name.clone(),
        );
        tasks.spawn(async move {
            let _permit = gate.acquire_owned().await;
            let args = os_args(&[
                "eks",
                "list-clusters",
                "--profile",
                &name,
                "--region",
                &region,
                "--output",
                "json",
            ]);
            let ran = capture(
                &program,
                args,
                env,
                UPDATE_TIMEOUT,
                CancellationToken::new(),
            )
            .await
            .and_then(|output| succeeded("aws", output));
            let listed = match ran {
                Ok(output) => parse_clusters(&output.stdout),
                Err(error) => Err(error.message),
            };
            (region, listed)
        });
    }
    let mut clusters = Vec::new();
    let mut failures = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((region, listed)) = joined else {
            continue;
        };
        let names = match listed {
            Ok(names) => names,
            Err(message) => {
                failures.push(LocationFailure {
                    location: region,
                    message,
                });
                continue;
            }
        };
        for name in names {
            if validate::eks_cluster_name(&name).is_err() {
                failures.push(LocationFailure {
                    location: region.clone(),
                    message: format!(
                        "The CLI listed a cluster whose name is not valid: {}",
                        cap(&sanitize_text(&name), 100)
                    ),
                });
                continue;
            }
            let identity = identity(&region, &profile.account_id, &name);
            clusters.push(CloudCluster {
                provider: CloudProvider::Aws,
                already_added: added.contains(&identity),
                identity,
                context_name: format!("{}/{name}", profile.name),
                location: region.clone(),
                profile: profile.name.clone(),
                resource_group: None,
                project: None,
                name,
            });
        }
    }
    clusters.sort_by(|a, b| (&a.location, &a.name).cmp(&(&b.location, &b.name)));
    failures.sort_by(|a, b| a.location.cmp(&b.location));
    Ok(Discovery { clusters, failures })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_and_partitions() {
        assert_eq!(
            identity("us-east-1", "111122223333", "web"),
            "arn:aws:eks:us-east-1:111122223333:cluster/web"
        );
        assert_eq!(
            identity("cn-north-1", "111122223333", "web"),
            "arn:aws-cn:eks:cn-north-1:111122223333:cluster/web"
        );
        assert_eq!(partition("us-gov-west-1"), "aws-us-gov");
    }

    #[test]
    fn parses_the_cli_answers() {
        let regions = parse_regions(br#"{"Regions":[{"RegionName":"us-east-1","Endpoint":"x"},{"RegionName":"../x"},{"RegionName":"eu-west-1"}]}"#).unwrap();
        assert_eq!(regions, ["eu-west-1", "us-east-1"]);
        assert!(parse_regions(b"not json").is_err());
        assert_eq!(
            parse_clusters(br#"{"clusters":["a","b"]}"#).unwrap(),
            ["a", "b"]
        );
        assert!(parse_clusters(b"[]").is_err());
    }

    #[test]
    fn home_region_falls_back() {
        let mut profile = AwsProfile {
            name: "p".into(),
            sso_session: None,
            start_url: "https://x.awsapps.com/start".into(),
            sso_region: "eu-west-1".into(),
            account_id: "111122223333".into(),
            role_name: "R".into(),
            region: Some("ap-south-1".into()),
        };
        assert_eq!(home_region(&profile), "ap-south-1");
        profile.region = Some("junk".into());
        assert_eq!(home_region(&profile), "eu-west-1");
        profile.sso_region = "junk".into();
        assert_eq!(home_region(&profile), "us-east-1");
    }
}
