//! Token renewal (spec 5.11; decision 3 of the F1 brief). The entry's token is a 24-hour JWT
//! issued 43,080 s before the pod's clock starts, so its half-life is 120 s after the start.
//! The tokens TokenRequest issues carry real-time `iat` and `exp`, later than the pod's
//! clock, so they are never due again in a test.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, TimeDelta};
use serde_json::{json, Value};
use skopos_server::credentials::production::cell::TokenSource;

use super::fake_cloud::no_cloud;
use super::pod::{
    capture_logs, renewal_patches, status_patches, Jobs, Pod, Target, REVIEWS_PATH, TARGET_ACCOUNT,
};
use crate::clusters::entry_files;
use crate::support::start_time;

const TOKEN_PATH: &str = "/api/v1/namespaces/skopos-web/serviceaccounts/skopos-web/token";

fn start() -> i64 {
    start_time().timestamp()
}

/// A pod, a target and the entry `alpha` with a 24-hour JWT labelled `original`.
async fn alpha() -> (Pod, Target, Jobs) {
    let pod = Pod::start().await;
    let target = Target::start().await;
    let token = target.token("original", start() - 43_080, start() + 43_320);
    pod.put("alpha", &target.entry(&token));
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    (pod, target, jobs)
}

fn state(patch: &Value) -> &Value {
    &patch["metadata"]["annotations"]["skopos-ide.app/state"]
}

fn labels(target: &Target, path: &str) -> Vec<Option<String>> {
    target
        .kube
        .requests_to(path)
        .into_iter()
        .map(|request| request.token_label)
        .collect()
}

#[tokio::test]
async fn nothing_is_renewed_before_half_life() {
    let (pod, target, jobs) = alpha().await;
    jobs.jobs.renew_all(&jobs.parts()).await;
    pod.clock.advance(TimeDelta::seconds(119));
    jobs.jobs.renew_all(&jobs.parts()).await;
    assert!(target.kube.issued_tokens().is_empty());
    assert!(renewal_patches(&pod, "alpha").is_empty());
    assert!(
        jobs.source.cell("alpha").is_some(),
        "the pass looked at the cluster"
    );
}

#[tokio::test]
async fn at_half_life_the_renewed_token_and_its_expiry_are_written_and_never_token() {
    let (pod, target, jobs) = alpha().await;
    assert_eq!(
        jobs.jobs.lifetime_seconds(),
        86_400,
        "tokenLifetimeHours: 24"
    );
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    let issued = target.kube.issued_tokens();
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].expiration_seconds, 86_400);
    assert_eq!(labels(&target, TOKEN_PATH), [Some("original".to_string())]);
    assert_eq!(
        renewal_patches(&pod, "alpha"),
        [json!({ "data": { "renewed-token": STANDARD.encode(&issued[0].token) } })]
    );
    let statuses = status_patches(&pod, "alpha");
    let last = statuses.last().expect("a status after the renewal");
    assert_eq!(state(last), &json!("ready"));
    assert_eq!(
        last["metadata"]["annotations"]["skopos-ide.app/token-expires"],
        json!(issued[0].expiration_timestamp)
    );
    assert_eq!(
        labels(&target, REVIEWS_PATH)
            .last()
            .cloned()
            .flatten()
            .as_deref(),
        Some("token-request-1"),
        "the status check sent the renewed token"
    );
    let path = "/api/v1/namespaces/skopos/secrets/skopos-cluster-alpha";
    for write in pod.kube.writes("PATCH", path) {
        assert_eq!(write.body["data"].get("token"), None, "never token");
        assert_eq!(write.body.get("stringData"), None);
    }
    assert!(
        pod.kube.writes("PUT", path).is_empty(),
        "never a whole object"
    );
}

#[tokio::test]
async fn a_token_without_an_expiry_is_never_renewed() {
    let pod = Pod::start().await;
    let target = Target::start().await;
    target
        .kube
        .accept_token("plain", TARGET_ACCOUNT, "plain-token");
    pod.put("alpha", &target.entry("plain-token"));
    // A JWT of the target's ServiceAccount with `iat` and no `exp`.
    let claims = json!({
        "sub": "system:serviceaccount:skopos-web:skopos-web",
        "iat": start() - 43_080,
    });
    let no_expiry = format!(
        "{}.{}.{}",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string()),
        URL_SAFE_NO_PAD.encode("signature")
    );
    target
        .kube
        .accept_token("no-expiry", TARGET_ACCOUNT, &no_expiry);
    pod.put(
        "beta",
        &entry_files("Beta", &target.kube.url(), &no_expiry, "[{name: team-a}]"),
    );
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    pod.clock.advance(TimeDelta::days(30));
    jobs.jobs.renew_all(&jobs.parts()).await;
    assert!(target.kube.issued_tokens().is_empty());
    assert!(renewal_patches(&pod, "alpha").is_empty());
    assert!(renewal_patches(&pod, "beta").is_empty());
    assert!(
        jobs.source.cell("alpha").is_some(),
        "the pass looked at alpha"
    );
    assert!(
        jobs.source.cell("beta").is_some(),
        "the pass looked at beta"
    );
}

#[tokio::test]
async fn a_refused_renewed_token_falls_back_to_token_once_and_renews_from_it() {
    let (captured, _logs) = capture_logs();
    let (pod, target, jobs) = alpha().await;
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    target.kube.revoke_token("token-request-1");
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    let issued = target.kube.issued_tokens();
    assert_eq!(issued.len(), 2, "one renewal from token");
    assert_eq!(
        labels(&target, TOKEN_PATH),
        [Some("original".to_string()), Some("original".to_string())]
    );
    let renewals = renewal_patches(&pod, "alpha");
    assert_eq!(renewals.len(), 2);
    assert_eq!(
        renewals[1],
        json!({ "data": { "renewed-token": STANDARD.encode(&issued[1].token) } })
    );
    for status in status_patches(&pod, "alpha") {
        assert_eq!(
            state(&status),
            &json!("ready"),
            "token kept the cluster ready"
        );
    }
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    assert_eq!(target.kube.issued_tokens().len(), 2, "once");
    assert_eq!(
        labels(&target, REVIEWS_PATH)
            .last()
            .cloned()
            .flatten()
            .as_deref(),
        Some("token-request-2")
    );
    // Every token here is a JWT, and every JWT starts with `eyJ`.
    assert!(!captured.text().contains("eyJ"), "a token reached the log");
    for token in target.kube.issued_tokens() {
        assert!(
            !captured.text().contains(&token.token),
            "a renewed token reached the log"
        );
        assert!(
            !captured.text().contains(&STANDARD.encode(&token.token)),
            "a stored token reached the log"
        );
    }
}

#[tokio::test]
async fn a_refused_renewed_token_and_token_are_unauthorized() {
    let (pod, target, jobs) = alpha().await;
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    target.kube.revoke_token("token-request-1");
    target.kube.revoke_token("original");
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    let statuses = status_patches(&pod, "alpha");
    let last = statuses.last().expect("a status");
    assert_eq!(state(last), &json!("unauthorized"));
    assert_eq!(
        target.kube.issued_tokens().len(),
        1,
        "no renewal from a refused token"
    );
}

#[tokio::test]
async fn a_token_request_refused_with_401_checks_the_status_and_renews_from_token() {
    let (pod, target, jobs) = alpha().await;
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    target.kube.revoke_token("token-request-1");
    let issued = target.kube.issued_tokens();
    // The renewed token's own half-life, from the real time the fake stamped into it.
    let renewed_at = i64::try_from(issued[0].issued_at).expect("iat");
    pod.clock
        .set(DateTime::from_timestamp(renewed_at + 43_200, 0).expect("time"));
    jobs.jobs.renew_all(&jobs.parts()).await;
    assert_eq!(
        labels(&target, TOKEN_PATH),
        [
            Some("original".to_string()),
            Some("token-request-1".to_string()),
            Some("original".to_string()),
        ]
    );
    assert_eq!(target.kube.issued_tokens().len(), 2);
    let statuses = status_patches(&pod, "alpha");
    assert_eq!(state(statuses.last().expect("a status")), &json!("ready"));
}

#[tokio::test]
async fn a_renewal_the_secret_refused_is_not_used_and_is_asked_again() {
    let (pod, target, jobs) = alpha().await;
    pod.kube
        .fail_next_writes_to("secrets", "skopos-cluster-alpha", 500, 1);
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    let in_use = jobs
        .source
        .cell("alpha")
        .and_then(|cell| cell.in_use())
        .expect("a token");
    assert_eq!(
        in_use.source,
        TokenSource::Original,
        "a token the Secret lacks is not used"
    );
    pod.clock.advance(TimeDelta::seconds(60));
    jobs.jobs.renew_all(&jobs.parts()).await;
    let issued = target.kube.issued_tokens();
    assert_eq!(issued.len(), 2, "asked again on the next pass");
    // The fake records the refused write too, so the last patch is the second one.
    assert_eq!(
        renewal_patches(&pod, "alpha").last(),
        Some(&json!({ "data": { "renewed-token": STANDARD.encode(&issued[1].token) } }))
    );
    let in_use = jobs
        .source
        .cell("alpha")
        .and_then(|cell| cell.in_use())
        .expect("a token");
    assert_eq!(in_use.token.expose(), issued[1].token);
}

#[tokio::test]
async fn a_renewal_that_keeps_failing_is_logged_once() {
    let (captured, _logs) = capture_logs();
    let (pod, target, jobs) = alpha().await;
    target.kube.fail_token_requests_with(Some(403));
    pod.clock.advance(TimeDelta::seconds(120));
    jobs.jobs.renew_all(&jobs.parts()).await;
    pod.clock.advance(TimeDelta::seconds(60));
    jobs.jobs.renew_all(&jobs.parts()).await;
    assert_eq!(
        labels(&target, TOKEN_PATH).len(),
        2,
        "asked again on the next pass"
    );
    // alpha is the only cluster; the needle leaves the quoting of its name to the formatter.
    let line = "cannot renew the token of cluster";
    assert_eq!(captured.text().matches(line).count(), 1, "logged once");
}

#[tokio::test]
async fn two_servers_renewing_one_token_leave_one_valid_renewed_token() {
    let (pod, target, first) = alpha().await;
    let second = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    pod.clock.advance(TimeDelta::seconds(120));
    let (first_parts, second_parts) = (first.parts(), second.parts());
    tokio::join!(
        first.jobs.renew_all(&first_parts),
        second.jobs.renew_all(&second_parts)
    );
    let issued = target.kube.issued_tokens();
    assert!(
        (1..=2).contains(&issued.len()),
        "each server renews at most once"
    );
    let last = renewal_patches(&pod, "alpha")
        .last()
        .cloned()
        .expect("a stored renewal");
    let stored = STANDARD
        .decode(last["data"]["renewed-token"].as_str().expect("base64"))
        .expect("base64");
    let stored = String::from_utf8(stored).expect("text");
    assert!(
        issued.iter().any(|token| token.token == stored),
        "the last write stays"
    );
    for jobs in [&first, &second] {
        jobs.wait_for_registry(|entries| {
            entries.iter().any(|entry| {
                entry
                    .renewed_token
                    .as_ref()
                    .is_some_and(|token| token.expose() == stored)
            })
        })
        .await;
        pod.clock.advance(TimeDelta::minutes(5));
        jobs.jobs.check_all(&jobs.parts()).await;
        let in_use = jobs
            .source
            .cell("alpha")
            .and_then(|cell| cell.in_use())
            .expect("a token in use");
        assert_eq!(
            in_use.token.expose(),
            stored,
            "both servers send the stored token"
        );
    }
    let statuses = status_patches(&pod, "alpha");
    assert_eq!(state(statuses.last().expect("a status")), &json!("ready"));
}
