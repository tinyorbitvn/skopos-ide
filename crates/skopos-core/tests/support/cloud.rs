//! The fake cloud CLIs for core tests: links to (copies of, off Unix) `skopos-fakecloud` named
//! after each CLI, with the script and log beside them.
#![allow(dead_code)]

use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use skopos_core::app_core::AppCore;
use skopos_core::cloud::CloudTestHooks;
use skopos_core::paths::AppPaths;
use tempfile::TempDir;

pub const FAKE_CLOUD: &str = env!("CARGO_BIN_EXE_skopos-fakecloud");

pub struct FakeCloud {
    dir: TempDir,
}

impl FakeCloud {
    pub fn new(tools: &[&str]) -> FakeCloud {
        let dir = tempfile::tempdir().unwrap();
        for tool in tools {
            let name = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
            place(&dir.path().join(name));
        }
        FakeCloud { dir }
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn path(&self, tool: &str) -> PathBuf {
        self.dir
            .path()
            .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX))
    }

    pub fn search_path(&self) -> OsString {
        self.dir.path().as_os_str().to_owned()
    }

    /// Replaces the script with these rules.
    pub fn script(&self, rules: Value) {
        let text = serde_json::to_vec(&json!({ "rules": rules })).unwrap();
        std::fs::write(self.dir.path().join("fakecloud.json"), text).unwrap();
    }

    /// The runs logged so far. A line a fake is still writing (no newline yet) is left out.
    pub fn calls(&self) -> Vec<Value> {
        let text =
            std::fs::read_to_string(self.dir.path().join("fakecloud.log")).unwrap_or_default();
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        whole
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .unwrap_or_else(|error| panic!("a bad fakecloud.log line: {error}"))
            })
            .collect()
    }

    /// The runs of `tool` whose arguments start with `prefix`.
    pub fn calls_to(&self, tool: &str, prefix: &[&str]) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter(|call| call["tool"] == tool)
            .filter(|call| {
                let args = call["args"].as_array().cloned().unwrap_or_default();
                prefix
                    .iter()
                    .enumerate()
                    .all(|(i, part)| args.get(i).and_then(Value::as_str) == Some(*part))
            })
            .collect()
    }
}

/// A link on Unix: copying wrote the executable, and a test thread that forked meanwhile held
/// it open for writing, so running it failed with ETXTBSY (phase 2 ledger). A fake finds its
/// folder from the path it was started by, so the link's folder holds its script and log.
#[cfg(unix)]
fn place(dest: &Path) {
    std::os::unix::fs::symlink(FAKE_CLOUD, dest).unwrap();
}

#[cfg(not(unix))]
fn place(dest: &Path) {
    std::fs::copy(FAKE_CLOUD, dest).unwrap();
}

pub fn paths_in(root: &Path) -> AppPaths {
    AppPaths::under(&root.join("app"), &root.join("home"))
}

/// Polls `check` every 20 ms until it holds; fails after 15 s.
pub async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let started = Instant::now();
    while !check().await {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Where core keeps the windows' prepared kubeconfigs.
pub fn staging(root: &TempDir) -> PathBuf {
    root.path().join("app").join("data").join("cloud-staging")
}

/// How many entries `dir` holds; 0 when it is missing.
pub fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|items| items.count())
        .unwrap_or(0)
}

/// A core whose cloud CLIs are `fake`'s, whose AWS config is `<root>/home/.aws/config`, whose
/// `az` runs use `<root>/home/.azure`, and whose `gcloud` runs use `<root>/home/.config/gcloud`.
pub async fn start_core(root: &TempDir, fake: &FakeCloud) -> AppCore {
    let core = AppCore::start_with_kubeconfig_env(paths_in(root.path()), None)
        .await
        .unwrap();
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(fake.search_path()),
        aws_portal_base: None,
        aws_config_file: Some(root.path().join("home").join(".aws").join("config")),
        azure_config_dir: Some(root.path().join("home").join(".azure")),
        gcloud_config_dir: Some(root.path().join("home").join(".config").join("gcloud")),
    });
    core
}

/// Writes the token cache file `aws sso login` would write for `session`.
pub fn write_token(home: &Path, session: &str, token: &str, expires_at: &str) {
    use sha1::{Digest, Sha1};
    let key: String = Sha1::digest(session.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = home.join(".aws").join("sso").join("cache");
    std::fs::create_dir_all(&dir).unwrap();
    let body = json!({ "accessToken": token, "expiresAt": expires_at, "region": "us-east-1" });
    std::fs::write(dir.join(format!("{key}.json")), body.to_string()).unwrap();
}

/// A portal with one account, `111122223333` "Prod", and two roles. Any other token gets 401.
pub async fn fake_portal(token: &'static str) -> String {
    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::{Json, Router};
    use std::collections::HashMap;

    let ok = move |headers: &HeaderMap| {
        headers
            .get("x-amz-sso_bearer_token")
            .and_then(|v| v.to_str().ok())
            == Some(token)
    };
    let router = Router::new()
        .route(
            "/assignment/accounts",
            get(move |headers: HeaderMap| async move {
                if !ok(&headers) {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({ "accountList": [{ "accountId": "111122223333", "accountName": "Prod" }] })))
            }),
        )
        .route(
            "/assignment/roles",
            get(move |headers: HeaderMap, Query(_q): Query<HashMap<String, String>>| async move {
                if !ok(&headers) {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({ "roleList": [{ "roleName": "ReadOnly" }, { "roleName": "AdministratorAccess" }] })))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

use skopos_core::cloud::CloudRunEvent;
use tokio::sync::mpsc;

/// The run's events up to and including its `Finished`.
pub async fn until_finished(rx: &mut mpsc::Receiver<CloudRunEvent>) -> Vec<CloudRunEvent> {
    let mut events = Vec::new();
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv())
            .await
            .expect("the run to finish")
            .expect("a Finished event before the channel closes");
        let done = matches!(event, CloudRunEvent::Finished { .. });
        events.push(event);
        if done {
            return events;
        }
    }
}
