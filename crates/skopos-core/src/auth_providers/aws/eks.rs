//! The EKS cluster token (web spec §3 fact 1): `k8s-aws-v1.` followed by the unpadded base64url
//! of an STS `GetCallerIdentity` URL, presigned with SigV4, with the cluster name as the signed
//! `x-k8s-aws-id` header. The cluster's authenticator calls STS with it to learn who signed.

use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use k8s_openapi::jiff::SignedDuration;
use serde::Deserialize;
use url::Url;

use crate::auth_providers::aws::credentials::AwsCredentialSource;
use crate::auth_providers::env::CloudIo;
use crate::auth_providers::lookup::{checked_endpoint, ClusterEndpoint, EndpointLookup};
use crate::auth_providers::refresh::Refreshing;
use crate::auth_providers::sigv4::{self, Signing, SigningKeys, Unsigned};
use crate::auth_providers::transport::{self, Answer};
use crate::auth_providers::{ids, BoxFuture, Timestamp, Token, TokenProvider};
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

pub const STEP_DESCRIBE_CLUSTER: &str = "EKS DescribeCluster";

/// How long the cluster accepts a token after it was signed (spec §3 fact 1). `TokenLayer`
/// asks for a new one 60 s before that, so one token is used for 14 minutes at most.
pub const EKS_TOKEN_LIFETIME: SignedDuration = SignedDuration::from_secs(15 * 60);

/// EKS tokens for one cluster, each signed fresh with the source's credentials.
pub struct EksTokenProvider {
    region: String,
    cluster_name: String,
    credentials: Arc<dyn AwsCredentialSource>,
    io: CloudIo,
}

impl EksTokenProvider {
    pub fn new(
        region: &str,
        cluster_name: &str,
        credentials: Arc<dyn AwsCredentialSource>,
        io: CloudIo,
    ) -> CoreResult<EksTokenProvider> {
        ids::aws_region(region)?;
        ids::eks_cluster_name(cluster_name)?;
        Ok(EksTokenProvider {
            region: region.to_owned(),
            cluster_name: cluster_name.to_owned(),
            credentials,
            io,
        })
    }
}

impl TokenProvider for EksTokenProvider {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        Box::pin(async move {
            let credentials = self.credentials.credentials().await?;
            let now = self.io.clock.now();
            let bearer = eks_token(
                credentials.signing_keys(),
                &self.region,
                &self.cluster_name,
                now,
            )?;
            let accepted_until = now
                .checked_add(EKS_TOKEN_LIFETIME)
                .unwrap_or(credentials.expires_at);
            let expires_at = if accepted_until < credentials.expires_at {
                accepted_until
            } else {
                credentials.expires_at
            };
            Ok(Token {
                bearer,
                expires_at: Some(expires_at),
            })
        })
    }
}

/// One cluster's endpoint from EKS DescribeCluster, kept until `forget`.
pub struct EksEndpointLookup {
    region: String,
    cluster_name: String,
    credentials: Arc<dyn AwsCredentialSource>,
    url: Url,
    io: CloudIo,
    cache: Refreshing<ClusterEndpoint>,
}

#[derive(Deserialize)]
struct DescribeAnswer {
    cluster: DescribedCluster,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribedCluster {
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    certificate_authority: Option<CertificateAuthority>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Deserialize)]
struct CertificateAuthority {
    #[serde(default)]
    data: Option<String>,
}

impl EksEndpointLookup {
    /// `eks` is the EKS base address of `region` (`AwsBase::url("eks", region)`).
    pub fn new(
        region: &str,
        cluster_name: &str,
        credentials: Arc<dyn AwsCredentialSource>,
        eks: Url,
        io: CloudIo,
    ) -> CoreResult<EksEndpointLookup> {
        ids::aws_region(region)?;
        ids::eks_cluster_name(cluster_name)?;
        Ok(EksEndpointLookup {
            region: region.to_owned(),
            cluster_name: cluster_name.to_owned(),
            credentials,
            url: transport::join(&eks, &["clusters", cluster_name])?,
            io,
            cache: Refreshing::new(),
        })
    }

    async fn describe(&self) -> CoreResult<ClusterEndpoint> {
        let credentials = self.credentials.credentials().await?;
        let signing = Signing {
            keys: credentials.signing_keys(),
            region: &self.region,
            service: "eks",
            at: self.io.clock.now(),
        };
        let signed = sigv4::sign_headers(
            &signing,
            &Unsigned {
                method: "GET",
                url: &self.url,
                headers: &[],
                body: b"",
                sign_body: false,
            },
        )?;
        let mut request = self.io.http.get(self.url.clone());
        for (name, value) in &signed {
            request = request.header(*name, transport::sensitive_header(value)?);
        }
        let answer = transport::send(STEP_DESCRIBE_CLUSTER, request).await?;
        if !answer.status.is_success() {
            return Err(describe_error(&answer));
        }
        let described: DescribeAnswer = serde_json::from_slice(&answer.body)
            .map_err(|_| transport::unreadable(STEP_DESCRIBE_CLUSTER))?;
        let cluster = described.cluster;
        let endpoint = cluster.endpoint.filter(|value| !value.trim().is_empty());
        let ca = cluster
            .certificate_authority
            .and_then(|ca| ca.data)
            .filter(|value| !value.trim().is_empty());
        match (endpoint, ca) {
            (Some(endpoint), Some(ca)) => checked_endpoint(STEP_DESCRIBE_CLUSTER, &endpoint, &ca),
            _ => Err(not_ready(&self.cluster_name, cluster.status.as_deref())),
        }
    }
}

impl EndpointLookup for EksEndpointLookup {
    fn endpoint(&self) -> BoxFuture<'_, CoreResult<ClusterEndpoint>> {
        Box::pin(self.cache.get(&*self.io.clock, self.describe()))
    }

    fn forget(&self) {
        self.cache.forget();
    }
}

/// A cluster EKS describes without an address or CA, with its status when it looks like one.
fn not_ready(cluster_name: &str, status: Option<&str>) -> IpcError {
    let status = status.map(str::trim).filter(|status| {
        !status.is_empty()
            && status.len() <= 32
            && status.chars().all(|c| c.is_ascii_uppercase() || c == '_')
    });
    let message = match status {
        Some(status) => format!(
            "EKS cluster {cluster_name} has no API server address yet (status {status}). EKS gives the address and CA once the cluster is ACTIVE."
        ),
        None => format!(
            "EKS cluster {cluster_name} has no API server address yet. EKS gives the address and CA once the cluster is ACTIVE."
        ),
    };
    IpcError::new(ErrorCode::Unreachable, message)
}

/// An EKS error as restJson1 sends it: the name from `X-Amzn-Errortype`, else from the body's
/// `__type` or `code`; the message from `message` or `Message`.
fn describe_error(answer: &Answer) -> IpcError {
    let body = serde_json::from_slice::<serde_json::Value>(&answer.body).ok();
    let from_header = answer
        .headers
        .get("x-amzn-errortype")
        .and_then(|value| value.to_str().ok())
        .map(error_name);
    let from_body = body.as_ref().and_then(|body| {
        transport::json_text(body, &["__type"])
            .or_else(|| transport::json_text(body, &["code"]))
            .map(error_name)
    });
    let message = body.as_ref().and_then(|body| {
        transport::json_text(body, &["message"])
            .or_else(|| transport::json_text(body, &["Message"]))
    });
    transport::status_error(
        STEP_DESCRIBE_CLUSTER,
        answer.status,
        from_header.or(from_body).as_deref(),
        message,
    )
}

/// The error name restJson1 asks for: before the first `:`, then after the first `#`.
fn error_name(value: &str) -> String {
    let value = value.split(':').next().unwrap_or_default();
    match value.split_once('#') {
        Some((_, name)) => name.to_owned(),
        None => value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use reqwest::header::{HeaderMap, HeaderValue};
    use reqwest::StatusCode;
    use zeroize::Zeroizing;

    use super::*;
    use crate::auth_providers::aws::credentials::AwsCredentials;
    use crate::auth_providers::fake::{test_ca_pem, FakeCloud, FakeFiles, FixedClock, NOW};
    use crate::auth_providers::transport::cloud_http_client;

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

    const JSON: &str = "application/json";

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    /// The keys above, as a credential source gives them, valid until `expires_at`.
    struct FixedCredentials(AwsCredentials);

    impl AwsCredentialSource for FixedCredentials {
        fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>> {
            let credentials = self.0.clone();
            Box::pin(async move { Ok(credentials) })
        }

        fn step(&self) -> &'static str {
            "Test credentials"
        }
    }

    fn fixed(expires_at: &str) -> Arc<dyn AwsCredentialSource> {
        Arc::new(FixedCredentials(AwsCredentials {
            access_key_id: Secret::new(KEY_ID),
            secret_access_key: Secret::new(SECRET_KEY),
            session_token: Secret::new(SESSION),
            expires_at: at(expires_at),
            renew_at: at(expires_at),
        }))
    }

    fn io(clock: Arc<FixedClock>) -> CloudIo {
        CloudIo {
            http: cloud_http_client().unwrap(),
            files: FakeFiles::new(),
            clock,
        }
    }

    fn described(endpoint: &str, ca: &str) -> String {
        format!(
            r#"{{"cluster":{{"name":"prod-eu","arn":"arn:aws:eks:eu-west-1:111122223333:cluster/prod-eu","version":"1.34","endpoint":"{endpoint}","certificateAuthority":{{"data":"{ca}"}},"status":"ACTIVE"}}}}"#
        )
    }

    #[tokio::test]
    async fn the_provider_signs_a_fresh_token_with_the_pod_credentials() {
        let clock = FixedClock::at(NOW);
        let provider = EksTokenProvider::new(
            "eu-west-1",
            "prod-eu",
            fixed("2026-12-12T11:00:00Z"),
            io(clock.clone()),
        )
        .unwrap();

        let token = provider.token().await.unwrap();
        assert_eq!(token.bearer.expose(), EXPECTED_TOKEN);
        assert_eq!(token.expires_at, Some(at("2026-12-12T10:15:00Z")));

        clock.advance(SignedDuration::from_secs(1));
        let next = provider.token().await.unwrap();
        assert_ne!(next.bearer.expose(), EXPECTED_TOKEN);
        assert_eq!(next.expires_at, Some(at("2026-12-12T10:15:01Z")));

        // A token never outlives the credentials that signed it.
        let short = EksTokenProvider::new(
            "eu-west-1",
            "prod-eu",
            fixed("2026-12-12T10:10:00Z"),
            io(FixedClock::at(NOW)),
        )
        .unwrap();
        assert_eq!(
            short.token().await.unwrap().expires_at,
            Some(at("2026-12-12T10:10:00Z"))
        );
    }

    #[tokio::test]
    async fn the_lookup_describes_the_cluster_once_until_forgotten() {
        let fake = FakeCloud::start().await;
        let pem = test_ca_pem();
        let ca = STANDARD.encode(&pem);
        let answer = described(
            "https://ABCD1234EXAMPLE.gr7.eu-west-1.eks.amazonaws.com",
            &ca,
        );
        fake.answer(200, JSON, answer.clone());
        fake.answer(200, JSON, answer);
        let lookup = EksEndpointLookup::new(
            "eu-west-1",
            "prod-eu",
            fixed("2026-12-12T11:00:00Z"),
            fake.base.clone(),
            io(FixedClock::at(NOW)),
        )
        .unwrap();

        let endpoint = lookup.endpoint().await.unwrap();
        assert_eq!(
            endpoint.server,
            "https://abcd1234example.gr7.eu-west-1.eks.amazonaws.com"
        );
        assert_eq!(endpoint.ca_pem, pem.as_bytes());
        assert_eq!(lookup.endpoint().await.unwrap(), endpoint);
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "GET");
        assert_eq!(seen[0].path, "/clusters/prod-eu");
        assert_eq!(seen[0].query, None);
        assert_eq!(seen[0].header("x-amz-date"), Some("20261212T100000Z"));
        assert_eq!(seen[0].header("x-amz-security-token"), Some(SESSION));
        let url = fake.base.join("clusters/prod-eu").unwrap();
        let signed = sigv4::sign_headers(
            &Signing {
                keys: keys(),
                region: "eu-west-1",
                service: "eks",
                at: at(NOW),
            },
            &Unsigned {
                method: "GET",
                url: &url,
                headers: &[],
                body: b"",
                sign_body: false,
            },
        )
        .unwrap();
        let authorization = signed
            .iter()
            .find(|(name, _)| *name == "authorization")
            .map(|(_, value)| value.expose().to_owned())
            .unwrap();
        assert!(authorization.contains("/20261212/eu-west-1/eks/aws4_request, "));
        assert_eq!(
            seen[0].header("authorization"),
            Some(authorization.as_str())
        );

        lookup.forget();
        lookup.endpoint().await.unwrap();
        assert_eq!(fake.seen().len(), 2);
    }

    #[tokio::test]
    async fn a_cluster_without_an_address_yet_names_its_status() {
        let fake = FakeCloud::start().await;
        fake.answer(
            200,
            JSON,
            r#"{"cluster":{"name":"prod-eu","endpoint":null,"certificateAuthority":{"data":null},"status":"CREATING"}}"#,
        );
        fake.answer(200, JSON, r#"{"cluster":{"name":"prod-eu"}}"#);
        let lookup = EksEndpointLookup::new(
            "eu-west-1",
            "prod-eu",
            fixed("2026-12-12T11:00:00Z"),
            fake.base.clone(),
            io(FixedClock::at(NOW)),
        )
        .unwrap();

        let creating = lookup.endpoint().await.unwrap_err();
        assert_eq!(creating.code, ErrorCode::Unreachable);
        assert_eq!(
            creating.message,
            "EKS cluster prod-eu has no API server address yet (status CREATING). EKS gives the \
             address and CA once the cluster is ACTIVE."
        );
        let bare = lookup.endpoint().await.unwrap_err();
        assert_eq!(
            bare.message,
            "EKS cluster prod-eu has no API server address yet. EKS gives the address and CA \
             once the cluster is ACTIVE."
        );
    }

    #[tokio::test]
    async fn an_eks_error_or_an_unreadable_answer_is_named() {
        let fake = FakeCloud::start().await;
        fake.answer(
            404,
            JSON,
            r#"{"__type":"com.amazonaws.eks#ResourceNotFoundException","message":"No cluster found for name: prod-eu."}"#,
        );
        fake.answer(200, JSON, "not json");
        let lookup = EksEndpointLookup::new(
            "eu-west-1",
            "prod-eu",
            fixed("2026-12-12T11:00:00Z"),
            fake.base.clone(),
            io(FixedClock::at(NOW)),
        )
        .unwrap();

        let missing = lookup.endpoint().await.unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(
            missing.message,
            "EKS DescribeCluster answered HTTP 404 (ResourceNotFoundException). No cluster found \
             for name: prod-eu."
        );
        assert_eq!(
            lookup.endpoint().await.unwrap_err().message,
            "EKS DescribeCluster sent an answer that could not be read."
        );
    }

    #[test]
    fn describe_errors_follow_the_rest_json_rules() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-amzn-errortype",
            HeaderValue::from_static(
                "AccessDeniedException:http://internal.amazon.com/coral/com.amazon.coral.service/",
            ),
        );
        let denied = Answer {
            status: StatusCode::FORBIDDEN,
            headers,
            body: Zeroizing::new(
                br#"{"message":"User is not authorized to perform: eks:DescribeCluster"}"#.to_vec(),
            ),
        };
        assert_eq!(
            describe_error(&denied).message,
            "EKS DescribeCluster answered HTTP 403 (AccessDeniedException). User is not \
             authorized to perform: eks:DescribeCluster"
        );
        let coded = Answer {
            status: StatusCode::BAD_REQUEST,
            headers: HeaderMap::new(),
            body: Zeroizing::new(
                br#"{"code":"aws.protocoltests.restjson#InvalidParameterException:http://x/","Message":"The name is not valid."}"#
                    .to_vec(),
            ),
        };
        assert_eq!(
            describe_error(&coded).message,
            "EKS DescribeCluster answered HTTP 400 (InvalidParameterException). The name is not \
             valid."
        );
    }
}
