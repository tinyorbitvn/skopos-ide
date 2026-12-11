//! The fake provider follows the OpenID Connect flows the server uses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Form, State};
use axum::routing::post;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use skopos_fakeoidc::{
    FakeOidc, FakePerson, RefreshBehavior, BACKCHANNEL_EVENT, CLIENT_ID, CLIENT_SECRET,
};

const VERIFIER: &str = "verifier-0123456789-0123456789-0123456789-0123";
const REDIRECT: &str = "https://app.test/cb";

fn client(timeout: Duration) -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .expect("client")
}

fn part_of(jwt: &str, index: usize) -> Value {
    let part = jwt.split('.').nth(index).expect("JWT part");
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).expect("base64url")).expect("JSON")
}

fn challenge() -> String {
    URL_SAFE_NO_PAD.encode(&Sha256::digest(VERIFIER.as_bytes())[..])
}

async fn authorize(fake: &FakeOidc, client: &reqwest::Client) -> HashMap<String, String> {
    let url = format!(
        "{}/authorize?response_type=code&client_id={CLIENT_ID}&redirect_uri=https%3A%2F%2Fapp.test%2Fcb&scope=openid%20profile&state=s1&nonce=n1&code_challenge={}&code_challenge_method=S256",
        fake.issuer(),
        challenge()
    );
    let response = client.get(url).send().await.expect("authorize");
    assert_eq!(response.status().as_u16(), 302);
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_string();
    assert!(location.starts_with("https://app.test/cb?"), "{location}");
    url::Url::parse(&location)
        .expect("URL")
        .query_pairs()
        .into_owned()
        .collect()
}

async fn token(fake: &FakeOidc, client: &reqwest::Client, form: &[(&str, &str)]) -> (u16, Value) {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form)
        .finish();
    let response = client
        .post(format!("{}/token", fake.issuer()))
        .basic_auth(CLIENT_ID, Some(CLIENT_SECRET))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .expect("token request");
    let status = response.status().as_u16();
    let bytes = response.bytes().await.expect("token body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn signed_in(fake: &FakeOidc, client: &reqwest::Client) -> Value {
    let query = authorize(fake, client).await;
    let (status, body) = token(
        fake,
        client,
        &[
            ("grant_type", "authorization_code"),
            ("code", &query["code"]),
            ("redirect_uri", REDIRECT),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    body
}

#[tokio::test]
async fn discovery_names_every_endpoint_and_the_key() {
    let fake = FakeOidc::start(FakePerson::new("alice", &["team-a"]))
        .await
        .expect("fake");
    let client = client(Duration::from_secs(5));
    let issuer = fake.issuer();
    let document: Value = client
        .get(format!("{issuer}/.well-known/openid-configuration"))
        .send()
        .await
        .expect("discovery")
        .json_value()
        .await;
    assert_eq!(document["issuer"], json!(issuer));
    assert_eq!(
        document["authorization_endpoint"],
        json!(format!("{issuer}/authorize"))
    );
    assert_eq!(document["token_endpoint"], json!(format!("{issuer}/token")));
    assert_eq!(
        document["userinfo_endpoint"],
        json!(format!("{issuer}/userinfo"))
    );
    assert_eq!(document["jwks_uri"], json!(format!("{issuer}/jwks")));
    assert_eq!(
        document["end_session_endpoint"],
        json!(format!("{issuer}/logout"))
    );
    assert_eq!(
        document["id_token_signing_alg_values_supported"],
        json!(["ES256"])
    );
    assert_eq!(document["backchannel_logout_supported"], json!(true));
    assert_eq!(
        document["backchannel_logout_session_supported"],
        json!(true)
    );
    let keys: Value = client
        .get(format!("{issuer}/jwks"))
        .send()
        .await
        .expect("jwks")
        .json_value()
        .await;
    let key = &keys["keys"][0];
    assert_eq!(key["kty"], json!("EC"));
    assert_eq!(key["crv"], json!("P-256"));
    assert_eq!(key["alg"], json!("ES256"));
    assert_eq!(key["x"].as_str().map(str::len), Some(43));
    assert_eq!(key["y"].as_str().map(str::len), Some(43));
}

trait JsonValue {
    async fn json_value(self) -> Value;
}

impl JsonValue for reqwest::Response {
    async fn json_value(self) -> Value {
        let bytes = self.bytes().await.expect("body");
        serde_json::from_slice(&bytes).expect("JSON body")
    }
}

#[tokio::test]
async fn code_grant_checks_pkce_and_issues_signed_tokens() {
    let fake = FakeOidc::start(FakePerson::new("alice", &["platform-team", "team-a"]))
        .await
        .expect("fake");
    let client = client(Duration::from_secs(5));

    let query = authorize(&fake, &client).await;
    assert_eq!(query["state"], "s1");
    let (status, body) = token(
        &fake,
        &client,
        &[
            ("grant_type", "authorization_code"),
            ("code", &query["code"]),
            ("redirect_uri", REDIRECT),
            (
                "code_verifier",
                "wrong-verifier-wrong-verifier-wrong-verifier",
            ),
        ],
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"], json!("invalid_grant"));

    let body = signed_in(&fake, &client).await;
    assert_eq!(body["token_type"], json!("Bearer"));
    assert_eq!(body["expires_in"], json!(300));
    assert!(body["refresh_token"].is_string());
    let id_token = body["id_token"].as_str().expect("id_token");
    let header = part_of(id_token, 0);
    assert_eq!(header["alg"], json!("ES256"));
    assert_eq!(header["typ"], json!("JWT"));
    let claims = part_of(id_token, 1);
    assert_eq!(claims["iss"], json!(fake.issuer()));
    assert_eq!(claims["aud"], json!(CLIENT_ID));
    assert_eq!(claims["sub"], json!("sub-alice"));
    assert_eq!(claims["nonce"], json!("n1"));
    assert_eq!(claims["preferred_username"], json!("alice"));
    assert_eq!(claims["email"], json!("alice@example.test"));
    assert_eq!(claims["groups"], json!(["platform-team", "team-a"]));
    assert_eq!(claims["sid"].as_str(), fake.last_session_id().as_deref());
}

#[tokio::test]
async fn token_endpoint_requires_the_client_secret() {
    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    let client = client(Duration::from_secs(5));
    let response = client
        .post(format!("{}/token", fake.issuer()))
        .basic_auth(CLIENT_ID, Some("wrong"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("grant_type=refresh_token&refresh_token=x")
        .send()
        .await
        .expect("token request");
    assert_eq!(response.status().as_u16(), 401);
}

#[tokio::test]
async fn refresh_rotates_and_follows_the_knobs() {
    let fake = FakeOidc::start(FakePerson::new("alice", &["team-a"]))
        .await
        .expect("fake");
    let client = client(Duration::from_millis(500));
    let first = signed_in(&fake, &client).await;
    let old_refresh = first["refresh_token"]
        .as_str()
        .expect("refresh token")
        .to_string();

    let mut changed = FakePerson::new("alice", &["team-b"]);
    changed.email = "alice@other.test".to_string();
    fake.set_person(changed);
    let (status, body) = token(
        &fake,
        &client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &old_refresh),
        ],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let new_refresh = body["refresh_token"]
        .as_str()
        .expect("refresh token")
        .to_string();
    assert_ne!(new_refresh, old_refresh);
    let claims = part_of(body["id_token"].as_str().expect("id_token"), 1);
    assert_eq!(claims["groups"], json!(["team-b"]));
    assert!(claims.get("nonce").is_none());

    let (status, _) = token(
        &fake,
        &client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &old_refresh),
        ],
    )
    .await;
    assert_eq!(status, 400, "a used refresh token is refused");

    fake.set_id_token_on_refresh(false);
    let (status, body) = token(
        &fake,
        &client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &new_refresh),
        ],
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.get("id_token").is_none());
    let access_token = body["access_token"].as_str().expect("access token");
    let info: Value = client
        .get(format!("{}/userinfo", fake.issuer()))
        .bearer_auth(access_token)
        .send()
        .await
        .expect("userinfo")
        .json_value()
        .await;
    assert_eq!(info["sub"], json!("sub-alice"));
    assert_eq!(info["groups"], json!(["team-b"]));

    fake.set_refresh_behavior(RefreshBehavior::Refuse);
    let (status, body) = token(
        &fake,
        &client,
        &[("grant_type", "refresh_token"), ("refresh_token", "any")],
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"], json!("invalid_grant"));

    fake.set_refresh_behavior(RefreshBehavior::Drop);
    let dropped = client
        .post(format!("{}/token", fake.issuer()))
        .basic_auth(CLIENT_ID, Some(CLIENT_SECRET))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("grant_type=refresh_token&refresh_token=any")
        .send()
        .await;
    match dropped {
        Err(_) => {}
        Ok(response) => assert!(response.bytes().await.is_err(), "the body must break off"),
    }

    fake.set_refresh_behavior(RefreshBehavior::Hang);
    let hung = client
        .post(format!("{}/token", fake.issuer()))
        .basic_auth(CLIENT_ID, Some(CLIENT_SECRET))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("grant_type=refresh_token&refresh_token=any")
        .send()
        .await;
    assert!(hung.is_err(), "a hanging refresh times out");
    assert_eq!(fake.refresh_requests(), 6);
}

#[tokio::test]
async fn denied_authorization_redirects_with_access_denied() {
    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    fake.set_deny_authorization(true);
    let query = authorize(&fake, &client(Duration::from_secs(5))).await;
    assert_eq!(
        query.get("error").map(String::as_str),
        Some("access_denied")
    );
    assert_eq!(query.get("state").map(String::as_str), Some("s1"));
    assert!(!query.contains_key("code"));
}

#[derive(Clone, Default)]
struct Received(Arc<Mutex<Vec<String>>>);

async fn receive(State(received): State<Received>, Form(form): Form<HashMap<String, String>>) {
    if let Some(token) = form.get("logout_token") {
        received.0.lock().expect("lock").push(token.clone());
    }
}

#[tokio::test]
async fn logout_tokens_carry_the_backchannel_event() {
    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    let with_sid = fake
        .logout_token(Some("sub-alice"), Some("sid-9"))
        .expect("token");
    let header = part_of(&with_sid, 0);
    assert_eq!(header["typ"], json!("logout+jwt"));
    assert_eq!(header["alg"], json!("ES256"));
    let claims = part_of(&with_sid, 1);
    assert_eq!(claims["iss"], json!(fake.issuer()));
    assert_eq!(claims["aud"], json!(CLIENT_ID));
    assert_eq!(claims["sub"], json!("sub-alice"));
    assert_eq!(claims["sid"], json!("sid-9"));
    assert!(claims["iat"].is_u64());
    assert!(claims["exp"].is_u64());
    assert!(claims["jti"].is_string());
    assert!(claims["events"][BACKCHANNEL_EVENT].is_object());
    assert!(claims.get("nonce").is_none());
    let without_sid = part_of(
        &fake.logout_token(Some("sub-alice"), None).expect("token"),
        1,
    );
    assert!(without_sid.get("sid").is_none());

    let received = Received::default();
    let router = axum::Router::new()
        .route("/bc", post(receive))
        .with_state(received.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let status = fake
        .post_backchannel_logout(&format!("http://{address}/bc"), &with_sid)
        .await
        .expect("post");
    assert_eq!(status, 200);
    assert_eq!(received.0.lock().expect("lock").clone(), vec![with_sid]);
}

#[tokio::test]
async fn end_session_records_its_parameters() {
    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    let response = client(Duration::from_secs(5))
        .get(format!(
            "{}/logout?id_token_hint=abc&client_id=skopos-web",
            fake.issuer()
        ))
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status().as_u16(), 200);
    let requests = fake.end_session_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].get("id_token_hint").map(String::as_str),
        Some("abc")
    );
}

#[tokio::test]
async fn openidconnect_verifies_the_fake_es256_signature() {
    use openidconnect::core::{CoreJsonWebKeySet, CoreJwsSigningAlgorithm};
    use openidconnect::JsonWebKey;

    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    let bytes = client(Duration::from_secs(5))
        .get(format!("{}/jwks", fake.issuer()))
        .send()
        .await
        .expect("jwks")
        .bytes()
        .await
        .expect("jwks body");
    let keys: CoreJsonWebKeySet =
        serde_json::from_slice(&bytes).expect("a JWK set openidconnect reads");
    assert_eq!(keys.keys().len(), 1);
    let key = &keys.keys()[0];
    let token = fake
        .sign_jwt(
            json!({}),
            &json!({ "iss": fake.issuer(), "sub": "sub-alice" }),
        )
        .expect("sign");
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    let message = format!("{}.{}", parts[0], parts[1]);
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).expect("base64url");
    assert_eq!(signature.len(), 64, "a JWS ES256 signature is r || s");
    let verified = key.verify_signature(
        &CoreJwsSigningAlgorithm::EcdsaP256Sha256,
        message.as_bytes(),
        &signature,
    );
    assert!(
        verified.is_ok(),
        "openidconnect must verify the fake's ES256 signature: {verified:?}"
    );
    let tampered = format!(
        "{}.{}",
        parts[0],
        URL_SAFE_NO_PAD.encode(br#"{"sub":"sub-mallory"}"#)
    );
    let refused = key.verify_signature(
        &CoreJwsSigningAlgorithm::EcdsaP256Sha256,
        tampered.as_bytes(),
        &signature,
    );
    assert!(refused.is_err());
}

#[tokio::test]
async fn rotating_the_key_signs_with_a_new_key_and_keeps_the_old_one_published() {
    use openidconnect::core::{CoreJsonWebKeySet, CoreJwsSigningAlgorithm};
    use openidconnect::JsonWebKey;

    let fake = FakeOidc::start(FakePerson::new("alice", &[]))
        .await
        .expect("fake");
    let before = fake
        .sign_jwt(json!({}), &json!({ "sub": "sub-alice" }))
        .expect("sign");
    assert_eq!(part_of(&before, 0)["kid"], json!("fake-key-1"));
    assert_eq!(fake.rotate_key().expect("rotate"), "fake-key-2");
    let after = fake
        .sign_jwt(json!({}), &json!({ "sub": "sub-alice" }))
        .expect("sign");
    assert_eq!(part_of(&after, 0)["kid"], json!("fake-key-2"));
    assert_eq!(fake.jwks_requests(), 0);
    let bytes = client(Duration::from_secs(5))
        .get(format!("{}/jwks", fake.issuer()))
        .send()
        .await
        .expect("jwks")
        .bytes()
        .await
        .expect("jwks body");
    assert_eq!(fake.jwks_requests(), 1);
    let keys: CoreJsonWebKeySet =
        serde_json::from_slice(&bytes).expect("a JWK set openidconnect reads");
    let ids: Vec<String> = keys
        .keys()
        .iter()
        .filter_map(|key| key.key_id().map(|id| id.as_str().to_string()))
        .collect();
    assert_eq!(
        ids,
        vec!["fake-key-2".to_string(), "fake-key-1".to_string()]
    );
    let parts: Vec<&str> = after.split('.').collect();
    let message = format!("{}.{}", parts[0], parts[1]);
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).expect("base64url");
    let algorithm = CoreJwsSigningAlgorithm::EcdsaP256Sha256;
    assert!(keys.keys()[0]
        .verify_signature(&algorithm, message.as_bytes(), &signature)
        .is_ok());
    assert!(keys.keys()[1]
        .verify_signature(&algorithm, message.as_bytes(), &signature)
        .is_err());
}
