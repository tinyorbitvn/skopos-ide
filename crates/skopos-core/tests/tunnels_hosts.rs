//! The SSH dialog's host list through `AppCore` (host suggestions spec §9.2). Every source lies
//! under one temp home, set with `SshTestHooks.home`, so the real `~/.ssh` and VS Code files are
//! never read.

use std::path::Path;

use rusqlite::Connection;
use skopos_core::app_core::AppCore;
use skopos_core::paths::AppPaths;
use skopos_core::tunnels::hosts::{
    CoderTarget, SshHostSource, SshHostSuggestion, SshHostSuggestions,
};
use skopos_core::tunnels::SshTestHooks;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn recent_list(db: &Path, list: &serde_json::Value) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let connection = Connection::open(db).unwrap();
    connection
        .execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)")
        .unwrap();
    connection
        .execute(
            "INSERT INTO ItemTable (key, value) VALUES ('history.recentlyOpenedPathsList', ?1)",
            [list.to_string().into_bytes()],
        )
        .unwrap();
}

async fn core_with_home(root: &Path, home: &Path) -> AppCore {
    let paths = AppPaths::under(&root.join("app"), home);
    AppCore::start_with_kubeconfig_env(paths, None)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_host_list_reads_the_test_home() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let ssh = home.join(".ssh");
    write(&ssh.join("config"), "Include config.d/*\nHost bastion\n");
    write(
        &ssh.join("config.d").join("coder"),
        "Host coder-vscode.coder.example.com--*\n  ProxyCommand coder ssh --stdio %h\n",
    );
    recent_list(
        &home
            .join(".config")
            .join("Code")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"),
        &serde_json::json!({ "entries": [
            { "folderUri":
                "vscode-remote://ssh-remote%2Bcoder-vscode.coder.example.com--alice--dev/home/coder" },
            { "folderUri": "file:///home/me/project" }
        ]}),
    );
    let core = core_with_home(root.path(), &home).await;
    core.set_ssh_test_hooks(SshTestHooks {
        home: Some(home.clone()),
        ..SshTestHooks::default()
    });
    let coder = |owner: Option<&str>, workspace: Option<&str>| {
        Some(CoderTarget {
            deployment: "coder.example.com".into(),
            owner: owner.map(Into::into),
            workspace: workspace.map(Into::into),
            agent: None,
        })
    };
    let row = |host: &str, source: SshHostSource, coder: Option<CoderTarget>| SshHostSuggestion {
        host: host.into(),
        user: None,
        port: None,
        source,
        edition: None,
        coder,
    };
    assert_eq!(
        core.tunnel_ssh_hosts().unwrap(),
        SshHostSuggestions {
            hosts: vec![
                row(
                    "coder-vscode.coder.example.com--",
                    SshHostSource::SshConfig,
                    coder(None, None)
                ),
                row("bastion", SshHostSource::SshConfig, None),
                row(
                    "coder-vscode.coder.example.com--alice--dev",
                    SshHostSource::Vscode,
                    coder(Some("alice"), Some("dev"))
                ),
            ],
            problems: vec![],
        }
    );
}

#[tokio::test]
async fn the_config_file_hook_wins_over_the_homes_config() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    write(&home.join(".ssh").join("config"), "Host from-home\n");
    let config = root.path().join("ssh_config");
    write(&config, "Host from-hook\n");
    let core = core_with_home(root.path(), &home).await;
    core.set_ssh_test_hooks(SshTestHooks {
        home: Some(home.clone()),
        config_file: Some(config),
        ..SshTestHooks::default()
    });
    let hosts: Vec<String> = core
        .tunnel_ssh_hosts()
        .unwrap()
        .hosts
        .into_iter()
        .map(|row| row.host)
        .collect();
    assert_eq!(hosts, ["from-hook"]);
}
