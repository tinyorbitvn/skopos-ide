use serde_json::json;

use crate::support::{Answer, Setup, TestServer, PUBLIC_URL};

const TAB: &str = "tab-0001";

#[tokio::test]
async fn the_tab_header_is_accepted_on_every_request() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &["team-a"]).await;
    for path in ["/healthz", "/", "/assets/app.js"] {
        let answer = server
            .client
            .get(server.url(path))
            .header("x-skopos-tab", TAB)
            .send()
            .await
            .expect("request");
        assert_eq!(answer.status().as_u16(), 200, "{path}");
    }
    let session = server
        .client
        .get(server.url("/api/session"))
        .header("x-skopos-csrf", "1")
        .header("x-skopos-tab", TAB)
        .header("cookie", &cookie)
        .send()
        .await
        .expect("request");
    assert_eq!(session.status().as_u16(), 200);
}

#[tokio::test]
async fn a_call_with_no_body_and_no_content_type_has_no_arguments() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &["team-a"]).await;
    let response = server
        .client
        .post(server.url("/api/call/catalog_list"))
        .header("x-skopos-csrf", "1")
        .header("x-skopos-tab", TAB)
        .header("cookie", &cookie)
        .send()
        .await
        .expect("request");
    assert_eq!(response.status().as_u16(), 200);
    let body = Answer::read(response).await.json();
    assert_eq!(body, json!({ "ok": [] }));
}

#[tokio::test]
async fn a_logout_with_no_body_and_no_content_type_ends_the_session() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &["team-a"]).await;
    let response = server
        .client
        .post(server.url("/auth/logout"))
        .header("x-skopos-csrf", "1")
        .header("x-skopos-tab", TAB)
        .header("origin", PUBLIC_URL)
        .header("cookie", &cookie)
        .send()
        .await
        .expect("request");
    assert_eq!(response.status().as_u16(), 200);
    let body = Answer::read(response).await.json();
    assert_eq!(body, json!({ "ok": { "endSessionUrl": null } }));
    assert_eq!(server.api_session(&cookie).await.status, 401);
}
