//! Proves that the HTTP, cookie, static-file, WebSocket and OpenID Connect crates build and run
//! together on the workspace's `reqwest` 0.13.

use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use axum_extra::extract::cookie::{Cookie, Key, PrivateCookieJar};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, IssuerUrl, ProviderMetadataWithLogout, RefreshToken,
};
use skopos_server::oidc::http::OidcHttp;
use skopos_server::oidc::OidcClient;
use tower::ServiceExt;
use tower_http::services::ServeDir;

fn assert_send<T: Send>(_: &T) {}

fn assert_send_sync<T: Send + Sync>() {}

async fn discovery_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let issuer = format!("http://{}", listener.local_addr().expect("address"));
    let document = serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "userinfo_endpoint": format!("{issuer}/userinfo"),
        "jwks_uri": format!("{issuer}/jwks"),
        "end_session_endpoint": format!("{issuer}/logout"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"]
    });
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move { axum::Json(document) }),
        )
        .route(
            "/jwks",
            get(|| async { axum::Json(serde_json::json!({ "keys": [] })) }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    issuer
}

#[tokio::test]
async fn openid_connect_runs_on_the_workspace_reqwest_in_a_spawned_task() {
    let issuer = discovery_server().await;
    let joined = tokio::spawn(async move {
        let http = OidcHttp::new(Duration::from_secs(5)).expect("HTTP client");
        let issuer_url = IssuerUrl::new(issuer.clone()).expect("issuer URL");
        let metadata = ProviderMetadataWithLogout::discover_async(issuer_url, &http)
            .await
            .expect("discovery");
        assert_eq!(metadata.issuer().as_str(), issuer.as_str());
        let end_session = metadata
            .additional_metadata()
            .end_session_endpoint
            .as_ref()
            .map(|url| url.url().to_string());
        assert_eq!(end_session, Some(format!("{issuer}/logout")));
        let client = OidcClient::from_provider_metadata(
            metadata,
            ClientId::new("skopos-web".to_string()),
            Some(ClientSecret::new("secret".to_string())),
        );
        let code_request = client
            .exchange_code(AuthorizationCode::new("code".to_string()))
            .expect("token endpoint");
        let code_future = code_request.request_async(&http);
        assert_send(&code_future);
        drop(code_future);
        let refresh_token = RefreshToken::new("refresh".to_string());
        let refresh_request = client
            .exchange_refresh_token(&refresh_token)
            .expect("token endpoint");
        let refresh_future = refresh_request.request_async(&http);
        assert_send(&refresh_future);
        drop(refresh_future);
    });
    joined.await.expect("the spawned task finished");
    assert_send_sync::<OidcClient>();
    assert_send_sync::<OidcHttp>();
}

async fn socket_handler(upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(|socket: WebSocket| async move { drop(socket) })
}

async fn static_fallback(root: PathBuf, request: Request) -> Response {
    match ServeDir::new(root).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

#[tokio::test]
async fn cookies_static_files_and_websockets_share_one_router() {
    let key = Key::derive_from(&[7u8; 32]);
    let jar = PrivateCookieJar::new(key.clone()).add(Cookie::new("probe", "value"));
    let response = (jar, StatusCode::OK).into_response();
    let set_cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("Set-Cookie")
        .to_string();
    let pair = set_cookie
        .split(';')
        .next()
        .expect("name=value")
        .to_string();
    assert_ne!(pair, "probe=value", "the value is encrypted");
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&pair).expect("header"),
    );
    let read = PrivateCookieJar::from_headers(&headers, key)
        .get("probe")
        .map(|cookie| cookie.value().to_string());
    assert_eq!(read.as_deref(), Some("value"));

    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("index.html"), "<html>probe</html>").expect("write");
    let root = dir.path().to_path_buf();
    let router = Router::new()
        .route("/ws", get(socket_handler))
        .fallback(move |request: Request| static_fallback(root.clone(), request));
    let request = axum::http::Request::builder()
        .uri("/index.html")
        .body(Body::empty())
        .expect("request");
    let response = router.oneshot(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    assert_eq!(&body[..], b"<html>probe</html>");
}
