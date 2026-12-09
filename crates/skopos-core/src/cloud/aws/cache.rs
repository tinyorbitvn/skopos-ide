//! The token cache `aws sso login` writes (spec §6.1.4, D11): `~/.aws/sso/cache/<sha1>.json`,
//! named by the SHA-1 of the session name, or of the start URL for a legacy profile. Only
//! `accessToken` and `expiresAt` are read. The token stays a `Secret`, and nothing here quotes
//! the file: a file that cannot be read means "not signed in".

use std::path::Path;

use k8s_openapi::jiff::Timestamp;
use serde::Deserialize;
use sha1::{Digest, Sha1};

use crate::secrets::Secret;

/// A token with less time left than this counts as signed out (spec §6.1.3).
const FRESH_SECONDS: i64 = 5 * 60;
const MAX_CACHE_BYTES: u64 = 64 * 1024;

pub(crate) fn cache_key(name: &str) -> String {
    Sha1::digest(name.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) struct CachedToken {
    pub(crate) token: Secret,
    pub(crate) expires_at: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFile {
    access_token: Option<String>,
    expires_at: Option<String>,
}

pub(crate) fn read_token(dir: &Path, key: &str) -> Option<CachedToken> {
    let path = dir.join(format!("{key}.json"));
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let file: CacheFile = serde_json::from_slice(&bytes).ok()?;
    let token = file.access_token.filter(|token| !token.is_empty())?;
    let expires_at = parse_expiry(file.expires_at.as_deref()?)?;
    Some(CachedToken {
        token: Secret::new(token),
        expires_at,
    })
}

/// `2026-12-09T10:00:00Z` as the CLI writes it, `…UTC` as older versions did, or any RFC 3339
/// time with an offset.
pub(crate) fn parse_expiry(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    let text = match text.strip_suffix("UTC") {
        Some(rest) => format!("{}Z", rest.trim_end()),
        None => text.to_owned(),
    };
    text.parse::<Timestamp>().ok()
}

pub(crate) fn is_fresh(expires_at: Timestamp, now: Timestamp) -> bool {
    expires_at.as_second().saturating_sub(now.as_second()) >= FRESH_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_the_sha1_of_the_name() {
        assert_eq!(
            cache_key("corp"),
            "ee0bfd2552fbd840c02cc48b6e823320543c450f"
        );
        assert_eq!(
            cache_key("https://example.awsapps.com/start"),
            "e8be5486177c5b5392bd9aa76563515b29358e6e"
        );
    }

    #[test]
    fn expiry_formats_and_garbage() {
        let want: Timestamp = "2026-12-09T10:00:00Z".parse().unwrap();
        assert_eq!(parse_expiry("2026-12-09T10:00:00Z"), Some(want));
        assert_eq!(parse_expiry("2026-12-09T10:00:00UTC"), Some(want));
        assert_eq!(parse_expiry(" 2026-12-09T10:00:00+00:00 "), Some(want));
        assert!(parse_expiry("2026-12-09T10:00:00.250Z").is_some());
        assert_eq!(parse_expiry("tomorrow"), None);
        assert_eq!(parse_expiry("2026-12-09T10:00:00"), None);

        let dir = tempfile::tempdir().unwrap();
        let key = cache_key("corp");
        let write =
            |text: &str| std::fs::write(dir.path().join(format!("{key}.json")), text).unwrap();
        write(r#"{"accessToken":"t0k3n","expiresAt":"2026-12-09T10:00:00Z","region":"us-east-1"}"#);
        let token = read_token(dir.path(), &key).unwrap();
        assert_eq!(token.token.expose(), "t0k3n");
        assert_eq!(token.expires_at, want);
        for bad in [
            r#"{"accessToken":"t0k3n","expiresAt":"never"}"#,
            r#"{"accessToken":"t0k3n"}"#,
            r#"{"accessToken":"","expiresAt":"2026-12-09T10:00:00Z"}"#,
            "not json at all t0k3n",
        ] {
            write(bad);
            assert!(read_token(dir.path(), &key).is_none(), "{bad}");
        }
        assert!(read_token(dir.path(), "0000").is_none());
    }

    #[test]
    fn fresh_means_five_minutes_left() {
        let now: Timestamp = "2026-12-09T10:00:00Z".parse().unwrap();
        assert!(is_fresh("2026-12-09T10:05:00Z".parse().unwrap(), now));
        assert!(!is_fresh("2026-12-09T10:04:59Z".parse().unwrap(), now));
        assert!(!is_fresh("2026-12-09T09:00:00Z".parse().unwrap(), now));
    }
}
