//! The token of one `serviceAccountToken` cluster (spec 5.11; decisions 3 and 7 of the F1
//! brief). One cell per cluster name for the cluster's whole life in the registry: every
//! connection to it holds a `CellToken` that reads the cell, so a renewal or a token replaced
//! from outside reaches live connections without a reconnect.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use futures::future::BoxFuture;
use serde_json::Value;
use skopos_core::auth_providers::{Timestamp, Token, TokenProvider};
use skopos_core::error::{CoreResult, ErrorCode, IpcError};
use skopos_core::secrets::Secret;

use crate::clock::Clock;
use crate::registry::RegistryEntry;
use crate::secret::SecretString;

pub const NO_TOKEN_MESSAGE: &str = "this registry entry has no token";

/// The ServiceAccount a token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAccountName {
    pub namespace: String,
    pub name: String,
}

/// What a JWT says about itself, read without checking its signature. Holds no token text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenClaims {
    /// From `sub` = `system:serviceaccount:<namespace>:<name>`; `None` for anything else.
    pub account: Option<ServiceAccountName>,
    /// `kubernetes.io.serviceaccount.uid` of a bound token: which ServiceAccount object, as a
    /// name alone does not tell apart the `skopos-web/skopos-web` the chart makes on every
    /// cluster. `None` when missing, empty or not a string. An identifier, not a secret.
    pub account_uid: Option<String>,
    /// `iat`, seconds since 1970-01-01 UTC.
    pub issued_at: Option<i64>,
    /// `exp`, seconds since 1970-01-01 UTC.
    pub expires_at: i64,
}

impl TokenClaims {
    /// When a renewal is due: half of the token's life (spec 5.11). A token with no `iat`, or
    /// an `iat` not before its `exp`, is due at once.
    pub fn renew_at(&self) -> i64 {
        match self.issued_at {
            Some(issued_at) if issued_at < self.expires_at => {
                // In i128: any two i64 values from a Secret, without an overflow.
                let half = (i128::from(self.expires_at) - i128::from(issued_at)) / 2;
                i64::try_from(i128::from(issued_at) + half).unwrap_or(i64::MAX)
            }
            _ => i64::MIN,
        }
    }
}

/// The claims of `token`, or `None` when it is not a JWT or has no `exp` (decision 3: such a
/// token has no expiry, is used as it is and is never renewed).
pub fn token_claims(token: &str) -> Option<TokenClaims> {
    let mut parts = token.split('.');
    let (_, payload, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let expires_at = claims.get("exp")?.as_i64()?;
    let issued_at = claims.get("iat").and_then(Value::as_i64);
    let account = claims
        .get("sub")
        .and_then(Value::as_str)
        .and_then(|subject| subject.strip_prefix("system:serviceaccount:"))
        .and_then(|rest| rest.split_once(':'))
        .filter(|(namespace, name)| {
            !namespace.is_empty() && !name.is_empty() && !name.contains(':')
        })
        .map(|(namespace, name)| ServiceAccountName {
            namespace: namespace.to_string(),
            name: name.to_string(),
        });
    let account_uid = claims
        .get("kubernetes.io")
        .and_then(|kubernetes| kubernetes.get("serviceaccount"))
        .and_then(|service_account| service_account.get("uid"))
        .and_then(Value::as_str)
        .filter(|uid| !uid.is_empty())
        .map(str::to_string);
    Some(TokenClaims {
        account,
        account_uid,
        issued_at,
        expires_at,
    })
}

/// Which of the entry's two tokens a connection sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    /// `renewed-token`, or the one this server just renewed.
    Renewed,
    /// `token`, as the administrator wrote it.
    Original,
}

#[derive(Debug, Clone)]
pub struct TokenInUse {
    pub token: SecretString,
    pub source: TokenSource,
}

#[derive(Debug, Clone)]
struct Renewed {
    token: SecretString,
    /// `exp` of a JWT; `None`: no end.
    expires_at: Option<i64>,
    /// From the JWT's claims; `None` when it is not a JWT or names no ServiceAccount.
    account: Option<ServiceAccountName>,
    /// The ServiceAccount's UID from the JWT's claims (`TokenClaims::account_uid`); `None` when
    /// it is not a JWT or has none.
    account_uid: Option<String>,
    issued_at: Option<i64>,
}

impl Renewed {
    fn of(token: SecretString) -> Renewed {
        let claims = token_claims(token.expose());
        let (expires_at, issued_at, account, account_uid) = match claims {
            Some(claims) => (
                Some(claims.expires_at),
                claims.issued_at,
                claims.account,
                claims.account_uid,
            ),
            None => (None, None, None, None),
        };
        Renewed {
            token,
            expires_at,
            account,
            account_uid,
            issued_at,
        }
    }
}

/// True when an entry's renewed token may stand for its `token`: both are JWTs of the same
/// ServiceAccount object, the same namespace, name and UID (the chart makes
/// `skopos-web/skopos-web` on every cluster, so an entry pointed at another cluster may still
/// hold the old cluster's renewed token), and the renewed one is not older. A token with no
/// UID never belongs, and nothing beside it belongs to it. A `token` that is not a JWT, or has
/// no `exp`, is never renewed (no ServiceAccount to ask for), so no renewed token beside it
/// came from it; nor beside no `token` at all.
fn belongs_to(renewed: &Renewed, original: Option<&SecretString>) -> bool {
    let Some(original) = original.and_then(|token| token_claims(token.expose())) else {
        return false;
    };
    renewed.account.is_some()
        && renewed.account == original.account
        && renewed.account_uid.is_some()
        && renewed.account_uid == original.account_uid
        && renewed.issued_at.unwrap_or(i64::MIN) >= original.issued_at.unwrap_or(i64::MIN)
}

#[derive(Debug)]
struct CellState {
    /// The entry's `token` and `renewed-token` as `seen` saw them last.
    seen_token: Option<SecretString>,
    seen_renewed: Option<SecretString>,
    original: Option<SecretString>,
    renewed: Option<Renewed>,
    /// A renewed token that got a 401: never taken from the entry again.
    rejected: Option<SecretString>,
}

pub struct TokenCell {
    clock: Arc<dyn Clock>,
    state: Mutex<CellState>,
}

impl TokenCell {
    pub fn new(entry: &RegistryEntry, clock: Arc<dyn Clock>) -> Arc<TokenCell> {
        let renewed = entry
            .renewed_token
            .clone()
            .map(Renewed::of)
            .filter(|renewed| belongs_to(renewed, entry.token.as_ref()));
        Arc::new(TokenCell {
            clock,
            state: Mutex::new(CellState {
                seen_token: entry.token.clone(),
                seen_renewed: entry.renewed_token.clone(),
                original: entry.token.clone(),
                renewed,
                rejected: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, CellState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes what changed in the entry since the last call. True when the cell changed. No
    /// I/O: `ProviderCache::connections` calls it for every entry.
    pub fn seen(&self, entry: &RegistryEntry) -> bool {
        let mut state = self.state();
        let mut changed = false;
        if entry.token != state.seen_token {
            state.seen_token = entry.token.clone();
            state.original = entry.token.clone();
            state.renewed = None;
            state.rejected = None;
            changed = true;
        }
        if entry.renewed_token != state.seen_renewed {
            state.seen_renewed = entry.renewed_token.clone();
            match &entry.renewed_token {
                Some(token) => {
                    let known = state
                        .renewed
                        .as_ref()
                        .is_some_and(|renewed| &renewed.token == token);
                    let candidate = Renewed::of(token.clone());
                    if !known
                        && state.rejected.as_ref() != Some(token)
                        && belongs_to(&candidate, state.original.as_ref())
                    {
                        state.renewed = Some(candidate);
                        changed = true;
                    }
                }
                None => {
                    if state.renewed.take().is_some() {
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// The renewed token while it has not expired on the server's clock, else `token`.
    pub fn in_use(&self) -> Option<TokenInUse> {
        let now = self.clock.now().timestamp();
        in_use_in(&self.state(), now)
    }

    /// True when `token` is the token in use.
    pub fn in_use_is(&self, token: &SecretString) -> bool {
        self.in_use().is_some_and(|in_use| &in_use.token == token)
    }

    pub fn original(&self) -> Option<SecretString> {
        self.state().original.clone()
    }

    /// This server renewed the token: every connection sends `token` from its next request.
    #[cfg(test)]
    pub fn renewed_to(&self, token: SecretString) {
        self.state().renewed = Some(Renewed::of(token));
    }

    /// This server stored `token`, renewed from `from`: it becomes the renewed token, under one
    /// lock, when the token in use is still `from` or already `token`. False when the cell moved
    /// on (another replica's renewed token, or a new `token`).
    pub fn renewed_from(&self, from: &SecretString, token: SecretString) -> bool {
        let now = self.clock.now().timestamp();
        let mut state = self.state();
        let current = in_use_in(&state, now).map(|in_use| in_use.token);
        if current.as_ref() != Some(from) && current.as_ref() != Some(&token) {
            return false;
        }
        state.renewed = Some(Renewed::of(token));
        true
    }

    /// `token` got a 401: drop it if it is the renewed one, and never take it back.
    pub fn reject(&self, token: &SecretString) {
        let mut state = self.state();
        if state
            .renewed
            .as_ref()
            .is_some_and(|renewed| &renewed.token == token)
        {
            state.renewed = None;
        }
        state.rejected = Some(token.clone());
    }
}

/// `TokenCell::in_use` on a state already locked.
fn in_use_in(state: &CellState, now: i64) -> Option<TokenInUse> {
    if let Some(renewed) = &state.renewed {
        if renewed.expires_at.is_none_or(|expires_at| now < expires_at) {
            return Some(TokenInUse {
                token: renewed.token.clone(),
                source: TokenSource::Renewed,
            });
        }
    }
    state.original.clone().map(|token| TokenInUse {
        token,
        source: TokenSource::Original,
    })
}

/// The provider every connection to a `serviceAccountToken` cluster holds.
pub struct CellToken(pub Arc<TokenCell>);

impl TokenProvider for CellToken {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        let answer = match self.0.in_use() {
            Some(in_use) => Ok(Token {
                bearer: Secret::new(in_use.token.expose()),
                // Already past: `TokenAuth` asks this provider again on every request.
                expires_at: Some(Timestamp::MIN),
            }),
            None => Err(IpcError::new(ErrorCode::Unauthorized, NO_TOKEN_MESSAGE)),
        };
        Box::pin(async move { answer })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, Utc};

    use super::*;
    use crate::clock::ManualClock;
    use crate::registry::{CredentialSpec, FeatureOverrides};

    /// 2026-12-11T09:00:00Z, the tests' start.
    const START: i64 = 1_796_979_600;

    fn start() -> DateTime<Utc> {
        DateTime::from_timestamp(START, 0).expect("start")
    }

    /// A JWT of the ServiceAccount `skopos-web/<name>`.
    fn jwt_of(name: &str, issued_at: i64, expires_at: i64) -> String {
        skopos_fakekube::service_account_jwt(
            "skopos-web",
            name,
            issued_at.unsigned_abs(),
            expires_at.unsigned_abs(),
        )
    }

    /// A JWT of `skopos-web/skopos-web`; each call gives another token.
    fn jwt(issued_at: i64, expires_at: i64) -> String {
        jwt_of("skopos-web", issued_at, expires_at)
    }

    fn unsigned(claims: &str) -> String {
        format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode("{}"),
            URL_SAFE_NO_PAD.encode(claims),
            URL_SAFE_NO_PAD.encode("signature")
        )
    }

    /// An unsigned JWT of `skopos-web/skopos-web`, issued at `issued_at`, valid for a day after
    /// `START`, whose `kubernetes.io.serviceaccount.uid` is `uid` (no such claim for `None`).
    fn jwt_with_uid(uid: Option<Value>, issued_at: i64) -> String {
        let mut service_account = serde_json::json!({ "name": "skopos-web" });
        if let Some(uid) = uid {
            service_account["uid"] = uid;
        }
        unsigned(
            &serde_json::json!({
                "exp": START + 86_000,
                "iat": issued_at,
                "kubernetes.io": { "namespace": "skopos-web", "serviceaccount": service_account },
                "sub": "system:serviceaccount:skopos-web:skopos-web",
            })
            .to_string(),
        )
    }

    fn uid(value: &str) -> Option<Value> {
        Some(Value::from(value))
    }

    fn entry(token: Option<&str>, renewed: Option<&str>) -> RegistryEntry {
        RegistryEntry {
            name: "alpha".to_string(),
            display_name: "Alpha".to_string(),
            server: Some("https://alpha.example.com:6443".to_string()),
            proxy_url: None,
            credential: CredentialSpec::ServiceAccountToken,
            groups: Vec::new(),
            features: FeatureOverrides::default(),
            ca_pem: Some(b"ca".to_vec()),
            token: token.map(SecretString::new),
            renewed_token: renewed.map(SecretString::new),
        }
    }

    fn in_use(cell: &TokenCell) -> Option<(String, TokenSource)> {
        cell.in_use()
            .map(|token| (token.token.expose().to_string(), token.source))
    }

    #[test]
    fn the_claims_come_from_the_jwt_without_checking_it() {
        let claims = token_claims(&jwt(START, START + 86_400)).expect("claims");
        assert_eq!(
            claims.account,
            Some(ServiceAccountName {
                namespace: "skopos-web".to_string(),
                name: "skopos-web".to_string(),
            })
        );
        assert_eq!(claims.issued_at, Some(START));
        assert_eq!(claims.expires_at, START + 86_400);
        assert_eq!(claims.renew_at(), START + 43_200, "half of its life");
    }

    #[test]
    fn a_token_that_is_not_a_jwt_or_has_no_exp_has_no_claims() {
        assert_eq!(token_claims("alpha-token"), None);
        assert_eq!(token_claims(&unsigned(r#"{"iat":1}"#)), None);
        assert_eq!(token_claims("a.%%%.c"), None);
        let person = token_claims(&unsigned(r#"{"exp":5,"sub":"alice"}"#)).expect("claims");
        assert_eq!(person.account, None, "not a ServiceAccount");
        assert_eq!(person.renew_at(), i64::MIN, "no iat: due at once");
        let odd = token_claims(&unsigned(
            r#"{"iat":-9223372036854775808,"exp":9223372036854775807}"#,
        ))
        .expect("claims");
        assert!(odd.renew_at() < odd.expires_at, "no overflow");
        let late =
            token_claims(&unsigned(r#"{"iat":5,"exp":9223372036854775807}"#)).expect("claims");
        assert_eq!(late.renew_at(), 5 + (i64::MAX - 5) / 2);
    }

    #[test]
    fn the_renewed_token_is_used_until_it_expires_then_the_token() {
        let clock = Arc::new(ManualClock::new(start()));
        let original = jwt(START - 1_000, START + 86_000);
        let renewed = jwt(START - 10, START + 100);
        let cell = TokenCell::new(&entry(Some(&original), Some(&renewed)), clock.clone());
        assert_eq!(in_use(&cell), Some((renewed.clone(), TokenSource::Renewed)));
        clock.advance(TimeDelta::seconds(100));
        assert_eq!(in_use(&cell), Some((original, TokenSource::Original)));
    }

    #[test]
    fn a_renewed_token_that_is_not_a_jwt_has_no_end() {
        let clock = Arc::new(ManualClock::new(start()));
        let cell = TokenCell::new(&entry(Some("original"), None), clock.clone());
        cell.renewed_to(SecretString::new("opaque"));
        clock.advance(TimeDelta::days(400));
        assert_eq!(
            in_use(&cell),
            Some(("opaque".to_string(), TokenSource::Renewed))
        );
    }

    #[test]
    fn a_token_replaced_from_outside_drops_the_renewed_one() {
        let clock = Arc::new(ManualClock::new(start()));
        let original = jwt(START - 1_000, START + 86_000);
        let renewed = jwt(START - 10, START + 86_000);
        let cell = TokenCell::new(&entry(Some(&original), Some(&renewed)), clock);
        assert_eq!(in_use(&cell), Some((renewed.clone(), TokenSource::Renewed)));
        let replaced = jwt(START - 5, START + 86_000);
        assert!(cell.seen(&entry(Some(&replaced), Some(&renewed))));
        assert_eq!(
            in_use(&cell),
            Some((replaced.clone(), TokenSource::Original))
        );
        assert_eq!(
            cell.original().map(|token| token.expose().to_string()),
            Some(replaced)
        );
    }

    #[test]
    fn a_renewed_token_another_replica_wrote_is_taken() {
        let clock = Arc::new(ManualClock::new(start()));
        let original = jwt(START - 1_000, START + 86_000);
        let cell = TokenCell::new(&entry(Some(&original), None), clock);
        let other_replica = jwt(START - 10, START + 86_000);
        assert!(cell.seen(&entry(Some(&original), Some(&other_replica))));
        assert_eq!(in_use(&cell), Some((other_replica, TokenSource::Renewed)));
    }

    #[test]
    fn a_renewed_token_older_than_token_or_of_another_account_is_not_used() {
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt(START - 100, START + 86_000);
        // Renewed from a token before this one, so older: the entry's `token` wins.
        let older = jwt(START - 200, START + 86_000);
        let cell = TokenCell::new(&entry(Some(&token), Some(&older)), clock.clone());
        assert_eq!(in_use(&cell), Some((token.clone(), TokenSource::Original)));
        let other_account = jwt_of("someone-else", START - 10, START + 86_000);
        assert!(!cell.seen(&entry(Some(&token), Some(&other_account))));
        assert_eq!(in_use(&cell), Some((token.clone(), TokenSource::Original)));
        assert!(
            !cell.seen(&entry(Some(&token), Some("opaque"))),
            "not a JWT"
        );
        assert_eq!(in_use(&cell), Some((token.clone(), TokenSource::Original)));
        // A `token` that is not a JWT is never renewed: no renewed token came from it.
        let newer = jwt(START - 10, START + 86_000);
        let plain = TokenCell::new(&entry(Some("plain-token"), Some(&newer)), clock.clone());
        assert_eq!(
            in_use(&plain),
            Some(("plain-token".to_string(), TokenSource::Original))
        );
        // The same account and not older: used, also by a cell built later.
        let later = TokenCell::new(&entry(Some(&token), Some(&newer)), clock);
        assert_eq!(in_use(&later), Some((newer.clone(), TokenSource::Renewed)));
        assert!(later.in_use_is(&SecretString::new(newer)));
        assert!(!later.in_use_is(&SecretString::new(token)));
    }

    #[test]
    fn the_service_account_uid_comes_from_the_kubernetes_io_claim() {
        let claims = token_claims(&jwt(START, START + 86_400)).expect("claims");
        assert_eq!(
            claims.account_uid.as_deref(),
            Some("fake-uid-skopos-web-skopos-web")
        );
        for missing in [None, uid(""), Some(Value::from(7)), Some(Value::Null)] {
            let claims = token_claims(&jwt_with_uid(missing.clone(), START)).expect("claims");
            assert_eq!(claims.account_uid, None, "uid {missing:?}");
        }
    }

    #[test]
    fn a_renewed_token_of_the_same_service_account_uid_is_used() {
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt_with_uid(uid("uid-alpha"), START - 100);
        let renewed = jwt_with_uid(uid("uid-alpha"), START - 10);
        let cell = TokenCell::new(&entry(Some(&token), Some(&renewed)), clock);
        assert_eq!(in_use(&cell), Some((renewed, TokenSource::Renewed)));
    }

    #[test]
    fn a_renewed_token_of_another_service_account_uid_is_not_used_by_a_new_cell() {
        // The chart makes `skopos-web/skopos-web` on every cluster: an entry pointed at another
        // cluster keeps the old cluster's renewed token, of the same name but another object.
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt_with_uid(uid("uid-beta"), START - 100);
        let old_cluster = jwt_with_uid(uid("uid-alpha"), START - 10);
        let cell = TokenCell::new(&entry(Some(&token), Some(&old_cluster)), clock);
        assert_eq!(in_use(&cell), Some((token, TokenSource::Original)));
    }

    #[test]
    fn a_renewed_token_of_another_service_account_uid_is_not_taken_by_a_running_cell() {
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt_with_uid(uid("uid-beta"), START - 100);
        let cell = TokenCell::new(&entry(Some(&token), None), clock);
        let old_cluster = jwt_with_uid(uid("uid-alpha"), START - 10);
        assert!(!cell.seen(&entry(Some(&token), Some(&old_cluster))));
        assert_eq!(in_use(&cell), Some((token, TokenSource::Original)));
    }

    #[test]
    fn a_renewed_token_without_a_service_account_uid_is_not_used() {
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt_with_uid(uid("uid-alpha"), START - 100);
        let renewed = jwt_with_uid(None, START - 10);
        let cell = TokenCell::new(&entry(Some(&token), Some(&renewed)), clock);
        assert_eq!(in_use(&cell), Some((token, TokenSource::Original)));
    }

    #[test]
    fn a_renewed_token_beside_a_token_without_a_service_account_uid_is_not_used() {
        let clock = Arc::new(ManualClock::new(start()));
        let token = jwt_with_uid(None, START - 100);
        let renewed = jwt_with_uid(uid("uid-alpha"), START - 10);
        let cell = TokenCell::new(&entry(Some(&token), Some(&renewed)), clock);
        assert_eq!(in_use(&cell), Some((token, TokenSource::Original)));
    }

    #[test]
    fn an_empty_or_missing_service_account_uid_on_both_sides_is_no_match() {
        // No UID on either side is not the same object, however alike the two tokens are.
        for missing in [None, uid(""), Some(Value::from(7)), Some(Value::Null)] {
            let clock = Arc::new(ManualClock::new(start()));
            let token = jwt_with_uid(missing.clone(), START - 100);
            let renewed = jwt_with_uid(missing.clone(), START - 10);
            let cell = TokenCell::new(&entry(Some(&token), Some(&renewed)), clock);
            assert_eq!(
                in_use(&cell),
                Some((token, TokenSource::Original)),
                "uid {missing:?}"
            );
        }
    }

    #[test]
    fn a_stale_entry_does_not_undo_what_the_cell_learned() {
        let clock = Arc::new(ManualClock::new(start()));
        let first = entry(Some("original"), None);
        let cell = TokenCell::new(&first, clock);
        cell.renewed_to(SecretString::new("renewed-here"));
        assert!(
            !cell.seen(&first),
            "the entry is the one the cell came from"
        );
        assert_eq!(
            in_use(&cell),
            Some(("renewed-here".to_string(), TokenSource::Renewed))
        );
        assert!(!cell.seen(&entry(Some("original"), Some("renewed-here"))));
        assert_eq!(
            in_use(&cell),
            Some(("renewed-here".to_string(), TokenSource::Renewed))
        );
    }

    #[test]
    fn a_rejected_renewed_token_is_not_taken_back_from_the_entry() {
        let clock = Arc::new(ManualClock::new(start()));
        let cell = TokenCell::new(&entry(Some("original"), None), clock);
        cell.renewed_to(SecretString::new("refused"));
        cell.reject(&SecretString::new("refused"));
        assert_eq!(
            in_use(&cell),
            Some(("original".to_string(), TokenSource::Original))
        );
        cell.seen(&entry(Some("original"), Some("refused")));
        assert_eq!(
            in_use(&cell),
            Some(("original".to_string(), TokenSource::Original))
        );
    }

    #[test]
    fn a_renewal_of_a_token_no_longer_in_use_is_not_taken() {
        let clock = Arc::new(ManualClock::new(start()));
        let cell = TokenCell::new(&entry(Some("first"), None), clock);
        assert!(cell.seen(&entry(Some("second"), None)));
        assert!(!cell.renewed_from(&SecretString::new("first"), SecretString::new("from-first")));
        assert_eq!(
            in_use(&cell),
            Some(("second".to_string(), TokenSource::Original))
        );
        assert!(cell.renewed_from(
            &SecretString::new("second"),
            SecretString::new("from-second")
        ));
        assert_eq!(
            in_use(&cell),
            Some(("from-second".to_string(), TokenSource::Renewed))
        );
    }

    #[tokio::test]
    async fn the_provider_reads_the_cell_on_every_request() {
        let clock = Arc::new(ManualClock::new(start()));
        let cell = TokenCell::new(&entry(Some("original"), None), clock);
        let provider = CellToken(Arc::clone(&cell));
        let first = provider.token().await.expect("a token");
        assert_eq!(first.bearer.expose(), "original");
        assert_eq!(
            first.expires_at,
            Some(Timestamp::MIN),
            "never kept by TokenAuth"
        );
        cell.renewed_to(SecretString::new("renewed"));
        let second = provider.token().await.expect("a token");
        assert_eq!(second.bearer.expose(), "renewed");
    }

    #[tokio::test]
    async fn a_cell_without_a_token_refuses_as_unauthorized() {
        let clock = Arc::new(ManualClock::new(start()));
        let provider = CellToken(TokenCell::new(&entry(None, None), clock));
        let Err(error) = provider.token().await else {
            panic!("a cell without a token gave one");
        };
        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert_eq!(error.message, NO_TOKEN_MESSAGE);
    }
}
