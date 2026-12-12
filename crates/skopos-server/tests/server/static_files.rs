use serde_json::json;
use skopos_server::static_files::CONTENT_SECURITY_POLICY;

use crate::support::{Setup, TestServer};

#[tokio::test]
async fn pages_fall_back_to_index_and_files_are_served() {
    let server = TestServer::start(Setup::new()).await;
    for path in ["/", "/clusters/prod/pods", "/settings"] {
        let page = server.get(path).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.body.contains("<title>SkoposIDE</title>"), "{path}");
    }
    let asset = server.get("/assets/app.js").await;
    assert_eq!(
        (asset.status, asset.body.as_str()),
        (200, "console.log(1);")
    );
    assert_eq!(server.get("/assets/missing.js").await.status, 404);
    assert_eq!(server.get("/../config.yaml").await.status, 404);
}

#[tokio::test]
async fn server_paths_never_fall_back_to_the_page() {
    let server = TestServer::start(Setup::new()).await;
    for path in ["/api", "/api/nope", "/auth/nope", "/ws/x"] {
        let answer = server.get(path).await;
        assert_eq!(answer.status, 404, "{path}");
        assert_eq!(answer.json()["error"]["code"], json!("NotFound"), "{path}");
    }
}

#[tokio::test]
async fn every_answer_carries_the_security_headers() {
    let server = TestServer::start(Setup::new()).await;
    for path in ["/", "/healthz", "/api/nope", "/assets/app.js"] {
        let answer = server.get(path).await;
        assert_eq!(
            answer.header("content-security-policy").as_deref(),
            Some(CONTENT_SECURITY_POLICY),
            "{path}"
        );
        assert_eq!(
            answer.header("x-content-type-options").as_deref(),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(
            answer.header("referrer-policy").as_deref(),
            Some("no-referrer"),
            "{path}"
        );
    }
    assert!(CONTENT_SECURITY_POLICY.contains("connect-src 'self';"));
    assert!(CONTENT_SECURITY_POLICY.ends_with("frame-ancestors 'none'"));
}
