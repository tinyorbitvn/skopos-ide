//! Authorization by the impersonated identity: deny rules for a user or a group, and the
//! groups the server may impersonate. A request without `Impersonate-User` is judged only by
//! `FakeKubeConfig`, as before.

use axum::http::HeaderMap;
use axum::response::Response;

use crate::identity::{impersonated_groups, impersonated_user};
use crate::{status, FakeKube, FakeResource};

/// Denies requests that impersonate a user or a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityDenyRule {
    /// The impersonated user the rule applies to; `None` for any user.
    pub user: Option<String>,
    /// A group the impersonated identity must carry; `None` for any groups.
    pub group: Option<String>,
    /// `get`, `list`, `watch`, `create`, `update`, `patch` or `delete`, or `*` for any verb.
    pub verb: String,
    /// The plural, with `/subresource` for a subresource (`pods/exec`), or `*` for any.
    pub plural: String,
    /// The namespace; `None` for every namespace and the cluster scope.
    pub namespace: Option<String>,
}

impl IdentityDenyRule {
    /// A rule for requests that impersonate `user`.
    pub fn for_user(user: &str, verb: &str, plural: &str, namespace: Option<&str>) -> Self {
        IdentityDenyRule {
            user: Some(user.to_owned()),
            group: None,
            verb: verb.to_owned(),
            plural: plural.to_owned(),
            namespace: namespace.map(str::to_owned),
        }
    }

    /// A rule for requests that impersonate `group` among their groups.
    pub fn for_group(group: &str, verb: &str, plural: &str, namespace: Option<&str>) -> Self {
        IdentityDenyRule {
            user: None,
            group: Some(group.to_owned()),
            verb: verb.to_owned(),
            plural: plural.to_owned(),
            namespace: namespace.map(str::to_owned),
        }
    }

    /// Whether the rule applies to this impersonated identity.
    pub fn applies_to(&self, user: &str, groups: &[String]) -> bool {
        self.user.as_deref().is_none_or(|wanted| wanted == user)
            && self
                .group
                .as_deref()
                .is_none_or(|wanted| groups.iter().any(|group| group == wanted))
    }

    /// Whether the rule covers this request.
    pub fn covers(&self, verb: &str, plural: &str, namespace: Option<&str>) -> bool {
        (self.verb == "*" || self.verb == verb)
            && (self.plural == "*" || self.plural == plural)
            && (self.namespace.is_none() || self.namespace.as_deref() == namespace)
    }
}

/// The identity rules and the groups the server may impersonate.
#[derive(Default)]
pub(crate) struct AuthzState {
    rules: Vec<IdentityDenyRule>,
    /// `None`: any group may be impersonated (the default). `Some`: only these.
    impersonable_groups: Option<Vec<String>>,
}

/// Whether an identity rule denies this request. Always false without `Impersonate-User`.
pub(crate) fn denies(
    authz: &AuthzState,
    headers: &HeaderMap,
    verb: &str,
    plural: &str,
    namespace: Option<&str>,
) -> bool {
    let Some(user) = impersonated_user(headers) else {
        return false;
    };
    let groups = impersonated_groups(headers);
    authz
        .rules
        .iter()
        .any(|rule| rule.applies_to(&user, &groups) && rule.covers(verb, plural, namespace))
}

/// The API server's 403 text. `resource` and `group` name the kind, `requested` adds a
/// subresource, `name` is the object the URL names.
fn forbidden_message(
    user: &str,
    verb: &str,
    group: &str,
    resource: &str,
    requested: &str,
    namespace: Option<&str>,
    name: Option<&str>,
) -> String {
    let qualified = if group.is_empty() {
        resource.to_owned()
    } else {
        format!("{resource}.{group}")
    };
    let target = match name {
        Some(name) => format!("{qualified} \"{name}\""),
        None => qualified,
    };
    let scope = match namespace {
        Some(namespace) => format!("in the namespace \"{namespace}\""),
        None => "at the cluster scope".to_owned(),
    };
    format!(
        "{target} is forbidden: User \"{user}\" cannot {verb} resource \"{requested}\" in API group \"{group}\" {scope}"
    )
}

/// The API server's 403 when an identity rule denies the request. `requested` is the plural,
/// with `/subresource` for a subresource.
pub(crate) fn refuse(
    authz: &AuthzState,
    headers: &HeaderMap,
    res: &FakeResource,
    verb: &str,
    requested: &str,
    namespace: Option<&str>,
    name: Option<&str>,
) -> Option<Response> {
    if !denies(authz, headers, verb, requested, namespace) {
        return None;
    }
    let user = impersonated_user(headers)?;
    let message = forbidden_message(
        &user,
        verb,
        &res.group,
        &res.plural,
        requested,
        namespace,
        name,
    );
    Some(status(403, "Forbidden", &message))
}

/// The API server's 403 when the request impersonates a group the server may not impersonate.
/// `caller` is the user the request's token stands for.
pub(crate) fn refuse_impersonation(
    authz: &AuthzState,
    caller: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let allowed = authz.impersonable_groups.as_ref()?;
    let refused = impersonated_groups(headers)
        .into_iter()
        .find(|group| !allowed.contains(group))?;
    let message = forbidden_message(
        caller,
        "impersonate",
        "",
        "groups",
        "groups",
        None,
        Some(&refused),
    );
    Some(status(403, "Forbidden", &message))
}

impl FakeKube {
    /// Adds an identity rule. A request that impersonates the rule's user or group and matches
    /// its verb, plural and namespace gets the API server's 403. A request without
    /// `Impersonate-User` is never affected.
    pub fn deny_identity(&self, rule: IdentityDenyRule) {
        self.inner.lock().authz.rules.push(rule);
    }

    /// Drops every identity rule.
    pub fn clear_identity_rules(&self) {
        self.inner.lock().authz.rules.clear();
    }

    /// Lets the server impersonate only `groups`; `None`, the default, allows any group. A
    /// request that impersonates another group gets 403 on every path before any handler runs.
    pub fn limit_impersonated_groups(&self, groups: Option<&[&str]>) {
        let groups = groups.map(|groups| {
            groups
                .iter()
                .map(|group| String::from(*group))
                .collect::<Vec<String>>()
        });
        self.inner.lock().authz.impersonable_groups = groups;
    }
}

/// Whether any identity rule applies to the request's impersonated identity, so a review for
/// `*` answers `allowed: false`. Always false without `Impersonate-User`.
pub(crate) fn limits(authz: &AuthzState, headers: &HeaderMap) -> bool {
    let Some(user) = impersonated_user(headers) else {
        return false;
    };
    let groups = impersonated_groups(headers);
    authz
        .rules
        .iter()
        .any(|rule| rule.applies_to(&user, &groups))
}

/// Whether the server may impersonate the group `name`, as a review for `impersonate` on
/// `groups` asks.
pub(crate) fn may_impersonate_group(authz: &AuthzState, name: Option<&str>) -> bool {
    match (&authz.impersonable_groups, name) {
        (None, _) => true,
        (Some(allowed), Some(name)) => allowed.iter().any(|group| group == name),
        (Some(_), None) => false,
    }
}
