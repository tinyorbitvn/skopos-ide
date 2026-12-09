//! The cloud wizard and Sign in again against `skopos-fakecloud` (spec §12.3).
#![cfg(unix)]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{start_core, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{CloudProvider, CloudTestHooks};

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
