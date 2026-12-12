//! A core built without `desktop` refuses a context whose credentials come from a program,
//! before anything runs and without asking for consent (web spec §5.2 item 1). Run with
//! `cargo test -p skopos-core --no-default-features --test nodesktop_exec`.
#![cfg(all(unix, not(feature = "desktop")))]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use skopos_core::app_core::AppCore;
use skopos_core::cluster::{ConnectionState, FailureKind};
use skopos_core::paths::AppPaths;

const CATALOG_WAIT: Duration = Duration::from_secs(10);

/// A program that leaves `marker` behind if it ever runs.
fn plugin(dir: &Path, marker: &Path) -> PathBuf {
    let path = dir.join("credentials.sh");
    std::fs::write(
        &path,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Connects a context whose user is `user` and checks it is refused with `command` named.
async fn refused(root: &Path, user: Value, command: &str) {
    let kube_dir = root.join("home").join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    let config = json!({
        "apiVersion": "v1",
        "kind": "Config",
        "current-context": "plugin",
        "clusters": [{ "name": "plugin", "cluster": { "server": "https://127.0.0.1:1" } }],
        "users": [{ "name": "plugin", "user": user }],
        "contexts": [{ "name": "plugin", "context": { "cluster": "plugin", "user": "plugin" } }],
    });
    std::fs::write(
        kube_dir.join("config"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .unwrap();
    let paths = AppPaths::under(&root.join("app"), &root.join("home"));
    let core = AppCore::start_with_kubeconfig_env(paths, None)
        .await
        .unwrap();
    let started = Instant::now();
    let id = loop {
        let found = core
            .catalog_list()
            .into_iter()
            .find(|entry| entry.context_name == "plugin");
        if let Some(entry) = found {
            break entry.id;
        }
        assert!(started.elapsed() < CATALOG_WAIT, "no catalog entry");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let state = core.cluster_connect(&id).await.unwrap();

    let ConnectionState::Failed { kind, message } = state else {
        panic!("not refused: {state:?}");
    };
    assert_eq!(kind, FailureKind::Other);
    assert_eq!(
        message,
        format!("Not available in this build: this context runs {command} to get credentials.")
    );
    assert!(
        core.cluster_exec_request(&id).is_err(),
        "nothing waits for consent"
    );
    core.shutdown().await;
}

#[tokio::test]
async fn an_exec_plugin_never_runs() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("ran");
    let program = plugin(root.path(), &marker);
    let user = json!({ "exec": {
        "apiVersion": "client.authentication.k8s.io/v1",
        "command": program,
        "interactiveMode": "Never",
    } });

    refused(root.path(), user, &program.display().to_string()).await;

    assert!(!marker.exists(), "the exec plugin ran");
}

#[tokio::test]
async fn a_gcp_cmd_path_never_runs() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("ran");
    let program = plugin(root.path(), &marker);
    let user = json!({ "auth-provider": {
        "name": "gcp",
        "config": { "cmd-path": program, "cmd-args": "config config-helper --format=json" },
    } });

    refused(root.path(), user, &program.display().to_string()).await;

    assert!(!marker.exists(), "the cmd-path program ran");
}
