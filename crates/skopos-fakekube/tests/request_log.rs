//! The request log: the impersonated identity, the token label, watches and upgrades.

use std::path::Path;

use k8s_openapi::api::core::v1::{ConfigMap, Pod};
use kube::api::{AttachParams, ListParams, WatchParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Api, Client, Config};
use skopos_fakekube::{ClientIdentity, FakeKube, FakeKubeConfig, RecordedRequest, UNKNOWN_TOKEN};

const CONFIG_MAPS: &str = "/api/v1/namespaces/default/configmaps";
const SERVER_USER: &str = "system:serviceaccount:skopos-web:skopos-web";

async fn client_as(fake: &FakeKube, dir: &Path, identity: &ClientIdentity) -> Client {
    let path = dir.join("config");
    fake.write_kubeconfig_for(&path, "fake", identity).unwrap();
    let kubeconfig = Kubeconfig::read_from(&path).unwrap();
    let options = KubeConfigOptions {
        context: Some("fake".into()),
        ..Default::default()
    };
    let mut config = Config::from_custom_kubeconfig(kubeconfig, &options)
        .await
        .unwrap();
    config.default_retry = false;
    Client::try_from(config).unwrap()
}

#[tokio::test]
async fn requests_are_logged_with_the_impersonated_identity_and_the_token_label() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("server", SERVER_USER, "server-token");
    let identity = ClientIdentity::with_token("server-token")
        .impersonating("ada@example.com", &["team-a", "team-b"]);
    let client = client_as(&fake, dir.path(), &identity).await;

    Api::<ConfigMap>::namespaced(client, "default")
        .list(&ListParams::default())
        .await
        .unwrap();
    assert_eq!(
        fake.requests_to(CONFIG_MAPS),
        vec![RecordedRequest {
            method: "GET".to_owned(),
            path: CONFIG_MAPS.to_owned(),
            watch: false,
            upgrade: false,
            impersonate_user: Some("ada@example.com".to_owned()),
            impersonate_groups: vec!["team-a".to_owned(), "team-b".to_owned()],
            token_label: Some("server".to_owned()),
        }]
    );
}

#[tokio::test]
async fn watches_and_exec_upgrades_are_logged() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let identity = ClientIdentity::with_token("fake-token").impersonating("ada@example.com", &[]);
    let client = client_as(&fake, dir.path(), &identity).await;

    let _events = Api::<ConfigMap>::namespaced(client.clone(), "default")
        .watch(&WatchParams::default().timeout(5), "0")
        .await
        .unwrap();
    let watches = fake.requests_to(CONFIG_MAPS);
    assert_eq!(watches.len(), 1);
    assert!(watches[0].watch);
    assert!(!watches[0].upgrade);
    assert_eq!(
        watches[0].impersonate_user.as_deref(),
        Some("ada@example.com")
    );

    // The fake has no exec endpoint (404), but the upgrade request is logged first.
    let exec = Api::<Pod>::namespaced(client, "default")
        .exec(
            "web-0",
            ["sh"],
            &AttachParams::default().stdout(true).stderr(false),
        )
        .await;
    assert!(exec.is_err());
    let upgrades = fake.requests_to("/api/v1/namespaces/default/pods/web-0/exec");
    assert_eq!(upgrades.len(), 1);
    assert!(upgrades[0].upgrade);
    assert!(!upgrades[0].watch);
    assert_eq!(
        upgrades[0].impersonate_user.as_deref(),
        Some("ada@example.com")
    );
    // Token checks are off, but the fake does not know `fake-token`.
    assert_eq!(upgrades[0].token_label.as_deref(), Some(UNKNOWN_TOKEN));
}

#[tokio::test]
async fn an_unknown_token_is_logged_by_label_only() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("server", SERVER_USER, "server-token");

    let stranger = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("not-a-known-token-7f3a"),
    )
    .await;
    let refused = Api::<ConfigMap>::namespaced(stranger, "default")
        .list(&ListParams::default())
        .await;
    assert!(refused.is_err());
    let anonymous = client_as(&fake, dir.path(), &ClientIdentity::default()).await;
    let refused = Api::<ConfigMap>::namespaced(anonymous, "default")
        .list(&ListParams::default())
        .await;
    assert!(refused.is_err());

    let logged = fake.requests_to(CONFIG_MAPS);
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0].token_label.as_deref(), Some(UNKNOWN_TOKEN));
    assert_eq!(logged[1].token_label, None);
    assert!(!format!("{:?}", fake.requests()).contains("not-a-known-token-7f3a"));
}
