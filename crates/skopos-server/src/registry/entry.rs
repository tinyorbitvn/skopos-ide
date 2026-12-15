//! One registry entry (spec 5.10): the files of `skopos-cluster-<name>`, parsed and checked.
//! A refusal names the entry and the rule it broke; it never quotes the entry's content.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use serde::Deserialize;
use url::Url;

use crate::secret::SecretString;

pub const CONFIG_KEY: &str = "config.yaml";
pub const CA_KEY: &str = "ca.crt";
pub const TOKEN_KEY: &str = "token";
pub const RENEWED_TOKEN_KEY: &str = "renewed-token";
/// The chart's limit on `clusters[].name`, so that `skopos-cluster-<name>` is a valid name.
pub const NAME_MAX: usize = 48;
/// A namespace is a DNS label.
const NAMESPACE_MAX: usize = 63;

/// The keys of one entry as the store holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryFiles {
    pub config_yaml: Option<String>,
    pub ca_crt: Option<Vec<u8>>,
    pub token: Option<SecretString>,
    /// Written by the server only (spec 5.11); package F1 reads it.
    pub renewed_token: Option<SecretString>,
}

/// What an entry may name besides the contract's rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryRules {
    /// Accept `http://` servers on a loopback address, for the fake API server in tests.
    pub loopback_http: bool,
}

impl EntryRules {
    pub const STRICT: EntryRules = EntryRules {
        loopback_http: false,
    };
}

/// `credential` of `config.yaml`, with the fields of its kind (spec 5.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialSpec {
    ServiceAccountToken,
    InCluster,
    Aws {
        region: String,
        cluster_name: String,
        role_arn: Option<String>,
    },
    Azure {
        subscription_id: String,
        resource_group: String,
        cluster_name: String,
        tenant_id: Option<String>,
        server_app_id: Option<String>,
    },
    Gcp {
        project: String,
        location: String,
        cluster_name: String,
    },
}

impl CredentialSpec {
    /// The name `credential.kind` uses.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ServiceAccountToken => "serviceAccountToken",
            Self::InCluster => "inCluster",
            Self::Aws { .. } => "aws",
            Self::Azure { .. } => "azure",
            Self::Gcp { .. } => "gcp",
        }
    }
}

/// A provider group that may use the cluster, and the namespaces it falls back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupGrant {
    /// The provider's group name, without prefix.
    pub name: String,
    /// Empty: the group can list namespaces itself.
    pub namespaces: Vec<String>,
}

/// The entry's overrides of the chart's three switches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FeatureOverrides {
    pub node_shell: Option<bool>,
    pub secret_values: Option<bool>,
    pub service_account_kubeconfig: Option<bool>,
}

/// An entry that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    /// The `<name>` of `skopos-cluster-<name>`; the cluster's id in every person's catalog.
    pub name: String,
    pub display_name: String,
    /// `serviceAccountToken` only.
    pub server: Option<String>,
    pub proxy_url: Option<String>,
    pub credential: CredentialSpec,
    pub groups: Vec<GroupGrant>,
    pub features: FeatureOverrides,
    /// `ca.crt`, `serviceAccountToken` only.
    pub ca_pem: Option<Vec<u8>>,
    /// `token`, trimmed; `serviceAccountToken` only.
    pub token: Option<SecretString>,
    /// `renewed-token`, trimmed; `serviceAccountToken` only.
    pub renewed_token: Option<SecretString>,
}

/// Why an entry is left out. Names the entry and the rule, never its content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the registry entry {name:?} is left out: {reason}")]
pub struct EntryRefusal {
    pub name: String,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    proxy_url: Option<String>,
    credential: RawCredential,
    #[serde(default)]
    groups: Vec<RawGroup>,
    #[serde(default)]
    features: RawFeatures,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawCredential {
    kind: String,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    cluster_name: Option<String>,
    #[serde(default)]
    role_arn: Option<String>,
    #[serde(default)]
    subscription_id: Option<String>,
    #[serde(default)]
    resource_group: Option<String>,
    #[serde(default)]
    tenant_id: Option<String>,
    #[serde(default)]
    server_app_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawGroup {
    name: String,
    #[serde(default)]
    namespaces: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawFeatures {
    #[serde(default)]
    node_shell: Option<bool>,
    #[serde(default)]
    secret_values: Option<bool>,
    #[serde(default)]
    service_account_kubeconfig: Option<bool>,
}

fn is_label(value: &str, max: usize) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= max
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes.first() != Some(&b'-')
        && bytes.last() != Some(&b'-')
}

/// `^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`, at most [`NAME_MAX`] characters (the chart's rule).
pub fn is_entry_name(name: &str) -> bool {
    is_label(name, NAME_MAX)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn secret_of(value: Option<&SecretString>) -> Option<SecretString> {
    value
        .map(|secret| secret.expose().trim())
        .filter(|secret| !secret.is_empty())
        .map(SecretString::new)
}

fn holds_certificate(pem: &[u8]) -> bool {
    CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .is_ok_and(|certificates| !certificates.is_empty())
}

fn server_allowed(server: &str, rules: EntryRules) -> bool {
    let Ok(url) = Url::parse(server) else {
        return false;
    };
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => rules.loopback_http && loopback,
        _ => false,
    }
}

fn is_proxy_url(proxy: &str) -> bool {
    Url::parse(proxy)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

/// Whether `address` names a user or a password (`https://user:pass@host`). An address that is
/// not a URL names none; the other checks refuse it.
fn has_userinfo(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
}

fn required(value: Option<String>, kind: &str, field: &str) -> Result<String, String> {
    non_empty(value).ok_or_else(|| format!("kind {kind} needs credential.{field}"))
}

fn none_of(fields: &[(&str, &Option<String>)], kind: &str) -> Result<(), String> {
    match fields.iter().find(|(_, value)| {
        value
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    }) {
        Some((field, _)) => Err(format!(
            "credential field {field} is not used by kind {kind}"
        )),
        None => Ok(()),
    }
}

fn credential_of(raw: RawCredential) -> Result<CredentialSpec, String> {
    let RawCredential {
        kind,
        region,
        cluster_name,
        role_arn,
        subscription_id,
        resource_group,
        tenant_id,
        server_app_id,
        project,
        location,
    } = raw;
    match kind.as_str() {
        "serviceAccountToken" | "inCluster" => {
            none_of(
                &[
                    ("region", &region),
                    ("clusterName", &cluster_name),
                    ("roleArn", &role_arn),
                    ("subscriptionId", &subscription_id),
                    ("resourceGroup", &resource_group),
                    ("tenantId", &tenant_id),
                    ("serverAppId", &server_app_id),
                    ("project", &project),
                    ("location", &location),
                ],
                &kind,
            )?;
            Ok(if kind == "inCluster" {
                CredentialSpec::InCluster
            } else {
                CredentialSpec::ServiceAccountToken
            })
        }
        "aws" => {
            none_of(
                &[
                    ("subscriptionId", &subscription_id),
                    ("resourceGroup", &resource_group),
                    ("tenantId", &tenant_id),
                    ("serverAppId", &server_app_id),
                    ("project", &project),
                    ("location", &location),
                ],
                "aws",
            )?;
            Ok(CredentialSpec::Aws {
                region: required(region, "aws", "region")?,
                cluster_name: required(cluster_name, "aws", "clusterName")?,
                role_arn: non_empty(role_arn),
            })
        }
        "azure" => {
            none_of(
                &[
                    ("region", &region),
                    ("roleArn", &role_arn),
                    ("project", &project),
                    ("location", &location),
                ],
                "azure",
            )?;
            Ok(CredentialSpec::Azure {
                subscription_id: required(subscription_id, "azure", "subscriptionId")?,
                resource_group: required(resource_group, "azure", "resourceGroup")?,
                cluster_name: required(cluster_name, "azure", "clusterName")?,
                tenant_id: non_empty(tenant_id),
                server_app_id: non_empty(server_app_id),
            })
        }
        "gcp" => {
            none_of(
                &[
                    ("region", &region),
                    ("roleArn", &role_arn),
                    ("subscriptionId", &subscription_id),
                    ("resourceGroup", &resource_group),
                    ("tenantId", &tenant_id),
                    ("serverAppId", &server_app_id),
                ],
                "gcp",
            )?;
            Ok(CredentialSpec::Gcp {
                project: required(project, "gcp", "project")?,
                location: required(location, "gcp", "location")?,
                cluster_name: required(cluster_name, "gcp", "clusterName")?,
            })
        }
        _ => Err(
            "its credential.kind is not serviceAccountToken, inCluster, aws, azure or gcp"
                .to_string(),
        ),
    }
}

fn groups_of(raw: Vec<RawGroup>) -> Result<Vec<GroupGrant>, String> {
    raw.into_iter()
        .map(|group| {
            let name = group.name.trim().to_string();
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err("a group name is empty or holds a control character".to_string());
            }
            let mut namespaces: Vec<String> = Vec::new();
            for namespace in group.namespaces {
                let namespace = namespace.trim().to_string();
                if !is_label(&namespace, NAMESPACE_MAX) {
                    return Err("a namespace of a group is not a DNS label".to_string());
                }
                if !namespaces.contains(&namespace) {
                    namespaces.push(namespace);
                }
            }
            Ok(GroupGrant { name, namespaces })
        })
        .collect()
}

/// Parses and checks one entry (decision 5 of the F0 brief).
pub fn parse_entry(
    name: &str,
    files: &EntryFiles,
    rules: EntryRules,
) -> Result<RegistryEntry, EntryRefusal> {
    let refuse = |reason: &str| EntryRefusal {
        name: name.to_string(),
        reason: reason.to_string(),
    };
    if !is_entry_name(name) {
        return Err(refuse(
            "its name is not a lowercase DNS label of at most 48 characters",
        ));
    }
    let Some(text) = files.config_yaml.as_deref() else {
        return Err(refuse("it has no config.yaml"));
    };
    // The parser's message can quote the file, so it is never shown.
    let raw: RawConfig = serde_yaml_ng::from_str(text)
        .map_err(|_| refuse("its config.yaml does not match the registry format"))?;
    let credential = credential_of(raw.credential).map_err(|reason| refuse(&reason))?;
    let groups = groups_of(raw.groups).map_err(|reason| refuse(&reason))?;
    let server = non_empty(raw.server);
    let proxy_url = non_empty(raw.proxy_url);
    let ca_pem = files
        .ca_crt
        .clone()
        .filter(|ca| !ca.iter().all(u8::is_ascii_whitespace));
    let token = secret_of(files.token.as_ref());
    let renewed_token = secret_of(files.renewed_token.as_ref());
    if proxy_url
        .as_deref()
        .is_some_and(|proxy| !is_proxy_url(proxy))
    {
        return Err(refuse("its proxyUrl is not an http or https URL"));
    }
    // The reason never repeats the address: its user name or password would reach the log.
    if proxy_url.as_deref().is_some_and(has_userinfo) {
        return Err(refuse("its proxyUrl holds a user name or a password"));
    }
    if server.as_deref().is_some_and(has_userinfo) {
        return Err(refuse("its server holds a user name or a password"));
    }
    match &credential {
        CredentialSpec::ServiceAccountToken => {
            let Some(server) = server.as_deref() else {
                return Err(refuse("kind serviceAccountToken needs server"));
            };
            if !server_allowed(server, rules) {
                return Err(refuse("its server is not an https URL"));
            }
            let Some(ca) = ca_pem.as_deref() else {
                return Err(refuse("kind serviceAccountToken needs ca.crt"));
            };
            if !holds_certificate(ca) {
                return Err(refuse("its ca.crt holds no certificate"));
            }
            if token.is_none() {
                return Err(refuse("kind serviceAccountToken needs token"));
            }
        }
        CredentialSpec::InCluster => {
            if server.is_some() || ca_pem.is_some() || token.is_some() || renewed_token.is_some() {
                return Err(refuse(
                    "an entry of kind inCluster cannot set server, ca.crt or token",
                ));
            }
        }
        // A proxy only carries the TLS connection to the API server, whose CA comes from the
        // cloud's own API, so it cannot read the token: a cloud entry may name one.
        cloud => {
            if server.is_some() || ca_pem.is_some() || token.is_some() || renewed_token.is_some() {
                return Err(refuse(&format!(
                    "an entry of kind {} cannot set server, ca.crt or token",
                    cloud.kind()
                )));
            }
        }
    }
    let features = FeatureOverrides {
        node_shell: raw.features.node_shell,
        secret_values: raw.features.secret_values,
        service_account_kubeconfig: raw.features.service_account_kubeconfig,
    };
    Ok(RegistryEntry {
        name: name.to_string(),
        display_name: non_empty(raw.display_name).unwrap_or_else(|| name.to_string()),
        server,
        proxy_url,
        credential,
        groups,
        features,
        ca_pem,
        token,
        renewed_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ca() -> Vec<u8> {
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("certificate")
            .cert
            .pem()
            .into_bytes()
    }

    const SERVICE_ACCOUNT: &str = "displayName: Production EU
server: https://10.0.0.1:6443
proxyUrl: \"\"
credential:
  kind: serviceAccountToken
groups:
  - name: platform-team
    namespaces: []
  - name: team-a
    namespaces: [team-a, team-a-staging]
features:
  secretValues: false
";

    fn with_keys(config: &str) -> EntryFiles {
        EntryFiles {
            config_yaml: Some(config.to_string()),
            ca_crt: Some(ca()),
            token: Some(SecretString::new(" sa-token-value \n")),
            renewed_token: None,
        }
    }

    fn config_only(config: &str) -> EntryFiles {
        EntryFiles {
            config_yaml: Some(config.to_string()),
            ..EntryFiles::default()
        }
    }

    fn reason(name: &str, files: &EntryFiles, rules: EntryRules) -> String {
        parse_entry(name, files, rules)
            .expect_err("the entry is refused")
            .reason
    }

    #[test]
    fn a_service_account_entry_parses() {
        let entry = parse_entry("prod-eu", &with_keys(SERVICE_ACCOUNT), EntryRules::STRICT)
            .expect("a valid entry");
        assert_eq!(entry.name, "prod-eu");
        assert_eq!(entry.display_name, "Production EU");
        assert_eq!(entry.server.as_deref(), Some("https://10.0.0.1:6443"));
        assert_eq!(entry.proxy_url, None);
        assert_eq!(entry.credential, CredentialSpec::ServiceAccountToken);
        assert_eq!(
            entry.groups,
            vec![
                GroupGrant {
                    name: "platform-team".to_string(),
                    namespaces: Vec::new(),
                },
                GroupGrant {
                    name: "team-a".to_string(),
                    namespaces: vec!["team-a".to_string(), "team-a-staging".to_string()],
                },
            ]
        );
        assert_eq!(entry.features.secret_values, Some(false));
        assert_eq!(entry.features.node_shell, None);
        assert_eq!(
            entry.token.as_ref().map(SecretString::expose),
            Some("sa-token-value")
        );
        assert!(entry.ca_pem.is_some());
    }

    #[test]
    fn the_display_name_defaults_to_the_name() {
        let config = "server: https://10.0.0.1:6443\ncredential:\n  kind: serviceAccountToken\n";
        let entry =
            parse_entry("prod-eu", &with_keys(config), EntryRules::STRICT).expect("a valid entry");
        assert_eq!(entry.display_name, "prod-eu");
        assert!(entry.groups.is_empty());
    }

    #[test]
    fn a_service_account_entry_needs_its_server_ca_and_token() {
        let no_server = "credential:\n  kind: serviceAccountToken\n";
        assert_eq!(
            reason("prod", &with_keys(no_server), EntryRules::STRICT),
            "kind serviceAccountToken needs server"
        );
        let mut files = with_keys(SERVICE_ACCOUNT);
        files.ca_crt = None;
        assert_eq!(
            reason("prod", &files, EntryRules::STRICT),
            "kind serviceAccountToken needs ca.crt"
        );
        let mut files = with_keys(SERVICE_ACCOUNT);
        files.token = Some(SecretString::new("  \n"));
        assert_eq!(
            reason("prod", &files, EntryRules::STRICT),
            "kind serviceAccountToken needs token"
        );
        let mut files = with_keys(SERVICE_ACCOUNT);
        files.ca_crt = Some(b"not a certificate".to_vec());
        assert_eq!(
            reason("prod", &files, EntryRules::STRICT),
            "its ca.crt holds no certificate"
        );
    }

    #[test]
    fn plain_http_is_refused_unless_the_rules_allow_loopback() {
        let config =
            |server: &str| format!("server: {server}\ncredential:\n  kind: serviceAccountToken\n");
        let loopback = EntryRules {
            loopback_http: true,
        };
        assert_eq!(
            reason(
                "prod",
                &with_keys(&config("http://10.0.0.1:6443")),
                EntryRules::STRICT
            ),
            "its server is not an https URL"
        );
        assert_eq!(
            reason(
                "prod",
                &with_keys(&config("http://127.0.0.1:8080")),
                EntryRules::STRICT
            ),
            "its server is not an https URL"
        );
        assert!(parse_entry(
            "prod",
            &with_keys(&config("http://127.0.0.1:8080")),
            loopback
        )
        .is_ok());
        assert_eq!(
            reason(
                "prod",
                &with_keys(&config("http://10.0.0.1:6443")),
                loopback
            ),
            "its server is not an https URL"
        );
    }

    #[test]
    fn a_cloud_entry_never_names_an_address_or_a_secret() {
        let aws = "credential:\n  kind: aws\n  region: eu-west-1\n  clusterName: prod\n";
        let refused = "an entry of kind aws cannot set server, ca.crt or token";
        assert_eq!(
            reason(
                "prod",
                &config_only(&format!("server: https://evil.example\n{aws}")),
                EntryRules::STRICT
            ),
            refused
        );
        assert_eq!(reason("prod", &with_keys(aws), EntryRules::STRICT), refused);
        let gcp =
            "credential:\n  kind: gcp\n  project: p\n  location: europe-west1\n  clusterName: c\n";
        let mut files = config_only(gcp);
        files.token = Some(SecretString::new("cloud-token"));
        assert_eq!(
            reason("prod", &files, EntryRules::STRICT),
            "an entry of kind gcp cannot set server, ca.crt or token"
        );
    }

    #[test]
    fn a_cloud_entry_may_reach_its_api_server_through_a_proxy() {
        let aws = "proxyUrl: http://proxy.example:3128\ncredential:\n  kind: aws\n  region: eu-west-1\n  clusterName: prod\n";
        let entry = parse_entry("prod", &config_only(aws), EntryRules::STRICT).expect("valid");
        assert_eq!(entry.credential.kind(), "aws");
        assert_eq!(
            entry.proxy_url.as_deref(),
            Some("http://proxy.example:3128")
        );
        assert_eq!(entry.server, None);
        assert_eq!(
            reason(
                "prod",
                &config_only(&aws.replace("http://proxy.example:3128", "socks5://proxy:1080")),
                EntryRules::STRICT
            ),
            "its proxyUrl is not an http or https URL"
        );
    }

    #[test]
    fn a_cloud_entry_needs_its_fields() {
        let aws = "credential:\n  kind: aws\n  region: eu-west-1\n  roleArn: \"\"\n";
        assert_eq!(
            reason("prod", &config_only(aws), EntryRules::STRICT),
            "kind aws needs credential.clusterName"
        );
        let full =
            "credential:\n  kind: aws\n  region: eu-west-1\n  clusterName: prod\n  roleArn: \"\"\n";
        let entry = parse_entry("prod", &config_only(full), EntryRules::STRICT).expect("valid");
        assert_eq!(
            entry.credential,
            CredentialSpec::Aws {
                region: "eu-west-1".to_string(),
                cluster_name: "prod".to_string(),
                role_arn: None,
            }
        );
        let azure = "credential:\n  kind: azure\n  subscriptionId: s\n  resourceGroup: g\n  clusterName: c\n  tenantId: t\n";
        let entry = parse_entry("prod", &config_only(azure), EntryRules::STRICT).expect("valid");
        assert_eq!(entry.credential.kind(), "azure");
        let mixed = "credential:\n  kind: gcp\n  project: p\n  location: l\n  clusterName: c\n  region: r\n";
        assert_eq!(
            reason("prod", &config_only(mixed), EntryRules::STRICT),
            "credential field region is not used by kind gcp"
        );
        assert_eq!(
            reason(
                "prod",
                &config_only("credential:\n  kind: openstack\n"),
                EntryRules::STRICT
            ),
            "its credential.kind is not serviceAccountToken, inCluster, aws, azure or gcp"
        );
    }

    #[test]
    fn an_in_cluster_entry_takes_a_proxy_but_no_address() {
        let config = "proxyUrl: http://proxy.internal:3128\ncredential:\n  kind: inCluster\n";
        let entry = parse_entry("local", &config_only(config), EntryRules::STRICT).expect("valid");
        assert_eq!(entry.credential, CredentialSpec::InCluster);
        assert_eq!(
            entry.proxy_url.as_deref(),
            Some("http://proxy.internal:3128")
        );
        assert_eq!(
            reason(
                "local",
                &with_keys("credential:\n  kind: inCluster\n"),
                EntryRules::STRICT
            ),
            "an entry of kind inCluster cannot set server, ca.crt or token"
        );
        assert_eq!(
            reason(
                "local",
                &config_only("proxyUrl: socks5://proxy:1080\ncredential:\n  kind: inCluster\n"),
                EntryRules::STRICT
            ),
            "its proxyUrl is not an http or https URL"
        );
    }

    #[test]
    fn unknown_fields_and_bad_yaml_are_refused_without_their_content() {
        let config = "server: https://hidden-host.example\ncredential:\n  kind: serviceAccountToken\nbogus: hidden-value\n";
        let mut files = with_keys(config);
        files.token = Some(SecretString::new("hidden-token"));
        let refusal = parse_entry("prod", &files, EntryRules::STRICT).expect_err("refused");
        let shown = refusal.to_string();
        assert_eq!(
            shown,
            "the registry entry \"prod\" is left out: its config.yaml does not match the registry format"
        );
        assert!(!shown.contains("hidden"));
        let refusal = parse_entry(
            "prod",
            &config_only("credential: [hidden"),
            EntryRules::STRICT,
        )
        .expect_err("refused");
        assert!(!refusal.to_string().contains("hidden"));
        assert_eq!(
            reason("prod", &EntryFiles::default(), EntryRules::STRICT),
            "it has no config.yaml"
        );
    }

    #[test]
    fn names_groups_and_namespaces_are_checked() {
        let config = "credential:\n  kind: inCluster\n";
        let not_a_name = "its name is not a lowercase DNS label of at most 48 characters";
        assert_eq!(
            reason("Prod", &config_only(config), EntryRules::STRICT),
            not_a_name
        );
        assert_eq!(
            reason(&"a".repeat(49), &config_only(config), EntryRules::STRICT),
            not_a_name
        );
        assert_eq!(
            reason("-prod", &config_only(config), EntryRules::STRICT),
            not_a_name
        );
        assert!(is_entry_name(&"a".repeat(48)));
        let bad_namespace =
            "credential:\n  kind: inCluster\ngroups:\n  - name: team-a\n    namespaces: [Team_A]\n";
        assert_eq!(
            reason("prod", &config_only(bad_namespace), EntryRules::STRICT),
            "a namespace of a group is not a DNS label"
        );
        let empty_group = "credential:\n  kind: inCluster\ngroups:\n  - name: \" \"\n";
        assert_eq!(
            reason("prod", &config_only(empty_group), EntryRules::STRICT),
            "a group name is empty or holds a control character"
        );
        let repeated = "credential:\n  kind: inCluster\ngroups:\n  - name: team-a\n    namespaces: [a, a, b]\n";
        let entry = parse_entry("prod", &config_only(repeated), EntryRules::STRICT).expect("valid");
        assert_eq!(entry.groups[0].namespaces, ["a", "b"]);
    }

    #[test]
    fn an_address_with_a_user_name_or_a_password_is_refused_without_quoting_it() {
        let config = |server: &str, proxy: &str| {
            format!(
                "server: {server}\nproxyUrl: {proxy}\ncredential:\n  kind: serviceAccountToken\n"
            )
        };
        let server_refused = "its server holds a user name or a password";
        let proxy_refused = "its proxyUrl holds a user name or a password";
        let cases = [
            (config("https://zq7v@10.0.0.1:6443", "\"\""), server_refused),
            (
                config("https://zq7v:xw9k@10.0.0.1:6443", "\"\""),
                server_refused,
            ),
            (
                config("https://10.0.0.1:6443", "http://zq7v@proxy.example:3128"),
                proxy_refused,
            ),
            (
                config(
                    "https://10.0.0.1:6443",
                    "http://zq7v:xw9k@proxy.example:3128",
                ),
                proxy_refused,
            ),
        ];
        for (text, expected) in &cases {
            let refused = parse_entry("prod", &with_keys(text), EntryRules::STRICT)
                .expect_err("the entry is refused");
            assert_eq!(refused.reason, *expected);
            let line = refused.to_string();
            assert!(
                !line.contains("zq7v") && !line.contains("xw9k"),
                "the refusal repeats no part of the address: {line}"
            );
        }
        let cloud = "proxyUrl: http://zq7v:xw9k@proxy.example:3128\ncredential:\n  kind: aws\n  region: eu-west-1\n  clusterName: prod\n";
        assert_eq!(
            reason("prod", &config_only(cloud), EntryRules::STRICT),
            proxy_refused
        );

        let plain = config("https://10.0.0.1:6443", "http://proxy.example:3128");
        let entry = parse_entry("prod", &with_keys(&plain), EntryRules::STRICT)
            .expect("an address without a user name is accepted");
        assert_eq!(entry.server.as_deref(), Some("https://10.0.0.1:6443"));
        assert_eq!(
            entry.proxy_url.as_deref(),
            Some("http://proxy.example:3128")
        );
    }
}
