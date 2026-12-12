use chrono::TimeDelta;
use serde_json::json;
use skopos_fakeoidc::FakePerson;
use skopos_server::secret::sha256_hex;
use skopos_server::sessions::SessionStore;

use crate::support::{cookie_pair, set_cookie_lines, with_provider, Setup, TestServer};

fn alice() -> FakePerson {
    FakePerson::new("alice", &["platform-team", "team-a"])
}

/// The attributes of a `Set-Cookie` line, sorted.
fn attributes(line: &str) -> Vec<String> {
    let mut parts: Vec<String> = line
        .split(';')
        .skip(1)
        .map(|part| part.trim().to_string())
        .collect();
    parts.sort();
    parts
}

const HOST_ATTRIBUTES: [&str; 4] = ["HttpOnly", "Path=/", "SameSite=Lax", "Secure"];

fn expected_attributes(max_age: &str) -> Vec<String> {
    let mut expected: Vec<String> = HOST_ATTRIBUTES
        .iter()
        .map(|value| value.to_string())
        .collect();
    expected.push(format!("Max-Age={max_age}"));
    expected.sort();
    expected
}

#[tokio::test]
async fn sign_in_sets_host_cookies_and_returns_to_the_page() {
    let (_fake, server) = with_provider(Setup::new(), alice()).await;
    let begin = server.begin_sign_in("/clusters/prod?tab=pods").await;
    assert_eq!(begin.status, 302);
    let login_lines = set_cookie_lines(&begin);
    assert_eq!(login_lines.len(), 1);
    assert!(login_lines[0].starts_with("__Host-skopos-login="));
    assert_eq!(attributes(&login_lines[0]), expected_attributes("600"));

    let callback = server.authorize(&begin).await;
    let done = server.finish_sign_in(&callback, &begin).await;
    assert_eq!(
        (done.status, done.header("location")),
        (302, Some("/clusters/prod?tab=pods".to_string()))
    );
    let lines = set_cookie_lines(&done);
    let session_line = lines
        .iter()
        .find(|line| line.starts_with("__Host-skopos-session="))
        .expect("a session cookie");
    assert_eq!(attributes(session_line), expected_attributes("36000"));
    let cleared = lines
        .iter()
        .find(|line| line.starts_with("__Host-skopos-login="))
        .expect("the login cookie is cleared");
    assert!(cleared.starts_with("__Host-skopos-login=;"), "{cleared}");
    assert_eq!(attributes(cleared), expected_attributes("0"));

    let cookie = cookie_pair(&done, "__Host-skopos-session").expect("pair");
    let info = server.api_session(&cookie).await.json();
    assert_eq!(
        info["ok"]["user"],
        json!({ "name": "alice", "groups": ["platform-team", "team-a"] })
    );
    assert_eq!(info["ok"]["admin"], json!(false));
    let id = cookie
        .trim_start_matches("__Host-skopos-session=")
        .to_string();
    let sign_in = server
        .audit
        .events()
        .into_iter()
        .find(|event| event["event"] == json!("sign_in"))
        .expect("a sign_in line");
    assert_eq!(sign_in["user"], json!("alice"));
    assert_eq!(sign_in["session"], json!(sha256_hex(id.as_bytes())));
    assert!(server.audit.lines().iter().all(|line| !line.contains(&id)));
}

#[tokio::test]
async fn return_to_never_leaves_the_site() {
    let (_fake, server) = with_provider(Setup::new(), alice()).await;
    for (asked, landed) in [
        ("//evil.test/x", "/"),
        ("https://evil.test/", "/"),
        ("/\\evil.test", "/"),
        ("/ok/page", "/ok/page"),
    ] {
        let begin = server.begin_sign_in(asked).await;
        let callback = server.authorize(&begin).await;
        let done = server.finish_sign_in(&callback, &begin).await;
        assert_eq!(done.header("location"), Some(landed.to_string()), "{asked}");
    }
}

#[tokio::test]
async fn a_denied_authorization_comes_back_as_denied() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    fake.set_deny_authorization(true);
    let begin = server.begin_sign_in("/").await;
    let callback = server.authorize(&begin).await;
    let done = server.finish_sign_in(&callback, &begin).await;
    assert_eq!(
        (done.status, done.header("location")),
        (302, Some("/?authError=denied".to_string()))
    );
    assert!(cookie_pair(&done, "__Host-skopos-session").is_none());
    let refused = server.audit.events().pop().expect("an audit line");
    assert_eq!(refused["event"], json!("sign_in_refused"));
    assert_eq!(refused["reason"], json!("denied"));
}

#[tokio::test]
async fn people_outside_the_sign_in_groups_are_refused() {
    let mut setup = Setup::new();
    setup.sign_in_groups = vec!["admins".to_string()];
    let (_fake, server) = with_provider(setup, alice()).await;
    let begin = server.begin_sign_in("/").await;
    let callback = server.authorize(&begin).await;
    let done = server.finish_sign_in(&callback, &begin).await;
    assert_eq!(
        done.header("location"),
        Some("/?authError=not_allowed".to_string())
    );
    assert!(server.store.list().await.expect("list").is_empty());
    let refused = server.audit.events().pop().expect("an audit line");
    assert_eq!(refused["event"], json!("sign_in_refused"));
    assert_eq!(refused["reason"], json!("not_allowed"));
    assert_eq!(refused["user"], json!("alice"));
}

#[tokio::test]
async fn late_or_forged_callbacks_fail() {
    let (_fake, server) = with_provider(Setup::new(), alice()).await;

    let begin = server.begin_sign_in("/").await;
    let callback = server.authorize(&begin).await;
    server.clock.advance(TimeDelta::minutes(11));
    let late = server.finish_sign_in(&callback, &begin).await;
    assert_eq!(
        late.header("location"),
        Some("/?authError=expired".to_string())
    );

    let begin = server.begin_sign_in("/").await;
    let callback = server.authorize(&begin).await;
    let without_state = callback
        .split("state=")
        .next()
        .expect("the callback has a state")
        .to_string();
    let forged = server
        .finish_sign_in(&format!("{without_state}state=forged"), &begin)
        .await;
    assert_eq!(
        forged.header("location"),
        Some("/?authError=failed".to_string())
    );

    let begin = server.begin_sign_in("/").await;
    let callback = server.authorize(&begin).await;
    let no_cookie = server.get(&callback).await;
    assert_eq!(
        no_cookie.header("location"),
        Some("/?authError=expired".to_string())
    );
    assert!(server.store.list().await.expect("list").is_empty());
}

#[tokio::test]
async fn sign_in_before_discovery_fails() {
    let server = TestServer::start(Setup::new()).await;
    let begin = server.begin_sign_in("/").await;
    assert_eq!(
        (begin.status, begin.header("location")),
        (302, Some("/?authError=failed".to_string()))
    );
    assert!(set_cookie_lines(&begin).is_empty());
}

#[tokio::test]
async fn admins_and_the_user_name_claim_follow_the_configuration() {
    let mut setup = Setup::new();
    setup.admin_groups = vec!["team-a".to_string()];
    setup.username_claim = "email".to_string();
    let (_fake, server) = with_provider(setup, alice()).await;
    let cookie = server.sign_in().await;
    let info = server.api_session(&cookie).await.json();
    assert_eq!(info["ok"]["user"]["name"], json!("alice@example.test"));
    assert_eq!(info["ok"]["admin"], json!(true));
    assert_eq!(
        info["ok"]["capabilities"],
        json!(["nodeShell", "secretValues", "admin"])
    );
}

#[tokio::test]
async fn sign_in_after_a_key_rotation_reads_the_keys_once() {
    let (fake, server) = with_provider(Setup::new(), alice()).await;
    let before = fake.jwks_requests();
    fake.rotate_key().expect("rotate");
    let cookie = server.sign_in().await;
    assert_eq!(server.api_session(&cookie).await.status, 200);
    assert_eq!(
        fake.jwks_requests(),
        before + 1,
        "the unknown key id read the keys once"
    );
    let _second = server.sign_in().await;
    assert_eq!(fake.jwks_requests(), before + 1, "the new key is held now");
}
