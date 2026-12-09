//! The checks every value passes before it reaches a command line (spec §10.2). The UI checks
//! the same rules first, so these messages are what a person sees.

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

use crate::error::{CoreResult, ErrorCode, IpcError};

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the validation patterns are valid")
}

static NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$"));
static AWS_REGION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[a-z]{2}(-[a-z]+)+-[0-9]{1,2}$"));
static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[0-9]{12}$"));
static ROLE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9_+=,.@-]{1,64}$"));
static CONTEXT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z0-9][A-Za-z0-9._/@:-]{0,252}$"));
static EKS_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,99}$"));

const MAX_URL: usize = 2048;

fn invalid(message: String) -> IpcError {
    IpcError::new(ErrorCode::InvalidInput, message)
}

/// An SSO session, profile or configuration name.
pub fn profile_name(value: &str) -> CoreResult<()> {
    if NAME.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{value}\" is not a valid name. Use letters, digits, '.', '_' and '-', start with a \
         letter or digit, and use at most 64 characters."
    )))
}

/// An IAM Identity Center start URL. Returns it trimmed.
pub fn start_url(value: &str) -> CoreResult<String> {
    let value = value.trim();
    let refuse = || {
        invalid(
            "The start URL must be an https URL, such as https://example.awsapps.com/start."
                .to_owned(),
        )
    };
    if value.is_empty() || value.len() > MAX_URL {
        return Err(refuse());
    }
    // Url::parse drops tab, CR and LF and percent-encodes spaces, so reject them here: the
    // returned value is written into an [sso-session] section and must not carry a newline.
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(refuse());
    }
    let url = Url::parse(value).map_err(|_| refuse())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(refuse());
    }
    if url.host_str().is_none() {
        return Err(refuse());
    }
    Ok(value.to_owned())
}

pub fn aws_region(value: &str) -> CoreResult<()> {
    if AWS_REGION.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{value}\" is not an AWS region, such as us-east-1."
    )))
}

pub fn aws_account_id(value: &str) -> CoreResult<()> {
    if ACCOUNT.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{value}\" is not an AWS account ID: it has 12 digits."
    )))
}

pub fn aws_role_name(value: &str) -> CoreResult<()> {
    if ROLE.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!("\"{value}\" is not a valid role name.")))
}

pub fn context_name(value: &str) -> CoreResult<()> {
    if CONTEXT.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{value}\" is not a valid context name. Use letters, digits and . _ / @ : -, and start \
         with a letter or digit."
    )))
}

pub fn eks_cluster_name(value: &str) -> CoreResult<()> {
    if EKS_CLUSTER.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{value}\" is not a valid EKS cluster name."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in ["corp", "prod-admin", "a.b_c-1", "A1", &"x".repeat(64)] {
            assert!(profile_name(good).is_ok(), "{good}");
        }
        for bad in ["", "-x", ".x", "a b", "a/b", "ä", &"x".repeat(65), "a;b"] {
            let error = profile_name(bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn start_urls() {
        assert_eq!(
            start_url(" https://example.awsapps.com/start ").unwrap(),
            "https://example.awsapps.com/start"
        );
        for bad in [
            "http://example.awsapps.com/start",
            "https://user:pw@example.awsapps.com/start",
            "example.awsapps.com/start",
            "",
            "https://a.com/\nfoo",
            "https://a.com/\rfoo",
            "https://a.com/\tfoo",
            "https://a.com/a b",
        ] {
            assert!(start_url(bad).is_err(), "{bad:?}");
        }
        let long = format!("https://example.com/{}", "a".repeat(2048));
        assert!(start_url(&long).is_err());
    }

    #[test]
    fn regions_accounts_roles_contexts_clusters() {
        for good in [
            "us-east-1",
            "eu-central-2",
            "us-gov-west-1",
            "cn-north-1",
            "ap-southeast-10",
        ] {
            assert!(aws_region(good).is_ok(), "{good}");
        }
        for bad in ["us-east", "US-EAST-1", "../x", "us east 1", "us-east-123"] {
            assert!(aws_region(bad).is_err(), "{bad}");
        }
        assert!(aws_account_id("111122223333").is_ok());
        for bad in ["11112222333", "1111222233334", "11112222333x"] {
            assert!(aws_account_id(bad).is_err(), "{bad}");
        }
        for good in ["AdministratorAccess", "Read+Only=1,a.b@c-d_e"] {
            assert!(aws_role_name(good).is_ok(), "{good}");
        }
        for bad in ["", "a b", "a/b", &"r".repeat(65)] {
            assert!(aws_role_name(bad).is_err(), "{bad}");
        }
        for good in ["prod-admin/web", "a@b:c/d.e_f-g"] {
            assert!(context_name(good).is_ok(), "{good}");
        }
        for bad in ["", "/web", "a b", "a\\b", &"c".repeat(254)] {
            assert!(context_name(bad).is_err(), "{bad}");
        }
        for good in ["web", "web_1-a", &"w".repeat(100)] {
            assert!(eks_cluster_name(good).is_ok(), "{good}");
        }
        for bad in ["", "-web", "web app", "web.1", &"w".repeat(101)] {
            assert!(eks_cluster_name(bad).is_err(), "{bad}");
        }
    }
}
