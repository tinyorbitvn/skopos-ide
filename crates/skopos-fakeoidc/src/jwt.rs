//! The fake provider's ES256 key and JWT signing.

use anyhow::{anyhow, Context as _};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Map, Value};

/// A P-256 key made at start; it never leaves memory.
pub(crate) struct JwtSigner {
    key: EcdsaKeyPair,
    rng: SystemRandom,
    kid: String,
}

impl JwtSigner {
    pub(crate) fn generate(kid: &str) -> anyhow::Result<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| anyhow!("cannot generate the signing key"))?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|_| anyhow!("cannot load the signing key"))?;
        Ok(Self {
            key,
            rng,
            kid: kid.to_string(),
        })
    }

    /// The public key as a JWK: `x` and `y` are the 32-byte coordinates of the
    /// uncompressed point `0x04 || x || y` (RFC 7518 section 6.2.1).
    pub(crate) fn jwk(&self) -> anyhow::Result<Value> {
        let point = self.key.public_key().as_ref();
        let x = point.get(1..33).context("the public key is too short")?;
        let y = point.get(33..65).context("the public key is too short")?;
        Ok(json!({
            "kty": "EC",
            "crv": "P-256",
            "x": URL_SAFE_NO_PAD.encode(x),
            "y": URL_SAFE_NO_PAD.encode(y),
            "kid": self.kid,
            "use": "sig",
            "alg": "ES256"
        }))
    }

    /// Signs `claims`. `header` may set `typ` or override `alg` and `kid`; missing ones are
    /// filled in (`ES256`, this key's id, `JWT`). The signature is ES256 whatever `alg` says.
    pub(crate) fn sign(&self, header: Value, claims: &Value) -> anyhow::Result<String> {
        let mut header = match header {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        header.entry("alg").or_insert_with(|| json!("ES256"));
        header.entry("kid").or_insert_with(|| json!(self.kid));
        header.entry("typ").or_insert_with(|| json!("JWT"));
        let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Value::Object(header))?);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
        let input = format!("{header}.{payload}");
        let signature = self
            .key
            .sign(&self.rng, input.as_bytes())
            .map_err(|_| anyhow!("signing failed"))?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }
}
