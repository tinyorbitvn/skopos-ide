//! The identifiers of web spec §5.11, checked against each cloud's documented pattern before
//! any address is built from them. Each pattern is anchored and uses ASCII classes except where
//! the cloud allows Unicode letters (Azure resource groups).

use std::sync::LazyLock;

use regex::Regex;

use crate::error::{CoreResult, ErrorCode, IpcError};

pub const REGION_REFUSED: &str = "The region must be an AWS commercial region such as eu-west-1. Other partitions, such as China and GovCloud, are not supported in this beta.";
pub const EKS_CLUSTER_REFUSED: &str = "The EKS cluster name must be 1 to 100 letters, digits, hyphens and underscores, starting with a letter or digit.";
pub const ROLE_ARN_REFUSED: &str = "The role ARN must be an IAM role ARN in the aws partition, such as arn:aws:iam::111122223333:role/viewer.";
pub const RESOURCE_GROUP_REFUSED: &str = "The resource group must be 1 to 90 letters, digits, underscores, hyphens, periods and parentheses, and must not end with a period.";
pub const AKS_CLUSTER_REFUSED: &str = "The AKS cluster name must be 1 to 63 letters, digits, hyphens and underscores, starting and ending with a letter or digit.";
pub const GCP_PROJECT_REFUSED: &str = "The project must be a Google Cloud project ID: 6 to 30 lowercase letters, digits and hyphens, starting with a letter and not ending with a hyphen.";
pub const GCP_LOCATION_REFUSED: &str = "The location must be a Google Cloud region such as europe-west1 or a zone such as europe-west1-b.";
pub const GKE_CLUSTER_REFUSED: &str = "The GKE cluster name must be 1 to 40 lowercase letters, digits and hyphens, starting with a letter and ending with a letter or digit.";

/// The longest role ARN STS takes.
const ROLE_ARN_CHARS: usize = 2048;

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the identifier patterns are valid")
}

static AWS_REGION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:us|eu|ap|sa|ca|me|af|il|mx)-[a-z]+-[0-9]+$"));
static EKS_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[0-9A-Za-z][A-Za-z0-9_-]{0,99}$"));
static ROLE_ARN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^arn:aws:iam::[0-9]{12}:role/(?:[!-~]+/)?[A-Za-z0-9_+=,.@-]{1,64}$")
});
static GUID: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$")
});
static RESOURCE_GROUP: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[\p{Lu}\p{Ll}\p{Lt}\p{Lm}\p{Lo}\p{Nd}_.()-]{1,90}$"));
static AKS_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z0-9](?:[A-Za-z0-9_-]{0,61}[A-Za-z0-9])?$"));
static GCP_PROJECT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[a-z][a-z0-9-]{4,28}[a-z0-9]$"));
static GCP_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[a-z]+-[a-z]+[0-9]+(?:-[a-z])?$"));
static GKE_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[a-z](?:[a-z0-9-]{0,38}[a-z0-9])?$"));

fn check(pattern: &Regex, value: &str, refused: &str) -> CoreResult<()> {
    if pattern.is_match(value) {
        Ok(())
    } else {
        Err(IpcError::new(ErrorCode::InvalidInput, refused))
    }
}

pub fn aws_region(value: &str) -> CoreResult<()> {
    check(&AWS_REGION, value, REGION_REFUSED)
}

pub fn eks_cluster_name(value: &str) -> CoreResult<()> {
    check(&EKS_CLUSTER, value, EKS_CLUSTER_REFUSED)
}

pub fn aws_role_arn(value: &str) -> CoreResult<()> {
    if value.len() > ROLE_ARN_CHARS {
        return Err(IpcError::new(ErrorCode::InvalidInput, ROLE_ARN_REFUSED));
    }
    check(&ROLE_ARN, value, ROLE_ARN_REFUSED)
}

/// A GUID such as a subscription, tenant or application ID; `what` names it in the message.
pub fn azure_id(what: &str, value: &str) -> CoreResult<()> {
    check(
        &GUID,
        value,
        &format!("The {what} must be a GUID such as 00000000-0000-0000-0000-000000000000."),
    )
}

pub fn azure_resource_group(value: &str) -> CoreResult<()> {
    if value.ends_with('.') {
        return Err(IpcError::new(
            ErrorCode::InvalidInput,
            RESOURCE_GROUP_REFUSED,
        ));
    }
    check(&RESOURCE_GROUP, value, RESOURCE_GROUP_REFUSED)
}

pub fn aks_cluster_name(value: &str) -> CoreResult<()> {
    check(&AKS_CLUSTER, value, AKS_CLUSTER_REFUSED)
}

pub fn gcp_project(value: &str) -> CoreResult<()> {
    check(&GCP_PROJECT, value, GCP_PROJECT_REFUSED)
}

pub fn gcp_location(value: &str) -> CoreResult<()> {
    check(&GCP_LOCATION, value, GCP_LOCATION_REFUSED)
}

pub fn gke_cluster_name(value: &str) -> CoreResult<()> {
    check(&GKE_CLUSTER, value, GKE_CLUSTER_REFUSED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(result: CoreResult<()>) -> String {
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        error.message
    }

    #[test]
    fn aws_identifiers_follow_the_documented_patterns() {
        for region in [
            "eu-west-1",
            "us-east-1",
            "ap-southeast-5",
            "ca-west-1",
            "il-central-1",
            "mx-central-1",
        ] {
            assert!(aws_region(region).is_ok(), "{region}");
        }
        for region in [
            "cn-north-1",
            "us-gov-west-1",
            "us-isob-east-1",
            "EU-WEST-1",
            "eu-west-1 ",
            "eu-west-1/x",
            "",
        ] {
            assert_eq!(refused(aws_region(region)), REGION_REFUSED, "{region}");
        }

        let longest = "a".repeat(100);
        for name in ["prod-eu", "a", "0cluster", "my_cluster", longest.as_str()] {
            assert!(eks_cluster_name(name).is_ok(), "{name}");
        }
        let too_long = "a".repeat(101);
        for name in ["-bad", "_bad", "", "a b", "a.b", "a/b", too_long.as_str()] {
            assert_eq!(
                refused(eks_cluster_name(name)),
                EKS_CLUSTER_REFUSED,
                "{name}"
            );
        }

        for arn in [
            "arn:aws:iam::444455556666:role/viewer",
            "arn:aws:iam::444455556666:role/team/app/viewer",
            "arn:aws:iam::444455556666:role/a+b=c,d.e@f-g_h",
        ] {
            assert!(aws_role_arn(arn).is_ok(), "{arn}");
        }
        let long_name = format!("arn:aws:iam::444455556666:role/{}", "r".repeat(65));
        for arn in [
            "arn:aws-cn:iam::444455556666:role/viewer",
            "arn:aws-us-gov:iam::444455556666:role/viewer",
            "arn:aws:iam::44445555666:role/viewer",
            "arn:aws:iam::444455556666:user/viewer",
            "arn:aws:iam::444455556666:role/",
            "arn:aws:iam::444455556666:role/viewer\n",
            long_name.as_str(),
        ] {
            assert_eq!(refused(aws_role_arn(arn)), ROLE_ARN_REFUSED, "{arn}");
        }
    }

    #[test]
    fn azure_identifiers_follow_the_documented_patterns() {
        for id in [
            "00000000-0000-0000-0000-000000000000",
            "AAAABBBB-0000-cccc-1111-dddd2222eeee",
        ] {
            assert!(azure_id("subscription ID", id).is_ok(), "{id}");
        }
        for id in [
            "0000",
            "{00000000-0000-0000-0000-000000000000}",
            " 00000000-0000-0000-0000-000000000000",
            "contoso.onmicrosoft.com",
        ] {
            assert_eq!(
                refused(azure_id("subscription ID", id)),
                "The subscription ID must be a GUID such as 00000000-0000-0000-0000-000000000000.",
                "{id}"
            );
        }

        let longest = "g".repeat(90);
        for group in ["rg-prod", "rg(prod)", "grupo-ñ", "Rg.1_x", longest.as_str()] {
            assert!(azure_resource_group(group).is_ok(), "{group}");
        }
        let too_long = "g".repeat(91);
        for group in ["rg.", "", "a b", "rg/prod", "rg%2Fprod", too_long.as_str()] {
            assert_eq!(
                refused(azure_resource_group(group)),
                RESOURCE_GROUP_REFUSED,
                "{group}"
            );
        }

        for name in ["a", "prod-aks", "Prod_AKS1"] {
            assert!(aks_cluster_name(name).is_ok(), "{name}");
        }
        let too_long = "a".repeat(64);
        for name in ["-a", "a-", "a_", "a.b", "", too_long.as_str()] {
            assert_eq!(
                refused(aks_cluster_name(name)),
                AKS_CLUSTER_REFUSED,
                "{name}"
            );
        }
    }

    #[test]
    fn google_identifiers_follow_the_documented_patterns() {
        for project in ["my-project-123", "abcdef"] {
            assert!(gcp_project(project).is_ok(), "{project}");
        }
        let too_long = format!("p{}", "a".repeat(30));
        for project in [
            "My-Project",
            "abcde",
            "project-",
            "1project",
            "example.com:project",
            too_long.as_str(),
        ] {
            assert_eq!(
                refused(gcp_project(project)),
                GCP_PROJECT_REFUSED,
                "{project}"
            );
        }

        for location in [
            "europe-west1",
            "us-central1",
            "us-central1-a",
            "northamerica-northeast1",
        ] {
            assert!(gcp_location(location).is_ok(), "{location}");
        }
        for location in [
            "europe_west1",
            "Europe-west1",
            "us-central1-",
            "us-central1-ab",
            "global",
            "europe-west1/x",
        ] {
            assert_eq!(
                refused(gcp_location(location)),
                GCP_LOCATION_REFUSED,
                "{location}"
            );
        }

        let longest = format!("g{}", "a".repeat(39));
        for name in ["prod-gke", "a", longest.as_str()] {
            assert!(gke_cluster_name(name).is_ok(), "{name}");
        }
        let too_long = format!("g{}", "a".repeat(40));
        for name in ["Prod", "1abc", "abc-", "a_b", "", too_long.as_str()] {
            assert_eq!(
                refused(gke_cluster_name(name)),
                GKE_CLUSTER_REFUSED,
                "{name}"
            );
        }
    }
}
