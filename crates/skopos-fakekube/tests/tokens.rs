//! Bearer tokens, the identity a kubeconfig sends, and SelfSubjectReview.

use std::path::Path;
use std::time::Duration;

use axum::http::{header, Request};
use futures::StreamExt;
use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{ListParams, WatchEvent, WatchParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Api, Client, Config};
use serde_json::{json, Value};
use skopos_fakekube::{ClientIdentity, FakeKube, FakeKubeConfig};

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
    // kube's default retries a 5xx with backoff for minutes; tests want the answer at once.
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

fn config_maps(client: &Client) -> Api<ConfigMap> {
    Api::namespaced(client.clone(), "default")
}

async fn who_am_i(client: &Client) -> Value {
    let body = json!({ "apiVersion": "authentication.k8s.io/v1", "kind": "SelfSubjectReview" });
    let request = Request::post("/apis/authentication.k8s.io/v1/selfsubjectreviews")
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&body).unwrap())
        .unwrap();
    client.request::<Value>(request).await.unwrap()
}

#[tokio::test]
async fn without_accepted_tokens_every_request_passes() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();

    let anyone = client_as(&fake, dir.path(), &ClientIdentity::with_token("any-text")).await;
    config_maps(&anyone)
        .list(&ListParams::default())
        .await
        .unwrap();
    let anonymous = client_as(&fake, dir.path(), &ClientIdentity::default()).await;
    config_maps(&anonymous)
        .list(&ListParams::default())
        .await
        .unwrap();
    assert_eq!(fake.token_label("any-text"), None);
}

#[tokio::test]
async fn an_unknown_or_missing_token_gets_401_once_tokens_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("server", SERVER_USER, "server-token");

    let known = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("server-token"),
    )
    .await;
    config_maps(&known)
        .list(&ListParams::default())
        .await
        .unwrap();

    let unknown = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("other-token"),
    )
    .await;
    let refused = config_maps(&unknown)
        .list(&ListParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        (401, "Unauthorized".to_owned(), "Unauthorized".to_owned())
    );

    let anonymous = client_as(&fake, dir.path(), &ClientIdentity::default()).await;
    let refused = anonymous.apiserver_version().await.unwrap_err();
    assert_eq!(api_error(refused).0, 401);

    assert_eq!(fake.token_label("server-token").as_deref(), Some("server"));
    assert_eq!(fake.token_label("other-token"), None);
}

#[tokio::test]
async fn a_revoked_token_gets_401_but_its_open_watch_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("session-1", SERVER_USER, "session-token");
    let client = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("session-token"),
    )
    .await;
    let api = config_maps(&client);
    let list = api.list(&ListParams::default()).await.unwrap();
    let version = list.metadata.resource_version.unwrap();
    let mut events = api
        .watch(&WatchParams::default().timeout(60), &version)
        .await
        .unwrap()
        .boxed();

    fake.revoke_token("session-1");
    let refused = api.list(&ListParams::default()).await.unwrap_err();
    assert_eq!(api_error(refused).0, 401);

    fake.upsert(
        "configmaps",
        json!({ "metadata": { "name": "after-revoke", "namespace": "default" }, "data": {} }),
    );
    let event = tokio::time::timeout(Duration::from_secs(10), events.next())
        .await
        .expect("an event within 10 seconds")
        .expect("the watch is still open")
        .expect("the event is not an error");
    match event {
        WatchEvent::Added(config_map) => {
            assert_eq!(config_map.metadata.name.as_deref(), Some("after-revoke"));
        }
        other => panic!("expected ADDED, got {other:?}"),
    }
}

#[tokio::test]
async fn self_subject_review_reports_the_token_user() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("server", SERVER_USER, "server-token");
    let client = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("server-token"),
    )
    .await;

    let review = who_am_i(&client).await;
    assert_eq!(review["kind"], "SelfSubjectReview");
    assert_eq!(review["status"]["userInfo"]["username"], SERVER_USER);
    assert_eq!(
        review["status"]["userInfo"]["groups"],
        json!(["system:authenticated"])
    );
}

#[tokio::test]
async fn self_subject_review_reports_the_impersonated_identity() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let identity = ClientIdentity::with_token("fake-token")
        .impersonating("ada@example.com", &["team-a", "team-b"]);
    let client = client_as(&fake, dir.path(), &identity).await;

    let review = who_am_i(&client).await;
    assert_eq!(review["status"]["userInfo"]["username"], "ada@example.com");
    assert_eq!(
        review["status"]["userInfo"]["groups"],
        json!(["team-a", "team-b", "system:authenticated"])
    );
}
