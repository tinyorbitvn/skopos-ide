//! A person's clusters (decision 3 of the F0 brief): the registry entries that share a group
//! with the person, each acting as the person.

use std::collections::BTreeMap;
use std::sync::Arc;

use skopos_core::catalog::source::{SourceCluster, SourceList};
use skopos_core::cluster::Impersonation;
use skopos_core::policy::{ClusterPolicy, SecretValues};

use crate::config::FeaturesConfig;
use crate::credentials::ClusterConnection;
use crate::registry::{FeatureOverrides, GroupGrant, RegistryEntry};

/// `oidc.usernamePrefix` and `oidc.groupsPrefix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefixes {
    pub user: String,
    pub group: String,
}

/// The source clusters of a person with `user_name` in `groups`, in the entries' order. An
/// entry without a connection, or whose impersonation core refuses, is left out.
pub fn person_clusters(
    user_name: &str,
    groups: &[String],
    entries: &[RegistryEntry],
    connections: &BTreeMap<String, Arc<ClusterConnection>>,
    prefixes: &Prefixes,
    features: &FeaturesConfig,
) -> Vec<SourceCluster> {
    let mut clusters = Vec::new();
    for entry in entries {
        let grants: Vec<&GroupGrant> = entry
            .groups
            .iter()
            .filter(|grant| groups.contains(&grant.name))
            .collect();
        if grants.is_empty() {
            continue;
        }
        let Some(connection) = connections.get(&entry.name) else {
            continue;
        };
        let mut group_names: Vec<String> = Vec::new();
        for grant in &grants {
            let name = format!("{}{}", prefixes.group, grant.name);
            if !group_names.contains(&name) {
                group_names.push(name);
            }
        }
        let impersonation =
            match Impersonation::new(format!("{}{user_name}", prefixes.user), group_names) {
                Ok(impersonation) => impersonation,
                Err(error) => {
                    tracing::warn!(
                        "the cluster {:?} is left out of a person's list: {}",
                        entry.name,
                        error.message
                    );
                    continue;
                }
            };
        let cluster = SourceCluster {
            id: entry.name.clone(),
            name: entry.display_name.clone(),
            server: connection.server.clone(),
            ca_pem: connection.ca_pem.clone(),
            proxy_url: entry.proxy_url.clone(),
            token: Arc::clone(&connection.token),
            impersonation: Some(impersonation),
            namespaces: namespaces_of(&grants),
            policy: policy_of(features, &entry.features),
        };
        if let Err(error) = SourceList::new(vec![cluster.clone()]) {
            tracing::warn!(
                "the cluster {:?} is left out of a person's list: {}",
                entry.name,
                error.message
            );
            continue;
        }
        clusters.push(cluster);
    }
    clusters
}

/// The matching groups' namespaces, each once; none when one of the groups may list them.
fn namespaces_of(grants: &[&GroupGrant]) -> Vec<String> {
    if grants.iter().any(|grant| grant.namespaces.is_empty()) {
        return Vec::new();
    }
    let mut namespaces: Vec<String> = Vec::new();
    for grant in grants {
        for namespace in &grant.namespaces {
            if !namespaces.contains(namespace) {
                namespaces.push(namespace.clone());
            }
        }
    }
    namespaces
}

/// The chart's switches, each replaced by the entry's override when it has one.
fn policy_of(features: &FeaturesConfig, overrides: &FeatureOverrides) -> ClusterPolicy {
    let secret_values = overrides.secret_values.unwrap_or(features.secret_values);
    ClusterPolicy {
        node_shell: overrides.node_shell.unwrap_or(features.node_shell),
        secret_values: if secret_values {
            SecretValues::Shown
        } else {
            SecretValues::Hidden
        },
        service_account_kubeconfig: overrides
            .service_account_kubeconfig
            .unwrap_or(features.service_account_kubeconfig),
    }
}

#[cfg(test)]
mod tests {
    use skopos_core::auth_providers::StaticToken;

    use super::*;
    use crate::registry::CredentialSpec;
    use crate::secret::SecretString;

    fn grant(name: &str, namespaces: &[&str]) -> GroupGrant {
        GroupGrant {
            name: name.to_string(),
            namespaces: namespaces
                .iter()
                .map(|namespace| namespace.to_string())
                .collect(),
        }
    }

    fn entry(name: &str, groups: Vec<GroupGrant>) -> RegistryEntry {
        RegistryEntry {
            name: name.to_string(),
            display_name: format!("Cluster {name}"),
            server: Some("https://10.0.0.1:6443".to_string()),
            proxy_url: None,
            credential: CredentialSpec::ServiceAccountToken,
            groups,
            features: FeatureOverrides::default(),
            ca_pem: None,
            token: Some(SecretString::new(format!("{name}-token"))),
            renewed_token: None,
        }
    }

    fn connections(entries: &[RegistryEntry]) -> BTreeMap<String, Arc<ClusterConnection>> {
        entries
            .iter()
            .map(|entry| {
                let connection = ClusterConnection {
                    server: "https://10.0.0.1:6443".to_string(),
                    ca_pem: None,
                    token: Arc::new(StaticToken::new(format!("{}-token", entry.name))),
                };
                (entry.name.clone(), Arc::new(connection))
            })
            .collect()
    }

    fn oidc() -> Prefixes {
        Prefixes {
            user: "oidc:".to_string(),
            group: "oidc:".to_string(),
        }
    }

    fn clusters_for(
        user: &str,
        groups: &[&str],
        entries: &[RegistryEntry],
        prefixes: &Prefixes,
    ) -> Vec<SourceCluster> {
        let groups: Vec<String> = groups.iter().map(|group| group.to_string()).collect();
        person_clusters(
            user,
            &groups,
            entries,
            &connections(entries),
            prefixes,
            &FeaturesConfig::default(),
        )
    }

    fn ids(clusters: &[SourceCluster]) -> Vec<String> {
        clusters.iter().map(|cluster| cluster.id.clone()).collect()
    }

    #[test]
    fn a_person_gets_the_entries_that_share_a_group() {
        let entries = vec![
            entry("alpha", vec![grant("team-a", &[])]),
            entry("beta", vec![grant("team-b", &[])]),
            entry("shared", vec![grant("team-b", &[]), grant("team-a", &[])]),
        ];
        assert_eq!(
            ids(&clusters_for("alice", &["team-a"], &entries, &oidc())),
            ["alpha", "shared"]
        );
        assert_eq!(
            ids(&clusters_for(
                "bob",
                &["team-b", "other"],
                &entries,
                &oidc()
            )),
            ["beta", "shared"]
        );
        assert!(clusters_for("carol", &["nobody"], &entries, &oidc()).is_empty());
        assert!(clusters_for("dan", &[], &entries, &oidc()).is_empty());
        let alpha = &clusters_for("alice", &["team-a"], &entries, &oidc())[0];
        assert_eq!(alpha.name, "Cluster alpha");
        assert_eq!(alpha.server, "https://10.0.0.1:6443");
    }

    #[test]
    fn requests_act_as_the_prefixed_user_and_the_matching_groups() {
        let entries = vec![entry(
            "alpha",
            vec![
                grant("team-a", &[]),
                grant("platform-team", &[]),
                grant("team-a", &[]),
            ],
        )];
        let corp = Prefixes {
            user: "corp:".to_string(),
            group: "corp-group:".to_string(),
        };
        let clusters = clusters_for(
            "alice",
            &["platform-team", "team-a", "unrelated"],
            &entries,
            &corp,
        );
        let impersonation = clusters[0].impersonation.as_ref().expect("impersonation");
        assert_eq!(impersonation.user(), "corp:alice");
        assert_eq!(
            impersonation.groups(),
            ["corp-group:team-a", "corp-group:platform-team"]
        );
    }

    #[test]
    fn system_names_are_never_impersonated() {
        let entries = vec![entry(
            "alpha",
            vec![grant("team-a", &[]), grant("system:masters", &[])],
        )];
        let empty = Prefixes {
            user: String::new(),
            group: String::new(),
        };
        let system_user = Prefixes {
            user: "system:".to_string(),
            group: String::new(),
        };
        let system_group = Prefixes {
            user: String::new(),
            group: "system:".to_string(),
        };
        assert!(clusters_for("system:admin", &["team-a"], &entries, &empty).is_empty());
        assert!(clusters_for("alice", &["team-a"], &entries, &system_user).is_empty());
        assert!(clusters_for("alice", &["system:masters"], &entries, &empty).is_empty());
        assert!(clusters_for("alice", &["team-a"], &entries, &system_group).is_empty());
        assert_eq!(
            ids(&clusters_for("alice", &["team-a"], &entries, &empty)),
            ["alpha"]
        );
    }

    #[test]
    fn namespaces_merge_unless_a_group_may_list_them() {
        let entries = vec![
            entry(
                "alpha",
                vec![
                    grant("team-a", &["a", "shared"]),
                    grant("team-b", &["b", "shared"]),
                ],
            ),
            entry("beta", vec![grant("team-a", &["a"]), grant("ops", &[])]),
        ];
        let both = clusters_for("alice", &["team-a", "team-b"], &entries, &oidc());
        assert_eq!(both[0].namespaces, ["a", "shared", "b"]);
        let ops = clusters_for("alice", &["team-a", "ops"], &entries, &oidc());
        assert_eq!(ids(&ops), ["alpha", "beta"]);
        assert_eq!(ops[0].namespaces, ["a", "shared"]);
        assert!(
            ops[1].namespaces.is_empty(),
            "ops may list namespaces itself"
        );
    }

    #[test]
    fn the_entry_overrides_the_charts_switches() {
        let mut strict = entry("alpha", vec![grant("team-a", &[])]);
        strict.features = FeatureOverrides {
            node_shell: None,
            secret_values: Some(false),
            service_account_kubeconfig: Some(true),
        };
        let entries = vec![strict, entry("beta", vec![grant("team-a", &[])])];
        let clusters = clusters_for("alice", &["team-a"], &entries, &oidc());
        assert_eq!(
            clusters[0].policy,
            ClusterPolicy {
                node_shell: true,
                secret_values: SecretValues::Hidden,
                service_account_kubeconfig: true,
            }
        );
        assert_eq!(
            clusters[1].policy,
            ClusterPolicy {
                node_shell: true,
                secret_values: SecretValues::Shown,
                service_account_kubeconfig: false,
            }
        );
    }

    #[test]
    fn an_entry_without_a_connection_is_left_out_and_the_provider_is_shared() {
        let entries = vec![
            entry("alpha", vec![grant("team-a", &[])]),
            entry("beta", vec![grant("team-a", &[])]),
        ];
        let mut connections = connections(&entries);
        connections.remove("beta");
        let groups = vec!["team-a".to_string()];
        let clusters = person_clusters(
            "alice",
            &groups,
            &entries,
            &connections,
            &oidc(),
            &FeaturesConfig::default(),
        );
        assert_eq!(ids(&clusters), ["alpha"]);
        assert!(Arc::ptr_eq(&clusters[0].token, &connections["alpha"].token));
    }
}
