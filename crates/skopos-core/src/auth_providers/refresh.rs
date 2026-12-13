//! One refresh at a time for a cached credential, token or endpoint (web spec §5.11 and
//! decision 8 of package G): callers who arrive during a refresh wait for its result, and a
//! failed refresh is not kept.

use std::future::Future;
use std::sync::{Mutex, PoisonError};

use k8s_openapi::jiff::SignedDuration;
use serde::Deserialize;

use crate::auth_providers::env::Clock;
use crate::auth_providers::transport::{unreadable, Answer};
use crate::auth_providers::{Timestamp, Token};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

/// A cached value that knows until when it may be handed out.
pub trait Renewable: Clone + Send {
    fn usable_at(&self, now: Timestamp) -> bool;
}

/// One cached value and the turn to make a new one.
pub struct Refreshing<T> {
    value: Mutex<Option<T>>,
    attempt: Mutex<Attempt>,
    turn: tokio::sync::Mutex<()>,
}

/// The refreshes that have run and how the last one ended, so callers that waited for a
/// failed refresh take its error instead of making their own request.
struct Attempt {
    ran: u64,
    error: Option<IpcError>,
}

impl<T: Renewable> Default for Refreshing<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Renewable> Refreshing<T> {
    pub fn new() -> Refreshing<T> {
        Refreshing {
            value: Mutex::new(None),
            attempt: Mutex::new(Attempt {
                ran: 0,
                error: None,
            }),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    /// The cached value while it is usable; otherwise `make`'s, made by one caller at a time.
    /// Callers that waited for the turn take the result of the refresh they waited for: its
    /// value, or its failure. A failure is not kept, so a caller that arrives after it tries
    /// again.
    pub async fn get<F>(&self, clock: &dyn Clock, make: F) -> CoreResult<T>
    where
        F: Future<Output = CoreResult<T>>,
    {
        let arrived = self.attempts();
        if let Some(value) = self.usable(clock.now()) {
            return Ok(value);
        }
        let _turn = self.turn.lock().await;
        if let Some(value) = self.usable(clock.now()) {
            return Ok(value);
        }
        if let Some(error) = self.failed_after(arrived) {
            return Err(error);
        }
        let result = make.await;
        self.record(&result);
        let value = result?;
        *self.value.lock().unwrap_or_else(PoisonError::into_inner) = Some(value.clone());
        Ok(value)
    }

    /// Drops the cached value, so the next `get` makes a new one.
    pub fn forget(&self) {
        *self.value.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// How many refreshes had run when called.
    fn attempts(&self) -> u64 {
        self.attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ran
    }

    /// The failure of the last refresh when one ran after `arrived`: the caller waited for it.
    fn failed_after(&self, arrived: u64) -> Option<IpcError> {
        let attempt = self.attempt.lock().unwrap_or_else(PoisonError::into_inner);
        if attempt.ran > arrived {
            attempt.error.clone()
        } else {
            None
        }
    }

    /// Notes that a refresh ran and how it ended.
    fn record(&self, result: &CoreResult<T>) {
        let mut attempt = self.attempt.lock().unwrap_or_else(PoisonError::into_inner);
        attempt.ran += 1;
        attempt.error = result.as_ref().err().cloned();
    }

    fn usable(&self, now: Timestamp) -> Option<T> {
        self.value
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|value| value.usable_at(now))
            .cloned()
    }
}

/// Entra and Google tokens are replaced this long before they expire: more than `TokenLayer`'s
/// 60 s, so a token handed to the layer is never about to expire, and enough that a few minutes
/// of clock skew between the pod and the cloud do not matter.
pub const TOKEN_RENEW_AHEAD: SignedDuration = SignedDuration::from_secs(5 * 60);

/// A bearer token and when it is replaced.
#[derive(Clone, Debug)]
pub struct Renewing {
    pub token: Token,
    pub renew_at: Timestamp,
}

impl Renewable for Renewing {
    fn usable_at(&self, now: Timestamp) -> bool {
        now < self.renew_at
    }
}

/// `bearer`, valid `expires_in` seconds from `now`, replaced `TOKEN_RENEW_AHEAD` before that or
/// halfway through a shorter lifetime. `None` when `expires_in` is not a positive lifetime.
pub fn renewing(bearer: Secret, now: Timestamp, expires_in: i64) -> Option<Renewing> {
    if expires_in <= 0 {
        return None;
    }
    let expires_at = now
        .checked_add(SignedDuration::from_secs(expires_in))
        .ok()?;
    let ahead = TOKEN_RENEW_AHEAD.as_secs().min(expires_in / 2);
    let renew_at = expires_at
        .checked_sub(SignedDuration::from_secs(ahead))
        .ok()?;
    Some(Renewing {
        token: Token {
            bearer,
            expires_at: Some(expires_at),
        },
        renew_at,
    })
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Secret,
    #[serde(default)]
    token_type: Option<String>,
    expires_in: serde_json::Value,
}

/// The bearer token of a successful OAuth token answer (Microsoft Entra, the GKE metadata
/// server): `access_token`, `expires_in` in seconds as a number or a numeric string, and
/// `token_type` `Bearer` when present. Nothing of the answer is quoted in an error.
pub fn bearer_answer(step: &str, answer: &Answer, now: Timestamp) -> CoreResult<Renewing> {
    let parsed: TokenAnswer = serde_json::from_slice(&answer.body).map_err(|_| unreadable(step))?;
    if parsed
        .token_type
        .as_deref()
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err(unreadable(step));
    }
    let bearer = parsed.access_token.expose().trim();
    if bearer.is_empty() {
        return Err(unreadable(step));
    }
    let expires_in = match &parsed.expires_in {
        serde_json::Value::Number(number) => number.as_i64(),
        serde_json::Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
    .ok_or_else(|| unreadable(step))?;
    if expires_in <= 0 {
        return Err(IpcError::new(
            ErrorCode::Unauthorized,
            format!("{step} sent a token that has already expired."),
        ));
    }
    renewing(Secret::new(bearer), now, expires_in).ok_or_else(|| unreadable(step))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::auth_providers::fake::FixedClock;
    use crate::error::{ErrorCode, IpcError};

    #[derive(Clone, Debug)]
    struct Value {
        n: usize,
        until: Timestamp,
    }

    impl Renewable for Value {
        fn usable_at(&self, now: Timestamp) -> bool {
            now < self.until
        }
    }

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    #[tokio::test]
    async fn two_callers_during_one_refresh_make_one_call() {
        let clock = FixedClock::at("2026-12-12T10:00:00Z");
        let cache = Refreshing::<Value>::new();
        let calls = AtomicUsize::new(0);
        let counter = &calls;
        let make = move || async move {
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<Value, IpcError>(Value {
                n,
                until: at("2026-12-12T11:00:00Z"),
            })
        };

        let (first, second) = tokio::join!(cache.get(&*clock, make()), cache.get(&*clock, make()));

        assert_eq!(first.unwrap().n, 1);
        assert_eq!(second.unwrap().n, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_refresh_goes_to_the_callers_that_waited_for_it() {
        let clock = FixedClock::at("2026-12-12T10:00:00Z");
        let cache = Refreshing::<Value>::new();
        let calls = AtomicUsize::new(0);
        let counter = &calls;
        let make = move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(100)).await;
            Err::<Value, IpcError>(IpcError::new(
                ErrorCode::Unreachable,
                "STS AssumeRole answered HTTP 503.",
            ))
        };

        let (first, second) = tokio::join!(cache.get(&*clock, make()), cache.get(&*clock, make()));

        assert_eq!(
            first.unwrap_err().message,
            "STS AssumeRole answered HTTP 503."
        );
        assert_eq!(
            second.unwrap_err().message,
            "STS AssumeRole answered HTTP 503."
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A caller that arrives after the failure makes its own request.
        let value = cache
            .get(&*clock, async {
                Ok::<Value, IpcError>(Value {
                    n: 2,
                    until: at("2026-12-12T11:00:00Z"),
                })
            })
            .await
            .unwrap();
        assert_eq!(value.n, 2);
    }

    #[tokio::test]
    async fn a_failed_refresh_does_not_poison_the_next_call() {
        let clock = FixedClock::at("2026-12-12T10:00:00Z");
        let cache = Refreshing::<Value>::new();

        let failed = cache
            .get(&*clock, async {
                Err(IpcError::new(
                    ErrorCode::Unreachable,
                    "STS AssumeRole answered HTTP 503.",
                ))
            })
            .await
            .unwrap_err();
        assert_eq!(failed.message, "STS AssumeRole answered HTTP 503.");

        let value = cache
            .get(&*clock, async {
                Ok::<Value, IpcError>(Value {
                    n: 2,
                    until: at("2026-12-12T11:00:00Z"),
                })
            })
            .await
            .unwrap();
        assert_eq!(value.n, 2);
    }

    #[tokio::test]
    async fn a_value_is_made_again_after_it_expires_or_is_forgotten() {
        let clock = FixedClock::at("2026-12-12T10:00:00Z");
        let cache = Refreshing::<Value>::new();
        let calls = AtomicUsize::new(0);
        let counter = &calls;
        let make = move || async move {
            Ok::<Value, IpcError>(Value {
                n: counter.fetch_add(1, Ordering::SeqCst) + 1,
                until: at("2026-12-12T10:30:00Z"),
            })
        };

        assert_eq!(cache.get(&*clock, make()).await.unwrap().n, 1);
        assert_eq!(cache.get(&*clock, make()).await.unwrap().n, 1);
        clock.advance(SignedDuration::from_secs(31 * 60));
        assert_eq!(cache.get(&*clock, make()).await.unwrap().n, 2);
        cache.forget();
        assert_eq!(cache.get(&*clock, make()).await.unwrap().n, 3);
    }

    #[test]
    fn a_token_is_renewed_five_minutes_before_it_expires() {
        let now = at("2026-12-12T10:00:00Z");
        let token = renewing(Secret::new("entra-access-4Lm8"), now, 3599).unwrap();
        assert_eq!(token.token.bearer.expose(), "entra-access-4Lm8");
        assert_eq!(token.token.expires_at, Some(at("2026-12-12T10:59:59Z")));
        assert_eq!(token.renew_at, at("2026-12-12T10:54:59Z"));
        assert!(token.usable_at(at("2026-12-12T10:54:58Z")));
        assert!(!token.usable_at(at("2026-12-12T10:54:59Z")));

        // A short lifetime is renewed halfway through, not at once.
        let short = renewing(Secret::new("t"), now, 120).unwrap();
        assert_eq!(short.renew_at, at("2026-12-12T10:01:00Z"));

        assert!(renewing(Secret::new("t"), now, 0).is_none());
        assert!(renewing(Secret::new("t"), now, -5).is_none());
        assert!(renewing(Secret::new("t"), now, i64::MAX).is_none());
    }

    #[test]
    fn an_oauth_answer_gives_a_renewing_token() {
        let now = at("2026-12-12T10:00:00Z");
        let answer = |status: u16, body: &str| crate::auth_providers::transport::Answer {
            status: reqwest::StatusCode::from_u16(status).unwrap(),
            headers: reqwest::header::HeaderMap::new(),
            body: zeroize::Zeroizing::new(body.as_bytes().to_vec()),
        };

        let number = bearer_answer(
            "Test step",
            &answer(
                200,
                r#"{"token_type":"Bearer","expires_in":3599,"access_token":"entra-access-4Lm8"}"#,
            ),
            now,
        )
        .unwrap();
        assert_eq!(number.token.bearer.expose(), "entra-access-4Lm8");
        assert_eq!(number.token.expires_at, Some(at("2026-12-12T10:59:59Z")));
        let text = bearer_answer(
            "Test step",
            &answer(
                200,
                r#"{"expires_in":"3599","access_token":"ya29.metadata-5Rt7"}"#,
            ),
            now,
        )
        .unwrap();
        assert_eq!(text.renew_at, at("2026-12-12T10:54:59Z"));

        let expired = bearer_answer(
            "Test step",
            &answer(
                200,
                r#"{"token_type":"Bearer","expires_in":0,"access_token":"x"}"#,
            ),
            now,
        )
        .unwrap_err();
        assert_eq!(expired.code, ErrorCode::Unauthorized);
        assert_eq!(
            expired.message,
            "Test step sent a token that has already expired."
        );
        for body in [
            r#"{"token_type":"pop","expires_in":3599,"access_token":"x"}"#,
            r#"{"token_type":"Bearer","expires_in":3599,"access_token":"  "}"#,
            r#"{"token_type":"Bearer","access_token":"x"}"#,
            "not json LEAKED-ACCESS-VALUE",
        ] {
            let error = bearer_answer("Test step", &answer(200, body), now).unwrap_err();
            assert_eq!(
                error.message, "Test step sent an answer that could not be read.",
                "{body}"
            );
            assert!(!format!("{error:?}").contains("LEAKED-ACCESS-VALUE"));
        }
    }
}
