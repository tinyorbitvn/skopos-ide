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
static AZURE_ID: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$")
});
/// `Char.IsLetterOrDigit` is these six Unicode categories (Azure naming rules).
static RESOURCE_GROUP: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[\p{Lu}\p{Ll}\p{Lt}\p{Lm}\p{Lo}\p{Nd}_.()-]{1,90}$"));
static AKS_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z0-9](?:[A-Za-z0-9_-]{0,61}[A-Za-z0-9])?$"));
static AZURE_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z0-9](?:[A-Za-z0-9 -]{0,62}[A-Za-z0-9])?$"));

/// gcloud's own rule for configuration names, capped at 64 (plan deviation 53).
static GCLOUD_CONFIGURATION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[a-z][a-z0-9-]{0,63}$"));
/// The documented project ID rule without its length, with an optional `domain:` prefix (plan
/// deviation 45).
static GCP_PROJECT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?:[a-z0-9](?:[a-z0-9.-]{0,61}[a-z0-9])?:)?[a-z](?:[a-z0-9-]{0,62}[a-z0-9])?$")
});
static GKE_CLUSTER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[a-z](?:[a-z0-9-]{0,98}[a-z0-9])?$"));
static GCP_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$"));

/// The longest account core passes to gcloud (plan deviation 36).
const GCLOUD_ACCOUNT_LIMIT: usize = 512;

/// The longest context-name segment made from a display name (plan deviation 23).
const SEGMENT_LIMIT: usize = 64;

/// A refused value as an Azure rule's message quotes it: sanitized and capped, because these
/// rules also run on values the window sends (Global Constraints, "Errors and logs").
fn shown(value: &str) -> String {
    super::cli::cap(&crate::error::sanitize_text(value), 100)
}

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

/// An Azure subscription id: a GUID (plan deviation 33).
pub fn azure_subscription_id(value: &str) -> CoreResult<()> {
    if AZURE_ID.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not an Azure subscription ID, such as \
         00000000-0000-0000-0000-000000000000.",
        shown(value)
    )))
}

/// 1-90 letters or digits in any script, `_ - . ( )`, no `.` at the end, and no `-` at the
/// start, so the value can never read as an option of the command it is passed to (deviation 33).
pub fn azure_resource_group(value: &str) -> CoreResult<()> {
    if RESOURCE_GROUP.is_match(value) && !value.ends_with('.') && !value.starts_with('-') {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a valid resource group name.",
        shown(value)
    )))
}

/// 1-63 letters, digits, `_` and `-`, starting and ending with a letter or digit.
pub fn aks_cluster_name(value: &str) -> CoreResult<()> {
    if AKS_CLUSTER.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a valid AKS cluster name.",
        shown(value)
    )))
}

/// An Azure location. Location names are not documented, and the wizard only shows and records
/// one, so the rule only keeps the value plain (plan deviation 33).
pub fn azure_location(value: &str) -> CoreResult<()> {
    if AZURE_LOCATION.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not an Azure location, such as eastus.",
        shown(value)
    )))
}

/// A gcloud configuration name (plan deviation 53).
pub fn gcloud_configuration(value: &str) -> CoreResult<()> {
    if GCLOUD_CONFIGURATION.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a valid gcloud configuration name. Use lowercase letters, digits and '-', \
         start with a letter, and use at most 64 characters.",
        shown(value)
    )))
}

/// A Google Cloud project ID (plan deviation 45).
pub fn gcp_project_id(value: &str) -> CoreResult<()> {
    if GCP_PROJECT.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a Google Cloud project ID, such as my-project-123.",
        shown(value)
    )))
}

/// A GKE cluster name (plan deviation 45).
pub fn gke_cluster_name(value: &str) -> CoreResult<()> {
    if GKE_CLUSTER.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a valid GKE cluster name.",
        shown(value)
    )))
}

/// A GKE location: a region or a zone. Only kept plain, like Azure's (plan deviation 45).
pub fn gcp_location(value: &str) -> CoreResult<()> {
    if GCP_LOCATION.is_match(value) {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not a Google Cloud location, such as us-central1 or us-central1-a.",
        shown(value)
    )))
}

/// The account a GKE entry is pinned to: what gcloud lists, kept to an allow list of plain
/// argument characters (plan deviation 36). Not always an email: external accounts have other
/// names.
pub fn gcloud_account(value: &str) -> CoreResult<()> {
    // Letters, digits and . _ + @ : / ' = - only: on Windows the plugin hands the account to
    // gcloud.cmd through Go's exec.Command, which does not escape cmd.exe metacharacters.
    let plain = value.len() <= GCLOUD_ACCOUNT_LIMIT
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+@:/'=-".contains(c));
    if plain {
        return Ok(());
    }
    Err(invalid(format!(
        "\"{}\" is not an account gcloud can sign in as.",
        shown(value)
    )))
}

/// `value` as one segment of a context name (plan deviation 23). Each character outside
/// `[A-Za-z0-9._-]` becomes `-`, runs of `-` become one, and anything but a letter or digit goes
/// from both ends. At most 64 characters; empty when nothing is left.
pub fn context_segment(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            c
        } else {
            '-'
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let edge = |c: char| !c.is_ascii_alphanumeric();
    let mut out = out.trim_matches(edge).to_owned();
    if out.len() > SEGMENT_LIMIT {
        // ASCII only, so any byte index is a character boundary.
        out.truncate(SEGMENT_LIMIT);
        out = out.trim_end_matches(edge).to_owned();
    }
    out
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

    #[test]
    fn azure_values() {
        for good in [
            "0b1f6471-1bf0-4dda-aec3-111122223333",
            "0B1F6471-1BF0-4DDA-AEC3-111122223333",
        ] {
            assert!(azure_subscription_id(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "prod",
            "0b1f6471-1bf0-4dda-aec3-11112222333",
            "{0b1f6471-1bf0-4dda-aec3-111122223333}",
            "0b1f6471-1bf0-4dda-aec3-111122223333 ",
        ] {
            assert!(azure_subscription_id(bad).is_err(), "{bad}");
        }
        for good in [
            "rg",
            "rg-Web(prod)",
            "my_rg.prod",
            "测试",
            "Grupo-Ñandú",
            &"r".repeat(90),
        ] {
            assert!(azure_resource_group(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "rg.",
            "-rg",
            "--debug",
            "a b",
            "a/b",
            "rg\n",
            "../x",
            &"r".repeat(91),
        ] {
            assert!(azure_resource_group(bad).is_err(), "{bad:?}");
        }
        for good in ["web", "a", "aks_prod-1", &"a".repeat(63)] {
            assert!(aks_cluster_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-web",
            "web-",
            "_web",
            "web app",
            "web.app",
            &"a".repeat(64),
        ] {
            assert!(aks_cluster_name(bad).is_err(), "{bad}");
        }
        for good in ["eastus", "westeurope", "East US", "location1", "east-us"] {
            assert!(azure_location(good).is_ok(), "{good}");
        }
        for bad in ["", " eastus", "eastus ", "east/us", "../x", &"e".repeat(65)] {
            assert!(azure_location(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gcp_values() {
        for good in ["default", "work", "a", "prod-eu-1", &"x".repeat(64)] {
            assert!(gcloud_configuration(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Work",
            "1work",
            "-x",
            "work_1",
            "work.1",
            "a b",
            "NONE",
            &"x".repeat(65),
        ] {
            let error = gcloud_configuration(bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        }
        for good in [
            "my-project-123",
            "p",
            "p1",
            "example.com:my-proj",
            &"x".repeat(64),
        ] {
            assert!(gcp_project_id(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "My-Project",
            "1project",
            "project-",
            "-p",
            "a_b",
            "p/x",
            ":p",
            "example.com:",
            "--project=x",
            &"x".repeat(65),
        ] {
            assert!(gcp_project_id(bad).is_err(), "{bad}");
        }
        for good in ["gke-web", "a", "a1", &"x".repeat(100)] {
            assert!(gke_cluster_name(good).is_ok(), "{good}");
        }
        for bad in ["", "Web", "1web", "web-", "web_1", "-web", &"x".repeat(101)] {
            assert!(gke_cluster_name(bad).is_err(), "{bad}");
        }
        for good in ["us-central1", "us-central1-a", "europe-west4", "global"] {
            assert!(gcp_location(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-us",
            "us-",
            "us central1",
            "us/central1",
            "US-central1",
        ] {
            assert!(gcp_location(bad).is_err(), "{bad}");
        }
        for good in [
            "dev@example.com",
            "o'brien@example.com",
            "first.last+tag@example.com",
            "sa@my-proj.iam.gserviceaccount.com",
            "principal://iam.googleapis.com/locations/global/workforcePools/p/subject/u",
            "_svc=1@example.com",
        ] {
            assert!(gcloud_account(good).is_ok(), "{good}");
        }
        // cmd.exe metacharacters never reach gcloud.cmd through the plugin (plan deviation 36).
        for bad in [
            "",
            "-dev@example.com",
            ".dev@example.com",
            "dev @example.com",
            "dev\n@example.com",
            "dev\u{7}@example.com",
            "a&b@x.com",
            "a|b@x.com",
            "a%PATH%@x.com",
            "a\"b@x.com",
            "a^b@x.com",
            "a(b)@x.com",
            "a<b@x.com",
            "a>b@x.com",
            "a!b@x.com",
            "a;b@x.com",
            "a,b@x.com",
            "dév@example.com",
            &"a".repeat(513),
        ] {
            let error = gcloud_account(bad).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{bad:?}");
        }
        // A refused value is quoted sanitized and capped.
        let error = gcp_project_id(&format!("{}\u{1b}[31m", "y".repeat(300))).unwrap_err();
        assert!(!error.message.contains('\u{1b}'));
        assert!(error.message.len() < 200, "{}", error.message);
    }

    #[test]
    fn context_segments() {
        assert_eq!(context_segment("Pay-As-You-Go"), "Pay-As-You-Go");
        assert_eq!(context_segment("Prod (EU) — main"), "Prod-EU-main");
        assert_eq!(context_segment("rg-Web(prod)"), "rg-Web-prod");
        assert_eq!(context_segment("_rg.v2."), "rg.v2");
        assert_eq!(context_segment("测试"), "");
        assert_eq!(context_segment("--"), "");
        assert_eq!(
            context_segment(&format!("{}-x", "a".repeat(63))),
            "a".repeat(63)
        );
        for value in [
            "Prod (EU) — main",
            "rg-Web(prod)",
            "_rg.v2.",
            &"x y".repeat(40),
        ] {
            let name = format!("{}/aks", context_segment(value));
            assert!(context_name(&name).is_ok(), "{name}");
        }
    }
}
