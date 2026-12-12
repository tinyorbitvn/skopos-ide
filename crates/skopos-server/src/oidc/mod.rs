//! OpenID Connect: the provider's client, sign-in, refresh and logout.

pub mod claims;
pub mod http;
pub mod login;
pub mod logout;
pub mod logout_token;
pub mod provider;
pub mod refresh;

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use openidconnect::core::CoreClient;
use openidconnect::{EndpointMaybeSet, EndpointNotSet, EndpointSet};

/// The client `from_provider_metadata` returns: the authorization URL set, and the token and
/// userinfo endpoints as discovery found them.
pub type OidcClient = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// The access token's lifetime when the token answer has no `expires_in`.
pub const DEFAULT_ACCESS_SECONDS: i64 = 300;
const MIN_ACCESS_SECONDS: i64 = 10;
const MAX_ACCESS_SECONDS: i64 = 86_400;

/// The access token's lifetime: `expires_in`, or 300 s without it, kept within 10 s and a day.
pub fn access_lifetime(expires_in: Option<Duration>) -> TimeDelta {
    let seconds = expires_in
        .map(|lifetime| i64::try_from(lifetime.as_secs()).unwrap_or(MAX_ACCESS_SECONDS))
        .unwrap_or(DEFAULT_ACCESS_SECONDS);
    TimeDelta::seconds(seconds.clamp(MIN_ACCESS_SECONDS, MAX_ACCESS_SECONDS))
}

/// When to refresh: after two thirds of the lifetime.
pub fn refresh_due(issued: DateTime<Utc>, lifetime: TimeDelta) -> DateTime<Utc> {
    let lead = TimeDelta::seconds(lifetime.num_seconds().saturating_mul(2) / 3);
    issued.checked_add_signed(lead).unwrap_or(issued)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifetimes_are_bounded_and_refresh_comes_at_two_thirds() {
        assert_eq!(access_lifetime(None), TimeDelta::seconds(300));
        assert_eq!(
            access_lifetime(Some(Duration::from_secs(3600))),
            TimeDelta::seconds(3600)
        );
        assert_eq!(
            access_lifetime(Some(Duration::from_secs(1))),
            TimeDelta::seconds(10)
        );
        assert_eq!(
            access_lifetime(Some(Duration::from_secs(u64::MAX))),
            TimeDelta::seconds(86_400)
        );
        let issued = DateTime::from_timestamp(1_796_979_600, 0).expect("time");
        assert_eq!(
            refresh_due(issued, TimeDelta::seconds(300)),
            issued + TimeDelta::seconds(200)
        );
    }
}
