//! The fake cloud CLIs for core tests: copies of `skopos-fakecloud` named after each CLI, with
//! the script and log beside them.
#![allow(dead_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
            std::fs::copy(FAKE_CLOUD, dir.path().join(name)).unwrap();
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

    pub fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("fakecloud.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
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

pub fn paths_in(root: &Path) -> AppPaths {
    AppPaths::under(&root.join("app"), &root.join("home"))
}

/// A core whose cloud CLIs are `fake`'s and whose AWS config is `<root>/home/.aws/config`.
pub async fn start_core(root: &TempDir, fake: &FakeCloud) -> AppCore {
    let core = AppCore::start_with_kubeconfig_env(paths_in(root.path()), None)
        .await
        .unwrap();
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(fake.search_path()),
        aws_portal_base: None,
        aws_config_file: Some(root.path().join("home").join(".aws").join("config")),
    });
    core
}
