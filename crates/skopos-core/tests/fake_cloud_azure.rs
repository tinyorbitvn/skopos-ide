//! The Azure path of the cloud wizard against `skopos-fakecloud` (spec §12.3, phase 2). Every
//! `az` run gets `AZURE_CONFIG_DIR` inside the test's temp dir (`start_core`).
#![cfg(unix)]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{start_core, until_finished, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{CloudProvider, CloudRunEvent, CloudTestHooks, SignInTarget};
use skopos_core::error::ErrorCode;
use tokio::sync::mpsc;

const SUBSCRIPTION: &str = "0b1f6471-1bf0-4dda-aec3-111122223333";
const ACCOUNT: &str = "dev@example.com";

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
