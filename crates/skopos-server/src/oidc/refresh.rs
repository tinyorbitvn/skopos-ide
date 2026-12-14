//! Refresh (spec 5.5): before the access token expires, refresh it, re-read the groups, and end
//! the session when the provider refuses, when the person left every sign-in group, or when no
//! refresh succeeded before the access token expired.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::TimeDelta;
use openidconnect::{Nonce, OAuth2TokenResponse, RefreshToken, RequestTokenError, TokenResponse};
use serde::Serialize;
use serde_json::Value;

use super::provider::names_unknown_key;
use super::{access_lifetime, claims, refresh_due};
use crate::secret::SecretString;
use crate::sessions::{EndCause, SessionHash};
use crate::state::AppState;

/// The first wait after a failed attempt; it doubles up to `MAX_BACKOFF_SECONDS`.
pub const FIRST_BACKOFF_SECONDS: i64 = 5;
pub const MAX_BACKOFF_SECONDS: i64 = 60;

/// The sessions whose refresh is running.
#[derive(Default)]
pub struct Refresher {
    running: Mutex<HashSet<SessionHash>>,
}

impl Refresher {
    pub fn new() -> Self {
        Self::default()
    }

    fn running(&self) -> MutexGuard<'_, HashSet<SessionHash>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Marks `hash` as refreshing; `false` when it already is.
    fn begin(&self, hash: &SessionHash) -> bool {
        self.running().insert(hash.clone())
    }

    fn finish(&self, hash: &SessionHash) {
        self.running().remove(hash);
    }

    pub fn is_running(&self, hash: &SessionHash) -> bool {
        self.running().contains(hash)
    }
}

/// Frees the session's slot when its refresh task ends, also when the task is aborted.
struct InFlight {
    state: AppState,
    hash: SessionHash,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.state.refresher.finish(&self.hash);
    }
}

/// The wait after `failures` failed attempts: 5 s, 10 s, 20 s, 40 s, then 60 s.
pub fn backoff(failures: u32) -> TimeDelta {
    let exponent = failures.saturating_sub(1).min(4);
    let seconds = FIRST_BACKOFF_SECONDS
        .saturating_mul(1_i64 << exponent)
        .min(MAX_BACKOFF_SECONDS);
    TimeDelta::seconds(seconds)
}

/// An OAuth error answer that means "try again": `temporarily_unavailable` or `server_error`.
pub fn is_transient<T: Serialize>(error: &T) -> bool {
    serde_json::to_value(error)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|code| code == "temporarily_unavailable" || code == "server_error")
}

/// A refreshed ID token carries no new nonce (OpenID Connect Core 12.2).
fn accept_any_nonce(_nonce: Option<&Nonce>) -> Result<(), String> {
    Ok(())
}

/// Starts a refresh for every session whose `refreshAt` has come, at most one per session.
pub async fn refresh_due_sessions(state: &AppState) {
    let now = state.clock.now();
    let records = match state.sessions.list().await {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!("listing sessions for refresh failed: {error}");
            return;
        }
    };
    for record in records {
        let due = record.refresh_at.is_some_and(|at| at <= now);
        if due && state.refresher.begin(&record.hash) {
            let in_flight = InFlight {
                state: state.clone(),
                hash: record.hash.clone(),
            };
            let state = state.clone();
            let hash = record.hash;
            tokio::spawn(async move {
                let _in_flight = in_flight;
                refresh_session(&state, hash).await;
            });
        }
    }
}

async fn end(state: &AppState, hash: &SessionHash, cause: EndCause) {
    if let Err(error) = state.sessions.end(hash, cause, None).await {
        tracing::warn!("ending a session failed: {error}");
    }
}

/// After a failed attempt: retry later, or end the session when its access token expired.
///
/// `rotated` is the refresh token a grant that succeeded handed out before a later step failed
/// (the groups could not be read again, or the provider's keys could not be read). It is kept,
/// since the provider may have revoked the old one; the expiry, ID token and groups stay as they
/// were, so a session whose groups cannot be read again ends at its access token's expiry.
async fn retry_later(state: &AppState, hash: &SessionHash, rotated: Option<SecretString>) {
    let now = state.clock.now();
    let Ok(Some(mut current)) = state.sessions.get(hash).await else {
        return;
    };
    if now >= current.access_expires_at {
        end(state, hash, EndCause::RefreshFailed).await;
        return;
    }
    if let Some(token) = rotated {
        current.refresh_token = Some(token);
    }
    current.refresh_failures = current.refresh_failures.saturating_add(1);
    let next = now
        .checked_add_signed(backoff(current.refresh_failures))
        .unwrap_or(now);
    current.refresh_at = Some(next.min(current.access_expires_at));
    if let Err(error) = state.sessions.save(current).await {
        tracing::warn!("saving a session failed: {error}");
    }
}

/// The userinfo claims, or `None` when they cannot be read.
async fn userinfo(state: &AppState, url: &str, access_token: &str) -> Option<Value> {
    match state.http.get_with_bearer(url, access_token).await {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body)
            .ok()
            .filter(Value::is_object),
        Ok((status, _)) => {
            tracing::warn!("the userinfo endpoint answered {status}");
            None
        }
        Err(error) => {
            tracing::warn!("reading userinfo failed: {error}");
            None
        }
    }
}

/// Refreshes one session.
pub async fn refresh_session(state: &AppState, hash: SessionHash) {
    let now = state.clock.now();
    let Ok(Some(record)) = state.sessions.get(&hash).await else {
        return;
    };
    let due = record.refresh_at.is_some_and(|at| at <= now);
    if !due {
        return;
    }
    let Some(refresh_token) = record.refresh_token.clone() else {
        return;
    };
    let Some(provider) = state.provider.get() else {
        retry_later(state, &hash, None).await;
        return;
    };
    let token = RefreshToken::new(refresh_token.expose().to_string());
    let Ok(request) = provider.client.exchange_refresh_token(&token) else {
        tracing::warn!("the identity provider has no token endpoint");
        end(state, &hash, EndCause::RefreshFailed).await;
        return;
    };
    let answer = tokio::time::timeout(
        state.timings.provider_timeout,
        request.request_async(&state.http),
    )
    .await;
    let response = match answer {
        Ok(Ok(response)) => response,
        Ok(Err(RequestTokenError::ServerResponse(error))) if !is_transient(&error) => {
            tracing::info!("the identity provider refused a refresh: {error}");
            end(state, &hash, EndCause::RefreshRefused).await;
            return;
        }
        Ok(Err(error)) => {
            tracing::warn!("refreshing a session failed: {error}");
            retry_later(state, &hash, None).await;
            return;
        }
        Err(_) => {
            tracing::warn!("refreshing a session timed out");
            retry_later(state, &hash, None).await;
            return;
        }
    };
    let now = state.clock.now();
    let lifetime = access_lifetime(response.expires_in());
    let new_refresh_token = response
        .refresh_token()
        .map(|token| SecretString::new(token.secret().clone()));
    let access_token = response.access_token().secret().clone();
    let mut checked = match response.id_token() {
        None => Ok(()),
        Some(id_token) => provider.check_id_token(id_token, accept_any_nonce),
    };
    // A key the provider rotated in: read the keys once more (at most once a minute), check again.
    // When no new keys could be had (the read failed, or ran less than a minute ago), retry later
    // instead of ending the session; it still ends at its access token's expiry.
    if checked.as_ref().is_err_and(names_unknown_key) {
        match state.provider.reread_keys(state, &provider).await {
            Some(newer) => {
                if let Some(id_token) = response.id_token() {
                    checked = newer.check_id_token(id_token, accept_any_nonce);
                }
            }
            None => {
                tracing::warn!("the refreshed ID token names a key that could not be read");
                retry_later(state, &hash, new_refresh_token).await;
                return;
            }
        }
    }
    if let Err(error) = checked {
        tracing::warn!("the refreshed ID token was refused: {error}");
        end(state, &hash, EndCause::RefreshRefused).await;
        return;
    }
    let new_id_token = response.id_token().map(ToString::to_string);
    let fresh_claims = match &new_id_token {
        Some(compact) => claims::jwt_payload(compact),
        None => match &provider.userinfo_url {
            Some(url) => userinfo(state, url, &access_token).await,
            None => None,
        },
    };
    // Fail closed: without fresh claims the groups were not read again, so this is no success.
    let Some(fresh) = fresh_claims else {
        tracing::warn!("the groups could not be read again after a refresh");
        retry_later(state, &hash, new_refresh_token).await;
        return;
    };
    if claims::string_claim(&fresh, "sub").as_deref() != Some(record.subject.as_str()) {
        tracing::warn!("the refreshed claims name another subject");
        end(state, &hash, EndCause::RefreshRefused).await;
        return;
    }
    let groups = claims::groups(&fresh, &state.config.oidc.groups_claim);
    if !claims::may_sign_in(&groups, &state.config.access.sign_in_groups) {
        end(state, &hash, EndCause::LeftSignInGroups).await;
        return;
    }
    let Ok(Some(mut current)) = state.sessions.get(&hash).await else {
        return;
    };
    current.admin = claims::is_admin(&groups, &state.config.access.admin_groups);
    current.groups = groups;
    if let Some(token) = new_refresh_token {
        current.refresh_token = Some(token);
    }
    if let Some(id_token) = new_id_token {
        current.id_token = SecretString::new(id_token);
    }
    current.access_expires_at = now.checked_add_signed(lifetime).unwrap_or(now);
    current.refresh_at = Some(refresh_due(now, lifetime));
    current.refresh_failures = 0;
    if let Err(error) = state.sessions.save_refreshed(current).await {
        tracing::warn!("saving a session failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn backoff_doubles_up_to_a_minute() {
        let waits: Vec<i64> = (1..=7)
            .map(|failures| backoff(failures).num_seconds())
            .collect();
        assert_eq!(waits, vec![5, 10, 20, 40, 60, 60, 60]);
        assert_eq!(backoff(u32::MAX).num_seconds(), 60);
    }

    #[test]
    fn only_unavailable_and_server_errors_are_transient() {
        assert!(is_transient(&json!({ "error": "temporarily_unavailable" })));
        assert!(is_transient(
            &json!({ "error": "server_error", "error_description": "x" })
        ));
        assert!(!is_transient(&json!({ "error": "invalid_grant" })));
        assert!(!is_transient(&json!({ "message": "no error field" })));
    }

    #[test]
    fn a_refresher_runs_one_refresh_per_session() {
        let refresher = Refresher::new();
        let hash = crate::sessions::SessionId::parse(&"b".repeat(43))
            .expect("id")
            .session_hash();
        assert!(refresher.begin(&hash));
        assert!(!refresher.begin(&hash));
        assert!(refresher.is_running(&hash));
        refresher.finish(&hash);
        assert!(!refresher.is_running(&hash));
    }
}
