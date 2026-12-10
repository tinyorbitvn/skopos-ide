//! The scripted cloud CLI that the cloud tests run (`skopos-fakecloud`).
#![cfg(unix)]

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
    // Another test thread may be forking while this one's fake is still being copied, which
    // leaves the new file open for writing for a moment: retry that one error.
    for _ in 0..50 {
        match command.output() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => return result.unwrap(),
        }
    }
    command.output().unwrap()
}

#[test]
fn plays_the_cli_it_is_named_after_and_logs_each_run() {
    let fake = FakeCloud::new(&["aws", "gcloud"]);
    fake.script(json!([
        { "tool": "aws", "args": ["--version"], "stdout": "aws-cli/2.34.13 Python/3.14.3\n" },
        { "tool": "gcloud", "args": ["--version"], "stdout": "Google Cloud SDK 589.0.0\n" }
    ]));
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
