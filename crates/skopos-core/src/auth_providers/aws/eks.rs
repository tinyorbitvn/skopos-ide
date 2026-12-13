//! The EKS cluster token (web spec §3 fact 1): `k8s-aws-v1.` followed by the unpadded base64url
//! of an STS `GetCallerIdentity` URL, presigned with SigV4, with the cluster name as the signed
//! `x-k8s-aws-id` header. The cluster's authenticator calls STS with it to learn who signed.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use url::Url;

use crate::auth_providers::sigv4::{self, Signing, SigningKeys};
use crate::auth_providers::Timestamp;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

pub const EKS_TOKEN_PREFIX: &str = "k8s-aws-v1.";
/// The signed header that binds a token to one cluster.
pub const CLUSTER_ID_HEADER: &str = "x-k8s-aws-id";
/// What the official tools put in `X-Amz-Expires` (spec §3 fact 1). The authenticator checks
/// the signing time itself and accepts a token for 15 minutes.
pub const PRESIGN_EXPIRES_SECS: u32 = 60;

/// The token for `cluster_name` in `region`, signed with `keys` at `at`. The caller has checked
/// `region` and `cluster_name` (`ids::aws_region`, `ids::eks_cluster_name`).
pub fn eks_token(
    keys: SigningKeys<'_>,
    region: &str,
    cluster_name: &str,
    at: Timestamp,
) -> CoreResult<Secret> {
    let mut url = Url::parse(&format!("https://sts.{region}.amazonaws.com/")).map_err(|_| {
        IpcError::new(
            ErrorCode::InvalidInput,
            "The AWS region does not make a valid STS address.",
        )
    })?;
    url.query_pairs_mut()
        .append_pair("Action", "GetCallerIdentity")
        .append_pair("Version", "2011-06-15");
    let signing = Signing {
        keys,
        region,
        service: "sts",
        at,
    };
    let presigned = sigv4::presign(
        &signing,
        "GET",
        &url,
        &[(CLUSTER_ID_HEADER, cluster_name)],
        PRESIGN_EXPIRES_SECS,
    )?;
    Ok(Secret::new(format!(
        "{EKS_TOKEN_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(presigned.expose())
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_ID: &str = "ASIAIOSFODNN7EXAMPLE";
    const SECRET_KEY: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYzEXAMPLEKEY";
    const SESSION: &str = "IQoJb3JpZ2luX2VjEJr//////////wEaCWV1LXdlc3QtMSJHMEUCIQ+EXAMPLE=";

    /// The token for `prod-eu` in `eu-west-1` at 2026-12-12T10:00:00Z with the keys above.
    const EXPECTED_TOKEN: &str = "k8s-aws-v1.aHR0cHM6Ly9zdHMuZXUtd2VzdC0xLmFtYXpvbmF3cy5jb20vP0FjdGlvbj1HZXRDYWxsZXJJZGVudGl0eSZWZXJzaW9uPTIwMTEtMDYtMTUmWC1BbXotQWxnb3JpdGhtPUFXUzQtSE1BQy1TSEEyNTYmWC1BbXotQ3JlZGVudGlhbD1BU0lBSU9TRk9ETk43RVhBTVBMRSUyRjIwMjYxMjEyJTJGZXUtd2VzdC0xJTJGc3RzJTJGYXdzNF9yZXF1ZXN0JlgtQW16LURhdGU9MjAyNjEyMTJUMTAwMDAwWiZYLUFtei1FeHBpcmVzPTYwJlgtQW16LVNlY3VyaXR5LVRva2VuPUlRb0piM0pwWjJsdVgyVmpFSnIlMkYlMkYlMkYlMkYlMkYlMkYlMkYlMkYlMkYlMkZ3RWFDV1YxTFhkbGMzUXRNU0pITUVVQ0lRJTJCRVhBTVBMRSUzRCZYLUFtei1TaWduZWRIZWFkZXJzPWhvc3QlM0J4LWs4cy1hd3MtaWQmWC1BbXotU2lnbmF0dXJlPTI3ZGQ0ZWEwOTk4ZGJmODI5YTNmMzk3OTRmMzUzYTU2NjU2ZmIyZjVmNGYwYTI4Y2RjZDg5MGYyNDM0ZGE1NjQ";

    fn keys() -> SigningKeys<'static> {
        SigningKeys {
            access_key_id: KEY_ID,
            secret_access_key: SECRET_KEY,
            session_token: Some(SESSION),
        }
    }

    #[test]
    fn an_eks_token_is_the_presigned_get_caller_identity_url() {
        let at: Timestamp = "2026-12-12T10:00:00Z".parse().unwrap();
        let token = eks_token(keys(), "eu-west-1", "prod-eu", at).unwrap();
        assert_eq!(token.expose(), EXPECTED_TOKEN);

        let encoded = token.expose().strip_prefix(EKS_TOKEN_PREFIX).unwrap();
        assert!(!encoded.contains('='), "base64url without padding");
        let decoded = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        let url = Url::parse(std::str::from_utf8(&decoded).unwrap()).unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("sts.eu-west-1.amazonaws.com"));
        assert_eq!(url.path(), "/");
        let query: Vec<(String, String)> = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        let expected = [
            ("Action", "GetCallerIdentity"),
            ("Version", "2011-06-15"),
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
            (
                "X-Amz-Credential",
                "ASIAIOSFODNN7EXAMPLE/20261212/eu-west-1/sts/aws4_request",
            ),
            ("X-Amz-Date", "20261212T100000Z"),
            ("X-Amz-Expires", "60"),
            ("X-Amz-Security-Token", SESSION),
            ("X-Amz-SignedHeaders", "host;x-k8s-aws-id"),
            (
                "X-Amz-Signature",
                "27dd4ea0998dbf829a3f39794f353a56656fb2f5f4f0a28cdcd890f2434da564",
            ),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        assert_eq!(query, expected);
        assert_eq!(format!("{token:?}"), "‹redacted›");
    }
}
