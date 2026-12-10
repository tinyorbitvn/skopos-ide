//! Cloud sign-in: a wizard that adds EKS clusters from an AWS IAM Identity Center account, AKS
//! clusters from the Azure CLI's subscriptions and GKE clusters from a gcloud configuration's
//! projects to the catalog, and Sign in again for clusters whose exec plugin's sign-in has
//! expired.
//!
//! Core drives the cloud CLIs the person installed (`aws`, `az`, `kubelogin`, `gcloud`) with
//! non-interactive commands through `process.rs`. The only cloud config write core makes itself
//! is appending an `[sso-session]` section to the AWS config file. The AWS SSO access token is
//! read from the CLI's cache only to list accounts and roles, and never leaves core.

pub mod validate;

mod api;
pub(crate) mod aws;
pub(crate) mod azure;
pub(crate) mod cli;
pub(crate) mod gcp;
pub(crate) mod import;
pub(crate) mod imports;
pub(crate) mod recognize;
pub(crate) mod runs;

pub use cli::CloudTestHooks;

use crate::paths::AppPaths;
use crate::store::StoreWarning;

/// What the cloud features keep for the life of the app.
pub(crate) struct CloudState {
    pub(crate) cli: cli::Cli,
    pub(crate) runs: runs::CloudRuns,
    pub(crate) imports: imports::CloudImports,
    pub(crate) staging: import::Staging,
}

impl CloudState {
    pub(crate) fn new(paths: &AppPaths, warnings: &mut Vec<StoreWarning>) -> CloudState {
        CloudState {
            cli: cli::Cli::new(&paths.home),
            runs: runs::CloudRuns::default(),
            imports: imports::CloudImports::open(&paths.config, warnings),
            staging: import::Staging::open(&paths.data),
        }
    }
}

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::cluster::SignInPrompt;

/// A cloud the wizard can add clusters from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CloudProvider {
    Aws,
    Azure,
    Gcp,
}

/// A CLI the wizard or Sign in again runs, or an exec plugin a kubeconfig names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CloudTool {
    Aws,
    Az,
    Gcloud,
    Kubelogin,
    GkeGcloudAuthPlugin,
}

impl CloudTool {
    /// The program name looked up on the search path.
    pub fn binary(self) -> &'static str {
        match self {
            CloudTool::Aws => "aws",
            CloudTool::Az => "az",
            CloudTool::Gcloud => "gcloud",
            CloudTool::Kubelogin => "kubelogin",
            CloudTool::GkeGcloudAuthPlugin => "gke-gcloud-auth-plugin",
        }
    }

    /// The official install page.
    pub fn install_url(self) -> &'static str {
        match self {
            CloudTool::Aws => {
                "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html"
            }
            CloudTool::Az => "https://learn.microsoft.com/en-us/cli/azure/install-azure-cli",
            CloudTool::Gcloud => "https://cloud.google.com/sdk/docs/install",
            CloudTool::Kubelogin => "https://azure.github.io/kubelogin/install.html",
            CloudTool::GkeGcloudAuthPlugin => {
                "https://cloud.google.com/kubernetes-engine/docs/how-to/cluster-access-for-kubectl"
            }
        }
    }

    /// The tools a provider's wizard needs (spec §5.1).
    pub fn for_provider(provider: CloudProvider) -> &'static [CloudTool] {
        match provider {
            CloudProvider::Aws => &[CloudTool::Aws],
            CloudProvider::Azure => &[CloudTool::Az, CloudTool::Kubelogin],
            CloudProvider::Gcp => &[CloudTool::Gcloud, CloudTool::GkeGcloudAuthPlugin],
        }
    }
}

/// One tool as found on the search path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CloudToolStatus {
    pub tool: CloudTool,
    pub binary: String,
    /// `None` when it is not on the search path.
    pub path: Option<String>,
    pub version: Option<String>,
    /// Why a found tool cannot be used, such as a version that is too old.
    pub problem: Option<String>,
    pub install_url: String,
}

/// An `[sso-session NAME]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AwsSsoSession {
    pub name: String,
    pub start_url: String,
    pub region: String,
}

/// A complete SSO profile: an account and a role behind a session or a legacy start URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AwsProfile {
    pub name: String,
    /// `None` for a legacy profile, which keeps `sso_start_url` itself.
    pub sso_session: Option<String>,
    /// The session's or the legacy profile's start URL.
    pub start_url: String,
    /// The session's or the legacy profile's SSO region.
    pub sso_region: String,
    pub account_id: String,
    pub role_name: String,
    /// The profile's default region, if it has one.
    pub region: Option<String>,
}

/// What `~/.aws/config` (or `AWS_CONFIG_FILE`) holds for the wizard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AwsConfigView {
    pub config_path: String,
    pub sessions: Vec<AwsSsoSession>,
    /// The complete SSO profiles.
    pub profiles: Vec<AwsProfile>,
    /// Every profile name in the file, SSO or not, so a new profile can avoid them.
    pub profile_names: Vec<String>,
    /// "Some lines of … could not be read and were skipped." when lines were skipped.
    pub note: Option<String>,
}

/// The profile the Clusters step saves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AwsProfileSave {
    pub name: String,
    pub session: String,
    pub account_id: String,
    pub role_name: String,
    pub region: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AwsAccount {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
}

/// What the wizard signs in to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum SignInTarget {
    AwsSession {
        name: String,
    },
    AwsProfile {
        name: String,
    },
    /// The account the Azure CLI is signed in to. It takes nothing from the window: core picks
    /// the CLI's config folder (plan deviation 24).
    Azure {},
    /// A gcloud configuration: the sign-in and every run after it use it, never gcloud's
    /// active one (plan deviation 39).
    Gcp {
        configuration: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SignInStatus {
    pub signed_in: bool,
    /// RFC 3339, when signed in (AWS).
    pub expires_at: Option<String>,
    /// The signed-in account, when the CLI names one (Azure).
    pub account: Option<String>,
}

/// An enabled subscription from `az account list` (spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AzureSubscription {
    /// A GUID, in lowercase.
    pub id: String,
    pub name: String,
    pub tenant_id: String,
    pub is_default: bool,
}

/// A subscription the person picked to list clusters in. The name only makes the default
/// context names; it never reaches a command line.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AzureSubscriptionRef {
    pub id: String,
    pub name: String,
}

/// A gcloud configuration (spec §6.3). `account` and `project` are its `core` properties, as
/// `gcloud config configurations list` shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GcpConfiguration {
    pub name: String,
    pub is_active: bool,
    pub account: Option<String>,
    pub project: Option<String>,
}

/// An active project from `gcloud projects list`. The name is only shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GcpProject {
    pub id: String,
    pub name: String,
}

/// One event of a sign-in or install run, sent to the window that started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export)]
pub enum CloudRunEvent {
    /// One sanitized output line, at most 400 characters.
    Line {
        text: String,
    },
    /// A page to open, and a code when the CLI printed one.
    Prompt {
        prompt: SignInPrompt,
    },
    Finished {
        ok: bool,
        message: Option<String>,
    },
    /// Sent just before `Finished` when gcloud itself failed an install (plan deviation 44):
    /// the window shows the package commands when `packaged` (a package manager owns gcloud),
    /// else the command to run in a terminal. Never sent after a cancel, a timeout or the
    /// after-install `PATH` check.
    InstallFailed {
        packaged: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(tag = "provider", rename_all = "camelCase")]
#[ts(export)]
pub enum DiscoverRequest {
    Aws {
        profile: String,
        regions: Vec<String>,
    },
    Azure {
        subscriptions: Vec<AzureSubscriptionRef>,
    },
    /// Project ids only: a project's display name never reaches a command line.
    Gcp {
        configuration: String,
        projects: Vec<String>,
    },
}

/// A cluster the account can see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CloudCluster {
    pub provider: CloudProvider,
    /// `arn:<partition>:eks:<region>:<account>:cluster/<name>` for EKS; the AKS resource id in
    /// lowercase for AKS (plan deviation 21);
    /// `projects/<project>/locations/<location>/clusters/<name>` for GKE (plan deviation 48).
    pub identity: String,
    pub name: String,
    /// The region (EKS) or the location (AKS, GKE).
    pub location: String,
    /// The AWS profile, the Azure subscription id in lowercase, or the gcloud configuration
    /// (plan deviation 52).
    pub profile: String,
    /// The resource group, as the CLI spelled it (AKS only).
    pub resource_group: Option<String>,
    /// The project id (GKE only).
    pub project: Option<String>,
    /// The default context name: `<profile>/<name>` (EKS), `<subscription segment>/<name>`
    /// (AKS, plan deviation 23) or `<configuration>/<name>` (GKE, plan deviation 47).
    pub context_name: String,
    pub already_added: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LocationFailure {
    pub location: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Discovery {
    pub clusters: Vec<CloudCluster>,
    pub failures: Vec<LocationFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CloudEnvVar {
    pub name: String,
    pub value: String,
}

/// The credential a prepared kubeconfig uses, exactly as staged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum PreparedCredential {
    Exec {
        program: String,
        args: Vec<String>,
        env: Vec<CloudEnvVar>,
    },
    /// A client certificate (an AKS local account, phase 2).
    Certificate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PreparedCluster {
    pub prepare_id: String,
    pub identity: String,
    pub name: String,
    pub location: String,
    pub context_name: String,
    /// `None` when preparing failed.
    pub credential: Option<PreparedCredential>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportItem {
    pub prepare_id: String,
    pub context_name: String,
}

/// `cluster_id` is set when the cluster was added, `message` when it was not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportOutcome {
    pub prepare_id: String,
    pub cluster_id: Option<String>,
    pub context_name: String,
    pub message: Option<String>,
}

/// What Sign in again would run for a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClusterSignIn {
    pub tool: CloudTool,
    /// The command as shown, such as `aws sso login --profile prod-admin`.
    pub display: String,
    /// The account the cluster's entry is pinned to, when it names one (GKE, plan deviation
    /// 38). The sign-in must use it.
    pub account: Option<String>,
    pub tool_found: bool,
    pub install_url: String,
}

/// One cluster the wizard added (`cloud-imports.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudImport {
    pub provider: CloudProvider,
    pub identity: String,
    pub profile: String,
    /// The catalog id the import got. The import counts as added while the catalog has it.
    pub cluster_id: String,
    /// RFC 3339.
    pub imported_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shapes() {
        let target: SignInTarget =
            serde_json::from_str(r#"{"kind":"awsSession","name":"corp"}"#).unwrap();
        assert_eq!(
            target,
            SignInTarget::AwsSession {
                name: "corp".into()
            }
        );
        let request: DiscoverRequest =
            serde_json::from_str(r#"{"provider":"aws","profile":"p","regions":["us-east-1"]}"#)
                .unwrap();
        assert_eq!(
            request,
            DiscoverRequest::Aws {
                profile: "p".into(),
                regions: vec!["us-east-1".into()]
            }
        );
        let finished = CloudRunEvent::Finished {
            ok: true,
            message: None,
        };
        assert_eq!(
            serde_json::to_string(&finished).unwrap(),
            r#"{"type":"finished","ok":true,"message":null}"#
        );
        assert_eq!(
            CloudTool::GkeGcloudAuthPlugin.binary(),
            "gke-gcloud-auth-plugin"
        );
        assert_eq!(
            serde_json::to_string(&CloudTool::GkeGcloudAuthPlugin).unwrap(),
            r#""gkeGcloudAuthPlugin""#
        );
        // The window cannot choose the Azure CLI's config folder (plan deviation 24).
        let azure: SignInTarget =
            serde_json::from_str(r#"{"kind":"azure","configDir":"/x"}"#).unwrap();
        assert_eq!(azure, SignInTarget::Azure {});
        let request: DiscoverRequest = serde_json::from_str(
            r#"{"provider":"azure","subscriptions":[{"id":"s","name":"Prod"}]}"#,
        )
        .unwrap();
        assert_eq!(
            request,
            DiscoverRequest::Azure {
                subscriptions: vec![AzureSubscriptionRef {
                    id: "s".into(),
                    name: "Prod".into()
                }]
            }
        );
        // An AWS cluster from the window has no resource group.
        let cluster: CloudCluster = serde_json::from_str(
            r#"{"provider":"aws","identity":"i","name":"web","location":"us-east-1","profile":"p","contextName":"p/web","alreadyAdded":false}"#,
        )
        .unwrap();
        assert_eq!(cluster.resource_group, None);
        let status = SignInStatus {
            signed_in: true,
            expires_at: None,
            account: Some("dev@example.com".into()),
        };
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"signedIn":true,"expiresAt":null,"account":"dev@example.com"}"#
        );
        let subscription = AzureSubscription {
            id: "s".into(),
            name: "Prod".into(),
            tenant_id: "t".into(),
            is_default: true,
        };
        assert_eq!(
            serde_json::to_string(&subscription).unwrap(),
            r#"{"id":"s","name":"Prod","tenantId":"t","isDefault":true}"#
        );
        // A Google Cloud sign-in and discovery name a gcloud configuration (plan deviation 52).
        let gcp: SignInTarget =
            serde_json::from_str(r#"{"kind":"gcp","configuration":"work"}"#).unwrap();
        assert_eq!(
            gcp,
            SignInTarget::Gcp {
                configuration: "work".into()
            }
        );
        let request: DiscoverRequest = serde_json::from_str(
            r#"{"provider":"gcp","configuration":"work","projects":["my-proj"]}"#,
        )
        .unwrap();
        assert_eq!(
            request,
            DiscoverRequest::Gcp {
                configuration: "work".into(),
                projects: vec!["my-proj".into()]
            }
        );
        // A cluster from the window without a project is not a GKE cluster.
        assert_eq!(cluster.project, None);
        let configuration = GcpConfiguration {
            name: "work".into(),
            is_active: false,
            account: Some("dev@example.com".into()),
            project: None,
        };
        assert_eq!(
            serde_json::to_string(&configuration).unwrap(),
            r#"{"name":"work","isActive":false,"account":"dev@example.com","project":null}"#
        );
        let project = GcpProject {
            id: "my-proj".into(),
            name: "My project".into(),
        };
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            r#"{"id":"my-proj","name":"My project"}"#
        );
        let sign_in = ClusterSignIn {
            tool: CloudTool::Gcloud,
            display: "gcloud auth login".into(),
            account: Some("dev@example.com".into()),
            tool_found: true,
            install_url: CloudTool::Gcloud.install_url().into(),
        };
        assert!(serde_json::to_string(&sign_in)
            .unwrap()
            .contains(r#""account":"dev@example.com""#));
    }
}
