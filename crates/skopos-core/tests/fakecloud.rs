//! The scripted cloud CLI that the cloud tests run (`skopos-fakecloud`).
#![cfg(all(unix, feature = "desktop"))]

#[path = "support/cloud.rs"]
mod cloud_support;

use std::process::Command;

use cloud_support::FakeCloud;
use serde_json::json;

fn run(fake: &FakeCloud, tool: &str, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut command = Command::new(fake.path(tool));
    command.args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    // The fakes are links (support/cloud.rs), so no test thread holds one open for writing.
    command
        .output()
        .unwrap_or_else(|error| panic!("cannot run the fake {tool}: {error}"))
}

#[test]
fn plays_the_cli_it_is_named_after_and_logs_each_run() {
    let fake = FakeCloud::new(&["aws", "gcloud"]);
    fake.script(json!([
        { "tool": "aws", "args": ["--version"], "stdout": "aws-cli/2.34.13 Python/3.14.3\n" },
        { "tool": "gcloud", "args": ["--version"], "stdout": "Google Cloud SDK 589.0.0\n" }
    ]));
    // Links, not copies: nothing is written, so no forked test can hold a fake open (ETXTBSY).
    let kind = std::fs::symlink_metadata(fake.path("aws"))
        .unwrap()
        .file_type();
    assert!(kind.is_symlink());
    let out = run(&fake, "aws", &["--version"], &[("AWS_PROFILE", "p1")]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "aws-cli/2.34.13 Python/3.14.3\n"
    );
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["tool"], "aws");
    assert_eq!(calls[0]["args"], json!(["--version"]));
    assert_eq!(calls[0]["env"]["AWS_PROFILE"], "p1");
}

#[test]
fn no_rule_exits_99() {
    let fake = FakeCloud::new(&["aws"]);
    fake.script(json!([]));
    let out = run(&fake, "aws", &["sts", "get-caller-identity"], &[]);
    assert_eq!(out.status.code(), Some(99));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no rule for aws sts get-caller-identity")
    );
}

#[test]
fn writes_a_kubeconfig_that_names_itself() {
    let fake = FakeCloud::new(&["aws"]);
    fake.script(json!([{
        "tool": "aws",
        "args": ["eks", "update-kubeconfig"],
        "kubeconfig": "contexts:\n- name: '{{arg:--alias}}'\nusers:\n- user:\n    exec:\n      command: '{{self}}'\n",
        "stdout": "Added new context {{arg:--alias}}\n"
    }]));
    let target = fake.dir().join("staged").join("kubeconfig");
    let out = run(
        &fake,
        "aws",
        &[
            "eks",
            "update-kubeconfig",
            "--name",
            "web",
            "--kubeconfig",
            target.to_str().unwrap(),
            "--alias",
            "p1/web",
        ],
        &[],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(text.contains("name: 'p1/web'"), "{text}");
    assert!(
        text.contains(&format!("command: '{}'", fake.path("aws").display())),
        "{text}"
    );
}

#[test]
fn if_file_picks_the_rule() {
    let fake = FakeCloud::new(&["aws"]);
    let marker = fake.dir().join("signed-in");
    fake.script(json!([
        { "tool": "aws", "args": ["eks", "get-token"], "ifFile": marker, "stdout": "token\n" },
        { "tool": "aws", "args": ["eks", "get-token"], "stderr": "Token has expired\n", "exit": 255 },
        { "tool": "aws", "args": ["sso", "login"], "writeFiles": [{ "path": marker, "content": "" }] }
    ]));
    assert_eq!(
        run(&fake, "aws", &["eks", "get-token"], &[]).status.code(),
        Some(255)
    );
    assert!(run(&fake, "aws", &["sso", "login", "--profile", "p1"], &[])
        .status
        .success());
    let out = run(&fake, "aws", &["eks", "get-token"], &[]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "token\n");
}

#[test]
fn unless_file_skips_the_rule_once_the_file_exists() {
    let fake = FakeCloud::new(&["az"]);
    let marker = fake.dir().join("signed-in");
    fake.script(json!([
        { "tool": "az", "args": ["account", "show"], "unlessFile": marker,
          "stderr": "Please run 'az login' to setup account.\n", "exit": 1 },
        { "tool": "az", "args": ["account", "show"], "stdout": "{}\n" }
    ]));
    assert_eq!(
        run(&fake, "az", &["account", "show"], &[]).status.code(),
        Some(1)
    );
    std::fs::write(&marker, "").unwrap();
    let out = run(&fake, "az", &["account", "show"], &[]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "{}\n");
}

#[test]
fn logs_the_azure_variables() {
    let fake = FakeCloud::new(&["az"]);
    fake.script(json!([{ "tool": "az", "args": ["login"] }]));
    let dir = fake.dir().join("azure");
    let out = run(
        &fake,
        "az",
        &["login"],
        &[
            ("AZURE_CONFIG_DIR", dir.to_str().unwrap()),
            ("AZURE_CORE_LOGIN_EXPERIENCE_V2", "off"),
        ],
    );
    assert!(out.status.success());
    let calls = fake.calls();
    assert_eq!(calls[0]["env"]["AZURE_CONFIG_DIR"], dir.to_str().unwrap());
    assert_eq!(calls[0]["env"]["AZURE_CORE_LOGIN_EXPERIENCE_V2"], "off");
}

/// How the tests play `kubelogin convert-kubeconfig`: the rule rewrites the whole file.
#[test]
fn a_kubeconfig_rule_rewrites_the_file_after_kubeconfig() {
    let fake = FakeCloud::new(&["kubelogin"]);
    fake.script(json!([{
        "tool": "kubelogin",
        "args": ["convert-kubeconfig"],
        "kubeconfig": "users:\n- user:\n    exec:\n      command: '{{self}}'\n      args: [get-token, --login, azurecli]\n"
    }]));
    let target = fake.dir().join("staged").join("kubeconfig");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(
        &target,
        "users:\n- user:\n    exec:\n      command: kubelogin\n      args: [get-token, --login, devicecode]\n",
    )
    .unwrap();
    let out = run(
        &fake,
        "kubelogin",
        &[
            "convert-kubeconfig",
            "-l",
            "azurecli",
            "--kubeconfig",
            target.to_str().unwrap(),
        ],
        &[],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(
        text.contains("azurecli") && !text.contains("devicecode"),
        "{text}"
    );
    assert!(
        text.contains(&format!("command: '{}'", fake.path("kubelogin").display())),
        "{text}"
    );
}

#[test]
fn configure_set_edits_the_profile_section() {
    let fake = FakeCloud::new(&["aws"]);
    fake.script(
        json!([{ "tool": "aws", "args": ["configure", "set"], "builtin": "awsConfigureSet" }]),
    );
    let config = fake.dir().join("aws-config");
    std::fs::write(&config, "[sso-session corp]\nsso_region = us-east-1\n").unwrap();
    let env = [("AWS_CONFIG_FILE", config.to_str().unwrap())];
    for (key, value) in [
        ("sso_session", "corp"),
        ("region", "eu-west-1"),
        ("region", "eu-west-2"),
    ] {
        let out = run(
            &fake,
            "aws",
            &["configure", "set", key, value, "--profile", "p1"],
            &env,
        );
        assert!(out.status.success());
    }
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "[sso-session corp]\nsso_region = us-east-1\n[profile p1]\nsso_session = corp\nregion = eu-west-2\n"
    );
}

#[test]
fn calls_leave_out_a_line_still_being_written() {
    let fake = FakeCloud::new(&["aws"]);
    std::fs::write(
        fake.dir().join("fakecloud.log"),
        "{\"tool\":\"aws\",\"args\":[],\"env\":{}}\n{\"tool\":\"a",
    )
    .unwrap();
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn logs_the_gcloud_variables() {
    let fake = FakeCloud::new(&["gcloud"]);
    fake.script(json!([{ "tool": "gcloud", "args": ["auth", "list"], "stdout": "[]" }]));
    let out = run(
        &fake,
        "gcloud",
        &["auth", "list"],
        &[
            ("CLOUDSDK_CONFIG", "/tmp/gc"),
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
            ("CLOUDSDK_CORE_DISABLE_PROMPTS", "1"),
            ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true"),
        ],
    );
    assert!(out.status.success());
    let env = &fake.calls()[0]["env"];
    assert_eq!(env["CLOUDSDK_CONFIG"], "/tmp/gc");
    assert_eq!(env["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    assert_eq!(env["CLOUDSDK_CORE_DISABLE_PROMPTS"], "1");
    assert_eq!(env["GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION"], "true");
}

#[test]
fn the_plugin_runs_gcloud_from_its_folder_with_its_env_and_account() {
    let fake = FakeCloud::new(&["gcloud", "gke-gcloud-auth-plugin"]);
    fake.script(json!([
        { "tool": "gke-gcloud-auth-plugin", "builtin": "gkePlugin" },
        {
            "tool": "gcloud",
            "args": ["config", "config-helper", "--format=json", "--account=dev@example.com"],
            "stdout": "{\"credential\":{\"access_token\":\"tok-{{env:CLOUDSDK_ACTIVE_CONFIG_NAME}}\",\"token_expiry\":\"2099-01-01T00:00:00Z\"}}"
        },
        {
            "tool": "gcloud",
            "args": ["config", "config-helper"],
            "stderr": "ERROR: (gcloud.config.config-helper) Your current active account [other@example.com] does not have any valid credentials\n",
            "exit": 1
        }
    ]));
    let out = run(
        &fake,
        "gke-gcloud-auth-plugin",
        &["--account=dev@example.com"],
        &[
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
            ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true"),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let credential: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(credential["kind"], "ExecCredential");
    assert_eq!(
        credential["apiVersion"],
        "client.authentication.k8s.io/v1beta1"
    );
    // The configuration in the plugin's env reached gcloud.
    assert_eq!(credential["status"]["token"], "tok-work");
    assert_eq!(
        credential["status"]["expirationTimestamp"],
        "2099-01-01T00:00:00Z"
    );
    let gcloud = fake.calls_to("gcloud", &["config", "config-helper"]);
    assert_eq!(gcloud.len(), 1);
    assert_eq!(
        gcloud[0]["args"],
        json!([
            "config",
            "config-helper",
            "--format=json",
            "--account=dev@example.com"
        ])
    );
    assert_eq!(gcloud[0]["env"]["CLOUDSDK_ACTIVE_CONFIG_NAME"], "work");
    let plugin = fake.calls_to("gke-gcloud-auth-plugin", &[]);
    assert_eq!(
        plugin[0]["env"]["GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION"],
        "true"
    );

    // gcloud's refusal comes back in the plugin's words.
    let out = run(&fake, "gke-gcloud-auth-plugin", &[], &[]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with(
            "print credential failed with error: failed to retrieve access token: failure \
             while executing gcloud, with args [config config-helper --format=json]: exit \
             status 1 (err: ERROR: (gcloud.config.config-helper) Your current active account"
        ),
        "{stderr}"
    );
}
