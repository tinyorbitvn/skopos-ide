//! The status check (decisions 4 and 5 of the F1 brief). Each test runs the pass by hand, with
//! the pod's manual clock.

use chrono::{DateTime, TimeDelta};
use serde_json::{json, Value};
use skopos_core::auth_providers::aws::credentials::{NO_POD_IDENTITY, STEP_POD_IDENTITY};
use skopos_core::auth_providers::aws::eks::EKS_TOKEN_PREFIX;
use skopos_core::auth_providers::azure::STEP_ENTRA;
use skopos_core::auth_providers::gcp::STEP_METADATA;
use skopos_server::clock::rfc3339;
use skopos_server::registry::EntryFiles;

use super::fake_cloud::{
    cloud_files, no_cloud, Call, FakeCloud, AWS_CREDENTIAL, AWS_SECRET_KEY, AWS_SESSION_TOKEN,
    AZURE_CREDENTIAL, ENTRA_TOKEN, GCP_CREDENTIAL, GOOGLE_TOKEN,
};
use super::pod::{capture_logs, status_patches, Jobs, Pod, Target, REVIEWS_PATH};
use crate::support::start_time;

fn start() -> i64 {
    start_time().timestamp()
}

fn time(seconds: i64) -> String {
    rfc3339(DateTime::from_timestamp(seconds, 0).expect("time"))
}

fn annotation<'a>(patch: &'a Value, key: &str) -> &'a Value {
    &patch["metadata"]["annotations"][format!("skopos-ide.app/{key}")]
}

#[tokio::test]
async fn a_ready_cluster_is_written_once() {
    let pod = Pod::start().await;
    let target = Target::start().await;
    let expires = start() + 86_000;
    let token = target.token("original", start() - 400, expires);
    pod.put("alpha", &target.entry(&token));
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    let patches = status_patches(&pod, "alpha");
    assert_eq!(
        patches,
        [json!({
            "metadata": {
                "annotations": {
                    "skopos-ide.app/state": "ready",
                    "skopos-ide.app/message": "",
                    "skopos-ide.app/token-expires": time(expires),
                    "skopos-ide.app/checked-at": time(start()),
                }
            }
        })]
    );
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    assert_eq!(
        status_patches(&pod, "alpha").len(),
        1,
        "nothing changed, nothing written"
    );
    let reviews = target.kube.requests_to(REVIEWS_PATH);
    assert_eq!(reviews.len(), 2);
    for request in reviews {
        assert_eq!(request.token_label.as_deref(), Some("original"));
        assert_eq!(
            request.impersonate_user, None,
            "the server's own credential"
        );
    }
}

#[tokio::test]
async fn a_revoked_token_is_unauthorized_and_written_again() {
    let pod = Pod::start().await;
    let target = Target::start().await;
    let token = target.token("original", start() - 400, start() + 86_000);
    pod.put("alpha", &target.entry(&token));
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    target.kube.revoke_token("original");
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    let patches = status_patches(&pod, "alpha");
    assert_eq!(patches.len(), 2);
    assert_eq!(annotation(&patches[1], "state"), &json!("unauthorized"));
    assert_ne!(annotation(&patches[1], "message"), &json!(""));
    assert_eq!(
        annotation(&patches[1], "checked-at"),
        &json!(time(start() + 300))
    );
}

#[tokio::test]
async fn an_unreachable_cluster_keeps_its_token_expiry() {
    let pod = Pod::start().await;
    let target = Target::start().await;
    let expires = start() + 86_000;
    let token = target.token("original", start() - 400, expires);
    let mut files = target.entry(&token);
    files.config_yaml = files
        .config_yaml
        .map(|config| config.replace(&target.kube.url(), "http://127.0.0.1:1"));
    pod.put("alpha", &files);
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    let patches = status_patches(&pod, "alpha");
    assert_eq!(patches.len(), 1);
    assert_eq!(annotation(&patches[0], "state"), &json!("unreachable"));
    assert_eq!(
        annotation(&patches[0], "token-expires"),
        &json!(time(expires))
    );
    let message = annotation(&patches[0], "message")
        .as_str()
        .expect("a message");
    assert!(!message.is_empty());
}

#[tokio::test]
async fn an_in_cluster_entry_is_ready_without_an_expiry() {
    let pod = Pod::start().await;
    let local = EntryFiles {
        config_yaml: Some(
            "displayName: Local\ncredential:\n  kind: inCluster\ngroups: [{name: team-a}]\n"
                .to_string(),
        ),
        ca_crt: None,
        token: None,
        renewed_token: None,
    };
    pod.put("local", &local);
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    let patches = status_patches(&pod, "local");
    assert_eq!(patches.len(), 1);
    assert_eq!(annotation(&patches[0], "state"), &json!("ready"));
    assert_eq!(annotation(&patches[0], "token-expires"), &Value::Null);
}

#[tokio::test]
async fn a_cloud_entry_is_unreachable_then_failed_with_the_provider_message() {
    let (captured, _logs) = capture_logs();
    let pod = Pod::start().await;
    let cloud = FakeCloud::start().await;
    let kinds = [
        (
            "eks",
            AWS_CREDENTIAL,
            Call::DescribeCluster,
            STEP_POD_IDENTITY,
        ),
        ("aks", AZURE_CREDENTIAL, Call::ListCredential, STEP_ENTRA),
        ("gke", GCP_CREDENTIAL, Call::ClustersGet, STEP_METADATA),
    ];
    for (name, credential, _, _) in kinds {
        pod.put(name, &cloud_files(name, credential));
    }
    let jobs = Jobs::start(&pod, cloud.env(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    for (name, _, lookup, _) in kinds {
        let patches = status_patches(&pod, name);
        assert_eq!(patches.len(), 1, "{name}");
        assert_eq!(
            annotation(&patches[0], "state"),
            &json!("unreachable"),
            "{name}"
        );
        assert_eq!(
            annotation(&patches[0], "token-expires"),
            &Value::Null,
            "{name}"
        );
        assert_eq!(
            cloud.calls(lookup),
            2,
            "{name}: the recheck asked for a fresh endpoint"
        );
    }

    // Past every token's end on the pod's clock, so each provider asks its endpoint again.
    cloud.fail_tokens();
    pod.clock.advance(TimeDelta::hours(2));
    jobs.jobs.check_all(&jobs.parts()).await;
    let mut written = String::new();
    for (name, _, _, step) in kinds {
        let patches = status_patches(&pod, name);
        assert_eq!(patches.len(), 2, "{name}");
        assert_eq!(annotation(&patches[1], "state"), &json!("failed"), "{name}");
        let message = annotation(&patches[1], "message")
            .as_str()
            .expect("a message");
        assert!(message.contains(step), "{name}: {message}");
        for patch in patches {
            written.push_str(&patch.to_string());
        }
    }
    written.push_str(&captured.text());
    // The AWS session token reaches an API server only inside the EKS bearer token.
    for secret in [
        AWS_SECRET_KEY,
        AWS_SESSION_TOKEN,
        ENTRA_TOKEN,
        GOOGLE_TOKEN,
        EKS_TOKEN_PREFIX,
    ] {
        assert!(
            !written.contains(secret),
            "a cloud token reached a patch or the log"
        );
    }
}

#[tokio::test]
async fn a_cloud_entry_that_cannot_connect_is_failed_with_its_error() {
    let pod = Pod::start().await;
    pod.put("eks", &cloud_files("EKS", AWS_CREDENTIAL));
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    let patches = status_patches(&pod, "eks");
    assert_eq!(patches.len(), 1);
    assert_eq!(annotation(&patches[0], "state"), &json!("failed"));
    assert_eq!(annotation(&patches[0], "message"), &json!(NO_POD_IDENTITY));
}

#[tokio::test]
async fn a_removed_entry_drops_its_cell_and_is_not_written() {
    let pod = Pod::start().await;
    let target = Target::start().await;
    let token = target.token("original", start() - 400, start() + 86_000);
    pod.put("alpha", &target.entry(&token));
    let jobs = Jobs::start(&pod, no_cloud(pod.clock.clone())).await;
    jobs.jobs.check_all(&jobs.parts()).await;
    assert!(jobs.source.cell("alpha").is_some());
    pod.remove("alpha");
    jobs.wait_for_registry(|entries| entries.is_empty()).await;
    pod.clock.advance(TimeDelta::minutes(5));
    jobs.jobs.check_all(&jobs.parts()).await;
    assert!(jobs.source.cell("alpha").is_none());
    assert_eq!(
        status_patches(&pod, "alpha").len(),
        1,
        "only the first pass wrote"
    );
}
