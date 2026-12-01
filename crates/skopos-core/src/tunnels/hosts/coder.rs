//! Host names the Coder extension for VS Code writes (host suggestions spec §6.4): a workspace is
//! `coder-<scheme>.<safeHostname>--<owner>--<workspace>[.<agent>]`, and its per-deployment `.conf`
//! holds the pattern `Host coder-<scheme>.<safeHostname>--*`.

use std::sync::LazyLock;

use regex::Regex;

use super::CoderTarget;
use crate::tunnels::model::ssh_word_ok;

/// `coder-<scheme>.`, where the scheme is `vscode` or `vscode-insiders`.
static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^coder-[a-z0-9-]+\.").expect("valid pattern"));

/// `<scheme>_<host>[_<port>]`, the extension's name for a deployment that is not https on its
/// default port.
static SCHEME_HOST_PORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(https?)_(.+?)(?:_(\d+))?$").expect("valid pattern"));

/// A Coder deployment pattern from an ssh config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoderPattern {
    /// `coder-vscode.coder.example.com--`: what Host gets when the row is picked.
    pub prefix: String,
    /// As `CoderTarget.deployment` shows it.
    pub deployment: String,
}

/// The deployment, owner, workspace and agent of a Coder workspace host. It is read from the
/// right, since the deployment part may hold `--` itself.
pub fn parse_coder_host(host: &str) -> Option<CoderTarget> {
    let start = PREFIX.find(host)?.end();
    let rest = host.get(start..)?;
    let (front, last) = rest.rsplit_once("--")?;
    let (safe_hostname, owner) = front.rsplit_once("--")?;
    let (workspace, agent) = match last.split_once('.') {
        Some((workspace, agent)) => (workspace, Some(agent)),
        None => (last, None),
    };
    let names_ok = coder_name(owner) && coder_name(workspace) && agent.is_none_or(coder_name);
    if safe_hostname.is_empty() || !names_ok || !ssh_word_ok(host) {
        return None;
    }
    Some(CoderTarget {
        deployment: deployment_text(safe_hostname),
        owner: Some(owner.to_owned()),
        workspace: Some(workspace.to_owned()),
        agent: agent.map(str::to_owned),
    })
}

/// The deployment of a `Host coder-<scheme>.<safeHostname>--*` pattern.
pub fn parse_coder_pattern(pattern: &str) -> Option<CoderPattern> {
    let prefix = pattern.strip_suffix('*')?;
    let start = PREFIX.find(prefix)?.end();
    let safe_hostname = prefix.get(start..)?.strip_suffix("--")?;
    if safe_hostname.is_empty() || safe_hostname.contains(['*', '?']) || !ssh_word_ok(prefix) {
        return None;
    }
    Some(CoderPattern {
        prefix: prefix.to_owned(),
        deployment: deployment_text(safe_hostname),
    })
}

/// A Coder owner, workspace or agent name: ASCII letters, digits and single dashes.
fn coder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("--")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `coder.example.com` as is; `https_coder.example.com_8443` as `https://coder.example.com:8443`.
fn deployment_text(safe_hostname: &str) -> String {
    let Some(parts) = SCHEME_HOST_PORT.captures(safe_hostname) else {
        return safe_hostname.to_owned();
    };
    let part = |index: usize| parts.get(index).map_or("", |found| found.as_str());
    let port = match part(3) {
        "" => String::new(),
        port => format!(":{port}"),
    };
    format!("{}://{}{port}", part(1), part(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(
        deployment: &str,
        owner: &str,
        workspace: &str,
        agent: Option<&str>,
    ) -> Option<CoderTarget> {
        Some(CoderTarget {
            deployment: deployment.into(),
            owner: Some(owner.into()),
            workspace: Some(workspace.into()),
            agent: agent.map(Into::into),
        })
    }

    #[test]
    fn workspace_hosts_are_read_from_the_right() {
        assert_eq!(
            parse_coder_host("coder-vscode.coder.example.com--alice--dev"),
            target("coder.example.com", "alice", "dev", None)
        );
        assert_eq!(
            parse_coder_host("coder-vscode.coder.example.com--alice--dev.main"),
            target("coder.example.com", "alice", "dev", Some("main"))
        );
        assert_eq!(
            parse_coder_host("coder-vscode-insiders.coder.example.com--bob--api-2"),
            target("coder.example.com", "bob", "api-2", None)
        );
        assert_eq!(
            parse_coder_host("coder-vscode.a--b.example.com--alice--dev"),
            target("a--b.example.com", "alice", "dev", None)
        );
        assert_eq!(
            parse_coder_host("coder-vscode.https_coder.example.com_8443--alice--dev"),
            target("https://coder.example.com:8443", "alice", "dev", None)
        );
        assert_eq!(
            parse_coder_host("coder-vscode.http_coder.local--alice--dev"),
            target("http://coder.local", "alice", "dev", None)
        );
    }

    #[test]
    fn other_hosts_are_not_coder_hosts() {
        for host in [
            "bastion",
            "coder.example.com",
            "Coder-vscode.coder.example.com--alice--dev",
            "coder-vscode.coder.example.com--",
            "coder-vscode.coder.example.com--alice--",
            "coder-vscode.coder.example.com----dev",
            "coder-vscode.coder.example.com--alice--dev.",
            "coder-vscode.coder.example.com--al_ice--dev",
            "coder-vscode.--alice--dev",
        ] {
            assert_eq!(parse_coder_host(host), None, "{host}");
        }
    }

    #[test]
    fn deployment_patterns_give_their_prefix() {
        assert_eq!(
            parse_coder_pattern("coder-vscode.coder.example.com--*"),
            Some(CoderPattern {
                prefix: "coder-vscode.coder.example.com--".into(),
                deployment: "coder.example.com".into(),
            })
        );
        assert_eq!(
            parse_coder_pattern("coder-vscode-insiders.https_coder.example.com_8443--*"),
            Some(CoderPattern {
                prefix: "coder-vscode-insiders.https_coder.example.com_8443--".into(),
                deployment: "https://coder.example.com:8443".into(),
            })
        );
        for pattern in [
            "*",
            "bastion-*",
            "coder-vscode.coder.example.com--",
            "coder-vscode.coder.example.com*",
            "coder-vscode.--*",
            "coder-vscode.c*m--*",
        ] {
            assert_eq!(parse_coder_pattern(pattern), None, "{pattern}");
        }
    }
}
