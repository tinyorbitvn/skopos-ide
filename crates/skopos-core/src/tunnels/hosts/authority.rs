//! The `ssh-remote+…` part of a VS Code remote authority (host suggestions spec §6.3).

use serde_json::Value;

use crate::tunnels::model::ssh_word_ok;

/// An SSH destination named by a remote authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
}

/// Decodes what follows `ssh-remote+`: open-remote-ssh's hex JSON first, then
/// `[user@]host[:port]`. `None` when the host or the user is not something ssh reads as a
/// plain word and host.
pub fn decode_ssh_remote(rest: &str) -> Option<SshTarget> {
    let target = match hex_json(rest) {
        Some(target) => target,
        None => plain(rest)?,
    };
    usable(&target).then_some(target)
}

/// `{"hostName": …, "user": …, "port": …}` written as hex digits (either case).
fn hex_json(rest: &str) -> Option<SshTarget> {
    let bytes = hex_bytes(rest)?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let host = value.get("hostName")?.as_str()?.to_owned();
    let user = value.get("user").and_then(Value::as_str).map(str::to_owned);
    let port = value
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0);
    Some(SshTarget { host, user, port })
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let high = char::from(*pair.first()?).to_digit(16)?;
            let low = char::from(*pair.get(1)?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()
        })
        .collect()
}

/// `[user@]host[:port]`: the user is the text before the last `@`, a trailing `:<digits>` the port.
fn plain(rest: &str) -> Option<SshTarget> {
    let (user, host_port) = match rest.rsplit_once('@') {
        Some((user, host_port)) => (
            Some(user.to_owned()).filter(|user| !user.is_empty()),
            host_port,
        ),
        None => (None, rest),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, digits))
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            let port = digits.parse::<u16>().ok().filter(|port| *port != 0)?;
            (host, Some(port))
        }
        _ => (host_port, None),
    };
    Some(SshTarget {
        host: host.to_owned(),
        user,
        port,
    })
}

/// A host ssh reads as a host: not an option, and no path, address or user syntax (spec §6.3
/// step 3; `@` is refused too, since ssh would read the text before it as the user).
fn usable(target: &SshTarget) -> bool {
    !target.host.is_empty()
        && ssh_word_ok(&target.host)
        && !target.host.contains(['/', ':', '[', ']', '@'])
        && target.user.as_deref().is_none_or(ssh_word_ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(host: &str, user: Option<&str>, port: Option<u16>) -> Option<SshTarget> {
        Some(SshTarget {
            host: host.into(),
            user: user.map(Into::into),
            port,
        })
    }

    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn plain_authorities_give_host_user_and_port() {
        assert_eq!(decode_ssh_remote("bastion"), target("bastion", None, None));
        assert_eq!(
            decode_ssh_remote("me@bastion"),
            target("bastion", Some("me"), None)
        );
        assert_eq!(
            decode_ssh_remote("bastion:2222"),
            target("bastion", None, Some(2222))
        );
        assert_eq!(
            decode_ssh_remote("me@bastion:2222"),
            target("bastion", Some("me"), Some(2222))
        );
        assert_eq!(
            decode_ssh_remote("a@b@bastion"),
            target("bastion", Some("a@b"), None)
        );
        assert_eq!(
            decode_ssh_remote("coder-vscode.coder.example.com--alice--dev"),
            target("coder-vscode.coder.example.com--alice--dev", None, None)
        );
    }

    #[test]
    fn hex_json_authorities_are_read_first() {
        let json = r#"{"hostName":"build.corp","user":"me","port":2222}"#;
        assert_eq!(
            decode_ssh_remote(&hex(json)),
            target("build.corp", Some("me"), Some(2222))
        );
        assert_eq!(
            decode_ssh_remote(&hex(json).to_uppercase()),
            target("build.corp", Some("me"), Some(2222))
        );
        assert_eq!(
            decode_ssh_remote(&hex(r#"{"hostName":"lab"}"#)),
            target("lab", None, None)
        );
        // Hex digits that are not JSON are a plain host.
        assert_eq!(
            decode_ssh_remote("deadbeef"),
            target("deadbeef", None, None)
        );
    }

    #[test]
    fn bad_authorities_give_none() {
        for rest in [
            "",
            "@",
            "-oProxyCommand=sh",
            "-l@bastion",
            "a b",
            "bastion/x",
            "[::1]",
            "host:",
            "host:0",
            "host:70000",
        ] {
            assert_eq!(decode_ssh_remote(rest), None, "{rest:?}");
        }
        for json in [
            r#"{"hostName":"-oX"}"#,
            r#"{"hostName":"a","user":"-l"}"#,
            r#"{"hostName":"a/b"}"#,
            r#"{"hostName":"root@evil"}"#,
            r#"{"hostName":""}"#,
        ] {
            assert_eq!(decode_ssh_remote(&hex(json)), None, "{json}");
        }
    }
}
