//! The credential source in a pod: one cell per `serviceAccountToken` cluster, one provider and
//! lookup per cloud entry, through the fake cloud (decisions 7 and 9 of the F1 brief).

use std::path::PathBuf;
use std::sync::Arc;

use skopos_core::auth_providers::aws::credentials::NO_POD_IDENTITY;
use skopos_core::auth_providers::aws::eks::EKS_TOKEN_PREFIX;
use skopos_server::clock::ManualClock;
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::credentials::production::credentials;
use skopos_server::credentials::production::source::KubeCredentials;
use skopos_server::credentials::{CredentialError, CredentialSource};
use skopos_server::registry::{parse_entry, EntryFiles, EntryRules, RegistryEntry};

use super::fake_cloud::{
    cloud_files, Call, FakeCloud, AWS_CREDENTIAL, AZURE_CREDENTIAL, CLUSTER_SERVER, ENTRA_TOKEN,
    GCP_CREDENTIAL, GOOGLE_TOKEN,
};
use super::pod::Pod;
use crate::clusters::{entry_files, test_ca};
use crate::support::start_time;

fn entry(name: &str, files: &EntryFiles) -> RegistryEntry {
    parse_entry(name, files, EntryRules::STRICT).expect("an entry")
}

/// Only `inCluster` entries read it; none of these tests has one.
fn no_pod() -> InClusterEnv {
    InClusterEnv {
        server: "https://127.0.0.1:1".to_string(),
        ca_path: PathBuf::from("missing-ca.crt"),
        token_path: PathBuf::from("missing-token"),
    }
}

#[tokio::test]
async fn each_cloud_kind_connects_through_the_fake_cloud_and_keeps_its_lookup() {
    let cloud = FakeCloud::start().await;
    let clock = Arc::new(ManualClock::new(start_time()));
    let source = KubeCredentials::new(no_pod(), Arc::new(cloud.env(clock.clone())), clock);
    let kinds = [
        ("eks", AWS_CREDENTIAL, Call::DescribeCluster),
        ("aks", AZURE_CREDENTIAL, Call::ListCredential),
        ("gke", GCP_CREDENTIAL, Call::ClustersGet),
    ];
    for (name, credential, lookup) in kinds {
        let entry = entry(name, &cloud_files(name, credential));
        let first = source.connection(&entry).await.expect("a connection");
        assert_eq!(first.server, CLUSTER_SERVER, "{name}");
        assert_eq!(first.ca_pem, Some(test_ca()), "{name}");
        let bearer = first.token.token().await.expect("a token").bearer;
        match name {
            "eks" => assert!(bearer.expose().starts_with(EKS_TOKEN_PREFIX)),
            "aks" => assert_eq!(bearer.expose(), ENTRA_TOKEN),
            _ => assert_eq!(bearer.expose(), GOOGLE_TOKEN),
        }
        let second = source.connection(&entry).await.expect("a connection");
        assert!(
            Arc::ptr_eq(&first.token, &second.token),
            "{name}: one provider"
        );
        assert_eq!(
            cloud.calls(lookup),
            1,
            "{name}: the lookup keeps the endpoint"
        );
        source.forget(&entry);
        source.connection(&entry).await.expect("a connection");
        assert_eq!(
            cloud.calls(lookup),
            2,
            "{name}: forget asks the cloud again"
        );
    }
}

#[tokio::test]
async fn a_cloud_entry_without_an_identity_is_unavailable_and_remembered() {
    let cloud = FakeCloud::start().await;
    let clock = Arc::new(ManualClock::new(start_time()));
    let source = KubeCredentials::new(no_pod(), Arc::new(cloud.bare_env(clock.clone())), clock);
    let eks = entry("eks", &cloud_files("EKS", AWS_CREDENTIAL));
    let Err(CredentialError::Unavailable(message)) = source.connection(&eks).await else {
        panic!("an AWS entry connected without an identity");
    };
    assert_eq!(message, NO_POD_IDENTITY);
    assert_eq!(source.last_error("eks").as_deref(), Some(NO_POD_IDENTITY));
    assert_eq!(cloud.calls(Call::PodIdentity), 0, "nothing to call");
}

#[tokio::test]
async fn a_service_account_cluster_keeps_one_cell_for_its_life() {
    let cloud = FakeCloud::start().await;
    let clock = Arc::new(ManualClock::new(start_time()));
    let source = KubeCredentials::new(no_pod(), Arc::new(cloud.bare_env(clock.clone())), clock);
    let server = "https://alpha.example.com:6443";
    let alpha = entry(
        "alpha",
        &entry_files("Alpha", server, "alpha-token", "[{name: team-a}]"),
    );
    let first = source.connection(&alpha).await.expect("a connection");
    let second = source.connection(&alpha).await.expect("a connection");
    assert!(Arc::ptr_eq(&first.token, &second.token));
    assert_eq!(
        first.token.token().await.expect("token").bearer.expose(),
        "alpha-token"
    );

    let replaced = entry(
        "alpha",
        &entry_files("Alpha", server, "alpha-token-2", "[{name: team-a}]"),
    );
    source.seen(&replaced);
    assert_eq!(
        first.token.token().await.expect("token").bearer.expose(),
        "alpha-token-2",
        "a live connection sends the new token"
    );
    let third = source.connection(&replaced).await.expect("a connection");
    assert!(Arc::ptr_eq(&first.token, &third.token));

    source.retain(&[]);
    assert!(
        source.cell("alpha").is_none(),
        "a cluster that left drops its cell"
    );
    let fourth = source.connection(&replaced).await.expect("a connection");
    assert!(!Arc::ptr_eq(&first.token, &fourth.token));
}

#[tokio::test]
async fn in_a_pod_the_credentials_keep_the_cell_and_serve_in_cluster() {
    let pod = Pod::start().await;
    let source = credentials(&pod.env()).await.expect("credentials");
    let alpha = entry(
        "alpha",
        &entry_files(
            "Alpha",
            "https://alpha.example.com:6443",
            "alpha-token",
            "[{name: team-a}]",
        ),
    );
    let first = source.connection(&alpha).await.expect("a connection");
    let second = source.connection(&alpha).await.expect("a connection");
    assert!(
        Arc::ptr_eq(&first.token, &second.token),
        "one cell, not a token per connection"
    );
    let local = EntryFiles {
        config_yaml: Some(
            "displayName: Local\ncredential:\n  kind: inCluster\ngroups: [{name: team-a}]\n"
                .to_string(),
        ),
        ca_crt: None,
        token: None,
        renewed_token: None,
    };
    let connection = source
        .connection(&entry("local", &local))
        .await
        .expect("a connection");
    assert_eq!(connection.server, pod.kube.url());
}

#[tokio::test]
async fn outside_a_pod_the_cloud_kinds_stay_unsupported() {
    let pod = Pod::start().await;
    let mut env = pod.env();
    env.in_cluster = None;
    let source = credentials(&env).await.expect("credentials");
    let eks = entry("eks", &cloud_files("EKS", AWS_CREDENTIAL));
    let Err(error) = source.connection(&eks).await else {
        panic!("an AWS entry connected outside a pod");
    };
    assert_eq!(error, CredentialError::Unsupported("aws"));
}
