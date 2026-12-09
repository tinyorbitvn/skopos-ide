//! The cloud wizard and Sign in again against `skopos-fakecloud` (spec §12.3).
#![cfg(unix)]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{start_core, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{AwsProfileSave, AwsSsoSession, CloudProvider, CloudTestHooks};
use skopos_core::error::ErrorCode;

#[tokio::test]
async fn cloud_tools_finds_the_cli_and_checks_its_version() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;

    fake.script(json!([{ "tool": "aws", "args": ["--version"], "stdout": "aws-cli/2.34.13 Python/3.14.3 Linux/6.8\n" }]));
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].path.as_deref(),
        Some(fake.path("aws").to_str().unwrap())
    );
    assert_eq!(tools[0].version.as_deref(), Some("2.34.13"));
    assert_eq!(tools[0].problem, None);

    // Version 1 printed its version on stderr.
    fake.script(json!([{ "tool": "aws", "args": ["--version"], "stderr": "aws-cli/1.29.0 Python/3.11.4\n" }]));
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(
        tools[0].problem.as_deref(),
        Some("The wizard needs AWS CLI version 2.")
    );
    let runs = fake.calls_to("aws", &["--version"]);
    assert!(runs.iter().all(|run| run["env"]["AWS_CONFIG_FILE"]
        == root.path().join("home/.aws/config").to_str().unwrap()));

    let empty = FakeCloud::new(&[]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(empty.search_path()),
        ..CloudTestHooks::default()
    });
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(tools[0].path, None);
    assert_eq!(tools[0].binary, "aws");
    assert!(tools[0]
        .install_url
        .starts_with("https://docs.aws.amazon.com/"));
}

fn corp_session() -> AwsSsoSession {
    AwsSsoSession {
        name: "corp".into(),
        start_url: "https://example.awsapps.com/start".into(),
        region: "us-east-1".into(),
    }
}

fn prod_admin() -> AwsProfileSave {
    AwsProfileSave {
        name: "prod-admin".into(),
        session: "corp".into(),
        account_id: "111122223333".into(),
        role_name: "AdministratorAccess".into(),
        region: "eu-west-1".into(),
    }
}

#[tokio::test]
async fn profile_save_runs_configure_set_on_the_config_file() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;
    fake.script(
        json!([{ "tool": "aws", "args": ["configure", "set"], "builtin": "awsConfigureSet" }]),
    );

    let view = core.cloud_aws_session_save(corp_session()).await.unwrap();
    assert_eq!(view.sessions, vec![corp_session()]);
    let saved = core.cloud_aws_profile_save(prod_admin()).await.unwrap();
    assert_eq!(saved.sso_session.as_deref(), Some("corp"));
    assert_eq!(saved.region.as_deref(), Some("eu-west-1"));
    let config = std::fs::read_to_string(root.path().join("home/.aws/config")).unwrap();
    assert_eq!(
        config,
        "[sso-session corp]\nsso_start_url = https://example.awsapps.com/start\nsso_region = us-east-1\n\
         sso_registration_scopes = sso:account:access\n[profile prod-admin]\nsso_session = corp\n\
         sso_account_id = 111122223333\nsso_role_name = AdministratorAccess\nregion = eu-west-1\n"
    );
    assert_eq!(fake.calls_to("aws", &["configure", "set"]).len(), 4);

    // A second profile of the same name is refused before anything runs.
    let clash = core.cloud_aws_profile_save(prod_admin()).await.unwrap_err();
    assert_eq!(clash.code, ErrorCode::Conflict);
    assert_eq!(fake.calls_to("aws", &["configure", "set"]).len(), 4);
}
