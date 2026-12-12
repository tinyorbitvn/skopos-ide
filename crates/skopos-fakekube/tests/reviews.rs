//! SelfSubjectAccessReview and SelfSubjectRulesReview for the impersonated identity.

use std::path::Path;

use axum::http::{header, Request};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use serde_json::{json, Value};
use skopos_fakekube::{ClientIdentity, FakeKube, FakeKubeConfig, IdentityDenyRule};

const ADA: &str = "ada@example.com";
const ACCESS_REVIEWS: &str = "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews";
const RULES_REVIEWS: &str = "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews";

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

async fn post(client: &Client, path: &str, body: Value) -> Result<Value, kube::Error> {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&body).unwrap())
        .unwrap();
    client.request::<Value>(request).await
}

async fn allowed(client: &Client, attributes: Value) -> bool {
    let review = post(
        client,
        ACCESS_REVIEWS,
        json!({
            "apiVersion": "authorization.k8s.io/v1",
            "kind": "SelfSubjectAccessReview",
            "spec": { "resourceAttributes": attributes },
        }),
    )
    .await
    .unwrap();
    review["status"]["allowed"].as_bool().unwrap()
}

async fn verbs_for(client: &Client, namespace: &str, resource: &str) -> Vec<String> {
    let review = post(
        client,
        RULES_REVIEWS,
        json!({
            "apiVersion": "authorization.k8s.io/v1",
            "kind": "SelfSubjectRulesReview",
            "spec": { "namespace": namespace },
        }),
    )
    .await
    .unwrap();
    review["status"]["resourceRules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| rule["resources"] == json!([resource]))
        .flat_map(|rule| {
            rule["verbs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|verb| verb.as_str().unwrap().to_owned())
        })
        .collect()
}

fn server() -> ClientIdentity {
    ClientIdentity::with_token("server-token")
}

fn ada(groups: &[&str]) -> ClientIdentity {
    server().impersonating(ADA, groups)
}

#[tokio::test]
async fn access_reviews_answer_for_the_impersonated_user() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_user(
        ADA,
        "delete",
        "secrets",
        Some("default"),
    ));
    let own = client_as(&fake, dir.path(), &server()).await;
    let impersonating = client_as(&fake, dir.path(), &ada(&["team-a"])).await;

    let delete_secrets = json!({ "verb": "delete", "resource": "secrets", "namespace": "default" });
    assert!(allowed(&own, delete_secrets.clone()).await);
    assert!(!allowed(&impersonating, delete_secrets).await);
    assert!(
        allowed(
            &impersonating,
            json!({ "verb": "get", "resource": "secrets", "namespace": "default" })
        )
        .await
    );
    assert!(
        allowed(
            &impersonating,
            json!({ "verb": "delete", "resource": "secrets", "namespace": "kube-system" })
        )
        .await
    );
}

#[tokio::test]
async fn a_subresource_review_uses_the_subresource_rule() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_group(
        "team-a",
        "create",
        "pods/exec",
        None,
    ));
    let member = client_as(&fake, dir.path(), &ada(&["team-a"])).await;

    assert!(
        !allowed(
            &member,
            json!({ "verb": "create", "resource": "pods", "subresource": "exec", "namespace": "default" })
        )
        .await
    );
    assert!(
        allowed(
            &member,
            json!({ "verb": "create", "resource": "pods", "namespace": "default" })
        )
        .await
    );
}

#[tokio::test]
async fn a_review_for_everything_is_denied_while_a_rule_applies() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_group(
        "team-a", "delete", "secrets", None,
    ));
    let member = client_as(&fake, dir.path(), &ada(&["team-a"])).await;
    let other = client_as(&fake, dir.path(), &ada(&["team-b"])).await;

    let everything = json!({ "verb": "*", "resource": "*", "namespace": "default" });
    assert!(!allowed(&member, everything.clone()).await);
    assert!(allowed(&other, everything).await);
}

#[tokio::test]
async fn impersonation_reviews_follow_the_group_allow_list() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let own = client_as(&fake, dir.path(), &server()).await;
    let group = |name: &str| json!({ "verb": "impersonate", "resource": "groups", "name": name });

    assert!(allowed(&own, group("team-b")).await);
    fake.limit_impersonated_groups(Some(&["team-a"][..]));
    assert!(allowed(&own, group("team-a")).await);
    assert!(!allowed(&own, group("team-b")).await);
}

#[tokio::test]
async fn rules_reviews_drop_the_verbs_an_identity_rule_denies() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.deny_identity(IdentityDenyRule::for_user(
        ADA,
        "list",
        "secrets",
        Some("default"),
    ));
    let own = client_as(&fake, dir.path(), &server()).await;
    let impersonating = client_as(&fake, dir.path(), &ada(&[])).await;

    assert!(verbs_for(&own, "default", "secrets")
        .await
        .contains(&"list".to_owned()));
    let verbs = verbs_for(&impersonating, "default", "secrets").await;
    assert!(!verbs.contains(&"list".to_owned()));
    assert!(verbs.contains(&"get".to_owned()));
    assert!(verbs_for(&impersonating, "kube-system", "secrets")
        .await
        .contains(&"list".to_owned()));
}

#[tokio::test]
async fn an_access_review_that_is_not_an_object_is_a_bad_request() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let own = client_as(&fake, dir.path(), &server()).await;

    match post(&own, ACCESS_REVIEWS, json!(["not", "an", "object"])).await {
        Err(kube::Error::Api(status)) => assert_eq!(status.code, 400),
        other => panic!("expected 400, got {other:?}"),
    }
}
