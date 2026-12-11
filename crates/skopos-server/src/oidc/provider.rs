//! The identity provider as discovery found it.

use std::sync::{Arc, PoisonError, RwLock};

use openidconnect::ProviderMetadataWithLogout;
use url::Url;

use super::OidcClient;

/// The discovered provider: its metadata (with the JWKS), the client and its logout URLs.
pub struct Provider {
    /// `oidc.issuerUrl` as configured; ID and logout tokens must carry exactly this `iss`.
    pub issuer: String,
    pub metadata: ProviderMetadataWithLogout,
    pub client: OidcClient,
    pub end_session_url: Option<Url>,
    pub userinfo_url: Option<String>,
}

/// The current provider; empty until discovery has been read.
#[derive(Default)]
pub struct ProviderSlot {
    current: RwLock<Option<Arc<Provider>>>,
}

impl ProviderSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self) -> Option<Arc<Provider>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set(&self, provider: Provider) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(provider));
    }
}
