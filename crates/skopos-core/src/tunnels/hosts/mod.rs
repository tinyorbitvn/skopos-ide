//! The hosts the SSH tunnel dialog offers: `Host` names from `~/.ssh/config` and the SSH hosts
//! opened in VS Code (host suggestions spec §6).

pub mod authority;
pub mod coder;

use serde::Serialize;
use ts_rs::TS;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
