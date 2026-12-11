//! Back-channel logout tokens (OpenID Connect Back-Channel Logout 1.0, section 2.6).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use openidconnect::core::CoreJwsSigningAlgorithm;
use openidconnect::JsonWebKey;
use serde_json::Value;

use super::claims;
use super::provider::Provider;

pub const BACKCHANNEL_EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";
/// The oldest `iat` taken, in seconds before now.
pub const MAX_AGE_SECONDS: i64 = 600;
/// How far `iat` may be ahead of now, and how long after `exp` a token is still taken.
pub const CLOCK_SKEW_SECONDS: i64 = 60;

/// Whom a logout token names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutClaims {
    pub subject: Option<String>,
    pub sid: Option<String>,
}

/// Why a logout token was refused. The text never quotes the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LogoutTokenError {
    #[error("the logout token is not a signed JWT")]
    Malformed,
    #[error("the logout token's algorithm is not accepted")]
    Algorithm,
    #[error("the logout token's type is not accepted")]
    Type,
    #[error("the logout token names a key the provider has not published")]
    UnknownKey,
    #[error("the logout token's signature does not verify with the provider's keys")]
    Signature,
    #[error("the logout token's issuer is not the provider")]
    Issuer,
    #[error("the logout token is not for this client")]
    Audience,
    #[error("the logout token's iat is missing, too old or ahead of now")]
    IssuedAt,
    #[error("the logout token expired")]
    Expired,
    #[error("the logout token has no back-channel logout event")]
    Event,
    #[error("the logout token carries a nonce")]
    Nonce,
    #[error("the logout token names neither sub nor sid")]
    Subject,
}

/// The asymmetric JWS algorithms; `none` and the HMAC algorithms are refused.
pub fn algorithm(name: &str) -> Option<CoreJwsSigningAlgorithm> {
    match name {
        "RS256" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256),
        "RS384" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha384),
        "RS512" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha512),
        "PS256" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha256),
        "PS384" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha384),
        "PS512" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha512),
        "ES256" => Some(CoreJwsSigningAlgorithm::EcdsaP256Sha256),
        "ES384" => Some(CoreJwsSigningAlgorithm::EcdsaP384Sha384),
        "EdDSA" => Some(CoreJwsSigningAlgorithm::EdDsa),
        _ => None,
    }
}

fn decode_object(part: &str) -> Option<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(part).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

fn accepted_type(typ: &str) -> bool {
    let typ = typ.to_ascii_lowercase();
    typ == "logout+jwt" || typ == "application/logout+jwt" || typ == "jwt"
}

/// Checks `token` with the provider's keys and the rules of section 2.6 at `now` (Unix seconds,
/// system time).
pub fn validate(
    token: &str,
    provider: &Provider,
    client_id: &str,
    now: i64,
) -> Result<LogoutClaims, LogoutTokenError> {
    let mut parts = token.split('.');
    let (Some(header_part), Some(payload_part), Some(signature_part), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(LogoutTokenError::Malformed);
    };
    let header = decode_object(header_part).ok_or(LogoutTokenError::Malformed)?;
    let claims = decode_object(payload_part).ok_or(LogoutTokenError::Malformed)?;
    let signature = URL_SAFE_NO_PAD
        .decode(signature_part)
        .map_err(|_| LogoutTokenError::Malformed)?;
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .and_then(algorithm)
        .ok_or(LogoutTokenError::Algorithm)?;
    let type_taken = header
        .get("typ")
        .is_none_or(|typ| typ.as_str().is_some_and(accepted_type));
    if !type_taken {
        return Err(LogoutTokenError::Type);
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let candidates: Vec<_> = provider
        .metadata
        .jwks()
        .keys()
        .iter()
        .filter(|key| kid.is_none_or(|kid| key.key_id().is_some_and(|id| id.as_str() == kid)))
        .collect();
    if kid.is_some() && candidates.is_empty() {
        return Err(LogoutTokenError::UnknownKey);
    }
    let message = format!("{header_part}.{payload_part}");
    let verified = candidates.iter().any(|key| {
        key.verify_signature(&alg, message.as_bytes(), &signature)
            .is_ok()
    });
    if !verified {
        return Err(LogoutTokenError::Signature);
    }
    if claims.get("iss").and_then(Value::as_str) != Some(provider.issuer.as_str()) {
        return Err(LogoutTokenError::Issuer);
    }
    let for_us = match claims.get("aud") {
        Some(Value::String(audience)) => audience == client_id,
        Some(Value::Array(audiences)) => audiences
            .iter()
            .any(|audience| audience.as_str() == Some(client_id)),
        _ => false,
    };
    if !for_us {
        return Err(LogoutTokenError::Audience);
    }
    let issued_at = claims
        .get("iat")
        .and_then(Value::as_i64)
        .ok_or(LogoutTokenError::IssuedAt)?;
    if issued_at < now.saturating_sub(MAX_AGE_SECONDS)
        || issued_at > now.saturating_add(CLOCK_SKEW_SECONDS)
    {
        return Err(LogoutTokenError::IssuedAt);
    }
    if let Some(expiry) = claims.get("exp") {
        let expiry = expiry.as_i64().ok_or(LogoutTokenError::Expired)?;
        if expiry.saturating_add(CLOCK_SKEW_SECONDS) < now {
            return Err(LogoutTokenError::Expired);
        }
    }
    let has_event = claims
        .get("events")
        .and_then(Value::as_object)
        .and_then(|events| events.get(BACKCHANNEL_EVENT))
        .is_some_and(Value::is_object);
    if !has_event {
        return Err(LogoutTokenError::Event);
    }
    if claims.get("nonce").is_some() {
        return Err(LogoutTokenError::Nonce);
    }
    let subject = claims::string_claim(&claims, "sub");
    let sid = claims::string_claim(&claims, "sid");
    if subject.is_none() && sid.is_none() {
        return Err(LogoutTokenError::Subject);
    }
    Ok(LogoutClaims { subject, sid })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_asymmetric_algorithms_are_taken() {
        assert_eq!(
            algorithm("ES256"),
            Some(CoreJwsSigningAlgorithm::EcdsaP256Sha256)
        );
        assert_eq!(
            algorithm("RS256"),
            Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256)
        );
        for refused in ["none", "None", "HS256", "HS384", "HS512", "ES512", ""] {
            assert_eq!(algorithm(refused), None, "{refused}");
        }
    }

    #[test]
    fn types_and_parts_are_checked() {
        assert!(accepted_type("logout+jwt"));
        assert!(accepted_type("application/logout+JWT"));
        assert!(accepted_type("JWT"));
        assert!(!accepted_type("at+jwt"));
        assert!(decode_object("e30").is_some());
        assert!(decode_object("WzFd").is_none());
        assert!(decode_object("***").is_none());
    }
}
