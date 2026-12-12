//! `GET /auth/login` and `GET /auth/callback` (contracts 2.4, spec 5.5).

use axum::extract::{RawQuery, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::PrivateCookieJar;
use openidconnect::core::CoreAuthenticationFlow;
use openidconnect::{
    AuthorizationCode, CsrfToken, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    Scope, TokenResponse,
};
use serde::{Deserialize, Serialize};

use super::provider::names_unknown_key;
use super::{access_lifetime, claims, refresh_due};
use crate::audit::{AuditEvent, AuditEventKind};
use crate::client::ClientInfo;
use crate::cookies;
use crate::secret::SecretString;
use crate::sessions::{NewSession, SessionId, SessionRecord};
use crate::state::AppState;
use crate::wire;

/// The longest `returnTo` kept.
pub const MAX_RETURN_TO: usize = 1024;

/// The `authError` reasons of contracts 2.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Denied,
    NotAllowed,
    Expired,
    Failed,
}

impl AuthError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Denied => "denied",
            Self::NotAllowed => "not_allowed",
            Self::Expired => "expired",
            Self::Failed => "failed",
        }
    }
}

/// What the login cookie holds, encrypted.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginState {
    state: String,
    nonce: String,
    verifier: String,
    return_to: String,
    created_at: i64,
}

/// A sign-in that did not create a session.
struct Refused {
    reason: AuthError,
    user: Option<String>,
}

impl Refused {
    fn because(reason: AuthError) -> Self {
        Self { reason, user: None }
    }
}

/// `returnTo` when it is a path on this site (starts with `/`, not `//` or `/\`, visible ASCII,
/// at most 1024 characters); `/` otherwise.
pub fn safe_return_to(value: Option<&str>) -> String {
    match value {
        Some(path)
            if path.starts_with('/')
                && !path.starts_with("//")
                && !path.starts_with("/\\")
                && path.len() <= MAX_RETURN_TO
                && path.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) =>
        {
            path.to_string()
        }
        _ => "/".to_string(),
    }
}

/// 302 to `location`.
pub fn found(location: &str) -> Response {
    let value = HeaderValue::from_str(location).unwrap_or_else(|_| HeaderValue::from_static("/"));
    (StatusCode::FOUND, [(header::LOCATION, value)]).into_response()
}

fn auth_error(reason: AuthError) -> Response {
    found(&format!("/?authError={}", reason.as_str()))
}

fn query_value(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query?.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// `GET /auth/login?returnTo=<path>`: 302 to the provider with PKCE, `state` and `nonce`.
pub async fn login(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let return_to = safe_return_to(query_value(query.as_deref(), "returnTo").as_deref());
    let Some(provider) = state.provider.get() else {
        tracing::warn!(
            "sign-in started before the identity provider's discovery document was read"
        );
        return auth_error(AuthError::Failed);
    };
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = provider
        .client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .set_pkce_challenge(challenge);
    for scope in state
        .config
        .oidc
        .scopes
        .iter()
        .filter(|scope| scope.as_str() != "openid")
    {
        request = request.add_scope(Scope::new(scope.clone()));
    }
    let (url, csrf, nonce) = request.url();
    let login = LoginState {
        state: csrf.secret().clone(),
        nonce: nonce.secret().clone(),
        verifier: verifier.secret().clone(),
        return_to,
        created_at: state.clock.now().timestamp(),
    };
    let Ok(value) = serde_json::to_string(&login) else {
        return auth_error(AuthError::Failed);
    };
    let jar = PrivateCookieJar::new(state.cookie_key.clone()).add(cookies::login_cookie(value));
    (jar, found(url.as_str())).into_response()
}

/// `GET /auth/callback?code=…&state=…`: creates the session and returns to the page.
pub async fn callback(State(state): State<AppState>, request: Request) -> Response {
    let (parts, _body) = request.into_parts();
    let client = ClientInfo::from_request(&parts.headers, &parts.extensions);
    let jar = PrivateCookieJar::from_headers(&parts.headers, state.cookie_key.clone());
    let mut response = match finish(&state, parts.uri.query(), &jar).await {
        Ok((id, record, return_to)) => {
            let mut event = AuditEvent::new(AuditEventKind::SignIn);
            event.user = Some(record.user_name.clone());
            event.session = Some(record.hash.as_str().to_string());
            event.client = Some(client);
            state.audit.record(event);
            let mut response = found(&return_to);
            let max_age = i64::from(state.config.session.max_hours).saturating_mul(3600);
            cookies::append(&mut response, &cookies::session_cookie(&id, max_age));
            response
        }
        Err(refused) => {
            let mut event = AuditEvent::new(AuditEventKind::SignInRefused);
            event.user = refused.user;
            event.client = Some(client);
            event.reason = Some(refused.reason.as_str());
            state.audit.record(event);
            auth_error(refused.reason)
        }
    };
    cookies::append(&mut response, &cookies::cleared(wire::LOGIN_COOKIE));
    response
}

async fn finish(
    state: &AppState,
    query: Option<&str>,
    jar: &PrivateCookieJar,
) -> Result<(SessionId, SessionRecord, String), Refused> {
    let Some(cookie) = jar.get(wire::LOGIN_COOKIE) else {
        return Err(Refused::because(AuthError::Expired));
    };
    let Ok(login) = serde_json::from_str::<LoginState>(cookie.value()) else {
        return Err(Refused::because(AuthError::Failed));
    };
    let age = state
        .clock
        .now()
        .timestamp()
        .saturating_sub(login.created_at);
    if !(0..=cookies::LOGIN_COOKIE_SECONDS).contains(&age) {
        return Err(Refused::because(AuthError::Expired));
    }
    if query_value(query, "state").as_deref() != Some(login.state.as_str()) {
        return Err(Refused::because(AuthError::Failed));
    }
    if let Some(error) = query_value(query, "error") {
        let reason = if error == "access_denied" {
            AuthError::Denied
        } else {
            AuthError::Failed
        };
        return Err(Refused::because(reason));
    }
    let Some(code) = query_value(query, "code") else {
        return Err(Refused::because(AuthError::Failed));
    };
    let Some(provider) = state.provider.get() else {
        return Err(Refused::because(AuthError::Failed));
    };
    let Ok(exchange) = provider.client.exchange_code(AuthorizationCode::new(code)) else {
        tracing::warn!("the identity provider has no token endpoint");
        return Err(Refused::because(AuthError::Failed));
    };
    let response = match exchange
        .set_pkce_verifier(PkceCodeVerifier::new(login.verifier))
        .request_async(&state.http)
        .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!("exchanging the authorization code failed: {error}");
            return Err(Refused::because(AuthError::Failed));
        }
    };
    let Some(id_token) = response.id_token() else {
        tracing::warn!("the token answer has no ID token");
        return Err(Refused::because(AuthError::Failed));
    };
    let nonce = Nonce::new(login.nonce);
    let mut checked = provider.check_id_token(id_token, &nonce);
    // A key the provider rotated in: read the keys once more (at most once a minute), check again.
    let newer = if checked.as_ref().is_err_and(names_unknown_key) {
        state.provider.reread_keys(state, &provider).await
    } else {
        None
    };
    if let Some(newer) = &newer {
        checked = newer.check_id_token(id_token, &nonce);
    }
    if let Err(error) = checked {
        tracing::warn!("the ID token was refused: {error}");
        return Err(Refused::because(AuthError::Failed));
    }
    let compact = id_token.to_string();
    let Some(payload) = claims::jwt_payload(&compact) else {
        return Err(Refused::because(AuthError::Failed));
    };
    let oidc = &state.config.oidc;
    let Some(person) =
        claims::person_from_claims(&payload, &oidc.username_claim, &oidc.groups_claim)
    else {
        tracing::warn!("the ID token has no {} claim", oidc.username_claim);
        return Err(Refused::because(AuthError::Failed));
    };
    if !claims::may_sign_in(&person.groups, &state.config.access.sign_in_groups) {
        return Err(Refused {
            reason: AuthError::NotAllowed,
            user: Some(person.user_name),
        });
    }
    let admin = claims::is_admin(&person.groups, &state.config.access.admin_groups);
    let now = state.clock.now();
    let lifetime = access_lifetime(response.expires_in());
    let refresh_token = response
        .refresh_token()
        .map(|token| SecretString::new(token.secret().clone()));
    let refresh_at = refresh_token.as_ref().map(|_| refresh_due(now, lifetime));
    let new = NewSession {
        issuer: provider.issuer.clone(),
        subject: person.subject,
        user_name: person.user_name,
        groups: person.groups,
        admin,
        sid: claims::string_claim(&payload, "sid"),
        refresh_token,
        id_token: SecretString::new(compact),
        access_expires_at: now.checked_add_signed(lifetime).unwrap_or(now),
        refresh_at,
    };
    match state.sessions.create(new).await {
        Ok((id, record)) => Ok((id, record, login.return_to)),
        Err(error) => {
            tracing::warn!("creating the session failed: {error}");
            Err(Refused::because(AuthError::Failed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_to_stays_on_the_site() {
        assert_eq!(
            safe_return_to(Some("/clusters/prod?tab=pods")),
            "/clusters/prod?tab=pods"
        );
        for refused in [
            "//evil.test",
            "/\\evil.test",
            "https://evil.test/",
            "evil",
            "",
            "/a b",
            "/\u{e9}",
        ] {
            assert_eq!(safe_return_to(Some(refused)), "/", "{refused:?}");
        }
        assert_eq!(
            safe_return_to(Some(&format!("/{}", "a".repeat(MAX_RETURN_TO)))),
            "/"
        );
        assert_eq!(safe_return_to(None), "/");
    }

    #[test]
    fn reasons_follow_the_contract() {
        let reasons: Vec<&str> = [
            AuthError::Denied,
            AuthError::NotAllowed,
            AuthError::Expired,
            AuthError::Failed,
        ]
        .into_iter()
        .map(AuthError::as_str)
        .collect();
        assert_eq!(reasons, ["denied", "not_allowed", "expired", "failed"]);
        assert_eq!(found("/x").status(), StatusCode::FOUND);
    }
}
