//! A registry entry's status annotations (contracts 8.6; decision 4 of the F1 brief) and the
//! two merge patches the server writes to an entry (decision 2): nothing else, ever.

use std::collections::BTreeMap;
use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use serde_json::{json, Value};
use skopos_core::error::sanitize_text;

use crate::clock::rfc3339;
use crate::registry::RENEWED_TOKEN_KEY;
use crate::secret::SecretString;

pub const STATE_ANNOTATION: &str = "skopos-ide.app/state";
pub const MESSAGE_ANNOTATION: &str = "skopos-ide.app/message";
pub const TOKEN_EXPIRES_ANNOTATION: &str = "skopos-ide.app/token-expires";
pub const CHECKED_AT_ANNOTATION: &str = "skopos-ide.app/checked-at";
/// Contracts 8.6: one line an administrator reads in `kubectl describe` and in package K's list.
pub const MESSAGE_MAX: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryState {
    Ready,
    Unreachable,
    Unauthorized,
    Failed,
}

impl EntryState {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryState::Ready => "ready",
            EntryState::Unreachable => "unreachable",
            EntryState::Unauthorized => "unauthorized",
            EntryState::Failed => "failed",
        }
    }
}

/// Sanitized, then one line, then without the trace part Microsoft Entra appends to every error
/// (a new trace ID, correlation ID and time on each answer, so the status would be written at
/// every check), then at most `MESSAGE_MAX` characters.
pub fn status_message(raw: &str) -> String {
    let sanitized = sanitize_text(raw);
    let line = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    let stable = line.split(" Trace ID: ").next().unwrap_or(line.as_str());
    stable.chars().take(MESSAGE_MAX).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryStatus {
    pub state: EntryState,
    pub message: String,
    /// RFC 3339 UTC end of the token in use; `None` for no expiry, `inCluster` and the cloud
    /// kinds.
    pub token_expires: Option<String>,
}

impl EntryStatus {
    pub fn new(state: EntryState, message: &str, token_expires: Option<String>) -> EntryStatus {
        let message = match state {
            EntryState::Ready => String::new(),
            _ => status_message(message),
        };
        EntryStatus {
            state,
            message,
            token_expires,
        }
    }

    /// True when the Secret's annotations already say this; `checked-at` does not count.
    pub fn same_as(&self, annotations: Option<&BTreeMap<String, String>>) -> bool {
        let value = |key: &str| {
            annotations
                .and_then(|annotations| annotations.get(key))
                .map(String::as_str)
        };
        value(STATE_ANNOTATION) == Some(self.state.as_str())
            && value(MESSAGE_ANNOTATION) == Some(self.message.as_str())
            && value(TOKEN_EXPIRES_ANNOTATION) == self.token_expires.as_deref()
    }

    /// The merge patch that writes the four annotations; a `null` removes `token-expires`.
    pub fn patch(&self, now: DateTime<Utc>) -> Value {
        json!({
            "metadata": {
                "annotations": {
                    STATE_ANNOTATION: self.state.as_str(),
                    MESSAGE_ANNOTATION: self.message,
                    TOKEN_EXPIRES_ANNOTATION: self.token_expires,
                    CHECKED_AT_ANNOTATION: rfc3339(now),
                }
            }
        })
    }
}

/// The merge patch `{"data":{"renewed-token":"<base64>"}}`. Its `Debug` hides the token.
pub struct RenewedTokenPatch<'a>(pub &'a SecretString);

struct RenewedTokenData<'a>(&'a SecretString);

impl Serialize for RenewedTokenData<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(RENEWED_TOKEN_KEY, &STANDARD.encode(self.0.expose()))?;
        map.end()
    }
}

impl Serialize for RenewedTokenPatch<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("data", &RenewedTokenData(self.0))?;
        map.end()
    }
}

impl fmt::Debug for RenewedTokenPatch<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RenewedTokenPatch([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn annotations(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_message_is_sanitized_before_it_is_cut() {
        let jwt = skopos_fakekube::service_account_jwt("skopos-web", "skopos-web", 1, 2);
        let raw = format!("{} {jwt}", "x".repeat(290));
        let message = status_message(&raw);
        assert!(!message.contains("eyJ"), "no piece of the token is left");
        assert_eq!(message.chars().count(), MESSAGE_MAX);
    }

    #[test]
    fn a_message_is_one_line() {
        assert_eq!(
            status_message("  the API server said:\n\tno  route\r\nto host "),
            "the API server said: no route to host"
        );
    }

    #[test]
    fn the_trace_part_of_an_entra_error_is_left_out() {
        let first = status_message("The Microsoft Entra token endpoint answered HTTP 400 (invalid_client). AADSTS700016: Application not found.\r\nTrace ID: 0000aaaa-11bb Correlation ID: aaaa0000-bb11 Timestamp: 2026-12-12 10:00:00Z");
        let second = status_message("The Microsoft Entra token endpoint answered HTTP 400 (invalid_client). AADSTS700016: Application not found.\r\nTrace ID: 1111bbbb-22cc Correlation ID: bbbb1111-cc22 Timestamp: 2026-12-12 10:05:00Z");
        assert_eq!(first, second);
        assert!(first.ends_with("AADSTS700016: Application not found."));
    }

    #[test]
    fn ready_has_an_empty_message_and_the_others_keep_theirs() {
        assert_eq!(
            EntryStatus::new(EntryState::Ready, "ignored", None).message,
            ""
        );
        let failed = EntryStatus::new(EntryState::Failed, "the CA holds no certificate", None);
        assert_eq!(failed.message, "the CA holds no certificate");
        assert_eq!(EntryState::Unreachable.as_str(), "unreachable");
        assert_eq!(EntryState::Unauthorized.as_str(), "unauthorized");
        assert_eq!(EntryState::Failed.as_str(), "failed");
        assert_eq!(EntryState::Ready.as_str(), "ready");
    }

    #[test]
    fn the_status_is_the_same_only_when_state_message_and_expiry_are() {
        let status = EntryStatus::new(
            EntryState::Ready,
            "",
            Some("2026-12-12T09:00:00Z".to_string()),
        );
        let written = annotations(&[
            (STATE_ANNOTATION, "ready"),
            (MESSAGE_ANNOTATION, ""),
            (TOKEN_EXPIRES_ANNOTATION, "2026-12-12T09:00:00Z"),
            (CHECKED_AT_ANNOTATION, "2026-12-11T09:00:00Z"),
            ("skopos-ide.app/managed-by", "ui"),
        ]);
        assert!(
            status.same_as(Some(&written)),
            "checked-at alone never counts"
        );
        let other_expiry = EntryStatus::new(EntryState::Ready, "", None);
        assert!(!other_expiry.same_as(Some(&written)));
        let unreachable = EntryStatus::new(
            EntryState::Unreachable,
            "no route",
            Some("2026-12-12T09:00:00Z".to_string()),
        );
        assert!(!unreachable.same_as(Some(&written)));
        assert!(!status.same_as(None), "a new entry has no status yet");
    }

    #[test]
    fn the_patch_names_the_four_annotations_and_removes_an_absent_expiry() {
        let now = DateTime::from_timestamp(1_796_979_600, 0).expect("time");
        let patch = EntryStatus::new(EntryState::Unauthorized, "Unauthorized", None).patch(now);
        assert_eq!(
            patch,
            json!({
                "metadata": {
                    "annotations": {
                        "skopos-ide.app/state": "unauthorized",
                        "skopos-ide.app/message": "Unauthorized",
                        "skopos-ide.app/token-expires": null,
                        "skopos-ide.app/checked-at": "2026-12-11T09:00:00Z",
                    }
                }
            })
        );
    }

    #[test]
    fn the_renewed_token_patch_is_base64_under_data_and_hides_itself() {
        let token = SecretString::new("renewed-token-text");
        let patch = RenewedTokenPatch(&token);
        assert_eq!(
            serde_json::to_value(&patch).expect("patch"),
            json!({ "data": { "renewed-token": STANDARD.encode("renewed-token-text") } })
        );
        assert!(!format!("{patch:?}").contains("renewed-token-text"));
    }
}
