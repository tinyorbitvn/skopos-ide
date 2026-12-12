use std::collections::HashMap;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::TimeDelta;
use serde_json::{json, Map, Value};
use skopos_fakeoidc::{FakeOidc, FakePerson, BACKCHANNEL_EVENT, CLIENT_ID};
use skopos_server::sessions::SessionStore;

use crate::support::{set_cookie_lines, with_provider, Answer, Setup, TestServer, PUBLIC_URL};
use crate::wire_fixtures::fixture_answer;

fn alice() -> FakePerson {
    FakePerson::new("alice", &["team-a"])
}

async fn post_logout(
    server: &TestServer,
    cookie: Option<&str>,
    headers: &[(&str, &str)],
) -> Answer {
    let mut request = server.client.post(server.url("/auth/logout"));
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Answer::read(request.send().await.expect("request")).await
}

fn backchannel_url(server: &TestServer) -> String {
    server.url("/auth/backchannel-logout")
}

fn encode(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).expect("JSON"))
}

/// Claims of a valid logout token for `sub-alice`.
fn valid_claims(fake: &FakeOidc) -> Value {
    let now = chrono::Utc::now().timestamp();
    let mut events = Map::new();
    events.insert(BACKCHANNEL_EVENT.to_string(), json!({}));
    json!({
        "iss": fake.issuer(),
        "aud": CLIENT_ID,
        "iat": now,
        "exp": now + 120,
        "jti": "test-1",
        "sub": "sub-alice",
        "events": Value::Object(events)
    })
}

#[tokio::test]
async fn sign_out_ends_the_session_and_returns_the_end_session_url() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let cookie = server.sign_in().await;
    let id_token = server.store.list().await.expect("list")[0]
        .id_token
        .expose()
        .to_string();
    let answer = post_logout(
        &server,
        Some(&cookie),
        &[
            ("x-skopos-csrf", "1"),
            ("origin", PUBLIC_URL),
            ("sec-fetch-site", "same-origin"),
        ],
    )
    .await;
    assert_eq!(answer.status, 200);
    let (_, fixture) = fixture_answer("logout");
    let keys = |value: &Value| {
        value["ok"]
            .as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>())
    };
    assert_eq!(keys(&answer.json()), keys(&fixture));
    let url = answer.json()["ok"]["endSessionUrl"]
        .as_str()
        .expect("a URL")
        .to_string();
    assert!(
        url.starts_with(&format!("{}/logout?", fake.issuer())),
        "{url}"
    );
    let query: HashMap<String, String> = url::Url::parse(&url)
        .expect("URL")
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(query.get("id_token_hint"), Some(&id_token));
    assert_eq!(query.get("client_id").map(String::as_str), Some(CLIENT_ID));
    assert_eq!(
        query.get("post_logout_redirect_uri").map(String::as_str),
        Some("https://skopos.test/")
    );
    assert!(set_cookie_lines(&answer)
        .iter()
        .any(|line| line.starts_with("__Host-skopos-session=;") && line.contains("Max-Age=0")));
    assert_eq!(server.api_session(&cookie).await.status, 401);
    let signed_out = server
        .audit
        .events()
        .into_iter()
        .find(|event| event["event"] == json!("sign_out"))
        .expect("a sign_out line");
    assert_eq!(signed_out["user"], json!("alice"));
    assert_eq!(signed_out["cause"], json!("sign_out"));
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains(&id_token)));
    let opened = server.client.get(&url).send().await.expect("end session");
    assert_eq!(opened.status().as_u16(), 200);
    assert_eq!(fake.end_session_requests().len(), 1);
}

#[tokio::test]
async fn sign_out_without_a_session_answers_null() {
    let server = TestServer::start(Setup::new()).await;
    let answer = post_logout(&server, None, &[("x-skopos-csrf", "1")]).await;
    assert_eq!(
        (answer.status, answer.json()),
        (200, json!({ "ok": { "endSessionUrl": null } }))
    );
    assert!(set_cookie_lines(&answer)
        .iter()
        .any(|line| line.starts_with("__Host-skopos-session=;")));
}

#[tokio::test]
async fn sign_out_needs_the_request_guards() {
    let (_fake, server) = with_provider(Setup::new(), alice()).await;
    let cookie = server.sign_in().await;
    let answer = post_logout(&server, Some(&cookie), &[]).await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("csrfRefused")
    );
    let answer = post_logout(
        &server,
        Some(&cookie),
        &[("x-skopos-csrf", "1"), ("origin", "https://evil.test")],
    )
    .await;
    assert_eq!(answer.status, 403);
    assert_eq!(
        server.api_session(&cookie).await.status,
        200,
        "a refused sign-out keeps the session"
    );
}

#[tokio::test]
async fn backchannel_logout_by_sid_ends_only_that_session() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let first = server.sign_in().await;
    let first_sid = fake.last_session_id().expect("sid");
    let second = server.sign_in().await;
    let token = fake
        .logout_token(Some("sub-alice"), Some(&first_sid))
        .expect("token");
    let status = fake
        .post_backchannel_logout(&backchannel_url(&server), &token)
        .await
        .expect("post");
    assert_eq!(status, 200);
    assert_eq!(server.api_session(&first).await.status, 401);
    assert_eq!(server.api_session(&second).await.status, 200);
    let ended = server
        .audit
        .events()
        .into_iter()
        .find(|event| event["event"] == json!("session_end"))
        .expect("a session_end line");
    assert_eq!(ended["cause"], json!("backchannel_logout"));
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains(&token)));
}

#[tokio::test]
async fn backchannel_logout_by_subject_ends_every_session_of_it() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let first = server.sign_in().await;
    let second = server.sign_in().await;
    let url = backchannel_url(&server);
    let token = fake.logout_token(Some("sub-alice"), None).expect("token");
    assert_eq!(
        fake.post_backchannel_logout(&url, &token)
            .await
            .expect("post"),
        200
    );
    assert_eq!(server.api_session(&first).await.status, 401);
    assert_eq!(server.api_session(&second).await.status, 401);
    let nobody = fake.logout_token(Some("sub-nobody"), None).expect("token");
    assert_eq!(
        fake.post_backchannel_logout(&url, &nobody)
            .await
            .expect("post"),
        200
    );
}

#[tokio::test]
async fn backchannel_logout_refuses_bad_tokens() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let cookie = server.sign_in().await;
    let url = backchannel_url(&server);
    let claims = valid_claims(&fake);
    let now = chrono::Utc::now().timestamp();
    let signed = |header: Value, claims: &Value| fake.sign_jwt(header, claims).expect("sign");
    let changed = |key: &str, value: Option<Value>| {
        let mut changed = claims.clone();
        if let Some(object) = changed.as_object_mut() {
            match value {
                Some(value) => {
                    object.insert(key.to_string(), value);
                }
                None => {
                    object.remove(key);
                }
            }
        }
        changed
    };
    let valid = signed(json!({ "typ": "logout+jwt" }), &claims);
    let valid_parts: Vec<&str> = valid.split('.').collect();
    let tampered = format!(
        "{}.{}.{}",
        valid_parts[0],
        encode(&changed("sub", Some(json!("sub-other")))),
        valid_parts[2]
    );
    let cases: Vec<(&str, String)> = vec![
        ("not a JWT", "abc".to_string()),
        (
            "alg none",
            format!("{}.{}.", encode(&json!({ "alg": "none" })), encode(&claims)),
        ),
        ("HMAC", signed(json!({ "alg": "HS256" }), &claims)),
        (
            "unknown key",
            signed(json!({ "kid": "other-key" }), &claims),
        ),
        ("wrong type", signed(json!({ "typ": "at+jwt" }), &claims)),
        ("tampered payload", tampered),
        (
            "audience",
            signed(json!({}), &changed("aud", Some(json!("someone-else")))),
        ),
        (
            "issuer",
            signed(json!({}), &changed("iss", Some(json!("https://evil.test")))),
        ),
        (
            "old",
            signed(json!({}), &changed("iat", Some(json!(now - 3600)))),
        ),
        (
            "future",
            signed(json!({}), &changed("iat", Some(json!(now + 3600)))),
        ),
        (
            "expired",
            signed(json!({}), &changed("exp", Some(json!(now - 300)))),
        ),
        ("no event", signed(json!({}), &changed("events", None))),
        (
            "nonce",
            signed(json!({}), &changed("nonce", Some(json!("n-1")))),
        ),
        ("no sub or sid", signed(json!({}), &changed("sub", None))),
    ];
    for (case, token) in &cases {
        let status = fake
            .post_backchannel_logout(&url, token)
            .await
            .expect("post");
        assert_eq!(status, 400, "{case}");
    }
    let answer = Answer::read(
        server
            .client
            .post(&url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body("other=1")
            .send()
            .await
            .expect("post"),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_eq!(answer.header("cache-control"), Some("no-store".to_string()));
    assert_eq!(
        server.api_session(&cookie).await.status,
        200,
        "no bad token ended the session"
    );
    assert_eq!(
        fake.post_backchannel_logout(&url, &valid)
            .await
            .expect("post"),
        200
    );
    assert_eq!(server.api_session(&cookie).await.status, 401);
}

#[tokio::test]
async fn backchannel_logout_after_a_key_rotation_is_accepted() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let cookie = server.sign_in().await;
    let before = fake.jwks_requests();
    fake.rotate_key().expect("rotate");
    let token = fake.logout_token(Some("sub-alice"), None).expect("token");
    let status = fake
        .post_backchannel_logout(&backchannel_url(&server), &token)
        .await
        .expect("post");
    assert_eq!(status, 200);
    assert_eq!(
        fake.jwks_requests(),
        before + 1,
        "the unknown key id read the keys once"
    );
    assert_eq!(server.api_session(&cookie).await.status, 401);
}

#[tokio::test]
async fn unknown_key_ids_read_the_keys_at_most_once_a_minute() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let cookie = server.sign_in().await;
    let url = backchannel_url(&server);
    let token = fake
        .sign_jwt(
            json!({ "kid": "never-published", "typ": "logout+jwt" }),
            &valid_claims(&fake),
        )
        .expect("sign");
    let before = fake.jwks_requests();
    let (first, second, third, fourth, fifth) = tokio::join!(
        fake.post_backchannel_logout(&url, &token),
        fake.post_backchannel_logout(&url, &token),
        fake.post_backchannel_logout(&url, &token),
        fake.post_backchannel_logout(&url, &token),
        fake.post_backchannel_logout(&url, &token),
    );
    for status in [first, second, third, fourth, fifth] {
        assert_eq!(status.expect("post"), 400);
    }
    assert_eq!(
        fake.jwks_requests(),
        before + 1,
        "five concurrent tokens, one read of the keys"
    );
    for _ in 0..3 {
        assert_eq!(
            fake.post_backchannel_logout(&url, &token)
                .await
                .expect("post"),
            400
        );
    }
    assert_eq!(
        fake.jwks_requests(),
        before + 1,
        "no second read within a minute"
    );
    server.clock.advance(TimeDelta::seconds(61));
    assert_eq!(
        fake.post_backchannel_logout(&url, &token)
            .await
            .expect("post"),
        400
    );
    assert_eq!(
        fake.jwks_requests(),
        before + 2,
        "a minute later the keys are read once more"
    );
    assert_eq!(
        server.api_session(&cookie).await.status,
        200,
        "an unknown key ends no session"
    );
}
