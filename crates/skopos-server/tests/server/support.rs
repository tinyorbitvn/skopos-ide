//! A server on a free port with a manual clock, audit lines in memory and a memory store.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::{SinkExt, StreamExt};
use skopos_server::audit::MemorySink;
use skopos_server::clock::ManualClock;
use skopos_server::commands::CommandTable;
use skopos_server::config;
use skopos_server::options::{ServerOptions, Timings};
use skopos_server::secret::SecretString;
use skopos_server::server::{self, RunningServer};
use skopos_server::sessions::memory::MemorySessionStore;
use skopos_server::sessions::NewSession;
use skopos_server::transport::tabs::TabCloseHook;
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

pub const PUBLIC_URL: &str = "https://skopos.test";
pub const COOKIE_KEY_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
pub const CLIENT_SECRET: &str = "fake-client-secret";
/// Nothing listens here, so discovery never succeeds.
pub const UNREACHABLE_ISSUER: &str = "http://127.0.0.1:9";

/// 2026-12-11T09:00:00Z, where every test server's clock starts.
pub fn start_time() -> DateTime<Utc> {
    DateTime::from_timestamp(1_796_979_600, 0).expect("2026-12-11T09:00:00Z")
}

/// A session as sign-in would create it, without a provider.
pub fn new_session(user: &str, groups: &[&str]) -> NewSession {
    NewSession {
        issuer: UNREACHABLE_ISSUER.to_string(),
        subject: format!("sub-{user}"),
        user_name: user.to_string(),
        groups: groups.iter().map(|group| group.to_string()).collect(),
        admin: false,
        sid: Some(format!("sid-{user}")),
        refresh_token: Some(SecretString::new("refresh-token-value")),
        id_token: SecretString::new("id-token-value"),
        access_expires_at: start_time() + TimeDelta::days(30),
        refresh_at: None,
    }
}

pub struct Setup {
    pub issuer: String,
    pub username_claim: String,
    pub idle_minutes: u32,
    pub max_hours: u32,
    pub sign_in_groups: Vec<String>,
    pub admin_groups: Vec<String>,
    pub sessions_per_user: u32,
    pub version: String,
    pub timings: Timings,
    pub tab_close_hook: Option<TabCloseHook>,
    pub commands: CommandTable,
}

impl Setup {
    pub fn new() -> Self {
        Self {
            issuer: UNREACHABLE_ISSUER.to_string(),
            username_claim: "preferred_username".to_string(),
            idle_minutes: 30,
            max_hours: 10,
            sign_in_groups: Vec::new(),
            admin_groups: Vec::new(),
            sessions_per_user: 10,
            version: "0.21.0".to_string(),
            timings: Timings {
                maintenance: Duration::from_millis(50),
                discovery_retry: Duration::from_millis(100),
                provider_timeout: Duration::from_secs(2),
                hook_timeout: Duration::from_secs(2),
                ..Timings::default()
            },
            tab_close_hook: None,
            commands: CommandTable::wave_one(),
        }
    }
}

impl Default for Setup {
    fn default() -> Self {
        Self::new()
    }
}

fn yaml_list(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

/// What a request got back.
pub struct Answer {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: String,
}

impl Answer {
    pub async fn read(response: reqwest::Response) -> Answer {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response.text().await.expect("body");
        Answer {
            status,
            headers,
            body,
        }
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("JSON body")
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    }
}

pub struct TestServer {
    pub server: RunningServer,
    pub clock: Arc<ManualClock>,
    pub audit: Arc<MemorySink>,
    pub store: Arc<MemorySessionStore>,
    pub client: reqwest::Client,
    base: String,
    _dir: tempfile::TempDir,
}

impl TestServer {
    pub async fn start(setup: Setup) -> TestServer {
        let dir = tempfile::tempdir().expect("temp dir");
        let ui = dir.path().join("ui");
        std::fs::create_dir_all(ui.join("assets")).expect("ui dir");
        std::fs::write(
            ui.join("index.html"),
            "<!doctype html><title>SkoposIDE</title>",
        )
        .expect("index");
        std::fs::write(ui.join("assets").join("app.js"), "console.log(1);").expect("asset");
        let secret = dir.path().join("oidc-client-secret");
        std::fs::write(&secret, format!("{CLIENT_SECRET}\n")).expect("secret");
        let key = dir.path().join("cookie-key");
        std::fs::write(&key, format!("{COOKIE_KEY_HEX}\n")).expect("key");
        let lines = [
            "listen: 127.0.0.1:0".to_string(),
            format!("publicUrl: {PUBLIC_URL}"),
            format!("uiDir: '{}'", ui.display()),
            "oidc:".to_string(),
            format!("  issuerUrl: {}", setup.issuer),
            "  clientId: skopos-web".to_string(),
            format!("  clientSecretFile: '{}'", secret.display()),
            format!("  usernameClaim: {}", setup.username_claim),
            "access:".to_string(),
            format!("  signInGroups: {}", yaml_list(&setup.sign_in_groups)),
            format!("  adminGroups: {}", yaml_list(&setup.admin_groups)),
            "session:".to_string(),
            format!("  cookieKeyFile: '{}'", key.display()),
            format!("  idleMinutes: {}", setup.idle_minutes),
            format!("  maxHours: {}", setup.max_hours),
            "limits:".to_string(),
            format!("  sessionsPerUser: {}", setup.sessions_per_user),
        ];
        let config_path = dir.path().join("config.yaml");
        std::fs::write(&config_path, lines.join("\n") + "\n").expect("config");
        let loaded = config::load(&config_path).expect("configuration");

        let clock = Arc::new(ManualClock::new(start_time()));
        let audit = Arc::new(MemorySink::new());
        let store = Arc::new(MemorySessionStore::new());
        let mut options = ServerOptions::new();
        options.clock = clock.clone();
        options.audit_sink = audit.clone();
        options.session_store = store.clone();
        options.timings = setup.timings;
        options.version = setup.version;
        options.tab_close_hook = setup.tab_close_hook;
        options.commands = setup.commands;
        let server = server::start(loaded, options)
            .await
            .expect("the server starts");
        let base = format!("http://{}", server.local_addr());
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("client");
        TestServer {
            server,
            clock,
            audit,
            store,
            client,
            base,
            _dir: dir,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn get(&self, path: &str) -> Answer {
        Answer::read(
            self.client
                .get(self.url(path))
                .send()
                .await
                .expect("request"),
        )
        .await
    }

    /// Creates a session in the server directly; returns the `Cookie` header value and the record.
    pub async fn create_session(
        &self,
        user: &str,
        groups: &[&str],
    ) -> (String, skopos_server::sessions::SessionRecord) {
        let (id, record) = self
            .server
            .state()
            .sessions
            .create(new_session(user, groups))
            .await
            .expect("create");
        (
            format!("{}={}", skopos_server::wire::SESSION_COOKIE, id.as_str()),
            record,
        )
    }

    /// `GET /api/session` with the CSRF header and `cookie`.
    pub async fn api_session(&self, cookie: &str) -> Answer {
        let response = self
            .client
            .get(self.url("/api/session"))
            .header("x-skopos-csrf", "1")
            .header("cookie", cookie)
            .send()
            .await
            .expect("request");
        Answer::read(response).await
    }
}

pub type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl TestServer {
    /// Opens `/ws` for `tab`; `Err(status)` when the server refused before the upgrade.
    pub async fn open_socket(
        &self,
        cookie: Option<&str>,
        origin: Option<&str>,
        tab: &str,
    ) -> Result<Socket, u16> {
        let url = format!("{}/ws?tab={tab}", self.base.replacen("http://", "ws://", 1));
        let mut request = url.into_client_request().expect("request");
        if let Some(cookie) = cookie {
            request
                .headers_mut()
                .insert("cookie", HeaderValue::from_str(cookie).expect("cookie"));
        }
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", HeaderValue::from_str(origin).expect("origin"));
        }
        match tokio_tungstenite::connect_async(request).await {
            Ok((socket, _)) => Ok(socket),
            Err(tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
            Err(error) => panic!("the socket failed: {error}"),
        }
    }

    /// Opens a socket and reads the first heartbeat and ping, answering the ping, so later reads
    /// see only what a test sends.
    pub async fn connect(&self, cookie: &str, tab: &str) -> Socket {
        let mut socket = self
            .open_socket(Some(cookie), Some(PUBLIC_URL), tab)
            .await
            .expect("the socket opens");
        let heartbeat = next_message(&mut socket).await;
        assert!(heartbeat.is_text(), "the first frame is the heartbeat");
        let ping = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a ping within 5 s")
            .expect("the socket is open")
            .expect("a frame");
        assert!(ping.is_ping(), "a ping follows the heartbeat");
        socket.flush().await.expect("the pong is sent");
        socket
    }
}

/// The next text, binary or close message, skipping pings and pongs; fails after 5 s.
pub async fn next_message(socket: &mut Socket) -> tungstenite::Message {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a message within 5 s")
            .expect("the socket is open")
            .expect("a frame");
        if !(message.is_ping() || message.is_pong()) {
            return message;
        }
    }
}

/// The close code the server sent.
pub async fn close_code(socket: &mut Socket) -> u16 {
    loop {
        match next_message(socket).await {
            tungstenite::Message::Close(Some(frame)) => return u16::from(frame.code),
            tungstenite::Message::Close(None) => return 1005,
            _ => {}
        }
    }
}

/// Waits up to 5 s for `condition`.
pub async fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the condition did not hold within 5 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl TestServer {
    /// `POST /api/call/{command}` with the CSRF and tab headers, `cookie` and `body`.
    pub async fn call(&self, cookie: &str, tab: &str, command: &str, body: &str) -> Answer {
        let response = self
            .client
            .post(self.url(&format!("/api/call/{command}")))
            .header("x-skopos-csrf", "1")
            .header("x-skopos-tab", tab)
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .expect("request");
        Answer::read(response).await
    }
}
