//! A scripted OpenID Connect provider for tests. Never shipped.
//!
//! It serves discovery, JWKS, `authorize` (approves the scripted person, requires PKCE S256),
//! `token` (code and refresh grants), `userinfo` and an end-session endpoint, and it makes and
//! posts back-channel logout tokens. Its ES256 key is made at start.

mod jwt;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use axum::body::{Body, Bytes};
use axum::extract::{Form, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::jwt::JwtSigner;

pub const CLIENT_ID: &str = "skopos-web";
pub const CLIENT_SECRET: &str = "fake-client-secret";
pub const BACKCHANNEL_EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";
const KEY_ID: &str = "fake-key-1";

/// The person the provider signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePerson {
    pub subject: String,
    pub username: String,
    pub email: String,
    pub groups: Vec<String>,
}

impl FakePerson {
    pub fn new(username: &str, groups: &[&str]) -> Self {
        Self {
            subject: format!("sub-{username}"),
            username: username.to_string(),
            email: format!("{username}@example.test"),
            groups: groups.iter().map(|group| group.to_string()).collect(),
        }
    }
}

/// What the token endpoint does with a refresh grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshBehavior {
    /// New tokens; the refresh token rotates.
    Normal,
    /// 400 `invalid_grant`.
    Refuse,
    /// No answer for ten minutes.
    Hang,
    /// The connection breaks while the answer is sent.
    Drop,
}

struct Grant {
    subject: String,
    nonce: Option<String>,
    challenge: String,
    redirect_uri: String,
    sid: String,
}

struct RefreshGrant {
    subject: String,
    sid: String,
}

struct Inner {
    current: String,
    people: HashMap<String, FakePerson>,
    codes: HashMap<String, Grant>,
    refresh_tokens: HashMap<String, RefreshGrant>,
    access_tokens: HashMap<String, String>,
    access_token_lifetime: u64,
    refresh_behavior: RefreshBehavior,
    id_token_on_refresh: bool,
    deny_authorization: bool,
    userinfo_fails: bool,
    jwks_fails: bool,
    refresh_requests: usize,
    jwks_requests: usize,
    end_session_requests: Vec<HashMap<String, String>>,
    last_sid: Option<String>,
    counter: u64,
}

impl Inner {
    fn next(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{}", self.counter)
    }
}

/// The key that signs now, and every public key the JWKS publishes, newest first.
struct Keys {
    signer: Arc<JwtSigner>,
    published: Vec<Value>,
    rotations: u32,
}

struct Shared {
    issuer: String,
    keys: Mutex<Keys>,
    inner: Mutex<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The key that signs now.
fn current_signer(shared: &Shared) -> Arc<JwtSigner> {
    Arc::clone(&lock(&shared.keys).signer)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn param<'a>(map: &'a HashMap<String, String>, name: &str) -> &'a str {
    map.get(name).map(String::as_str).unwrap_or("")
}

/// A running fake provider on `127.0.0.1`.
pub struct FakeOidc {
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeOidc {
    pub async fn start(person: FakePerson) -> anyhow::Result<FakeOidc> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .context("bind the fake provider")?;
        let address = listener
            .local_addr()
            .context("read the fake provider's address")?;
        let signer = JwtSigner::generate(KEY_ID)?;
        let jwk = signer.jwk()?;
        let current = person.subject.clone();
        let mut people = HashMap::new();
        people.insert(person.subject.clone(), person);
        let shared = Arc::new(Shared {
            issuer: format!("http://{address}"),
            keys: Mutex::new(Keys {
                signer: Arc::new(signer),
                published: vec![jwk],
                rotations: 0,
            }),
            inner: Mutex::new(Inner {
                current,
                people,
                codes: HashMap::new(),
                refresh_tokens: HashMap::new(),
                access_tokens: HashMap::new(),
                access_token_lifetime: 300,
                refresh_behavior: RefreshBehavior::Normal,
                id_token_on_refresh: true,
                deny_authorization: false,
                userinfo_fails: false,
                jwks_fails: false,
                refresh_requests: 0,
                jwks_requests: 0,
                end_session_requests: Vec::new(),
                last_sid: None,
                counter: 0,
            }),
        });
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/userinfo", get(userinfo))
            .route("/logout", get(end_session))
            .with_state(Arc::clone(&shared));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(FakeOidc { shared, task })
    }

    /// `http://127.0.0.1:<port>`, no trailing slash.
    pub fn issuer(&self) -> String {
        self.shared.issuer.clone()
    }

    /// The next authorization approves `person`. A known subject gets the new claims at its next
    /// refresh.
    pub fn set_person(&self, person: FakePerson) {
        let mut inner = lock(&self.shared.inner);
        inner.current = person.subject.clone();
        inner.people.insert(person.subject.clone(), person);
    }

    pub fn set_access_token_lifetime(&self, seconds: u64) {
        lock(&self.shared.inner).access_token_lifetime = seconds;
    }

    pub fn set_refresh_behavior(&self, behavior: RefreshBehavior) {
        lock(&self.shared.inner).refresh_behavior = behavior;
    }

    pub fn set_id_token_on_refresh(&self, include: bool) {
        lock(&self.shared.inner).id_token_on_refresh = include;
    }

    pub fn set_deny_authorization(&self, deny: bool) {
        lock(&self.shared.inner).deny_authorization = deny;
    }

    /// While `true`, `GET /userinfo` answers 503.
    pub fn set_userinfo_fails(&self, fails: bool) {
        lock(&self.shared.inner).userinfo_fails = fails;
    }

    /// While `true`, `GET /jwks` answers 503 (the request is still counted).
    pub fn set_jwks_fails(&self, fails: bool) {
        lock(&self.shared.inner).jwks_fails = fails;
    }

    /// Refresh grants received, whatever their outcome.
    pub fn refresh_requests(&self) -> usize {
        lock(&self.shared.inner).refresh_requests
    }

    /// Rotates the signing key: a new key (`fake-key-2`, then `fake-key-3`, …) signs every token
    /// from now on, and the JWKS lists it first while it keeps the older public keys. Returns the
    /// new key id.
    pub fn rotate_key(&self) -> anyhow::Result<String> {
        let mut keys = lock(&self.shared.keys);
        keys.rotations += 1;
        let kid = format!("fake-key-{}", keys.rotations + 1);
        let signer = JwtSigner::generate(&kid)?;
        keys.published.insert(0, signer.jwk()?);
        keys.signer = Arc::new(signer);
        Ok(kid)
    }

    /// `GET /jwks` requests received.
    pub fn jwks_requests(&self) -> usize {
        lock(&self.shared.inner).jwks_requests
    }

    /// The query parameters of each end-session request.
    pub fn end_session_requests(&self) -> Vec<HashMap<String, String>> {
        lock(&self.shared.inner).end_session_requests.clone()
    }

    /// The `sid` of the last approved authorization.
    pub fn last_session_id(&self) -> Option<String> {
        lock(&self.shared.inner).last_sid.clone()
    }

    /// Signs `claims` with the provider's key (see `JwtSigner::sign` for `header`).
    pub fn sign_jwt(&self, header: Value, claims: &Value) -> anyhow::Result<String> {
        current_signer(&self.shared).sign(header, claims)
    }

    /// A back-channel logout token for `subject` and `sid` (either may be left out).
    pub fn logout_token(&self, subject: Option<&str>, sid: Option<&str>) -> anyhow::Result<String> {
        let jti = lock(&self.shared.inner).next("logout");
        let issued = now();
        let mut events = Map::new();
        events.insert(BACKCHANNEL_EVENT.to_string(), json!({}));
        let mut claims = json!({
            "iss": self.shared.issuer,
            "aud": CLIENT_ID,
            "iat": issued,
            "exp": issued + 120,
            "jti": jti,
            "events": Value::Object(events)
        });
        if let Some(subject) = subject {
            claims["sub"] = json!(subject);
        }
        if let Some(sid) = sid {
            claims["sid"] = json!(sid);
        }
        self.sign_jwt(json!({ "typ": "logout+jwt" }), &claims)
    }

    /// POSTs `logout_token` to `url` as the Back-Channel Logout spec does; returns the status.
    pub async fn post_backchannel_logout(
        &self,
        url: &str,
        logout_token: &str,
    ) -> anyhow::Result<u16> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .context("build the HTTP client")?;
        let encoded: String =
            url::form_urlencoded::byte_serialize(logout_token.as_bytes()).collect();
        let response = client
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(format!("logout_token={encoded}"))
            .send()
            .await
            .context("post the logout token")?;
        Ok(response.status().as_u16())
    }
}

impl Drop for FakeOidc {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type SharedState = State<Arc<Shared>>;

fn oauth_error(status: StatusCode, error: &str) -> Response {
    (status, axum::Json(json!({ "error": error }))).into_response()
}

fn found(location: &str) -> Response {
    match HeaderValue::from_str(location) {
        Ok(value) => {
            let mut response = StatusCode::FOUND.into_response();
            response.headers_mut().insert(header::LOCATION, value);
            response
        }
        Err(_) => oauth_error(StatusCode::BAD_REQUEST, "invalid_request"),
    }
}

async fn discovery(State(shared): SharedState) -> Response {
    let issuer = &shared.issuer;
    axum::Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "userinfo_endpoint": format!("{issuer}/userinfo"),
        "jwks_uri": format!("{issuer}/jwks"),
        "end_session_endpoint": format!("{issuer}/logout"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "scopes_supported": ["openid", "profile", "email", "groups"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "claims_supported": ["sub", "iss", "aud", "exp", "iat", "nonce", "sid", "preferred_username", "email", "groups"],
        "backchannel_logout_supported": true,
        "backchannel_logout_session_supported": true
    }))
    .into_response()
}

async fn jwks(State(shared): SharedState) -> Response {
    {
        let mut inner = lock(&shared.inner);
        inner.jwks_requests += 1;
        if inner.jwks_fails {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    let published = lock(&shared.keys).published.clone();
    axum::Json(json!({ "keys": published })).into_response()
}

async fn authorize(
    State(shared): SharedState,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Ok(mut target) = url::Url::parse(param(&query, "redirect_uri")) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let scope_has_openid = param(&query, "scope")
        .split(' ')
        .any(|scope| scope == "openid");
    if param(&query, "response_type") != "code"
        || param(&query, "client_id") != CLIENT_ID
        || !scope_has_openid
        || param(&query, "state").is_empty()
        || param(&query, "code_challenge_method") != "S256"
        || param(&query, "code_challenge").is_empty()
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
    }
    let state = param(&query, "state").to_string();
    let mut inner = lock(&shared.inner);
    if inner.deny_authorization {
        target
            .query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("state", &state);
    } else {
        let code = inner.next("code");
        let sid = inner.next("sid");
        let subject = inner.current.clone();
        inner.codes.insert(
            code.clone(),
            Grant {
                subject,
                nonce: query.get("nonce").cloned(),
                challenge: param(&query, "code_challenge").to_string(),
                redirect_uri: param(&query, "redirect_uri").to_string(),
                sid: sid.clone(),
            },
        );
        inner.last_sid = Some(sid);
        target
            .query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &state);
    }
    drop(inner);
    found(target.as_str())
}

/// RFC 6749 section 2.3.1 form-encodes the id and the secret before HTTP Basic.
fn form_decode(value: &str) -> String {
    url::form_urlencoded::parse(format!("v={value}").as_bytes())
        .next()
        .map(|(_, decoded)| decoded.into_owned())
        .unwrap_or_default()
}

fn client_authenticated(headers: &HeaderMap, form: &HashMap<String, String>) -> bool {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        let Some(encoded) = value.strip_prefix("Basic ") else {
            return false;
        };
        let Ok(decoded) = STANDARD.decode(encoded.trim()) else {
            return false;
        };
        let Ok(text) = String::from_utf8(decoded) else {
            return false;
        };
        let Some((id, secret)) = text.split_once(':') else {
            return false;
        };
        return form_decode(id) == CLIENT_ID && form_decode(secret) == CLIENT_SECRET;
    }
    param(form, "client_id") == CLIENT_ID && param(form, "client_secret") == CLIENT_SECRET
}

async fn token(
    State(shared): SharedState,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if !client_authenticated(&headers, &form) {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    match param(&form, "grant_type") {
        "authorization_code" => code_grant(&shared, &form),
        "refresh_token" => refresh_grant(&shared, &form).await,
        _ => oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

fn code_grant(shared: &Shared, form: &HashMap<String, String>) -> Response {
    let mut inner = lock(&shared.inner);
    let Some(grant) = inner.codes.remove(param(form, "code")) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let verifier = param(form, "code_verifier");
    let challenge = URL_SAFE_NO_PAD.encode(&Sha256::digest(verifier.as_bytes())[..]);
    if param(form, "redirect_uri") != grant.redirect_uri
        || verifier.is_empty()
        || challenge != grant.challenge
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    let Some(person) = inner.people.get(&grant.subject).cloned() else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    issue_tokens(
        shared,
        &mut inner,
        &person,
        &grant.sid,
        grant.nonce.as_deref(),
        true,
    )
}

async fn refresh_grant(shared: &Shared, form: &HashMap<String, String>) -> Response {
    let behavior = {
        let mut inner = lock(&shared.inner);
        inner.refresh_requests += 1;
        inner.refresh_behavior
    };
    match behavior {
        RefreshBehavior::Refuse => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"),
        RefreshBehavior::Hang => {
            tokio::time::sleep(Duration::from_secs(600)).await;
            return oauth_error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable");
        }
        RefreshBehavior::Drop => return dropped_connection(),
        RefreshBehavior::Normal => {}
    }
    let mut inner = lock(&shared.inner);
    let Some(grant) = inner.refresh_tokens.remove(param(form, "refresh_token")) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let Some(person) = inner.people.get(&grant.subject).cloned() else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let with_id_token = inner.id_token_on_refresh;
    issue_tokens(shared, &mut inner, &person, &grant.sid, None, with_id_token)
}

/// A 200 whose body fails: the client sees a broken connection.
fn dropped_connection() -> Response {
    let failing = futures::stream::once(async {
        Err::<Bytes, std::io::Error>(std::io::Error::other(
            "the fake provider dropped the connection",
        ))
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from_stream(failing),
    )
        .into_response()
}

fn issue_tokens(
    shared: &Shared,
    inner: &mut Inner,
    person: &FakePerson,
    sid: &str,
    nonce: Option<&str>,
    with_id_token: bool,
) -> Response {
    let access_token = inner.next("access");
    let refresh_token = inner.next("refresh");
    inner
        .access_tokens
        .insert(access_token.clone(), person.subject.clone());
    inner.refresh_tokens.insert(
        refresh_token.clone(),
        RefreshGrant {
            subject: person.subject.clone(),
            sid: sid.to_string(),
        },
    );
    let lifetime = inner.access_token_lifetime;
    let mut body = json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": lifetime,
        "refresh_token": refresh_token,
        "scope": "openid profile email"
    });
    if with_id_token {
        let issued = now();
        let mut claims = json!({
            "iss": shared.issuer,
            "sub": person.subject,
            "aud": CLIENT_ID,
            "iat": issued,
            "exp": issued + lifetime,
            "auth_time": issued,
            "sid": sid,
            "preferred_username": person.username,
            "email": person.email,
            "groups": person.groups
        });
        if let Some(nonce) = nonce {
            claims["nonce"] = json!(nonce);
        }
        match current_signer(shared).sign(json!({}), &claims) {
            Ok(id_token) => body["id_token"] = json!(id_token),
            Err(_) => return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
        }
    }
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(body),
    )
        .into_response()
}

async fn userinfo(State(shared): SharedState, headers: HeaderMap) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let inner = lock(&shared.inner);
    if inner.userinfo_fails {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let Some(person) = inner
        .access_tokens
        .get(token)
        .and_then(|subject| inner.people.get(subject))
    else {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_token");
    };
    axum::Json(json!({
        "sub": person.subject,
        "preferred_username": person.username,
        "email": person.email,
        "groups": person.groups
    }))
    .into_response()
}

async fn end_session(
    State(shared): SharedState,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    lock(&shared.inner).end_session_requests.push(query);
    (StatusCode::OK, "Signed out").into_response()
}
