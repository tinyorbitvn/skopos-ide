//! The Google Cloud path of the cloud wizard against `skopos-fakecloud` (spec §12.3, phase 3).
//! Every `gcloud` run gets `CLOUDSDK_CONFIG` inside the test's temp dir (`start_core`).
#![cfg(all(unix, feature = "desktop"))]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{staging, start_core, until_finished, wait_until, FakeCloud};
use serde_json::json;
use skopos_core::app_core::AppCore;
use skopos_core::cloud::{
    CloudCluster, CloudProvider, CloudRunEvent, CloudTestHooks, CloudTool, DiscoverRequest,
    GcpConfiguration, GcpProject, ImportItem, PreparedCredential, SignInTarget,
};
use skopos_core::cluster::{ConnectionState, FailureKind};
use skopos_core::error::ErrorCode;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use std::path::Path;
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

/// `gke-web` in `my-proj`, as discovery lists it for `work`.
fn gke_web(context_name: &str) -> CloudCluster {
    CloudCluster {
        provider: CloudProvider::Gcp,
        identity: format!("projects/{PROJECT}/locations/us-central1/clusters/gke-web"),
        name: "gke-web".into(),
        location: "us-central1".into(),
        profile: "work".into(),
        resource_group: None,
        project: Some(PROJECT.into()),
        context_name: context_name.into(),
        already_added: false,
    }
}

fn add_item(prepare_id: &str, context_name: &str) -> Vec<ImportItem> {
    vec![ImportItem {
        prepare_id: prepare_id.to_owned(),
        context_name: context_name.to_owned(),
    }]
}

/// What `gcloud container clusters get-credentials` writes for `server` (facts §8): one
/// context, cluster and user named `gke_<project>_<location>_<name>`, and an exec user running
/// `plugin`, with `extra` lines (args, env) under `exec`.
fn gke_kubeconfig(server: &str, plugin: &str, extra: &str) -> String {
    let name = format!("gke_{PROJECT}_us-central1_gke-web");
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: {name}\n  cluster:\n    server: {server}\n\
         contexts:\n- name: {name}\n  context:\n    cluster: {name}\n    user: {name}\ncurrent-context: {name}\n\
         users:\n- name: {name}\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n\
         \x20     command: '{plugin}'\n      installHint: Install gke-gcloud-auth-plugin for use with kubectl\n\
         \x20     provideClusterInfo: true\n{extra}"
    )
}

/// The configuration is signed in as `ACCOUNT`; get-credentials writes the plugin's user;
/// the fake plugin runs the fake gcloud, which answers only for the pinned account.
fn import_rules(server: &str, plugin: &Path, extra: &str) -> serde_json::Value {
    let plugin = plugin.to_str().unwrap();
    json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "list"],
          "stdout": json!([{ "account": ACCOUNT, "status": "ACTIVE" }]).to_string() },
        { "tool": "gcloud", "args": ["container", "clusters", "get-credentials"],
          "kubeconfig": gke_kubeconfig(server, plugin, extra) },
        { "tool": "gcloud",
          "args": ["config", "config-helper", "--format=json", format!("--account={ACCOUNT}")],
          "stdout": "{\"credential\":{\"access_token\":\"fake-token\",\"token_expiry\":\"2099-01-01T00:00:00Z\"}}" },
        { "tool": "gke-gcloud-auth-plugin", "builtin": "gkePlugin" }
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

#[tokio::test]
async fn a_gke_cluster_is_pinned_added_and_connects_through_the_plugin() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let core = start_core(&root, &fake).await;
    let plugin = fake.path("gke-gcloud-auth-plugin");
    fake.script(import_rules(&kube.url(), &plugin, ""));

    let prepared = core
        .cloud_import_prepare("main".into(), vec![gke_web("work/gke-web")])
        .await
        .unwrap();
    assert_eq!(prepared[0].failure, None, "{prepared:?}");
    assert_eq!(prepared[0].context_name, "work/gke-web");
    let Some(PreparedCredential::Exec { program, args, env }) = &prepared[0].credential else {
        panic!("{prepared:?}");
    };
    assert_eq!(program, plugin.to_str().unwrap());
    assert_eq!(args, &vec![format!("--account={ACCOUNT}")]);
    let env: Vec<(&str, &str)> = env
        .iter()
        .map(|var| (var.name.as_str(), var.value.as_str()))
        .collect();
    assert_eq!(
        env,
        [
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
            ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true")
        ]
    );
    let get = &fake.calls_to("gcloud", &["container", "clusters", "get-credentials"])[0];
    assert_eq!(
        get["args"],
        json!([
            "container",
            "clusters",
            "get-credentials",
            "gke-web",
            "--location",
            "us-central1",
            "--project",
            PROJECT
        ])
    );
    assert_eq!(get["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(get["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
    assert_eq!(get["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    assert!(Path::new(get["env"]["KUBECONFIG"].as_str().unwrap()).starts_with(staging(&root)));
    // The account came from the configuration's own sign-in.
    let listed = &fake.calls_to("gcloud", &["auth", "list"])[0];
    assert_eq!(listed["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");

    let outcomes = core
        .cloud_import_add(
            "main".into(),
            add_item(&prepared[0].prepare_id, "work/gke-web"),
        )
        .await
        .unwrap();
    assert_eq!(outcomes[0].message, None);
    let id = outcomes[0].cluster_id.clone().unwrap();
    wait_until("the added cluster", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && entry.exec_allowed)
    })
    .await;
    core.cluster_connect(&id).await.unwrap();
    wait_until("the connection", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && matches!(entry.state, ConnectionState::Connected { .. }))
    })
    .await;

    // Spec §12.3: the plugin ran with the pinned args and env, and gcloud got the
    // configuration and the account (plan deviation 49).
    let runs = fake.calls_to("gke-gcloud-auth-plugin", &[]);
    assert!(!runs.is_empty());
    assert_eq!(runs[0]["args"], json!([format!("--account={ACCOUNT}")]));
    assert_eq!(runs[0]["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(
        runs[0]["env"]["GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION"],
        "true"
    );
    let helper = &fake.calls_to("gcloud", &["config", "config-helper"])[0];
    assert_eq!(
        helper["args"],
        json!([
            "config",
            "config-helper",
            "--format=json",
            format!("--account={ACCOUNT}")
        ])
    );
    assert_eq!(helper["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");

    // Listing again marks it (plan deviation 48).
    let listed = json!([{ "name": "gke-web", "location": "us-central1" }]);
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["container", "clusters", "list"], "stdout": listed.to_string() }
    ]));
    let found = core
        .cloud_discover(DiscoverRequest::Gcp {
            configuration: "work".into(),
            projects: vec![PROJECT.into()],
        })
        .await
        .unwrap();
    assert!(found.clusters[0].already_added);
}

#[tokio::test]
async fn a_cluster_without_an_account_to_pin_fails_its_row() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let core = start_core(&root, &fake).await;
    let plugin = fake.path("gke-gcloud-auth-plugin");
    let prepare = || core.cloud_import_prepare("main".into(), vec![gke_web("work/gke-web")]);

    // No active account: the row fails and get-credentials never runs.
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "list"], "stdout": "[]" }
    ]));
    let prepared = prepare().await.unwrap();
    assert_eq!(prepared[0].credential, None);
    assert_eq!(
        prepared[0].failure.as_deref(),
        Some("gcloud auth list shows no active account for the configuration work. Go back to Sign in.")
    );
    assert!(fake.calls_to("gcloud", &["container"]).is_empty());

    // An account the rule refuses (plan deviation 36).
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "list"],
          "stdout": json!([{ "account": "-x", "status": "ACTIVE" }]).to_string() }
    ]));
    let prepared = prepare().await.unwrap();
    assert!(prepared[0]
        .failure
        .as_deref()
        .is_some_and(|message| message.contains("is not an account gcloud can sign in as")));
    assert!(fake.calls_to("gcloud", &["container"]).is_empty());

    // Application default credentials (plan deviation 50).
    fake.script(import_rules(
        "https://127.0.0.1:9",
        &plugin,
        "      args: ['--use_application_default_credentials']\n",
    ));
    let prepared = prepare().await.unwrap();
    assert_eq!(
        prepared[0].failure.as_deref(),
        Some(
            "gcloud wrote a credential that uses application default credentials \
             (container/use_application_default_credentials), which the wizard cannot pin to \
             an account."
        )
    );

    // An `--account` gcloud wrote is never replaced (plan deviation 37).
    fake.script(import_rules(
        "https://127.0.0.1:9",
        &plugin,
        "      args: ['--account=other@example.com']\n",
    ));
    let prepared = prepare().await.unwrap();
    assert_eq!(
        prepared[0].failure.as_deref(),
        Some("The CLI wrote an unexpected credential command.")
    );

    // Impersonation stays, with the pin after it.
    fake.script(import_rules(
        "https://127.0.0.1:9",
        &plugin,
        "      args: ['--impersonate_service_account=sa@my-proj.iam.gserviceaccount.com']\n",
    ));
    let prepared = prepare().await.unwrap();
    let Some(PreparedCredential::Exec { args, .. }) = &prepared[0].credential else {
        panic!("{prepared:?}");
    };
    assert_eq!(
        args[..],
        [
            "--impersonate_service_account=sa@my-proj.iam.gserviceaccount.com".to_owned(),
            format!("--account={ACCOUNT}")
        ]
    );

    // gcloud's own failure is the row's message.
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": ["auth", "list"],
          "stdout": json!([{ "account": ACCOUNT, "status": "ACTIVE" }]).to_string() },
        { "tool": "gcloud", "args": ["container", "clusters", "get-credentials"],
          "stderr": "ERROR: (gcloud.container.clusters.get-credentials) ResponseError: code=404, message=Not found: projects/my-proj/locations/us-central1/clusters/gke-web.\n",
          "exit": 1 }
    ]));
    let prepared = prepare().await.unwrap();
    assert!(prepared[0]
        .failure
        .as_deref()
        .is_some_and(|message| message.contains("code=404")));
}

#[tokio::test]
async fn prepare_refuses_gke_values_the_rules_refuse() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let core = start_core(&root, &fake).await;
    let plugin = fake.path("gke-gcloud-auth-plugin");
    fake.script(import_rules("https://127.0.0.1:9", &plugin, ""));
    let mut cases = Vec::new();
    let mut bad_name = gke_web("work/x");
    bad_name.name = "Web".into();
    cases.push(bad_name);
    let mut bad_location = gke_web("work/x");
    bad_location.location = "--zone=x".into();
    cases.push(bad_location);
    let mut no_project = gke_web("work/x");
    no_project.project = None;
    cases.push(no_project);
    let mut bad_project = gke_web("work/x");
    bad_project.project = Some("--project=x".into());
    cases.push(bad_project);
    let mut bad_configuration = gke_web("work/x");
    bad_configuration.profile = "Work".into();
    cases.push(bad_configuration);
    let mut elsewhere = gke_web("work/x");
    elsewhere.project = Some("other-proj".into());
    cases.push(elsewhere);
    cases.push(gke_web("work x"));
    for cluster in cases {
        let refused = core
            .cloud_import_prepare("main".into(), vec![cluster.clone()])
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{cluster:?}");
    }
    assert!(fake.calls().is_empty());

    // A configuration gcloud does not list: nothing runs in it.
    let mut gone = gke_web("gone/gke-web");
    gone.profile = "gone".into();
    let error = core
        .cloud_import_prepare("main".into(), vec![gone])
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(fake.calls_to("gcloud", &["auth"]).is_empty());
    assert!(fake.calls_to("gcloud", &["container"]).is_empty());

    // Without the plugin nothing runs (plan deviation 54).
    let gcloud_only = FakeCloud::new(&["gcloud"]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(gcloud_only.search_path()),
        gcloud_config_dir: Some(root.path().join("home").join(".config").join("gcloud")),
        ..CloudTestHooks::default()
    });
    let missing = core
        .cloud_import_prepare("main".into(), vec![gke_web("work/gke-web")])
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::ToolMissing);
    assert!(gcloud_only.calls().is_empty());
}

/// One GKE user, pinned as the wizard pins it.
fn pinned_kubeconfig(server: &str, plugin: &Path) -> String {
    let plugin = plugin.to_str().unwrap();
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- {{ name: k, cluster: {{ server: \"{server}\" }} }}\nusers:\n\
         - name: u\n  user: {{ exec: {{ apiVersion: client.authentication.k8s.io/v1beta1, command: \"{plugin}\", \
         args: [\"--account={ACCOUNT}\"], provideClusterInfo: true, \
         env: [{{ name: CLOUDSDK_ACTIVE_CONFIG_NAME, value: work }}, \
         {{ name: GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION, value: \"true\" }}] }} }}\n\
         contexts:\n- {{ name: work/gke-web, context: {{ cluster: k, user: u }} }}\ncurrent-context: work/gke-web\n"
    )
}

/// A core whose one cluster runs the pinned plugin, allowed, and now needs a sign-in. `rules`
/// must make the plugin fail.
async fn waiting_for_sign_in(
    root: &TempDir,
    fake: &FakeCloud,
    server: &str,
    rules: serde_json::Value,
) -> (AppCore, String) {
    let kube_dir = root.path().join("home").join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    let plugin = fake.path("gke-gcloud-auth-plugin");
    std::fs::write(kube_dir.join("config"), pinned_kubeconfig(server, &plugin)).unwrap();
    fake.script(rules);
    let core = start_core(root, fake).await;
    wait_until("one cluster", || async { core.catalog_list().len() == 1 }).await;
    let id = core.catalog_list()[0].id.clone();
    core.cluster_connect(&id).await.unwrap();
    let request = core.cluster_exec_request(&id).unwrap();
    core.cluster_exec_allow(&id, request.request_id).unwrap();
    core.cluster_connect(&id).await.unwrap();
    wait_until("sign-in required", || async {
        matches!(
            core.catalog_list()[0].state,
            ConnectionState::Failed {
                kind: FailureKind::SignInRequired,
                ..
            }
        )
    })
    .await;
    (core, id)
}

#[tokio::test]
async fn sign_in_again_for_a_gke_cluster_names_its_account_and_reconnects() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let marker = root.path().join("gcloud-signed-in").display().to_string();
    // Until `gcloud auth login` runs, gcloud refuses the pinned account (facts §5).
    let rules = json!([
        configurations_rule(),
        { "tool": "gke-gcloud-auth-plugin", "builtin": "gkePlugin" },
        { "tool": "gcloud",
          "args": ["config", "config-helper", "--format=json", format!("--account={ACCOUNT}")],
          "ifFile": marker,
          "stdout": "{\"credential\":{\"access_token\":\"fake-token\",\"token_expiry\":\"2099-01-01T00:00:00Z\"}}" },
        { "tool": "gcloud", "args": ["config", "config-helper"],
          "stderr": format!("ERROR: (gcloud.config.config-helper) Your current active account [{ACCOUNT}] does not have any valid credentials\n"),
          "exit": 1 },
        { "tool": "gcloud", "args": ["auth", "login"],
          "writeFiles": [{ "path": marker, "content": "1" }] }
    ]);
    let (core, id) = waiting_for_sign_in(&root, &fake, &kube.url(), rules).await;

    let target = core
        .cluster_cloud_sign_in_target(id.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.tool, CloudTool::Gcloud);
    assert_eq!(
        target.display,
        format!("gcloud auth login --force {ACCOUNT}")
    );
    assert_eq!(target.account.as_deref(), Some(ACCOUNT));
    assert!(target.tool_found);

    let (tx, mut rx) = mpsc::channel(64);
    core.cluster_cloud_sign_in(id.clone(), "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: true,
            message: None
        })
    );
    // `gcloud auth login --force <account>` in the entry's configuration (plan deviation 38),
    // with prompts on (plan deviation 41), after the configuration was found (plan deviation
    // 39).
    let login = &fake.calls_to("gcloud", &["auth", "login"])[0];
    assert_eq!(login["args"], json!(["auth", "login", "--force", ACCOUNT]));
    assert_eq!(login["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(login["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));
    assert!(login["env"].get("CLOUDSDK_CORE_DISABLE_PROMPTS").is_none());
    let listed = fake.calls_to("gcloud", &["config", "configurations", "list"]);
    assert!(!listed.is_empty());
    wait_until("the reconnect", || async {
        matches!(
            core.catalog_list()[0].state,
            ConnectionState::Connected { .. }
        )
    })
    .await;
}

#[tokio::test]
async fn sign_in_again_as_another_account_fails_with_gclouds_message() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    // `ExtractAndValidateAccount`'s `WrongAccountError` (plan deviation 38; read from source,
    // `command_lib/auth/auth_util.py:451-464`), as gcloud prints it.
    let wrong = format!(
        "ERROR: (gcloud.auth.login) You attempted to log in as account [{ACCOUNT}] but the \
         received credentials were for account [ops@example.com].\n\nPlease check that your \
         browser is logged in as account [{ACCOUNT}] and that you are using the correct browser \
         profile.\n"
    );
    let rules = json!([
        configurations_rule(),
        { "tool": "gke-gcloud-auth-plugin", "builtin": "gkePlugin" },
        { "tool": "gcloud", "args": ["config", "config-helper"],
          "stderr": format!("ERROR: (gcloud.config.config-helper) Your current active account [{ACCOUNT}] does not have any valid credentials\n"),
          "exit": 1 },
        { "tool": "gcloud", "args": ["auth", "login"], "stderr": wrong, "exit": 1 }
    ]);
    let (core, id) = waiting_for_sign_in(&root, &fake, &kube.url(), rules).await;
    let (tx, mut rx) = mpsc::channel(64);
    core.cluster_cloud_sign_in(id, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    match events.last() {
        Some(CloudRunEvent::Finished {
            ok: false,
            message: Some(message),
        }) => assert!(
            message.contains(&format!(
                "You attempted to log in as account [{ACCOUNT}] but the received credentials \
                 were for account [ops@example.com]."
            )),
            "{message}"
        ),
        other => panic!("unexpected end: {other:?}"),
    }
    // A failed sign-in never reconnects: the panel keeps Sign in again.
    assert!(matches!(
        core.catalog_list()[0].state,
        ConnectionState::Failed {
            kind: FailureKind::SignInRequired,
            ..
        }
    ));
}

#[tokio::test]
async fn sign_in_again_refuses_a_configuration_that_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let only_default = json!([{ "is_active": true, "name": "default", "properties": {} }]);
    let rules = json!([
        { "tool": "gcloud", "args": ["config", "configurations", "list"],
          "stdout": only_default.to_string() },
        { "tool": "gke-gcloud-auth-plugin", "builtin": "gkePlugin" },
        { "tool": "gcloud", "args": ["config", "config-helper"],
          "stderr": "ERROR: (gcloud.config.config-helper) You do not currently have an active account selected.\n",
          "exit": 1 }
    ]);
    let (core, id) = waiting_for_sign_in(&root, &fake, &kube.url(), rules).await;
    let (tx, _rx) = mpsc::channel(64);
    let error = core
        .cluster_cloud_sign_in(id, "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.message,
        "gcloud has no configuration named work. Pick another one, or create it again."
    );
    assert!(fake.calls_to("gcloud", &["auth", "login"]).is_empty());
}
const INSTALL: [&str; 4] = ["components", "install", "gke-gcloud-auth-plugin", "--quiet"];

#[tokio::test]
async fn the_install_runs_gcloud_components_install_and_finds_the_plugin() {
    let root = tempfile::tempdir().unwrap();
    // The plugin is already beside gcloud: the run ends well and the check finds it.
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "gcloud", "args": INSTALL,
          "stderr": "Your current Google Cloud CLI version is: 589.0.0\nInstalling components from version: 589.0.0\n" }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: true,
            message: None
        })
    );
    assert!(events.iter().any(|event| matches!(
        event,
        CloudRunEvent::Line { text } if text == "Installing components from version: 589.0.0"
    )));
    let install = &fake.calls_to("gcloud", &["components", "install"])[0];
    assert_eq!(install["args"], json!(INSTALL));
    assert_eq!(install["env"]["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
    assert_eq!(install["env"]["CLOUDSDK_CONFIG"], gcloud_dir(&root));

    // Nothing else can be installed from the app.
    let (tx, _rx) = mpsc::channel(64);
    let error = core
        .cloud_install_plugin(CloudTool::Kubelogin, "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "Only gke-gcloud-auth-plugin can be installed from the app."
    );
}

#[tokio::test]
async fn an_install_that_leaves_no_plugin_on_path_says_so() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([{ "tool": "gcloud", "args": INSTALL, "stdout": "done\n" }]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    // gcloud is a link to the fake in the build folder, which holds no plugin.
    let build = std::path::Path::new(cloud_support::FAKE_CLOUD)
        .parent()
        .unwrap();
    assert!(
        !build.join("gke-gcloud-auth-plugin").exists(),
        "the build folder must hold no plugin"
    );
    match events.last() {
        Some(CloudRunEvent::Finished {
            ok: false,
            message: Some(message),
        }) => {
            assert!(
                message.starts_with(
                    "gcloud components install finished, but gke-gcloud-auth-plugin is not on \
                     PATH or in "
                ),
                "{message}"
            );
            assert!(message.ends_with("If you just installed it, restart SkoposIDE."));
        }
        other => panic!("unexpected end: {other:?}"),
    }
    // gcloud succeeded, so no help line follows the PATH message (plan deviation 44).
    assert!(!events
        .iter()
        .any(|event| matches!(event, CloudRunEvent::InstallFailed { .. })));
}

#[tokio::test]
async fn a_disabled_component_manager_passes_its_message_on() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    // update_manager.py's message for an apt install (facts §11).
    fake.script(json!([
        { "tool": "gcloud", "args": INSTALL, "exit": 1,
          "stderr": "ERROR: (gcloud.components.install) \nYou cannot perform this action because the Google Cloud CLI component manager \nis disabled for this installation. You can run the following command \nto achieve the same result for this installation: \n\nsudo apt-get install google-cloud-cli-gke-gcloud-auth-plugin\n\n" }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    match events.last() {
        Some(CloudRunEvent::Finished {
            ok: false,
            message: Some(message),
        }) => assert!(
            message.contains("sudo apt-get install google-cloud-cli-gke-gcloud-auth-plugin"),
            "{message}"
        ),
        other => panic!("unexpected end: {other:?}"),
    }
    // The window shows the package commands (plan deviation 44).
    assert_eq!(
        events[events.len() - 2],
        CloudRunEvent::InstallFailed { packaged: true }
    );
}

#[tokio::test]
async fn a_bundled_python_refusal_passes_its_message_on() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    // Windows, bundled Python, no prompt: RestartIfUsingBundledPython
    // (update_manager.py:1841-1869, read from source) logs this and exits 1.
    fake.script(json!([
        { "tool": "gcloud", "args": INSTALL, "exit": 1,
          "stderr": "ERROR: Cannot use bundled Python installation to update Google Cloud CLI in\nnon-interactive mode. Please run again in interactive mode.\n\n\n\nIf you really want to run in non-interactive mode, please run the\nfollowing command before re-running this one:\n\n\n\n  FOR /F \"delims=\" %i in ( '\"\"C:\\sdk\\bin\\gcloud.cmd\"\" components copy-bundled-python'\n  ) DO (\n    SET CLOUDSDK_PYTHON=%i\n  )\n\n(Substitute `%%i` for `%i` if in a .bat script.)\n" }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    match events.last() {
        Some(CloudRunEvent::Finished {
            ok: false,
            message: Some(message),
        }) => assert!(
            message.contains("components copy-bundled-python"),
            "{message}"
        ),
        other => panic!("unexpected end: {other:?}"),
    }
    // Not a package manager's gcloud: the window offers the terminal command instead.
    assert_eq!(
        events[events.len() - 2],
        CloudRunEvent::InstallFailed { packaged: false }
    );
}

#[tokio::test]
async fn an_install_blocks_a_sign_in_and_can_be_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["gcloud"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        configurations_rule(),
        { "tool": "gcloud", "args": INSTALL, "sleepMs": 10000, "stdout": "done\n" }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    let run_id = core
        .cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let busy = core
        .cloud_sign_in(work(), "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(busy.code, ErrorCode::Conflict);
    assert_eq!(
        busy.message,
        "An install is already running in this window."
    );
    let (tx, _rx) = mpsc::channel(64);
    let again = core
        .cloud_install_plugin(CloudTool::GkeGcloudAuthPlugin, "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(
        again.message,
        "An install is already running in this window."
    );

    core.cloud_run_cancel(&run_id);
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some("The install was cancelled.".into())
        })
    );
    // A cancel is not gcloud failing: no help line (plan deviation 44).
    assert!(!events
        .iter()
        .any(|event| matches!(event, CloudRunEvent::InstallFailed { .. })));
    assert!(fake.calls_to("gcloud", &["auth", "login"]).is_empty());
}
