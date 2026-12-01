//! The hosts the SSH tunnel dialog offers: `Host` names from `~/.ssh/config` and the SSH hosts
//! opened in VS Code (host suggestions spec §6).

pub mod authority;
pub mod coder;
pub mod ssh_config;
pub mod vscode;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use ts_rs::TS;

use crate::app_core::AppCore;
use crate::error::CoreResult;
use ssh_config::{read_ssh_config, ConfigEntry};
use vscode::{read_recent, vscode_installs, VscodeInstall, MIB};

/// What `tunnel_ssh_hosts` returns (spec §6.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SshHostSuggestions {
    pub hosts: Vec<SshHostSuggestion>,
    pub problems: Vec<SshHostProblem>,
}

/// One row of the list (spec §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SshHostSuggestion {
    /// The text for Host: a full host name, or a Coder deployment's prefix.
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub source: SshHostSource,
    /// `Insiders` for rows from VS Code Insiders.
    pub edition: Option<String>,
    pub coder: Option<CoderTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SshHostSource {
    SshConfig,
    Vscode,
}

/// A Coder workspace, or a Coder deployment for a pattern row (spec §6.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CoderTarget {
    /// As shown: `coder.example.com` or `https://coder.example.com:8443`.
    pub deployment: String,
    /// `None` for a deployment pattern row.
    pub owner: Option<String>,
    pub workspace: Option<String>,
    pub agent: Option<String>,
}

/// A source that exists but could not be read (spec §5.4, §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SshHostProblem {
    pub source: SshHostSource,
    /// The file, with the home dir shown as `~`, then the OS or SQLite error.
    pub message: String,
}

/// `path` with the home dir shown as `~` (spec §7).
pub fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => Path::new("~").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Rows from VS Code, both editions together (spec §5.2).
const MAX_VSCODE_ROWS: usize = 50;

/// Where the list reads from (spec §6.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSources {
    /// `SshTestHooks.config_file`, else `<home>/.ssh/config`.
    pub ssh_config: PathBuf,
    /// For `~` and relative `Include` paths, and for `~` in messages.
    pub home: PathBuf,
    /// Stable then Insiders, each with its candidate files in spec §6.2's order.
    pub vscode: Vec<VscodeInstall>,
    /// 256 MiB; tests lower it.
    pub max_db_bytes: u64,
}

impl HostSources {
    /// The sources under `home`, with `config` as the OS config dir.
    pub fn new(home: &Path, config: &Path, ssh_config: Option<PathBuf>) -> HostSources {
        HostSources {
            ssh_config: ssh_config.unwrap_or_else(|| home.join(".ssh").join("config")),
            home: home.to_path_buf(),
            vscode: vscode_installs(home, config),
            max_db_bytes: 256 * MIB,
        }
    }
}

/// The rows and problems of both sources (spec §6.5). A problem in one source never stops the
/// other.
pub fn suggest_ssh_hosts(sources: &HostSources) -> SshHostSuggestions {
    let mut problems = Vec::new();
    let mut vscode_rows: Vec<SshHostSuggestion> = Vec::new();
    let mut seen = HashSet::new();
    for install in &sources.vscode {
        for file in &install.files {
            match read_recent(file, sources.max_db_bytes) {
                None => {}
                Some(Ok(targets)) => {
                    for target in targets {
                        if seen.insert((target.host.clone(), target.user.clone(), target.port)) {
                            vscode_rows.push(SshHostSuggestion {
                                coder: coder::parse_coder_host(&target.host),
                                host: target.host,
                                user: target.user,
                                port: target.port,
                                source: SshHostSource::Vscode,
                                edition: install.edition.clone(),
                            });
                        }
                    }
                }
                Some(Err(error)) => {
                    let message = format!("{}: {error}", display_path(file, &sources.home));
                    tracing::debug!("ssh host list: {message}");
                    problems.push(SshHostProblem {
                        source: SshHostSource::Vscode,
                        message,
                    });
                }
            }
        }
    }
    vscode_rows.truncate(MAX_VSCODE_ROWS);
    // D6: a plain host that VS Code shows is not repeated under ~/.ssh/config.
    let in_vscode: HashSet<&str> = vscode_rows
        .iter()
        .filter(|row| row.user.is_none() && row.port.is_none())
        .map(|row| row.host.as_str())
        .collect();
    let config = read_ssh_config(&sources.ssh_config, &sources.home);
    problems.extend(config.problems.into_iter().map(|message| SshHostProblem {
        source: SshHostSource::SshConfig,
        message,
    }));
    let mut hosts = Vec::new();
    let mut config_seen = HashSet::new();
    for entry in config.entries {
        let row = match entry {
            ConfigEntry::Host(host) => SshHostSuggestion {
                coder: coder::parse_coder_host(&host),
                host,
                user: None,
                port: None,
                source: SshHostSource::SshConfig,
                edition: None,
            },
            ConfigEntry::Coder(pattern) => SshHostSuggestion {
                host: pattern.prefix,
                user: None,
                port: None,
                source: SshHostSource::SshConfig,
                edition: None,
                coder: Some(CoderTarget {
                    deployment: pattern.deployment,
                    owner: None,
                    workspace: None,
                    agent: None,
                }),
            },
        };
        if !in_vscode.contains(row.host.as_str()) && config_seen.insert(row.host.clone()) {
            hosts.push(row);
        }
    }
    hosts.extend(vscode_rows);
    SshHostSuggestions { hosts, problems }
}

impl AppCore {
    /// The hosts the SSH tunnel dialog offers (spec §6.6). With `SshTestHooks.home` set, every
    /// source lies under that dir and the OS config dir is `<home>/.config` (spec §9.4).
    pub fn tunnel_ssh_hosts(&self) -> CoreResult<SshHostSuggestions> {
        let hooks = self.ssh_hooks();
        let sources = match hooks.home {
            Some(home) => HostSources::new(&home, &home.join(".config"), hooks.config_file),
            None => {
                let home = self.home_dir().to_path_buf();
                let config = directories::BaseDirs::new()
                    .map(|dirs| dirs.config_dir().to_path_buf())
                    .unwrap_or_else(|| home.join(".config"));
                HostSources::new(&home, &config, hooks.config_file)
            }
        };
        Ok(suggest_ssh_hosts(&sources))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_under_the_home_show_it_as_a_tilde() {
        let home = Path::new("/home/me");
        assert_eq!(
            display_path(&home.join(".ssh").join("config"), home),
            Path::new("~")
                .join(".ssh")
                .join("config")
                .display()
                .to_string()
        );
        assert_eq!(
            display_path(Path::new("/etc/ssh/ssh_config"), home),
            Path::new("/etc/ssh/ssh_config").display().to_string()
        );
    }

    #[test]
    fn suggestions_serialize_in_camel_case() {
        let row = SshHostSuggestion {
            host: "coder-vscode.coder.example.com--alice--dev".into(),
            user: None,
            port: Some(22),
            source: SshHostSource::SshConfig,
            edition: Some("Insiders".into()),
            coder: Some(CoderTarget {
                deployment: "coder.example.com".into(),
                owner: Some("alice".into()),
                workspace: Some("dev".into()),
                agent: None,
            }),
        };
        assert_eq!(
            serde_json::to_value(&row).unwrap(),
            serde_json::json!({
                "host": "coder-vscode.coder.example.com--alice--dev",
                "user": null,
                "port": 22,
                "source": "sshConfig",
                "edition": "Insiders",
                "coder": {
                    "deployment": "coder.example.com",
                    "owner": "alice",
                    "workspace": "dev",
                    "agent": null
                }
            })
        );
        assert_eq!(
            serde_json::to_value(SshHostSource::Vscode).unwrap(),
            serde_json::json!("vscode")
        );
    }

    use std::path::PathBuf;

    use rusqlite::Connection;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A `state.vscdb` whose recent list opened `hosts` over SSH, most recent first.
    fn recent(path: &Path, hosts: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entries: Vec<serde_json::Value> = hosts
            .iter()
            .map(|host| serde_json::json!({ "remoteAuthority": format!("ssh-remote+{host}") }))
            .collect();
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO ItemTable (key, value) VALUES ('history.recentlyOpenedPathsList', ?1)",
                [serde_json::json!({ "entries": entries }).to_string()],
            )
            .unwrap();
    }

    /// The sources `AppCore` builds for a test home.
    fn sources(home: &Path) -> HostSources {
        HostSources::new(home, &home.join(".config"), None)
    }

    fn stable_db(home: &Path) -> PathBuf {
        home.join(".config")
            .join("Code")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb")
    }

    fn insiders_db(home: &Path) -> PathBuf {
        home.join(".vscode-insiders-shared")
            .join("sharedStorage")
            .join("state.vscdb")
    }

    /// `<source> [user@]host[:port] [(edition)]` per row.
    fn rows(found: &SshHostSuggestions) -> Vec<String> {
        found
            .hosts
            .iter()
            .map(|row| {
                let source = match row.source {
                    SshHostSource::SshConfig => "config",
                    SshHostSource::Vscode => "vscode",
                };
                let user = row
                    .user
                    .as_deref()
                    .map(|u| format!("{u}@"))
                    .unwrap_or_default();
                let port = row.port.map(|p| format!(":{p}")).unwrap_or_default();
                let edition = row
                    .edition
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default();
                format!("{source} {user}{}{port}{edition}", row.host)
            })
            .collect()
    }

    #[test]
    fn rows_come_from_the_config_then_stable_then_insiders() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        write(
            &home.join(".ssh").join("config"),
            "Host bastion shared\nHost coder-vscode.coder.example.com--*\n",
        );
        recent(
            &stable_db(home),
            &["me@build.corp:2222", "shared", "lab", "build.corp"],
        );
        recent(
            &insiders_db(home),
            &[
                "lab",
                "insiders-only",
                "coder-vscode.coder.example.com--alice--dev",
            ],
        );
        let found = suggest_ssh_hosts(&sources(home));
        assert_eq!(
            rows(&found),
            [
                "config bastion",
                "config coder-vscode.coder.example.com--",
                "vscode me@build.corp:2222",
                "vscode shared",
                "vscode lab",
                "vscode build.corp",
                "vscode insiders-only (Insiders)",
                "vscode coder-vscode.coder.example.com--alice--dev (Insiders)",
            ]
        );
        assert_eq!(found.problems, vec![]);
        assert_eq!(
            found.hosts[1].coder,
            Some(CoderTarget {
                deployment: "coder.example.com".into(),
                owner: None,
                workspace: None,
                agent: None,
            })
        );
        assert_eq!(
            found.hosts[7]
                .coder
                .as_ref()
                .and_then(|c| c.owner.as_deref()),
            Some("alice")
        );
    }

    #[test]
    fn vscode_rows_stop_at_fifty() {
        let dir = tempfile::tempdir().unwrap();
        let hosts: Vec<String> = (0..60).map(|n| format!("host{n}")).collect();
        let names: Vec<&str> = hosts.iter().map(String::as_str).collect();
        recent(&stable_db(dir.path()), &names);
        write(
            &dir.path().join(".ssh").join("config"),
            "Host host55 host1\n",
        );
        let found = suggest_ssh_hosts(&sources(dir.path()));
        let from_vscode = found
            .hosts
            .iter()
            .filter(|row| row.source == SshHostSource::Vscode)
            .count();
        assert_eq!(from_vscode, 50);
        // host55 is past the cut, so ~/.ssh/config keeps it; host1 shows once, under VS Code.
        assert_eq!(
            rows(&found).first().map(String::as_str),
            Some("config host55")
        );
        assert_eq!(found.hosts.len(), 51);
    }

    #[test]
    fn a_host_named_twice_gives_one_row() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        write(
            &ssh.join("config"),
            "Include extra\nHost bastion bastion\nHost coder-vscode.c.example.com--*\n",
        );
        write(
            &ssh.join("extra"),
            "Host bastion\nHost coder-vscode.c.example.com--*\n",
        );
        let found = suggest_ssh_hosts(&sources(dir.path()));
        assert_eq!(
            rows(&found),
            ["config bastion", "config coder-vscode.c.example.com--"]
        );
    }

    #[test]
    fn one_source_failing_keeps_the_other_rows() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join(".ssh").join("config"), "Host bastion\n");
        let db = stable_db(dir.path());
        write(
            &db,
            "plain text, long enough to fill the first page header of a database",
        );
        let found = suggest_ssh_hosts(&sources(dir.path()));
        assert_eq!(rows(&found), ["config bastion"]);
        assert_eq!(
            found.problems,
            vec![SshHostProblem {
                source: SshHostSource::Vscode,
                message: format!("{}: file is not a database", display_path(&db, dir.path())),
            }]
        );
    }

    #[test]
    fn nothing_found_gives_no_rows_and_no_problems() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            suggest_ssh_hosts(&sources(dir.path())),
            SshHostSuggestions {
                hosts: vec![],
                problems: vec![],
            }
        );
    }
}
