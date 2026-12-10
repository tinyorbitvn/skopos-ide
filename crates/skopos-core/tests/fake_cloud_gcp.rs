//! The Google Cloud path of the cloud wizard against `skopos-fakecloud` (spec §12.3, phase 3).
//! Every `gcloud` run gets `CLOUDSDK_CONFIG` inside the test's temp dir (`start_core`).
#![cfg(unix)]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{start_core, until_finished, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{
    CloudProvider, CloudRunEvent, DiscoverRequest, GcpConfiguration, GcpProject, SignInTarget,
};
use skopos_core::error::ErrorCode;
use tempfile::TempDir;
use tokio::sync::mpsc;

const ACCOUNT: &str = "dev@example.com";
const PROJECT: &str = "my-proj";

fn gcloud_dir(root: &TempDir) -> String {
    root.path()
        .join("home")
        .join(".config")
        .join("gcloud")
        .display()
        .to_string()
}

fn work() -> SignInTarget {
    SignInTarget::Gcp {
        configuration: "work".into(),
    }
}

/// `gcloud config configurations list` with `default` (active) and `work`, cut to the `core`
/// section (facts §2).
fn configurations_rule() -> serde_json::Value {
    let listed = json!([
        { "is_active": true, "name": "default",
          "properties": { "core": { "account": null, "project": null } } },
        { "is_active": false, "name": "work",
          "properties": { "core": { "account": ACCOUNT, "project": PROJECT } } }
    ]);
    json!({ "tool": "gcloud", "args": ["config", "configurations", "list"],
            "stdout": listed.to_string() })
}

/// `gcloud auth login` leaves `marker`; `gcloud auth list` then marks the account active.
fn sign_in_rules(marker: &std::path::Path) -> serde_json::Value {
    let marker = marker.display().to_string();
    json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "login"],
          "stderr": "You are now logged in as [dev@example.com].\n",
          "writeFiles": [{ "path": marker, "content": "1" }] },
        { "tool": "gcloud", "args": ["auth", "list"], "ifFile": marker,
          "stdout": json!([{ "account": ACCOUNT, "status": "ACTIVE" }]).to_string() },
        { "tool": "gcloud", "args": ["auth", "list"], "stdout": "[]" }
    ])
}

#[tokio::test]
async fn the_tools_report_their_versions_with_prompts_off() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "gcloud", "args": ["version", "--format=json"],
          "stdout": "{\"Google Cloud SDK\": \"589.0.0\", \"bq\": \"2.1.40\", \"core\": \"2026.10.09\"}\n" },
        { "tool": "gke-gcloud-auth-plugin", "args": ["--version"], "stdout": "Kubernetes v0.5.10\n" }
    ]));
    let tools = core.cloud_tools(CloudProvider::Gcp).await;
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].binary, "gcloud");
    assert_eq!(tools[0].version.as_deref(), Some("589.0.0"));
    assert_eq!(tools[0].problem, None);
    assert_eq!(tools[1].binary, "gke-gcloud-auth-plugin");
    assert_eq!(tools[1].version.as_deref(), Some("v0.5.10"));
    assert_eq!(tools[1].problem, None);
    let probe = &fake.calls_to("gcloud", &["version"])[0];
    assert_eq!(probe["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    assert_eq!(probe["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
}

#[tokio::test]
async fn configurations_are_listed_and_created_without_activating() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["config", "configurations", "create", "work"],
          "stderr": "ERROR: (gcloud.config.configurations.create) Cannot create configuration [work], it already exists.\n",
          "exit": 1 },
        { "tool": "gcloud", "args": ["config", "configurations", "create"],
          "stderr": "Created [{{arg:create}}].\n" }
    ]));
    let listed = core.cloud_gcp_configurations().await.unwrap();
    assert_eq!(
        listed,
        vec![
            GcpConfiguration {
                name: "default".into(),
                is_active: true,
                account: None,
                project: None,
            },
            GcpConfiguration {
                name: "work".into(),
                is_active: false,
                account: Some(ACCOUNT.into()),
                project: Some(PROJECT.into()),
            },
        ]
    );
    let call = &fake.calls_to("gcloud", &["config", "configurations", "list"])[0];
    assert_eq!(
        call["args"],
        json!(["config", "configurations", "list", "--format=json"])
    );
    assert_eq!(call["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    assert_eq!(call["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");

    let after = core
        .cloud_gcp_configuration_create("staging".into())
        .await
        .unwrap();
    assert_eq!(after.len(), 2, "the fake's list does not change");
    let create = &fake.calls_to("gcloud", &["config", "configurations", "create"])[0];
    assert_eq!(
        create["args"],
        json!([
            "config",
            "configurations",
            "create",
            "staging",
            "--no-activate"
        ])
    );
    assert_eq!(create["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    let exists = core
        .cloud_gcp_configuration_create("work".into())
        .await
        .unwrap_err();
    assert!(
        exists.message.contains("it already exists"),
        "{}",
        exists.message
    );
    // A name gcloud's rule refuses never reaches gcloud (plan deviation 53).
    let before = fake.calls().len();
    for bad in ["Prod", "--activate", "a_b"] {
        let error = core
            .cloud_gcp_configuration_create(bad.into())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
    }
    assert_eq!(fake.calls().len(), before);
    // Nothing activates a configuration or sets a property (plan deviation 40).
    assert!(fake
        .calls_to("gcloud", &["config", "configurations", "activate"])
        .is_empty());
    assert!(fake.calls_to("gcloud", &["config", "set"]).is_empty());
}

#[tokio::test]
async fn gcloud_auth_login_signs_in_the_configuration() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    let marker = root.path().join("gcloud-signed-in");
    fake.script(sign_in_rules(&marker));

    let status = core.cloud_sign_in_status(work()).await.unwrap();
    assert!(!status.signed_in);
    assert_eq!(status.account, None);

    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(work(), "main".into(), tx).await.unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: true,
            message: None
        })
    );
    let login = &fake.calls_to("gcloud", &["auth", "login"])[0];
    assert_eq!(login["args"], json!(["auth", "login"]));
    assert_eq!(login["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(login["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    // The sign-in is the one run that may ask (plan deviation 41).
    assert!(login["env"].get("CLOUDSDK_CORE_DISABLE_PROMPTS").is_none());

    let status = core.cloud_sign_in_status(work()).await.unwrap();
    assert!(status.signed_in);
    assert_eq!(status.account.as_deref(), Some(ACCOUNT));
    assert_eq!(status.expires_at, None);
    for call in fake.calls_to("gcloud", &["auth", "list"]) {
        assert_eq!(call["args"], json!(["auth", "list", "--format=json"]));
        assert_eq!(call["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
        assert_eq!(call["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
        assert_eq!(call["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    }
}

#[tokio::test]
async fn a_sign_in_that_leaves_no_active_account_fails_and_a_missing_configuration_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "login"], "stderr": "done\n" },
        { "tool": "gcloud", "args": ["auth", "list"], "stdout": "[]" }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(work(), "main".into(), tx).await.unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some(
                "gcloud auth login finished, but gcloud auth list shows no active account for \
                 the configuration work."
                    .into()
            )
        })
    );

    // A configuration gcloud does not list is refused before anything runs in it (plan
    // deviation 39).
    let before = fake.calls_to("gcloud", &["auth"]).len();
    let gone = SignInTarget::Gcp {
        configuration: "gone".into(),
    };
    let error = core.cloud_sign_in_status(gone.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.message,
        "gcloud has no configuration named gone. Pick another one, or create it again."
    );
    let (tx, _rx) = mpsc::channel(64);
    let error = core
        .cloud_sign_in(gone, "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(fake.calls_to("gcloud", &["auth"]).len(), before);
    // A name the rule refuses never reaches gcloud.
    let calls = fake.calls().len();
    let bad = SignInTarget::Gcp {
        configuration: "--account=x".into(),
    };
    let error = core.cloud_sign_in_status(bad).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(fake.calls().len(), calls);
}

#[tokio::test]
async fn a_sign_in_without_a_browser_fails_with_gcloud_s_message() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    // What gcloud 589 printed with no display and stdin closed (facts §10).
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "login"],
          "stdout": "Once finished, enter the verification code provided in your browser: ",
          "stderr": "Go to the following link in your browser, and complete the sign-in prompts:\n\n    https://accounts.google.com/o/oauth2/auth?response_type=code\n\nERROR: gcloud crashed (EOFError): EOF when reading a line\n",
          "exit": 1 }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(work(), "main".into(), tx).await.unwrap();
    let events = until_finished(&mut rx).await;
    match events.last() {
        Some(CloudRunEvent::Finished {
            ok: false,
            message: Some(message),
        }) => assert!(message.contains("EOFError"), "{message}"),
        other => panic!("unexpected end: {other:?}"),
    }
    // Nothing checks the status after a failed run.
    assert!(fake.calls_to("gcloud", &["auth", "list"]).is_empty());
}

#[tokio::test]
async fn projects_and_gke_discovery_run_in_the_configuration() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    let projects = json!([
        { "projectId": PROJECT, "name": "My project", "lifecycleState": "ACTIVE" },
        { "projectId": "denied-proj", "name": "Denied", "lifecycleState": "ACTIVE" }
    ]);
    let clusters = json!([
        { "name": "gke-web", "location": "us-central1", "zone": "us-central1",
          "status": "RUNNING" },
        { "name": "Bad Name", "location": "us-central1" }
    ]);
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["projects", "list"], "stdout": projects.to_string() },
        { "tool": "gcloud", "args": ["container", "clusters", "list", "--project", PROJECT],
          "stdout": clusters.to_string() },
        { "tool": "gcloud", "args": ["container", "clusters", "list", "--project", "denied-proj"],
          "stderr": "ERROR: (gcloud.container.clusters.list) ResponseError: code=403, message=Kubernetes Engine API has not been used in project denied-proj before or it is disabled.\n",
          "exit": 1 }
    ]));
    let found = core.cloud_gcp_projects("work".into()).await.unwrap();
    assert_eq!(
        found,
        vec![
            GcpProject {
                id: "denied-proj".into(),
                name: "Denied".into()
            },
            GcpProject {
                id: PROJECT.into(),
                name: "My project".into()
            },
        ]
    );
    let call = &fake.calls_to("gcloud", &["projects", "list"])[0];
    assert_eq!(call["args"], json!(["projects", "list", "--format=json"]));
    assert_eq!(call["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(call["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");

    let discovery = core
        .cloud_discover(DiscoverRequest::Gcp {
            configuration: "work".into(),
            projects: vec![PROJECT.into(), "denied-proj".into(), PROJECT.into()],
        })
        .await
        .unwrap();
    assert_eq!(discovery.clusters.len(), 1);
    let web = &discovery.clusters[0];
    assert_eq!(
        web.identity,
        format!("projects/{PROJECT}/locations/us-central1/clusters/gke-web")
    );
    assert_eq!(web.context_name, "work/gke-web");
    assert_eq!(web.profile, "work");
    assert_eq!(web.project.as_deref(), Some(PROJECT));
    assert!(!web.already_added);
    assert_eq!(discovery.failures.len(), 2);
    assert_eq!(discovery.failures[0].location, "denied-proj");
    assert!(discovery.failures[0]
        .message
        .contains("Kubernetes Engine API has not been used"));
    assert_eq!(discovery.failures[1].location, PROJECT);
    assert_eq!(
        discovery.failures[1].message,
        "The CLI listed a cluster whose name is not valid: Bad Name"
    );
    // One listing per project, once each, in the configuration, with no location.
    let lists = fake.calls_to("gcloud", &["container", "clusters", "list"]);
    assert_eq!(lists.len(), 2);
    assert_eq!(
        lists[0]["args"],
        json!([
            "container",
            "clusters",
            "list",
            "--project",
            PROJECT,
            "--format=json"
        ])
    );
    for call in &lists {
        assert_eq!(call["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
        assert_eq!(call["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
    }
}

#[tokio::test]
async fn discovery_refuses_values_the_rules_refuse() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([configurations_rule()]));
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("work", vec![]),
        ("work", vec!["p".to_owned(); 41]),
        ("work", vec!["--impersonate-service-account=x".to_owned()]),
        ("work", vec!["My-Project".to_owned()]),
        ("Work", vec![PROJECT.to_owned()]),
        ("--configuration=x", vec![PROJECT.to_owned()]),
    ];
    for (configuration, projects) in cases {
        let error = core
            .cloud_discover(DiscoverRequest::Gcp {
                configuration: configuration.into(),
                projects: projects.clone(),
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "{configuration} {projects:?}"
        );
    }
    assert!(fake.calls().is_empty());
    // A configuration gcloud does not list: one list, then nothing runs in it.
    let error = core
        .cloud_discover(DiscoverRequest::Gcp {
            configuration: "gone".into(),
            projects: vec![PROJECT.into()],
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let error = core.cloud_gcp_projects("gone".into()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(fake.calls_to("gcloud", &["container"]).is_empty());
    assert!(fake.calls_to("gcloud", &["projects"]).is_empty());
}
