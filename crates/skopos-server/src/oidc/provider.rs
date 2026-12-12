//! The identity provider as discovery found it, the task that keeps it read, and the read of
//! its keys when a token names a key the server does not hold (spec 5.5).

use std::sync::{Arc, PoisonError, RwLock};

use chrono::{DateTime, TimeDelta, Utc};
use openidconnect::core::{CoreIdToken, CoreJsonWebKeySet};
use openidconnect::{
    ClaimsVerificationError, ClientId, ClientSecret, IssuerUrl, NonceVerifier,
    ProviderMetadataWithLogout, RedirectUrl, SignatureVerificationError,
};
use tokio::task::JoinHandle;
use url::Url;

use super::OidcClient;
use crate::state::AppState;

/// The least time between two reads of the keys caused by an unknown key id (spec 5.5).
pub const KEY_REREAD_SECONDS: i64 = 60;

/// The discovered provider: its metadata (with the JWKS), the client and its logout URLs.
pub struct Provider {
    /// `oidc.issuerUrl` as configured; ID and logout tokens must carry exactly this `iss`.
    pub issuer: String,
    pub metadata: ProviderMetadataWithLogout,
    pub client: OidcClient,
    pub end_session_url: Option<Url>,
    pub userinfo_url: Option<String>,
}

impl Provider {
    /// Checks an ID token's signature with this provider's keys, and its issuer, audience,
    /// expiry and nonce. The verifier borrows the client and lives only inside this call, so no
    /// await holds it.
    pub fn check_id_token<N: NonceVerifier>(
        &self,
        id_token: &CoreIdToken,
        nonce: N,
    ) -> Result<(), ClaimsVerificationError> {
        let verifier = self.client.id_token_verifier();
        id_token.claims(&verifier, nonce).map(|_| ())
    }
}

/// `true` when a check failed because no held key matches the token's key id; reading the keys
/// again may then help.
pub fn names_unknown_key(error: &ClaimsVerificationError) -> bool {
    matches!(
        error,
        ClaimsVerificationError::SignatureVerification(SignatureVerificationError::NoMatchingKey)
    )
}

/// The current provider; empty until discovery has been read.
pub struct ProviderSlot {
    current: RwLock<Option<Arc<Provider>>>,
    /// When an unknown key id last made the server read the keys. Held while such a read runs,
    /// so concurrent checks wait for it and share its result.
    key_reread: tokio::sync::Mutex<Option<DateTime<Utc>>>,
}

impl Default for ProviderSlot {
    fn default() -> Self {
        Self {
            current: RwLock::new(None),
            key_reread: tokio::sync::Mutex::new(None),
        }
    }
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
        self.store(Arc::new(provider));
    }

    fn store(&self, provider: Arc<Provider>) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(provider);
    }

    /// Reads the provider's keys again because a token named a key that `seen` does not hold.
    /// Returns the provider to check the token with again: the one a concurrent or earlier call
    /// already put in place, or a new one with the keys read now. Returns `None` when the keys
    /// were read for this reason less than `KEY_REREAD_SECONDS` ago (injected clock) or the read
    /// failed; the token then fails as it did.
    pub async fn reread_keys(
        &self,
        state: &AppState,
        seen: &Arc<Provider>,
    ) -> Option<Arc<Provider>> {
        let mut last = self.key_reread.lock().await;
        if let Some(newer) = self.get().filter(|current| !Arc::ptr_eq(current, seen)) {
            return Some(newer);
        }
        let now = state.clock.now();
        let previous = *last;
        let recent = previous.is_some_and(|at| {
            now.signed_duration_since(at) < TimeDelta::seconds(KEY_REREAD_SECONDS)
        });
        if recent {
            return None;
        }
        *last = Some(now);
        match with_keys_read_again(state, seen).await {
            Ok(provider) => {
                let provider = Arc::new(provider);
                self.store(Arc::clone(&provider));
                Some(provider)
            }
            Err(error) => {
                tracing::warn!("{error}");
                None
            }
        }
    }
}

/// Reads the discovery document and the keys, and makes the client.
pub async fn discover(state: &AppState) -> Result<Provider, String> {
    let issuer = state.config.oidc.issuer_url.clone();
    let issuer_url =
        IssuerUrl::new(issuer.clone()).map_err(|_| "oidc.issuerUrl is not a URL".to_string())?;
    let metadata = ProviderMetadataWithLogout::discover_async(issuer_url, &state.http)
        .await
        .map_err(|error| format!("reading the discovery document failed: {error}"))?;
    provider_from(state, issuer, metadata)
}

/// `provider` with its keys read again from its `jwks_uri`.
async fn with_keys_read_again(state: &AppState, provider: &Provider) -> Result<Provider, String> {
    let jwks = CoreJsonWebKeySet::fetch_async(provider.metadata.jwks_uri(), &state.http)
        .await
        .map_err(|error| format!("reading the identity provider's keys again failed: {error}"))?;
    let metadata = provider.metadata.clone().set_jwks(jwks);
    provider_from(state, provider.issuer.clone(), metadata)
}

/// The provider from its metadata: the client with the redirect URL
/// `<publicUrl>/auth/callback`, and the end-session and userinfo URLs.
fn provider_from(
    state: &AppState,
    issuer: String,
    metadata: ProviderMetadataWithLogout,
) -> Result<Provider, String> {
    let redirect = RedirectUrl::new(format!("{}/auth/callback", state.public_origin))
        .map_err(|_| "publicUrl is not a URL".to_string())?;
    let end_session_url = metadata
        .additional_metadata()
        .end_session_endpoint
        .as_ref()
        .map(|url| url.url().clone());
    let userinfo_url = metadata
        .userinfo_endpoint()
        .map(|url| url.url().to_string());
    let client = OidcClient::from_provider_metadata(
        metadata.clone(),
        ClientId::new(state.config.oidc.client_id.clone()),
        Some(ClientSecret::new(state.client_secret.expose().to_string())),
    )
    .set_redirect_uri(redirect);
    Ok(Provider {
        issuer,
        metadata,
        client,
        end_session_url,
        userinfo_url,
    })
}

/// Reads discovery until it succeeds (every `discovery_retry`), then again every `rediscover`
/// so new signing keys are picked up.
pub fn spawn_discovery(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match discover(&state).await {
                Ok(provider) => {
                    state.provider.set(provider);
                    tokio::time::sleep(state.timings.rediscover).await;
                }
                Err(error) => {
                    tracing::warn!("{error}");
                    tokio::time::sleep(state.timings.discovery_retry).await;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_key_reads_the_keys_again() {
        let missing = ClaimsVerificationError::SignatureVerification(
            SignatureVerificationError::NoMatchingKey,
        );
        assert!(names_unknown_key(&missing));
        let bad = ClaimsVerificationError::SignatureVerification(
            SignatureVerificationError::CryptoError("bad".to_string()),
        );
        assert!(!names_unknown_key(&bad));
        assert!(!names_unknown_key(&ClaimsVerificationError::Expired(
            "old".to_string()
        )));
    }
}
