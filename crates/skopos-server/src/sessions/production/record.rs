//! The Secret that holds one session (contracts 8.6): its name, its label, its one key and its
//! one annotation, the two merge patches, and how a record is read back.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use k8s_openapi::api::core::v1::Secret;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::ByteString;
use serde_json::{json, Value};

use crate::sessions::{SessionHash, SessionRecord};

/// `skopos-session-<SessionHash::as_str()>`: the hash of the cookie's value, never the value.
pub const SESSION_PREFIX: &str = "skopos-session-";
pub const KIND_LABEL: &str = "skopos-ide.app/kind";
pub const SESSION_KIND: &str = "session";
/// The label selector of the store's lists and of its watch.
pub const SESSION_SELECTOR: &str = "skopos-ide.app/kind=session";
/// The one key of `data`: the record as JSON, its tokens included, so it is never logged.
pub const RECORD_KEY: &str = "record";
/// The last activity, RFC 3339 UTC. `record_activity` patches only this.
pub const LAST_ACTIVE_ANNOTATION: &str = "skopos-ide.app/last-active";

/// Why a Secret gave no record. Never holds the Secret's name or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    NoRecord,
    NotARecord,
    OtherName,
}

impl Unreadable {
    pub fn as_str(self) -> &'static str {
        match self {
            Unreadable::NoRecord => "it has no record key",
            Unreadable::NotARecord => "its record is not a session record",
            Unreadable::OtherName => "its record belongs to another name",
        }
    }
}

/// The Secret name of a session; `None` when the hash is not 64 lower-case hex digits, so a
/// name that could change a request's path is never sent.
pub fn secret_name(hash: &SessionHash) -> Option<String> {
    let text = hash.as_str();
    let hex = text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    hex.then(|| format!("{SESSION_PREFIX}{text}"))
}

/// The name of a session Secret met in a list or a watch.
pub fn name_of(secret: &Secret) -> Option<&str> {
    secret
        .metadata
        .name
        .as_deref()
        .filter(|name| name.starts_with(SESSION_PREFIX))
}

/// RFC 3339 UTC with `Z`, with fractions of a second only when the time has them.
pub fn time_text(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// The Secret `insert` creates; `None` when the hash gives no name or the record does not
/// serialize.
pub fn new_secret(record: &SessionRecord) -> Option<Secret> {
    let name = secret_name(&record.hash)?;
    let bytes = serde_json::to_vec(record).ok()?;
    Some(Secret {
        metadata: ObjectMeta {
            name: Some(name),
            labels: Some(BTreeMap::from([(
                KIND_LABEL.to_string(),
                SESSION_KIND.to_string(),
            )])),
            annotations: Some(BTreeMap::from([(
                LAST_ACTIVE_ANNOTATION.to_string(),
                time_text(record.last_active_at),
            )])),
            ..ObjectMeta::default()
        },
        type_: Some("Opaque".to_string()),
        data: Some(BTreeMap::from([(
            RECORD_KEY.to_string(),
            ByteString(bytes),
        )])),
        ..Secret::default()
    })
}

/// The merge patch of `update`: `data.record` and nothing else, so it never moves the
/// annotation. The fake and the API server take `data` as base64.
pub fn record_patch(record: &SessionRecord) -> Option<Value> {
    let bytes = serde_json::to_vec(record).ok()?;
    Some(json!({ "data": { RECORD_KEY: STANDARD.encode(bytes) } }))
}

/// The merge patch of `record_activity`: the one annotation and nothing else, so it never
/// puts back tokens a refresh replaced.
pub fn activity_patch(at: DateTime<Utc>) -> Value {
    json!({ "metadata": { "annotations": { LAST_ACTIVE_ANNOTATION: time_text(at) } } })
}

/// The record a Secret holds, its last activity the later of the record's own and the
/// annotation's. A record whose hash does not give this Secret's name is refused.
pub fn record_of(secret: &Secret) -> Result<SessionRecord, Unreadable> {
    let bytes = secret
        .data
        .as_ref()
        .and_then(|data| data.get(RECORD_KEY))
        .ok_or(Unreadable::NoRecord)?;
    let mut record: SessionRecord =
        serde_json::from_slice(&bytes.0).map_err(|_| Unreadable::NotARecord)?;
    match secret_name(&record.hash) {
        Some(name) if secret.metadata.name.as_deref() == Some(name.as_str()) => {}
        _ => return Err(Unreadable::OtherName),
    }
    if let Some(active) = annotation_time(secret) {
        if active > record.last_active_at {
            record.last_active_at = active;
        }
    }
    Ok(record)
}

fn annotation_time(secret: &Secret) -> Option<DateTime<Utc>> {
    let text = secret
        .metadata
        .annotations
        .as_ref()?
        .get(LAST_ACTIVE_ANNOTATION)?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use serde_json::json;

    use super::*;
    use crate::secret::SecretString;
    use crate::sessions::SessionId;

    fn start() -> DateTime<Utc> {
        DateTime::from_timestamp(1_796_979_600, 0).expect("2026-12-11T09:00:00Z")
    }

    fn record() -> SessionRecord {
        SessionRecord {
            hash: SessionId::generate().expect("an id").session_hash(),
            issuer: "https://issuer.test".to_string(),
            subject: "alice".to_string(),
            user_name: "user-alice".to_string(),
            groups: vec!["team-a".to_string()],
            admin: false,
            sid: Some("sid-1".to_string()),
            refresh_token: Some(SecretString::new("refresh-secret")),
            id_token: SecretString::new("id-token-secret"),
            created_at: start(),
            last_active_at: start(),
            ends_at: start() + TimeDelta::hours(10),
            access_expires_at: start() + TimeDelta::hours(24),
            refresh_at: None,
            refresh_failures: 0,
        }
    }

    fn hash(text: &str) -> SessionHash {
        serde_json::from_value(json!(text)).expect("a hash")
    }

    fn set_annotation(secret: &mut Secret, value: &str) {
        secret
            .metadata
            .annotations
            .get_or_insert_with(BTreeMap::new)
            .insert(LAST_ACTIVE_ANNOTATION.to_string(), value.to_string());
    }

    #[test]
    fn a_session_secret_is_named_after_its_hash_only() {
        let record = record();
        let name = secret_name(&record.hash).expect("a name");
        assert_eq!(name, format!("skopos-session-{}", record.hash.as_str()));
        assert_eq!(name.len(), 79);
        assert!(name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-')));
        assert_eq!(secret_name(&hash("../../configmaps/x")), None);
        assert_eq!(secret_name(&hash(&"A".repeat(64))), None);
        let secret = new_secret(&record).expect("a Secret");
        assert_eq!(name_of(&secret), Some(name.as_str()));
        let mut other = secret.clone();
        other.metadata.name = Some("skopos-user-0a1b".to_string());
        assert_eq!(name_of(&other), None);
    }

    #[test]
    fn a_record_reads_back_from_its_new_secret() {
        let record = record();
        let secret = new_secret(&record).expect("a Secret");
        let labels = secret.metadata.labels.clone().unwrap_or_default();
        assert_eq!(
            labels.get(KIND_LABEL).map(String::as_str),
            Some(SESSION_KIND)
        );
        assert_eq!(secret.type_.as_deref(), Some("Opaque"));
        let keys: Vec<String> = secret
            .data
            .iter()
            .flat_map(|data| data.keys().cloned())
            .collect();
        assert_eq!(keys, vec![RECORD_KEY.to_string()]);
        let active = secret
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(LAST_ACTIVE_ANNOTATION))
            .cloned();
        assert_eq!(active.as_deref(), Some("2026-12-11T09:00:00Z"));
        assert_eq!(record_of(&secret), Ok(record));
    }

    #[test]
    fn a_read_takes_the_later_of_the_record_and_the_annotation() {
        let record = record();
        let mut secret = new_secret(&record).expect("a Secret");
        let later = start() + TimeDelta::seconds(61);
        set_annotation(&mut secret, &time_text(later));
        assert_eq!(record_of(&secret).expect("a record").last_active_at, later);
        set_annotation(&mut secret, &time_text(start() - TimeDelta::seconds(5)));
        assert_eq!(
            record_of(&secret).expect("a record").last_active_at,
            start()
        );
        set_annotation(&mut secret, "not a time");
        assert_eq!(
            record_of(&secret).expect("a record").last_active_at,
            start()
        );
    }

    #[test]
    fn each_patch_names_one_field() {
        let record = record();
        let update = record_patch(&record).expect("a patch");
        assert_eq!(update.as_object().map(|object| object.len()), Some(1));
        let encoded = update
            .pointer("/data/record")
            .and_then(Value::as_str)
            .expect("data.record");
        let decoded: Value =
            serde_json::from_slice(&STANDARD.decode(encoded).expect("base64")).expect("JSON");
        assert_eq!(decoded, serde_json::to_value(&record).expect("JSON"));
        assert_eq!(
            activity_patch(start() + TimeDelta::seconds(61)),
            json!({ "metadata": { "annotations": { LAST_ACTIVE_ANNOTATION: "2026-12-11T09:01:01Z" } } })
        );
    }

    #[test]
    fn a_secret_without_a_readable_record_names_why_and_nothing_of_it() {
        let record = record();
        let mut empty = new_secret(&record).expect("a Secret");
        empty.data = None;
        assert_eq!(record_of(&empty), Err(Unreadable::NoRecord));
        let mut damaged = new_secret(&record).expect("a Secret");
        damaged.data = Some(BTreeMap::from([(
            RECORD_KEY.to_string(),
            ByteString(b"{\"refreshToken\":\"refresh-secret\"".to_vec()),
        )]));
        assert_eq!(record_of(&damaged), Err(Unreadable::NotARecord));
        let mut moved = new_secret(&record).expect("a Secret");
        moved.metadata.name = Some(format!("{SESSION_PREFIX}{}", "0".repeat(64)));
        assert_eq!(record_of(&moved), Err(Unreadable::OtherName));
        for why in [
            Unreadable::NoRecord,
            Unreadable::NotARecord,
            Unreadable::OtherName,
        ] {
            assert!(!why.as_str().contains("refresh-secret"));
            assert!(!why.as_str().contains(record.hash.as_str()));
        }
    }
}
