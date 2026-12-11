//! Identity deny rules and the group allow list, through a real `kube` client.

use std::path::Path;
use std::time::Duration;

use axum::http::Request;
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{ConfigMap, Pod, Secret};
use kube::api::{DeleteParams, ListParams, Patch, PatchParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Api, Client, Config};
use serde_json::json;
use skopos_fakekube::{ClientIdentity, FakeKube, FakeKubeConfig, IdentityDenyRule, ProxyReply};

const SERVER_USER: &str = "system:serviceaccount:skopos-web:skopos-web";
const ADA: &str = "ada@example.com";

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

fn api_error(err: kube::Error) -> (u16, String, String) {
    match err {
        kube::Error::Api(status) => {
            let status = *status;
            (status.code, status.reason, status.message)
        }
        other => panic!("expected an API error, got {other:?}"),
    }
}

/// The server's token, impersonating Ada with `groups`.
fn ada(groups: &[&str]) -> ClientIdentity {
    ClientIdentity::with_token("server-token").impersonating(ADA, groups)
}

fn forbidden(message: String) -> (u16, String, String) {
    (403, "Forbidden".to_owned(), message)
}

#[tokio::test]
async fn a_user_rule_answers_the_api_servers_403() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    for namespace in ["default", "kube-system"] {
        fake.upsert(
            "secrets",
            json!({ "metadata": { "name": "web-1", "namespace": namespace }, "data": {} }),
        );
    }
    fake.deny_identity(IdentityDenyRule::for_user(
        ADA,
        "get",
        "secrets",
        Some("default"),
    ));
    let client = client_as(&fake, dir.path(), &ada(&["team-a"])).await;

    let refused = Api::<Secret>::namespaced(client.clone(), "default")
        .get("web-1")
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "secrets \"web-1\" is forbidden: User \"{ADA}\" cannot get resource \"secrets\" in API group \"\" in the namespace \"default\""
        ))
    );
    Api::<Secret>::namespaced(client.clone(), "kube-system")
        .get("web-1")
        .await
        .unwrap();
    Api::<Secret>::namespaced(client, "default")
        .list(&ListParams::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_request_without_impersonation_is_judged_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule {
        user: None,
        group: None,
        verb: "*".to_owned(),
        plural: "*".to_owned(),
        namespace: None,
    });

    let server = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("server-token"),
    )
    .await;
    Api::<ConfigMap>::namespaced(server, "default")
        .list(&ListParams::default())
        .await
        .unwrap();

    let impersonating = client_as(&fake, dir.path(), &ada(&[])).await;
    let refused = Api::<ConfigMap>::namespaced(impersonating, "default")
        .list(&ListParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "configmaps is forbidden: User \"{ADA}\" cannot list resource \"configmaps\" in API group \"\" in the namespace \"default\""
        ))
    );
}

#[tokio::test]
async fn a_group_rule_applies_to_members_only_and_clears() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_group("team-a", "*", "*", None));

    let member = client_as(&fake, dir.path(), &ada(&["team-a"])).await;
    let refused = Api::<Pod>::all(member.clone())
        .list(&ListParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "pods is forbidden: User \"{ADA}\" cannot list resource \"pods\" in API group \"\" at the cluster scope"
        ))
    );
    let refused = Api::<Deployment>::namespaced(member.clone(), "default")
        .delete("web", &DeleteParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "deployments.apps \"web\" is forbidden: User \"{ADA}\" cannot delete resource \"deployments\" in API group \"apps\" in the namespace \"default\""
        ))
    );

    let other = client_as(&fake, dir.path(), &ada(&["team-b"])).await;
    Api::<Pod>::all(other)
        .list(&ListParams::default())
        .await
        .unwrap();

    fake.clear_identity_rules();
    Api::<Pod>::all(member)
        .list(&ListParams::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn groups_outside_the_allow_list_are_refused_on_every_path() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("server", SERVER_USER, "server-token");
    fake.limit_impersonated_groups(Some(&["team-a"][..]));

    let allowed = client_as(&fake, dir.path(), &ada(&["team-a"])).await;
    allowed.apiserver_version().await.unwrap();

    let refused_client = client_as(&fake, dir.path(), &ada(&["team-a", "team-b"])).await;
    let refused = refused_client.apiserver_version().await.unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "groups \"team-b\" is forbidden: User \"{SERVER_USER}\" cannot impersonate resource \"groups\" in API group \"\" at the cluster scope"
        ))
    );
    let refused = Api::<ConfigMap>::namespaced(refused_client.clone(), "default")
        .list(&ListParams::default())
        .await
        .unwrap_err();
    assert_eq!(api_error(refused).0, 403);

    fake.limit_impersonated_groups(None);
    refused_client.apiserver_version().await.unwrap();
}

#[tokio::test]
async fn service_proxy_requests_follow_identity_rules() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.serve_proxy("monitoring", "prom:9090", |_| {
        ProxyReply::json(200, json!({ "status": "success" }))
    });
    fake.deny_identity(IdentityDenyRule::for_user(
        ADA,
        "get",
        "services/proxy",
        Some("monitoring"),
    ));
    let path = "/api/v1/namespaces/monitoring/services/prom:9090/proxy/api/v1/query?query=up";

    let impersonating = client_as(&fake, dir.path(), &ada(&[])).await;
    let refused = impersonating
        .request_text(Request::get(path).body(Vec::new()).unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        forbidden(format!(
            "services \"prom:9090\" is forbidden: User \"{ADA}\" cannot get resource \"services/proxy\" in API group \"\" in the namespace \"monitoring\""
        ))
    );

    let server = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("server-token"),
    )
    .await;
    server
        .request_text(Request::get(path).body(Vec::new()).unwrap())
        .await
        .unwrap();
}

// Multi-thread with a timeout: if the check in `patch` took the state lock a second time, the
// request would hang instead of answering.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_side_apply_that_creates_needs_create_for_the_identity() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_user(
        ADA,
        "create",
        "configmaps",
        Some("default"),
    ));
    let client = client_as(&fake, dir.path(), &ada(&[])).await;
    let api = Api::<ConfigMap>::namespaced(client, "default");
    let apply = Patch::Apply(json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": { "name": "settings", "namespace": "default" },
        "data": { "a": "1" },
    }));
    let params = PatchParams::apply("skopos-test");

    let refused = tokio::time::timeout(
        Duration::from_secs(10),
        api.patch("settings", &params, &apply),
    )
    .await
    .expect("an answer within 10 seconds")
    .unwrap_err();
    assert_eq!(api_error(refused).0, 403);

    fake.upsert(
        "configmaps",
        json!({ "metadata": { "name": "settings", "namespace": "default" }, "data": {} }),
    );
    api.patch("settings", &params, &apply).await.unwrap();
}
