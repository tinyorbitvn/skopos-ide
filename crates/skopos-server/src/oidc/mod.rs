//! OpenID Connect: the provider's client, sign-in, refresh and logout.

pub mod http;
pub mod provider;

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
