//! AWS Signature Version 4 (`AWS4-HMAC-SHA256`) for the AWS calls the web server makes: STS,
//! EKS, and the presigned STS URL an EKS token carries (web spec §5.11). Pinned to the AWS
//! signing test suite (`awslabs/aws-c-auth`, `tests/aws-signing-test-suite/v4`).

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::error::{CoreResult, ErrorCode, IpcError};

type HmacSha256 = Hmac<Sha256>;

/// The SHA-256 of an empty body, in hex.
pub const EMPTY_BODY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// HMAC-SHA256 of `data` under `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> CoreResult<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| {
        IpcError::new(
            ErrorCode::Internal,
            "The request signing key could not be used.",
        )
    })?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().as_slice().to_vec())
}

/// SHA-256 of `data`, in lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(Sha256::digest(data).as_slice())
}

/// `bytes` in lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231 test cases 1 and 2 (https://www.rfc-editor.org/rfc/rfc4231): `hmac` 0.13 and
    /// the workspace's `sha2` 0.11 work together.
    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There").unwrap()),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?").unwrap()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn an_empty_body_hashes_to_the_known_value() {
        assert_eq!(sha256_hex(b""), EMPTY_BODY_SHA256);
    }
}
