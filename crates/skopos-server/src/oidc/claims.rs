//! Claims of a token whose signature and standard claims were already checked.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;

/// Who signed in: the subject, the user name and the groups, without prefixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub subject: String,
    pub user_name: String,
    pub groups: Vec<String>,
}

/// The JSON payload of a compact JWT. Only for a token whose signature was verified.
pub fn jwt_payload(compact: &str) -> Option<Value> {
    let payload = compact.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

/// A claim that is a non-empty string.
pub fn string_claim(claims: &Value, name: &str) -> Option<String> {
    claims
        .get(name)?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The groups claim: a list of strings or one string; anything else is no groups.
pub fn groups(claims: &Value, name: &str) -> Vec<String> {
    match claims.get(name) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|group| !group.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(group)) if !group.is_empty() => vec![group.clone()],
        _ => Vec::new(),
    }
}

/// `sub`, the user name claim and the groups claim; `None` without `sub` or a user name.
pub fn person_from_claims(
    claims: &Value,
    username_claim: &str,
    groups_claim: &str,
) -> Option<Person> {
    Some(Person {
        subject: string_claim(claims, "sub")?,
        user_name: string_claim(claims, username_claim)?,
        groups: groups(claims, groups_claim),
    })
}

/// Everyone may sign in when `sign_in_groups` is empty; otherwise members of one of them.
pub fn may_sign_in(groups: &[String], sign_in_groups: &[String]) -> bool {
    sign_in_groups.is_empty() || groups.iter().any(|group| sign_in_groups.contains(group))
}

pub fn is_admin(groups: &[String], admin_groups: &[String]) -> bool {
    groups.iter().any(|group| admin_groups.contains(group))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn claims_come_from_the_payload() {
        let payload = URL_SAFE_NO_PAD
            .encode(br#"{"sub":"s1","preferred_username":"alice","groups":["a","",7,"b"]}"#);
        let claims = jwt_payload(&format!("e30.{payload}.c2ln")).expect("payload");
        let person = person_from_claims(&claims, "preferred_username", "groups").expect("person");
        assert_eq!(
            person,
            Person {
                subject: "s1".into(),
                user_name: "alice".into(),
                groups: vec!["a".into(), "b".into()]
            }
        );
        assert!(person_from_claims(&claims, "email", "groups").is_none());
        assert_eq!(
            groups(&json!({ "groups": "solo" }), "groups"),
            vec!["solo".to_string()]
        );
        assert!(groups(&json!({ "groups": { "a": 1 } }), "groups").is_empty());
        assert!(jwt_payload("not-a-jwt").is_none());
        assert!(jwt_payload(&format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(b"[1]"))).is_none());
    }

    #[test]
    fn groups_decide_sign_in_and_admin() {
        let groups = vec!["team-a".to_string()];
        assert!(may_sign_in(&groups, &[]));
        assert!(may_sign_in(&groups, &["team-a".to_string()]));
        assert!(!may_sign_in(&groups, &["admins".to_string()]));
        assert!(!is_admin(&groups, &[]));
        assert!(is_admin(&groups, &["team-a".to_string()]));
    }
}
