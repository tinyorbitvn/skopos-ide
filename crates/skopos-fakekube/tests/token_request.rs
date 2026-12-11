//! TokenRequest: the fixed answer by default, the 600-second minimum, issued tokens and
//! injected failures.

use std::path::Path;

use axum::http::{header, Request};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use serde_json::{json, Value};
use skopos_fakekube::{rfc3339, ClientIdentity, FakeKube, FakeKubeConfig, TOKEN_ISSUER};

const NAMESPACE: &str = "skopos-web";
const ACCOUNT: &str = "skopos-web";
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

fn api_error(err: kube::Error) -> (u16, String, String) {
    match err {
        kube::Error::Api(status) => {
            let status = *status;
            (status.code, status.reason, status.message)
        }
        other => panic!("expected an API error, got {other:?}"),
    }
}

async fn request_token(client: &Client, name: &str, spec: Value) -> Result<Value, kube::Error> {
    let body = json!({
        "apiVersion": "authentication.k8s.io/v1",
        "kind": "TokenRequest",
        "spec": spec,
    });
    let request = Request::post(format!(
        "/api/v1/namespaces/{NAMESPACE}/serviceaccounts/{name}/token"
    ))
    .header(header::CONTENT_TYPE, "application/json")
    .body(serde_json::to_vec(&body).unwrap())
    .unwrap();
    client.request::<Value>(request).await
}

fn claims_of(token: &str) -> Value {
    let payload = token.split('.').nth(1).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

#[tokio::test]
async fn token_requests_keep_the_fixed_answer_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.add_service_account(NAMESPACE, ACCOUNT);
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;

    let answer = request_token(&client, ACCOUNT, json!({ "expirationSeconds": 3600 }))
        .await
        .unwrap();
    assert_eq!(answer["status"]["token"], "fake-token-skopos-web");
    assert_eq!(
        answer["status"]["expirationTimestamp"],
        "2030-01-01T00:00:00Z"
    );
    assert!(fake.issued_tokens().is_empty());
}

#[tokio::test]
async fn a_lifetime_under_ten_minutes_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.add_service_account(NAMESPACE, ACCOUNT);
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;

    let refused = request_token(&client, ACCOUNT, json!({ "expirationSeconds": 599 }))
        .await
        .unwrap_err();
    let (code, reason, message) = api_error(refused);
    assert_eq!((code, reason.as_str()), (422, "Invalid"));
    assert!(message.contains("spec.expirationSeconds"), "{message}");

    fake.issue_service_account_tokens(true);
    let refused = request_token(&client, ACCOUNT, json!({ "expirationSeconds": 60 }))
        .await
        .unwrap_err();
    assert_eq!(api_error(refused).0, 422);
    request_token(&client, ACCOUNT, json!({ "expirationSeconds": 600 }))
        .await
        .unwrap();
}

#[tokio::test]
async fn issued_tokens_are_new_accepted_and_labelled() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.accept_token("initial", SERVER_USER, "initial-token");
    fake.add_service_account(NAMESPACE, ACCOUNT);
    fake.issue_service_account_tokens(true);
    let client = client_as(
        &fake,
        dir.path(),
        &ClientIdentity::with_token("initial-token"),
    )
    .await;

    let answer = request_token(&client, ACCOUNT, json!({ "expirationSeconds": 86400 }))
        .await
        .unwrap();
    let token = answer["status"]["token"].as_str().unwrap().to_owned();
    let claims = claims_of(&token);
    let issued_at = claims["iat"].as_u64().unwrap();
    let expires_at = claims["exp"].as_u64().unwrap();
    assert_eq!(expires_at - issued_at, 86_400);
    assert_eq!(claims["sub"], SERVER_USER);
    assert_eq!(claims["iss"], TOKEN_ISSUER);
    assert_eq!(
        answer["status"]["expirationTimestamp"],
        rfc3339(expires_at).as_str()
    );
    assert_eq!(answer["spec"]["expirationSeconds"], 86_400);
    assert_eq!(answer["spec"]["audiences"], json!([TOKEN_ISSUER]));
    assert_eq!(fake.token_label(&token).as_deref(), Some("token-request-1"));

    let issued = fake.issued_tokens();
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].label, "token-request-1");
    assert_eq!(issued[0].service_account, ACCOUNT);
    assert_eq!(issued[0].token, token);
    assert_eq!(issued[0].expires_at, expires_at);
    assert!(!format!("{issued:?}").contains(&token));

    // Revoking the old token leaves the new one working.
    fake.revoke_token("initial");
    let renewed = client_as(&fake, dir.path(), &ClientIdentity::with_token(&token)).await;
    renewed.apiserver_version().await.unwrap();
    assert_eq!(
        api_error(client.apiserver_version().await.unwrap_err()).0,
        401
    );
    assert!(fake
        .requests_to("/version")
        .iter()
        .any(|request| request.token_label.as_deref() == Some("token-request-1")));

    // Each request issues another token; no lifetime means one hour.
    let second = request_token(&renewed, ACCOUNT, json!({})).await.unwrap();
    assert_ne!(second["status"]["token"], token.as_str());
    assert_eq!(second["spec"]["expirationSeconds"], 3600);
    assert_eq!(fake.issued_tokens()[1].label, "token-request-2");
}

#[tokio::test]
async fn token_requests_fail_when_told_to() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.add_service_account(NAMESPACE, ACCOUNT);
    fake.issue_service_account_tokens(true);
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;

    fake.fail_token_requests_with(Some(503));
    let refused = request_token(&client, ACCOUNT, json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        api_error(refused),
        (
            503,
            "ServiceUnavailable".to_owned(),
            "injected failure with status 503".to_owned()
        )
    );
    fake.fail_token_requests_with(None);
    request_token(&client, ACCOUNT, json!({})).await.unwrap();

    // A TokenRequest is a write to its ServiceAccount, so the existing write failures apply.
    fake.fail_next_writes_to("serviceaccounts", ACCOUNT, 500, 1);
    let refused = request_token(&client, ACCOUNT, json!({}))
        .await
        .unwrap_err();
    assert_eq!(api_error(refused).0, 500);
    request_token(&client, ACCOUNT, json!({})).await.unwrap();

    let missing = request_token(&client, "other", json!({}))
        .await
        .unwrap_err();
    assert_eq!(api_error(missing).0, 404);
}
