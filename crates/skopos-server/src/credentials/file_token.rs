//! The pod's projected ServiceAccount token, read again on each ask: the kubelet rotates the
//! file, and core asks again shortly before the token's `exp` and after a 401.

use std::path::PathBuf;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::Deserialize;
use skopos_core::auth_providers::{BoxFuture, Timestamp, Token, TokenProvider};
use skopos_core::error::{CoreResult, ErrorCode, IpcError};
use skopos_core::secrets::Secret;

pub struct FileToken {
    path: PathBuf,
}

impl FileToken {
    pub fn new(path: PathBuf) -> FileToken {
        FileToken { path }
    }
}

#[derive(Deserialize)]
struct Claims {
    exp: Option<i64>,
}

/// The `exp` claim of a JWT, read without checking its signature (only to know when to ask
/// again). `None` when the token is not a JWT or has no `exp`.
pub fn jwt_expiry(token: &str) -> Option<Timestamp> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    Timestamp::from_second(claims.exp?).ok()
}

impl TokenProvider for FileToken {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        Box::pin(async move {
            let text = tokio::fs::read_to_string(&self.path)
                .await
                .map_err(|error| {
                    IpcError::new(
                        ErrorCode::Internal,
                        format!(
                            "cannot read the pod's service account token: {}",
                            error.kind()
                        ),
                    )
                })?;
            let bearer = text.trim().to_string();
            if bearer.is_empty() {
                return Err(IpcError::new(
                    ErrorCode::Internal,
                    "the pod's service account token file is empty",
                ));
            }
            let expires_at = jwt_expiry(&bearer);
            Ok(Token {
                bearer: Secret::new(bearer),
                expires_at,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use super::*;

    fn jwt(claims: &str) -> String {
        format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims))
    }

    #[test]
    fn the_expiry_comes_from_the_tokens_exp_claim() {
        assert_eq!(
            jwt_expiry(&jwt(r#"{"exp":1900000000,"iat":1899996400}"#)),
            Timestamp::from_second(1_900_000_000).ok()
        );
        assert_eq!(jwt_expiry(&jwt(r#"{"iat":1}"#)), None);
        assert_eq!(jwt_expiry("not-a-jwt"), None);
        assert_eq!(jwt_expiry("a.%%%.c"), None);
    }

    #[tokio::test]
    async fn an_empty_or_missing_file_is_an_error_without_its_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = FileToken::new(dir.path().join("token"));
        let error = missing.token().await.expect_err("no file");
        assert_eq!(error.code, ErrorCode::Internal);
        std::fs::write(dir.path().join("token"), " \n").expect("token");
        let empty = FileToken::new(dir.path().join("token"));
        assert_eq!(
            empty.token().await.expect_err("empty").message,
            "the pod's service account token file is empty"
        );
    }
}
