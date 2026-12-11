//! Who a source's cluster client acts as (web spec §5.2 item 3, §5.6): the bearer token of the
//! server's own identity, and the person every request impersonates.

use std::sync::Arc;

use crate::auth_providers::TokenProvider;
use crate::error::{CoreResult, ErrorCode, IpcError};

/// Names that belong to the cluster's own components and groups, never to a person.
const RESERVED_PREFIX: &str = "system:";

/// The user and groups every request of a client impersonates. A `system:` name is refused,
/// and so is an empty name or one with a control character, which no header can carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Impersonation {
    user: String,
    groups: Vec<String>,
}

fn check_name(name: &str) -> CoreResult<()> {
    if name.starts_with(RESERVED_PREFIX) {
        return Err(IpcError::new(
            ErrorCode::InvalidInput,
            format!("{name} is a reserved name and is never impersonated"),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(IpcError::new(
            ErrorCode::InvalidInput,
            "An impersonated name holds a control character",
        ));
    }
    Ok(())
}

impl Impersonation {
    pub fn new(user: impl Into<String>, groups: Vec<String>) -> CoreResult<Impersonation> {
        let user = user.into();
        if user.is_empty() {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                "The impersonated user name is empty",
            ));
        }
        check_name(&user)?;
        for group in &groups {
            if group.is_empty() {
                return Err(IpcError::new(
                    ErrorCode::InvalidInput,
                    "An impersonated group name is empty",
                ));
            }
            check_name(group)?;
        }
        Ok(Impersonation { user, groups })
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// Sets `kube`'s impersonation fields, which it sends as headers on every request of the
    /// client. Clears the ones a source never sets.
    pub(crate) fn apply(&self, config: &mut kube::Config) {
        config.auth_info.impersonate = Some(self.user.clone());
        config.auth_info.impersonate_groups =
            (!self.groups.is_empty()).then(|| self.groups.clone());
        config.auth_info.impersonate_uid = None;
        config.auth_info.impersonate_user_extra = None;
    }
}

/// The credentials of a source's cluster client (`catalog::source`): the token it sends as
/// itself, and the person it acts as. `None` impersonation sends the requests as the token's
/// own identity.
#[derive(Clone)]
pub struct ClientIdentity {
    pub token: Arc<dyn TokenProvider>,
    pub impersonation: Option<Impersonation>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names_are_refused() {
        let err = Impersonation::new("system:admin", Vec::new()).unwrap_err();
        assert_eq!(
            err.message,
            "system:admin is a reserved name and is never impersonated"
        );
        let err = Impersonation::new(
            "alice",
            vec!["team-a".to_owned(), "system:masters".to_owned()],
        )
        .unwrap_err();
        assert_eq!(
            err.message,
            "system:masters is a reserved name and is never impersonated"
        );
        let err = Impersonation::new("", Vec::new()).unwrap_err();
        assert_eq!(err.message, "The impersonated user name is empty");
        assert!(Impersonation::new("alice\n", Vec::new()).is_err());
        assert!(Impersonation::new("alice", vec![String::new()]).is_err());

        let allowed = Impersonation::new("alice@example.com", vec!["team-a".to_owned()]).unwrap();
        assert_eq!(allowed.user(), "alice@example.com");
        assert_eq!(allowed.groups().to_vec(), vec!["team-a".to_owned()]);
    }

    #[test]
    fn the_identity_goes_into_the_client_config() {
        let mut config = kube::Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.auth_info.impersonate_uid = Some("u-1".to_owned());
        let impersonation =
            Impersonation::new("alice", vec!["team-a".to_owned(), "team-b".to_owned()]).unwrap();

        impersonation.apply(&mut config);

        assert_eq!(config.auth_info.impersonate.as_deref(), Some("alice"));
        assert_eq!(
            config.auth_info.impersonate_groups,
            Some(vec!["team-a".to_owned(), "team-b".to_owned()])
        );
        assert_eq!(config.auth_info.impersonate_uid, None);
        assert_eq!(config.auth_info.impersonate_user_extra, None);
    }
}
