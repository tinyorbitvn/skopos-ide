//! The Azure path of the cloud wizard against `skopos-fakecloud` (spec §12.3, phase 2). Every
//! `az` run gets `AZURE_CONFIG_DIR` inside the test's temp dir (`start_core`).
#![cfg(unix)]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{start_core, until_finished, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{
    AzureSubscriptionRef, CloudProvider, CloudRunEvent, CloudTestHooks, DiscoverRequest,
    SignInTarget,
};
use skopos_core::error::ErrorCode;
use tokio::sync::mpsc;

const SUBSCRIPTION: &str = "0b1f6471-1bf0-4dda-aec3-111122223333";
const ACCOUNT: &str = "dev@example.com";
const DEV: &str = "aaaaaaaa-0000-0000-0000-000000000002";
const TENANT: &str = "00000000-0000-0000-0000-0000000000cc";

/// An AKS resource id, as the ARM examples spell it.
fn aks_id(subscription: &str, group: &str, name: &str) -> String {
    format!(
        "/subscriptions/{subscription}/resourceGroups/{group}/providers/Microsoft.ContainerService/managedClusters/{name}"
    )
}

/// The `AZURE_CONFIG_DIR` every `az` run of `start_core`'s core gets.
fn azure_dir(root: &tempfile::TempDir) -> String {
    root.path()
        .join("home")
        .join(".azure")
        .to_str()
        .unwrap()
        .to_owned()
}

/// `az account show` answers once `az login` wrote `marker`, like a CLI that signed in.
fn sign_in_rules(marker: &std::path::Path) -> serde_json::Value {
    json!([
        { "tool": "az", "args": ["account", "show"], "ifFile": marker,
          "stdout": json!({ "id": SUBSCRIPTION, "user": { "name": ACCOUNT, "type": "user" } }).to_string() },
        { "tool": "az", "args": ["account", "show"],
          "stderr": "Please run 'az login' to setup account.\n", "exit": 1 },
        { "tool": "az", "args": ["login"], "stdout": "Signed in to the fake tenant.\n",
          "writeFiles": [{ "path": marker, "content": "" }] }
    ])
}

#[tokio::test]
async fn azure_tools_show_their_versions_and_az_gets_the_config_dir() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "az", "args": ["version", "--output", "json"],
          "stdout": "{\n  \"azure-cli\": \"2.80.0\",\n  \"azure-cli-core\": \"2.80.0\",\n  \"azure-cli-telemetry\": \"1.1.0\",\n  \"extensions\": {}\n}\n" },
        { "tool": "kubelogin", "args": ["--version"],
          "stdout": "kubelogin version \ngit hash: v0.2.10/0123abc\nGo version: go1.24.0\nBuild time: 2026-01-01T00:00:00Z\nPlatform: linux/amd64\n" }
    ]));
    let tools = core.cloud_tools(CloudProvider::Azure).await;
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].binary, "az");
    assert_eq!(tools[0].version.as_deref(), Some("2.80.0"));
    assert_eq!(tools[0].problem, None);
    assert_eq!(tools[1].binary, "kubelogin");
    assert_eq!(tools[1].version.as_deref(), Some("v0.2.10"));
    assert_eq!(tools[1].problem, None);
    let probe = &fake.calls_to("az", &["version"])[0];
    assert_eq!(probe["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    // An answer the wizard cannot read blocks nothing: no minimum version is needed.
    fake.script(json!([
        { "tool": "az", "args": ["version"], "stdout": "not json\n" },
        { "tool": "kubelogin", "args": ["--version"], "stdout": "kubelogin dev build\n" }
    ]));
    let tools = core.cloud_tools(CloudProvider::Azure).await;
    assert_eq!(tools[0].version, None);
    assert_eq!(tools[0].problem, None);
    assert_eq!(tools[1].version.as_deref(), Some("kubelogin dev build"));
    assert_eq!(tools[1].problem, None);
}

#[tokio::test]
async fn az_login_signs_in_and_the_status_names_the_account() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let marker = root.path().join("az-signed-in");
    fake.script(sign_in_rules(&marker));

    let status = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap();
    assert!(!status.signed_in);
    assert_eq!(status.account, None);

    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(SignInTarget::Azure {}, "main".into(), tx)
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
    let login = &fake.calls_to("az", &["login"])[0];
    assert_eq!(login["args"], json!(["login"]));
    assert_eq!(login["env"]["AZURE_CORE_LOGIN_EXPERIENCE_V2"], "off");
    assert_eq!(login["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    let status = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap();
    assert!(status.signed_in);
    assert_eq!(status.account.as_deref(), Some(ACCOUNT));
    assert_eq!(status.expires_at, None);
    for call in fake.calls_to("az", &["account", "show"]) {
        assert_eq!(call["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));
    }
}

#[tokio::test]
async fn an_az_login_that_leaves_no_account_fails_and_a_missing_az_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "az", "args": ["login"], "stdout": "done\n" },
        { "tool": "az", "args": ["account", "show"],
          "stderr": "Please run 'az login' to setup account.\n", "exit": 1 }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(SignInTarget::Azure {}, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some("az login finished, but az account show still finds no sign-in.".into())
        })
    );

    // No az at all is the tool message, not "Not signed in" (plan deviation 25).
    let empty = FakeCloud::new(&[]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(empty.search_path()),
        azure_config_dir: Some(root.path().join("home").join(".azure")),
        ..CloudTestHooks::default()
    });
    let missing = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::ToolMissing);
}

#[tokio::test]
async fn subscriptions_keep_the_enabled_ones_and_signed_out_lists_none() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let listed = json!([
        { "id": SUBSCRIPTION, "name": "Prod (EU) — main", "tenantId": TENANT, "isDefault": true,
          "state": "Enabled", "user": { "name": ACCOUNT, "type": "user" } },
        { "id": DEV.to_uppercase(), "name": "Dev", "tenantId": TENANT, "isDefault": false,
          "state": "Enabled" },
        { "id": "00000000-0000-0000-0000-000000000003", "name": "Old", "isDefault": false,
          "state": "Disabled" },
        { "id": "00000000-0000-0000-0000-000000000004", "name": "Late", "isDefault": false,
          "state": "Warned" },
        { "id": "not-a-guid", "name": "Odd", "isDefault": false, "state": "Enabled" }
    ]);
    fake.script(json!([{ "tool": "az", "args": ["account", "list"], "stdout": listed.to_string(),
        "stderr": "A few accounts are skipped as they don't have 'Enabled' state. Use '--all' to display them.\n" }]));
    let found = core.cloud_azure_subscriptions().await.unwrap();
    let ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, [DEV, SUBSCRIPTION]);
    assert_eq!(found[1].name, "Prod (EU) — main");
    assert_eq!(found[1].tenant_id, TENANT);
    assert!(found[1].is_default && !found[0].is_default);
    let call = &fake.calls_to("az", &["account", "list"])[0];
    assert_eq!(call["args"], json!(["account", "list", "--output", "json"]));
    assert_eq!(call["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    // Signed out, the CLI prints [] and a warning, and exits 0 (facts §4).
    fake.script(
        json!([{ "tool": "az", "args": ["account", "list"], "stdout": "[]\n",
        "stderr": "Please run \"az login\" to access your accounts.\n" }]),
    );
    assert!(core.cloud_azure_subscriptions().await.unwrap().is_empty());
}

#[tokio::test]
async fn discovery_lists_aks_clusters_and_keeps_bad_values_off_command_lines() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let listed = json!([
        { "name": "aks-web", "resourceGroup": "rg-Web(prod)", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web") },
        // No resourceGroup field, and a lowercase `resourcegroups` segment.
        { "name": "aks-api", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-api", "aks-api").replace("resourceGroups", "resourcegroups") },
        { "name": "web app", "resourceGroup": "rg-x", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-x", "web app") },
        { "name": "aks-dot", "resourceGroup": "rg.", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg.", "aks-dot") },
        { "name": "aks-other", "resourceGroup": "rg-x", "location": "westeurope",
          "id": aks_id(DEV, "rg-x", "aks-other") }
    ]);
    fake.script(json!([
        { "tool": "az", "args": ["aks", "list", "--subscription", SUBSCRIPTION],
          "stdout": listed.to_string() },
        { "tool": "az", "args": ["aks", "list", "--subscription", DEV],
          "stderr": "ERROR: (AuthorizationFailed) The client has no authorization to list clusters.\n",
          "exit": 1 }
    ]));
    let found = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![
                AzureSubscriptionRef {
                    id: SUBSCRIPTION.to_uppercase(),
                    name: "Prod (EU) — main".into(),
                },
                AzureSubscriptionRef {
                    id: DEV.into(),
                    name: "Dev".into(),
                },
                AzureSubscriptionRef {
                    id: SUBSCRIPTION.into(),
                    name: "Prod again".into(),
                },
            ],
        })
        .await
        .unwrap();
    let names: Vec<&str> = found.clusters.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["aks-api", "aks-web"]);
    let web = &found.clusters[1];
    assert_eq!(web.provider, CloudProvider::Azure);
    assert_eq!(
        web.identity,
        aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web").to_lowercase()
    );
    assert_eq!(web.profile, SUBSCRIPTION);
    assert_eq!(web.resource_group.as_deref(), Some("rg-Web(prod)"));
    assert_eq!(web.location, "westeurope");
    assert_eq!(web.context_name, "Prod-EU-main/aks-web");
    assert!(!web.already_added);
    assert_eq!(found.clusters[0].resource_group.as_deref(), Some("rg-api"));
    assert_eq!(found.failures.len(), 4, "{:?}", found.failures);
    assert!(found
        .failures
        .iter()
        .any(|f| f.location == DEV && f.message.contains("AuthorizationFailed")));
    for bad in ["web app", "rg.", "aks-other"] {
        assert!(
            found
                .failures
                .iter()
                .any(|f| f.location == SUBSCRIPTION && f.message.contains(bad)),
            "{bad}"
        );
    }
    // One run per subscription, and neither a refused value nor a display name on a command
    // line.
    let runs = fake.calls_to("az", &["aks", "list"]);
    assert_eq!(runs.len(), 2);
    assert_eq!(
        runs[0]["args"],
        json!([
            "aks",
            "list",
            "--subscription",
            SUBSCRIPTION,
            "--output",
            "json"
        ])
    );
    assert!(runs
        .iter()
        .all(|run| run["env"]["AZURE_CONFIG_DIR"] == azure_dir(&root).as_str()));
    for call in fake.calls() {
        let args = call["args"].to_string();
        assert!(
            !args.contains("web app") && !args.contains("Prod"),
            "{args}"
        );
    }

    // A subscription id the rules refuse, or none at all, stops the request before anything
    // runs.
    let before = fake.calls().len();
    let bad = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![AzureSubscriptionRef {
                id: "prod".into(),
                name: "Prod".into(),
            }],
        })
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidInput);
    let none = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![],
        })
        .await
        .unwrap_err();
    assert_eq!(none.code, ErrorCode::InvalidInput);
    assert_eq!(fake.calls().len(), before);
}
