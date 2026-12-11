//! TokenRequest (`POST /api/v1/namespaces/{ns}/serviceaccounts/{name}/token`). By default it
//! gives the fixed answer older tests expect. After `FakeKube::issue_service_account_tokens(true)`
//! it issues a new token per request, which the fake then knows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};

use crate::{
    json_code, json_ok, not_found_object, status, status_for_code, FakeKube, FakeResource, Shared,
};

/// The issuer of the tokens the fake issues, and the audience a TokenRequest without
/// `audiences` gets, as on a kind cluster.
pub const TOKEN_ISSUER: &str = "https://kubernetes.default.svc.cluster.local";

/// The lifetime a TokenRequest without `expirationSeconds` gets: one hour.
const DEFAULT_SECONDS: i64 = 3600;
/// The shortest lifetime the API server accepts: 10 minutes.
const MIN_SECONDS: i64 = 600;
/// The longest lifetime the API server accepts: 2^32 seconds.
const MAX_SECONDS: i64 = 1 << 32;

/// Makes two tokens issued in the same second differ.
static TOKEN_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// A token the fake issued through TokenRequest. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedToken {
    /// `token-request-<n>`, counting from 1 in issue order: the token's label in the request
    /// log and in `revoke_token`.
    pub label: String,
    pub namespace: String,
    pub service_account: String,
    pub expiration_seconds: i64,
    /// Seconds since 1970-01-01 UTC, the token's `iat` claim.
    pub issued_at: u64,
    /// Seconds since 1970-01-01 UTC, the token's `exp` claim.
    pub expires_at: u64,
    /// `status.expirationTimestamp` of the answer.
    pub expiration_timestamp: String,
    pub token: String,
}

impl std::fmt::Debug for IssuedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedToken")
            .field("label", &self.label)
            .field("namespace", &self.namespace)
            .field("service_account", &self.service_account)
            .field("expiration_seconds", &self.expiration_seconds)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("expiration_timestamp", &self.expiration_timestamp)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// Whether TokenRequest issues tokens, the failure it answers while set, and what it issued.
#[derive(Default)]
pub(crate) struct TokenRequestState {
    issue: bool,
    failure: Option<u16>,
    issued: Vec<IssuedToken>,
}

/// `YYYY-MM-DDTHH:MM:SSZ` for seconds since 1970-01-01 UTC, the form Kubernetes writes times
/// in.
pub fn rfc3339(unix_seconds: u64) -> String {
    let days = unix_seconds / 86_400;
    let rest = unix_seconds % 86_400;
    let (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
    // Howard Hinnant's civil_from_days, for days on or after 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// A token shaped like the API server's ServiceAccount tokens: a JWT whose claims carry `aud`,
/// `exp`, `iat`, `iss`, `jti`, `kubernetes.io`, `nbf` and `sub`. The signature is not a real
/// one, so nothing may verify it.
pub fn service_account_jwt(namespace: &str, name: &str, issued_at: u64, expires_at: u64) -> String {
    let sequence = TOKEN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let header = json!({ "alg": "RS256", "kid": "skopos-fakekube" });
    let claims = json!({
        "aud": [TOKEN_ISSUER],
        "exp": expires_at,
        "iat": issued_at,
        "iss": TOKEN_ISSUER,
        "jti": format!("fake-{sequence}"),
        "kubernetes.io": {
            "namespace": namespace,
            "serviceaccount": { "name": name, "uid": format!("fake-uid-{namespace}-{name}") },
        },
        "nbf": issued_at,
        "sub": format!("system:serviceaccount:{namespace}:{name}"),
    });
    let signature = format!("fake-signature-{sequence}");
    format!(
        "{}.{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string()),
        URL_SAFE_NO_PAD.encode(signature)
    )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The API server's 422 for a lifetime it refuses.
fn invalid(seconds: i64, detail: &str) -> Response {
    status(
        422,
        "Invalid",
        &format!(
            "TokenRequest.authentication.k8s.io \"\" is invalid: spec.expirationSeconds: Invalid value: {seconds}: {detail}"
        ),
    )
}

/// Answers a TokenRequest for the ServiceAccount `key` (namespace, name).
pub(crate) fn token_request(
    s: &Shared,
    res: &FakeResource,
    key: &(String, String),
    body: &[u8],
) -> Response {
    let mut st = s.lock();
    if let Some(code) = st.token_requests.failure {
        return status_for_code(code);
    }
    let exists = st
        .objects
        .get(&res.plural)
        .is_some_and(|objects| objects.contains_key(key));
    if !exists {
        return not_found_object(res, &key.1);
    }
    let spec = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|doc| doc.get("spec").cloned())
        .unwrap_or(Value::Null);
    let seconds = match spec.get("expirationSeconds") {
        None | Some(Value::Null) => DEFAULT_SECONDS,
        Some(value) => match value.as_i64() {
            Some(seconds) => seconds,
            None => {
                return status(
                    400,
                    "BadRequest",
                    "spec.expirationSeconds is not an integer",
                )
            }
        },
    };
    if seconds < MIN_SECONDS {
        return invalid(seconds, "may not specify a duration less than 10 minutes");
    }
    if seconds > MAX_SECONDS {
        return invalid(
            seconds,
            "may not specify a duration larger than 2^32 seconds",
        );
    }
    if !st.token_requests.issue {
        // The fixed answer earlier tests assert on.
        return json_ok(json!({
            "kind": "TokenRequest",
            "apiVersion": "authentication.k8s.io/v1",
            "metadata": { "name": key.1, "namespace": key.0 },
            "spec": spec,
            "status": {
                "token": format!("fake-token-{}", key.1),
                "expirationTimestamp": "2030-01-01T00:00:00Z",
            },
        }));
    }
    let (namespace, name) = (key.0.as_str(), key.1.as_str());
    let issued_at = now_unix();
    let expires_at = issued_at.saturating_add(seconds.unsigned_abs());
    let token = service_account_jwt(namespace, name, issued_at, expires_at);
    let label = format!("token-request-{}", st.token_requests.issued.len() + 1);
    let user = format!("system:serviceaccount:{namespace}:{name}");
    st.tokens.insert(&token, &label, &user);
    let expiration_timestamp = rfc3339(expires_at);
    st.token_requests.issued.push(IssuedToken {
        label,
        namespace: namespace.to_owned(),
        service_account: name.to_owned(),
        expiration_seconds: seconds,
        issued_at,
        expires_at,
        expiration_timestamp: expiration_timestamp.clone(),
        token: token.clone(),
    });
    let audiences = spec
        .get("audiences")
        .and_then(Value::as_array)
        .filter(|audiences| !audiences.is_empty())
        .cloned()
        .unwrap_or_else(|| vec![json!(TOKEN_ISSUER)]);
    json_code(
        StatusCode::CREATED,
        json!({
            "kind": "TokenRequest",
            "apiVersion": "authentication.k8s.io/v1",
            "metadata": {
                "name": name,
                "namespace": namespace,
                "creationTimestamp": rfc3339(issued_at),
            },
            "spec": { "audiences": audiences, "expirationSeconds": seconds },
            "status": { "token": token, "expirationTimestamp": expiration_timestamp },
        }),
    )
}

impl FakeKube {
    /// With `true`, each TokenRequest issues a new token (`service_account_jwt`) and answers
    /// 201 with `expirationTimestamp` = now + `expirationSeconds` (3600 when absent). The fake
    /// knows the token as `system:serviceaccount:<namespace>:<name>`, labelled
    /// `token-request-<n>`. With `false`, the default, every TokenRequest gets the fixed answer
    /// `fake-token-<name>`, expiring 2030-01-01T00:00:00Z. Token checks stay as
    /// `accept_token` left them.
    pub fn issue_service_account_tokens(&self, enabled: bool) {
        self.inner.lock().token_requests.issue = enabled;
    }

    /// Makes every TokenRequest answer this HTTP status with a Status body until cleared with
    /// `None`. `fail_writes_to` and `fail_next_writes_to` on `serviceaccounts` also fail the
    /// TokenRequests for that ServiceAccount, because they are writes to it.
    pub fn fail_token_requests_with(&self, http_status: Option<u16>) {
        self.inner.lock().token_requests.failure = http_status;
    }

    /// The tokens TokenRequest issued, oldest first.
    pub fn issued_tokens(&self) -> Vec<IssuedToken> {
        self.inner.lock().token_requests.issued.clone()
    }

    /// Serves ServiceAccounts (core `v1`, `serviceaccounts`) and stores the ServiceAccount
    /// `namespace/name`, so a TokenRequest for it succeeds.
    pub fn add_service_account(&self, namespace: &str, name: &str) {
        self.serve_resource(FakeResource::new(
            "",
            "v1",
            "ServiceAccount",
            "serviceaccounts",
            true,
        ));
        self.upsert(
            "serviceaccounts",
            json!({ "metadata": { "name": name, "namespace": namespace } }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_writes_utc_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_765_447_200), "2025-12-11T10:00:00Z");
        assert_eq!(rfc3339(1_893_456_000), "2030-01-01T00:00:00Z");
        assert_eq!(rfc3339(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    #[test]
    fn service_account_jwt_carries_the_claims() {
        let token = service_account_jwt("skopos-web", "skopos-web", 1_000, 4_600);
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["iat"], 1_000);
        assert_eq!(claims["exp"], 4_600);
        assert_eq!(claims["sub"], "system:serviceaccount:skopos-web:skopos-web");
        assert_ne!(
            token,
            service_account_jwt("skopos-web", "skopos-web", 1_000, 4_600)
        );
    }
}
