//! The pod's AWS credentials (web spec §5.11, §3 fact 2): IAM roles for service accounts (STS
//! AssumeRoleWithWebIdentity with the projected token), else EKS Pod Identity (the agent's
//! address with its projected token), in the order of the AWS SDKs' default chain; then, for a
//! cluster with a `roleArn`, STS AssumeRole signed with those credentials.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use k8s_openapi::jiff::SignedDuration;
use reqwest::header::AUTHORIZATION;
use serde::Deserialize;
use url::{form_urlencoded, Host, Url};

use crate::auth_providers::aws::sts;
use crate::auth_providers::env::{CloudEnv, CloudIo};
use crate::auth_providers::refresh::{Refreshing, Renewable};
use crate::auth_providers::sigv4::{self, Signing, SigningKeys, Unsigned};
use crate::auth_providers::transport::{self, FORM};
use crate::auth_providers::{ids, BoxFuture, Timestamp};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

pub const ROLE_ARN: &str = "AWS_ROLE_ARN";
pub const WEB_IDENTITY_TOKEN_FILE: &str = "AWS_WEB_IDENTITY_TOKEN_FILE";
pub const CONTAINER_CREDENTIALS_FULL_URI: &str = "AWS_CONTAINER_CREDENTIALS_FULL_URI";
pub const CONTAINER_AUTHORIZATION_TOKEN_FILE: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE";

/// The session name STS records for this server's sessions (CloudTrail, the assumed-role ARN).
pub const ROLE_SESSION_NAME: &str = "skopos-web";

pub const STEP_WEB_IDENTITY: &str = "STS AssumeRoleWithWebIdentity";
pub const STEP_POD_IDENTITY: &str = "The EKS Pod Identity agent";
pub const STEP_ASSUME_ROLE: &str = "STS AssumeRole";

pub const NO_POD_IDENTITY: &str = "No AWS identity is set up for this pod. Set AWS_ROLE_ARN and AWS_WEB_IDENTITY_TOKEN_FILE (IAM roles for service accounts) or AWS_CONTAINER_CREDENTIALS_FULL_URI and AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE (EKS Pod Identity).";
pub const POD_IDENTITY_ADDRESS_REFUSED: &str = "AWS_CONTAINER_CREDENTIALS_FULL_URI must be an HTTPS address, or plain HTTP to a loopback address or to the EKS Pod Identity agent (169.254.170.2, 169.254.170.23 or fd00:ec2::23).";
pub const ENV_ROLE_ARN_REFUSED: &str = "AWS_ROLE_ARN is not an IAM role ARN in the aws partition.";

/// AWS credentials are replaced this long before they expire, so an EKS token signed with them
/// (good for 15 minutes, spec §3 fact 1) never outlives them.
pub const CREDENTIALS_RENEW_AHEAD: SignedDuration = SignedDuration::from_secs(15 * 60);

/// Temporary AWS credentials.
#[derive(Clone)]
pub struct AwsCredentials {
    pub access_key_id: Secret,
    pub secret_access_key: Secret,
    pub session_token: Secret,
    pub expires_at: Timestamp,
    /// `CREDENTIALS_RENEW_AHEAD` before `expires_at`, or halfway through a shorter lifetime.
    pub renew_at: Timestamp,
}

impl AwsCredentials {
    pub fn signing_keys(&self) -> SigningKeys<'_> {
        SigningKeys {
            access_key_id: self.access_key_id.expose(),
            secret_access_key: self.secret_access_key.expose(),
            session_token: Some(self.session_token.expose()),
        }
    }
}

impl fmt::Debug for AwsCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsCredentials")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Renewable for AwsCredentials {
    fn usable_at(&self, now: Timestamp) -> bool {
        now < self.renew_at
    }
}

/// Gives AWS credentials, cached and renewed by the source.
pub trait AwsCredentialSource: Send + Sync {
    fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>>;
    /// The step a credentials call runs when nothing is cached, named when its time runs out.
    fn step(&self) -> &'static str;
}

/// The pod's own credentials for clusters in `region`, shared by all of them through `env`:
/// IAM roles for service accounts when both of its variables are set, else EKS Pod Identity
/// when both of its variables are set.
pub fn pod_credentials(env: &CloudEnv, region: &str) -> CoreResult<Arc<dyn AwsCredentialSource>> {
    ids::aws_region(region)?;
    env.shared(&format!("aws pod {region}"), || {
        let web_identity = (
            env.variable(ROLE_ARN),
            env.variable(WEB_IDENTITY_TOKEN_FILE),
        );
        if let (Some(role_arn), Some(token_file)) = web_identity {
            ids::aws_role_arn(role_arn)
                .map_err(|_| IpcError::new(ErrorCode::InvalidInput, ENV_ROLE_ARN_REFUSED))?;
            let source: Arc<dyn AwsCredentialSource> = Arc::new(WebIdentity {
                role_arn: role_arn.to_owned(),
                token_file: token_file.to_owned(),
                url: env.endpoints().aws_sts.url("sts", region)?,
                io: env.io().clone(),
                cache: Refreshing::new(),
            });
            return Ok(source);
        }
        let pod_identity = (
            env.variable(CONTAINER_CREDENTIALS_FULL_URI),
            env.variable(CONTAINER_AUTHORIZATION_TOKEN_FILE),
        );
        if let (Some(address), Some(token_file)) = pod_identity {
            let source: Arc<dyn AwsCredentialSource> = Arc::new(PodIdentityAgent {
                url: pod_identity_address(address)?,
                token_file: token_file.to_owned(),
                io: env.io().clone(),
                cache: Refreshing::new(),
            });
            return Ok(source);
        }
        Err(IpcError::new(ErrorCode::Unauthorized, NO_POD_IDENTITY))
    })
}

/// `role_arn` assumed with the pod's credentials, shared by every cluster that names it.
pub fn pod_role(
    env: &CloudEnv,
    region: &str,
    role_arn: &str,
) -> CoreResult<Arc<dyn AwsCredentialSource>> {
    ids::aws_role_arn(role_arn)?;
    // Made before `shared` locks: `make` must not call `shared`.
    let base = pod_credentials(env, region)?;
    let sts = env.endpoints().aws_sts.url("sts", region)?;
    env.shared(&format!("aws role {region} {role_arn}"), || {
        let source: Arc<dyn AwsCredentialSource> = Arc::new(AssumedRole::new(
            base,
            region,
            role_arn,
            sts,
            env.io().clone(),
        )?);
        Ok(source)
    })
}

/// A role assumed with STS AssumeRole, signed with the credentials of `base`.
pub struct AssumedRole {
    base: Arc<dyn AwsCredentialSource>,
    region: String,
    role_arn: String,
    sts: Url,
    io: CloudIo,
    cache: Refreshing<AwsCredentials>,
}

impl AssumedRole {
    /// `role_arn` assumed with the credentials of `base` at the STS address `sts` of `region`.
    pub fn new(
        base: Arc<dyn AwsCredentialSource>,
        region: &str,
        role_arn: &str,
        sts: Url,
        io: CloudIo,
    ) -> CoreResult<AssumedRole> {
        ids::aws_region(region)?;
        ids::aws_role_arn(role_arn)?;
        Ok(AssumedRole {
            base,
            region: region.to_owned(),
            role_arn: role_arn.to_owned(),
            sts,
            io,
            cache: Refreshing::new(),
        })
    }

    async fn exchange(&self) -> CoreResult<AwsCredentials> {
        // One deadline for both calls: the base credentials (a call of their own when nothing
        // is cached) and AssumeRole.
        let deadline = tokio::time::Instant::now() + transport::CLOUD_TIMEOUT;
        let base = transport::within(deadline, self.base.step(), self.base.credentials()).await?;
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("Action", "AssumeRole")
            .append_pair("Version", sts::VERSION)
            .append_pair("RoleArn", &self.role_arn)
            .append_pair("RoleSessionName", ROLE_SESSION_NAME)
            .finish();
        let signing = Signing {
            keys: base.signing_keys(),
            region: &self.region,
            service: "sts",
            at: self.io.clock.now(),
        };
        let signed = sigv4::sign_headers(
            &signing,
            &Unsigned {
                method: "POST",
                url: &self.sts,
                headers: &[("content-type", FORM)],
                body: body.as_bytes(),
                sign_body: false,
            },
        )?;
        let mut request = self
            .io
            .http
            .post(self.sts.clone())
            .header("content-type", FORM);
        for (name, value) in &signed {
            request = request.header(*name, transport::sensitive_header(value)?);
        }
        let answer = transport::within(
            deadline,
            STEP_ASSUME_ROLE,
            transport::send(STEP_ASSUME_ROLE, request.body(body)),
        )
        .await?;
        sts::credentials(
            STEP_ASSUME_ROLE,
            &answer,
            sts::Action::AssumeRole,
            self.io.clock.now(),
        )
    }
}

impl AwsCredentialSource for AssumedRole {
    fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>> {
        Box::pin(self.cache.get(&*self.io.clock, self.exchange()))
    }

    fn step(&self) -> &'static str {
        STEP_ASSUME_ROLE
    }
}

/// IAM roles for service accounts: the projected token exchanged with STS.
struct WebIdentity {
    role_arn: String,
    token_file: String,
    url: Url,
    io: CloudIo,
    cache: Refreshing<AwsCredentials>,
}

impl WebIdentity {
    async fn exchange(&self) -> CoreResult<AwsCredentials> {
        let token = self
            .io
            .read_token_file(WEB_IDENTITY_TOKEN_FILE, &self.token_file)
            .await?;
        let body = zeroize::Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("Action", "AssumeRoleWithWebIdentity")
                .append_pair("Version", sts::VERSION)
                .append_pair("RoleArn", &self.role_arn)
                .append_pair("RoleSessionName", ROLE_SESSION_NAME)
                .append_pair("WebIdentityToken", token.expose())
                .finish(),
        );
        let request = self
            .io
            .http
            .post(self.url.clone())
            .header("content-type", FORM)
            .body(body.as_bytes().to_vec());
        let answer = transport::send(STEP_WEB_IDENTITY, request).await?;
        sts::credentials(
            STEP_WEB_IDENTITY,
            &answer,
            sts::Action::WebIdentity,
            self.io.clock.now(),
        )
    }
}

impl AwsCredentialSource for WebIdentity {
    fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>> {
        Box::pin(self.cache.get(&*self.io.clock, self.exchange()))
    }

    fn step(&self) -> &'static str {
        STEP_WEB_IDENTITY
    }
}

/// EKS Pod Identity: the agent's address, called with the projected token as `Authorization`.
struct PodIdentityAgent {
    url: Url,
    token_file: String,
    io: CloudIo,
    cache: Refreshing<AwsCredentials>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PodIdentityAnswer {
    access_key_id: Secret,
    secret_access_key: Secret,
    token: Secret,
    expiration: String,
}

impl PodIdentityAgent {
    async fn fetch(&self) -> CoreResult<AwsCredentials> {
        let authorization = self
            .io
            .read_token_file(CONTAINER_AUTHORIZATION_TOKEN_FILE, &self.token_file)
            .await?;
        let request = self
            .io
            .http
            .get(self.url.clone())
            .header(AUTHORIZATION, transport::sensitive_header(&authorization)?);
        let answer = transport::send(STEP_POD_IDENTITY, request).await?;
        if !answer.status.is_success() {
            return Err(transport::json_error(
                STEP_POD_IDENTITY,
                &answer,
                &[&["code"], &["Code"]],
                &[&["message"], &["Message"]],
            ));
        }
        let raw: PodIdentityAnswer = serde_json::from_slice(&answer.body)
            .map_err(|_| transport::unreadable(STEP_POD_IDENTITY))?;
        checked(
            STEP_POD_IDENTITY,
            RawCredentials {
                access_key_id: raw.access_key_id,
                secret_access_key: raw.secret_access_key,
                session_token: raw.token,
                expiration: raw.expiration,
            },
            self.io.clock.now(),
        )
    }
}

impl AwsCredentialSource for PodIdentityAgent {
    fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>> {
        Box::pin(self.cache.get(&*self.io.clock, self.fetch()))
    }

    fn step(&self) -> &'static str {
        STEP_POD_IDENTITY
    }
}

/// The container credentials address, if it is HTTPS or plain HTTP to a host the AWS SDKs
/// allow for it: loopback or the EKS Pod Identity agent's addresses. A domain name over plain
/// HTTP is refused.
fn pod_identity_address(address: &str) -> CoreResult<Url> {
    let refused = || IpcError::new(ErrorCode::InvalidInput, POD_IDENTITY_ADDRESS_REFUSED);
    let url = Url::parse(address).map_err(|_| refused())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refused());
    }
    let allowed = match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(Host::Ipv4(ip))) => {
            ip.is_loopback()
                || ip == Ipv4Addr::new(169, 254, 170, 2)
                || ip == Ipv4Addr::new(169, 254, 170, 23)
        }
        ("http", Some(Host::Ipv6(ip))) => {
            ip.is_loopback() || ip == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x23)
        }
        _ => false,
    };
    if allowed {
        Ok(url)
    } else {
        Err(refused())
    }
}

/// Credentials as an answer gave them.
pub(super) struct RawCredentials {
    pub(super) access_key_id: Secret,
    pub(super) secret_access_key: Secret,
    pub(super) session_token: Secret,
    pub(super) expiration: String,
}

/// The credentials, trimmed, if none is empty and they have not expired at `now`.
pub(super) fn checked(
    step: &str,
    raw: RawCredentials,
    now: Timestamp,
) -> CoreResult<AwsCredentials> {
    let trimmed = |value: &Secret| Secret::new(value.expose().trim());
    let (access_key_id, secret_access_key, session_token) = (
        trimmed(&raw.access_key_id),
        trimmed(&raw.secret_access_key),
        trimmed(&raw.session_token),
    );
    if [&access_key_id, &secret_access_key, &session_token]
        .iter()
        .any(|value| value.expose().is_empty())
    {
        return Err(transport::unreadable(step));
    }
    let expires_at: Timestamp = raw
        .expiration
        .trim()
        .parse()
        .map_err(|_| transport::unreadable(step))?;
    if expires_at <= now {
        return Err(IpcError::new(
            ErrorCode::Unauthorized,
            format!("{step} sent credentials that have already expired."),
        ));
    }
    let lifetime = expires_at.as_second() - now.as_second();
    let ahead = CREDENTIALS_RENEW_AHEAD.as_secs().min(lifetime / 2);
    let renew_at = expires_at
        .checked_sub(SignedDuration::from_secs(ahead))
        .unwrap_or(now);
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token,
        expires_at,
        renew_at,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::auth_providers::fake::{
        cloud_env, pairs, sts_answer, FakeCloud, FakeFiles, FixedClock, ACCESS_KEY_ID, NOW,
        POD_KEYS, SECRET_ACCESS_KEY, SESSION_TOKEN,
    };

    const XML: &str = "text/xml";
    const JSON: &str = "application/json";
    const TOKEN_PATH: &str = "/var/run/secrets/eks.amazonaws.com/serviceaccount/token";
    const POD_TOKEN_PATH: &str =
        "/var/run/secrets/pods.eks.amazonaws.com/serviceaccount/eks-pod-identity-token";
    const ROLE: &str = "arn:aws:iam::111122223333:role/skopos-web";
    const VIEWER: &str = "arn:aws:iam::444455556666:role/viewer";

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    fn refused<T>(result: CoreResult<T>) -> IpcError {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error,
        }
    }

    async fn irsa() -> (FakeCloud, Arc<FakeFiles>, Arc<FixedClock>, CloudEnv) {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(TOKEN_PATH, "pod-web-identity-7Hq2\n");
        let clock = FixedClock::at(NOW);
        let env = cloud_env(
            &fake,
            &[(ROLE_ARN, ROLE), (WEB_IDENTITY_TOKEN_FILE, TOKEN_PATH)],
            files.clone(),
            clock.clone(),
        );
        (fake, files, clock, env)
    }

    #[tokio::test]
    async fn web_identity_sends_the_documented_request_and_reads_the_credentials() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );

        let credentials = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap();

        assert_eq!(credentials.access_key_id.expose(), ACCESS_KEY_ID);
        assert_eq!(credentials.secret_access_key.expose(), SECRET_ACCESS_KEY);
        assert_eq!(credentials.session_token.expose(), SESSION_TOKEN);
        assert_eq!(credentials.expires_at, at("2026-12-12T11:00:00Z"));
        assert_eq!(credentials.renew_at, at("2026-12-12T10:45:00Z"));
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, "/");
        assert_eq!(seen[0].query, None);
        assert_eq!(seen[0].header("content-type"), Some(FORM));
        assert_eq!(seen[0].header("authorization"), None);
        assert_eq!(
            seen[0].form(),
            pairs(&[
                ("Action", "AssumeRoleWithWebIdentity"),
                ("Version", "2011-06-15"),
                ("RoleArn", ROLE),
                ("RoleSessionName", "skopos-web"),
                ("WebIdentityToken", "pod-web-identity-7Hq2"),
            ])
        );
    }

    #[tokio::test]
    async fn two_callers_during_one_exchange_make_one_request() {
        let (fake, _, _, env) = irsa().await;
        fake.answer_after(
            Duration::from_millis(100),
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );
        let source = pod_credentials(&env, "eu-west-1").unwrap();

        let (first, second) = tokio::join!(source.credentials(), source.credentials());

        assert_eq!(first.unwrap().session_token.expose(), SESSION_TOKEN);
        assert_eq!(second.unwrap().session_token.expose(), SESSION_TOKEN);
        assert_eq!(fake.seen().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_exchange_is_not_kept() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(503, XML, "");
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );
        let source = pod_credentials(&env, "eu-west-1").unwrap();

        let error = source.credentials().await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(
            error.message,
            "STS AssumeRoleWithWebIdentity answered HTTP 503."
        );
        assert!(source.credentials().await.is_ok());
        assert_eq!(fake.seen().len(), 2);
    }

    #[tokio::test]
    async fn credentials_are_renewed_fifteen_minutes_before_they_expire_and_the_file_is_read_again()
    {
        let (fake, files, clock, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );
        let source = pod_credentials(&env, "eu-west-1").unwrap();
        source.credentials().await.unwrap();

        clock.advance(SignedDuration::from_secs(44 * 60));
        source.credentials().await.unwrap();
        assert_eq!(fake.seen().len(), 1);

        files.set(TOKEN_PATH, "pod-web-identity-8Jr3\n");
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T12:00:00Z",
            ),
        );
        clock.advance(SignedDuration::from_secs(60));
        let renewed = source.credentials().await.unwrap();
        assert_eq!(renewed.expires_at, at("2026-12-12T12:00:00Z"));
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].form().contains(&(
            "WebIdentityToken".to_owned(),
            "pod-web-identity-8Jr3".to_owned()
        )));
    }

    #[tokio::test]
    async fn an_sts_error_names_the_code_and_the_message_and_quotes_no_token() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            403,
            XML,
            r#"<ErrorResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <Error>
    <Type>Sender</Type>
    <Code>AccessDenied</Code>
    <Message>Not authorized to perform sts:AssumeRoleWithWebIdentity</Message>
  </Error>
  <RequestId>c6104cbe-af31-11e0-8154-cbc7ccf896c7</RequestId>
</ErrorResponse>"#,
        );

        let error = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "STS AssumeRoleWithWebIdentity answered HTTP 403 (AccessDenied). Not authorized to \
             perform sts:AssumeRoleWithWebIdentity"
        );
        assert!(!format!("{error:?}").contains("pod-web-identity"));
    }

    #[tokio::test]
    async fn a_missing_or_empty_token_file_stops_before_any_request() {
        let (fake, files, clock, _) = irsa().await;
        let env = cloud_env(
            &fake,
            &[
                (ROLE_ARN, ROLE),
                (WEB_IDENTITY_TOKEN_FILE, "/var/run/missing"),
            ],
            files.clone(),
            clock,
        );
        let error = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "The file named by AWS_WEB_IDENTITY_TOKEN_FILE could not be read."
        );

        // A second environment, whose token file is the empty one.
        files.set(TOKEN_PATH, "\n");
        let env = cloud_env(
            &fake,
            &[(ROLE_ARN, ROLE), (WEB_IDENTITY_TOKEN_FILE, TOKEN_PATH)],
            files,
            FixedClock::at(NOW),
        );
        let error = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "The file named by AWS_WEB_IDENTITY_TOKEN_FILE is empty."
        );
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn credentials_that_have_already_expired_are_refused() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T09:59:59Z",
            ),
        );

        let error = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert_eq!(
            error.message,
            "STS AssumeRoleWithWebIdentity sent credentials that have already expired."
        );
    }

    #[tokio::test]
    async fn malformed_xml_is_unreadable_and_quotes_nothing() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            200,
            XML,
            "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials>\
             <SessionToken>LEAKED-SESSION-VALUE</SessionToken></Credentials>",
        );
        fake.answer(
            200,
            XML,
            "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials>\
             <SessionToken>LEAKED-SESSION-VALUE</SessionToken><Expiration>2026-12-12T11:00:00Z\
             </Expiration></Credentials></AssumeRoleWithWebIdentityResult>\
             </AssumeRoleWithWebIdentityResponse>",
        );
        let source = pod_credentials(&env, "eu-west-1").unwrap();

        for _ in 0..2 {
            let error = source.credentials().await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Internal);
            assert_eq!(
                error.message,
                "STS AssumeRoleWithWebIdentity sent an answer that could not be read."
            );
            assert!(!format!("{error:?}").contains("LEAKED-SESSION-VALUE"));
        }
    }

    #[tokio::test]
    async fn pod_identity_sends_the_file_as_the_authorization_header() {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(POD_TOKEN_PATH, "pod-identity-auth-Zx81\n");
        let address = fake.base.join("v1/credentials").unwrap();
        let env = cloud_env(
            &fake,
            &[
                (CONTAINER_CREDENTIALS_FULL_URI, address.as_str()),
                (CONTAINER_AUTHORIZATION_TOKEN_FILE, POD_TOKEN_PATH),
            ],
            files,
            FixedClock::at(NOW),
        );
        fake.answer(
            200,
            JSON,
            format!(
                r#"{{"AccessKeyId": "{ACCESS_KEY_ID}", "SecretAccessKey": "{SECRET_ACCESS_KEY}", "Token": "{SESSION_TOKEN}", "AccountId": "111122223333", "Expiration": "2026-12-12T16:00:00Z"}}"#
            ),
        );

        let credentials = pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap();

        assert_eq!(credentials.access_key_id.expose(), ACCESS_KEY_ID);
        assert_eq!(credentials.secret_access_key.expose(), SECRET_ACCESS_KEY);
        assert_eq!(credentials.session_token.expose(), SESSION_TOKEN);
        assert_eq!(credentials.expires_at, at("2026-12-12T16:00:00Z"));
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "GET");
        assert_eq!(seen[0].path, "/v1/credentials");
        assert_eq!(
            seen[0].header("authorization"),
            Some("pod-identity-auth-Zx81")
        );
    }

    #[tokio::test]
    async fn pod_identity_refuses_plain_http_to_other_hosts() {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        let env_for = |address: &str| {
            cloud_env(
                &fake,
                &[
                    (CONTAINER_CREDENTIALS_FULL_URI, address),
                    (CONTAINER_AUTHORIZATION_TOKEN_FILE, POD_TOKEN_PATH),
                ],
                files.clone(),
                FixedClock::at(NOW),
            )
        };
        for address in [
            "http://169.254.169.254/latest/meta-data/",
            "http://agent.example/v1/credentials",
            "http://localhost/v1/credentials",
            "ftp://169.254.170.23/v1/credentials",
            "https://user:pw@agent.example/v1/credentials",
            "not a url",
        ] {
            let error = refused(pod_credentials(&env_for(address), "eu-west-1"));
            assert_eq!(error.code, ErrorCode::InvalidInput, "{address}");
            assert_eq!(error.message, POD_IDENTITY_ADDRESS_REFUSED, "{address}");
        }
        for address in [
            "http://169.254.170.2/v1/credentials",
            "http://169.254.170.23/v1/credentials",
            "http://[fd00:ec2::23]/v1/credentials",
            "http://127.0.0.1:8080/v1/credentials",
            "http://[::1]/v1/credentials",
            "https://agent.example/v1/credentials",
        ] {
            assert!(
                pod_credentials(&env_for(address), "eu-west-1").is_ok(),
                "{address}"
            );
        }
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn web_identity_comes_before_pod_identity() {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(TOKEN_PATH, "pod-web-identity-7Hq2\n");
        files.set(POD_TOKEN_PATH, "pod-identity-auth-Zx81\n");
        let address = fake.base.join("v1/credentials").unwrap();
        let env = cloud_env(
            &fake,
            &[
                (ROLE_ARN, ROLE),
                (WEB_IDENTITY_TOKEN_FILE, TOKEN_PATH),
                (CONTAINER_CREDENTIALS_FULL_URI, address.as_str()),
                (CONTAINER_AUTHORIZATION_TOKEN_FILE, POD_TOKEN_PATH),
            ],
            files,
            FixedClock::at(NOW),
        );
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );

        pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap();

        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert!(seen[0]
            .form()
            .contains(&("Action".to_owned(), "AssumeRoleWithWebIdentity".to_owned())));
    }

    #[tokio::test]
    async fn a_pod_without_an_identity_or_with_a_bad_one_is_refused() {
        let fake = FakeCloud::start().await;
        let env_with = |variables: &[(&str, &str)]| {
            cloud_env(&fake, variables, FakeFiles::new(), FixedClock::at(NOW))
        };

        let none = refused(pod_credentials(&env_with(&[]), "eu-west-1"));
        assert_eq!(none.code, ErrorCode::Unauthorized);
        assert_eq!(none.message, NO_POD_IDENTITY);
        let half = refused(pod_credentials(&env_with(&[(ROLE_ARN, ROLE)]), "eu-west-1"));
        assert_eq!(half.message, NO_POD_IDENTITY);

        let other_partition = env_with(&[
            (ROLE_ARN, "arn:aws-cn:iam::111122223333:role/skopos-web"),
            (WEB_IDENTITY_TOKEN_FILE, TOKEN_PATH),
        ]);
        assert_eq!(
            refused(pod_credentials(&other_partition, "eu-west-1")).message,
            ENV_ROLE_ARN_REFUSED
        );
        let env = env_with(&[(ROLE_ARN, ROLE), (WEB_IDENTITY_TOKEN_FILE, TOKEN_PATH)]);
        assert_eq!(
            refused(pod_credentials(&env, "cn-north-1")).message,
            crate::auth_providers::ids::REGION_REFUSED
        );
        assert_eq!(
            refused(pod_role(
                &env,
                "eu-west-1",
                "arn:aws:iam::444455556666:user/viewer"
            ))
            .message,
            crate::auth_providers::ids::ROLE_ARN_REFUSED
        );
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn a_pod_identity_answer_that_is_not_json_or_an_error_is_named() {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(POD_TOKEN_PATH, "pod-identity-auth-Zx81\n");
        let address = fake.base.join("v1/credentials").unwrap();
        let env = cloud_env(
            &fake,
            &[
                (CONTAINER_CREDENTIALS_FULL_URI, address.as_str()),
                (CONTAINER_AUTHORIZATION_TOKEN_FILE, POD_TOKEN_PATH),
            ],
            files,
            FixedClock::at(NOW),
        );
        fake.answer(200, JSON, "not json LEAKED-SESSION-VALUE");
        fake.answer(
            500,
            JSON,
            r#"{"code":"InternalError","message":"agent failed"}"#,
        );
        let source = pod_credentials(&env, "eu-west-1").unwrap();

        let unreadable = source.credentials().await.unwrap_err();
        assert_eq!(
            unreadable.message,
            "The EKS Pod Identity agent sent an answer that could not be read."
        );
        assert!(!format!("{unreadable:?}").contains("LEAKED-SESSION-VALUE"));
        let failed = source.credentials().await.unwrap_err();
        assert_eq!(failed.code, ErrorCode::Unreachable);
        assert_eq!(
            failed.message,
            "The EKS Pod Identity agent answered HTTP 500 (InternalError). agent failed"
        );
    }

    #[tokio::test]
    async fn assume_role_signs_the_request_with_the_pod_credentials() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRole",
                [
                    "ASIAI44QH8DHBEXAMPLE",
                    "je7MtGbClwBF/2Zp9Utk/h3yCo8nvbEXAMPLEKEY",
                    "\n        IQoJb3JpZ2luX2VjEXAMPLEROLE\n      ",
                ],
                "2026-12-12T11:00:00Z",
            ),
        );

        let credentials = pod_role(&env, "eu-west-1", VIEWER)
            .unwrap()
            .credentials()
            .await
            .unwrap();

        assert_eq!(credentials.access_key_id.expose(), "ASIAI44QH8DHBEXAMPLE");
        assert_eq!(
            credentials.secret_access_key.expose(),
            "je7MtGbClwBF/2Zp9Utk/h3yCo8nvbEXAMPLEKEY"
        );
        assert_eq!(
            credentials.session_token.expose(),
            "IQoJb3JpZ2luX2VjEXAMPLEROLE"
        );
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        let request = &seen[1];
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/");
        assert_eq!(request.header("content-type"), Some(FORM));
        assert_eq!(
            request.form(),
            pairs(&[
                ("Action", "AssumeRole"),
                ("Version", "2011-06-15"),
                ("RoleArn", VIEWER),
                ("RoleSessionName", "skopos-web"),
            ])
        );
        assert_eq!(request.header("x-amz-date"), Some("20261212T100000Z"));
        assert_eq!(request.header("x-amz-security-token"), Some(SESSION_TOKEN));
        // The signature, made again by the signer over what the fake received.
        let signed = sigv4::sign_headers(
            &Signing {
                keys: SigningKeys {
                    access_key_id: ACCESS_KEY_ID,
                    secret_access_key: SECRET_ACCESS_KEY,
                    session_token: Some(SESSION_TOKEN),
                },
                region: "eu-west-1",
                service: "sts",
                at: at(NOW),
            },
            &Unsigned {
                method: "POST",
                url: &fake.base,
                headers: &[("content-type", FORM)],
                body: &request.body,
                sign_body: false,
            },
        )
        .unwrap();
        let authorization = signed
            .iter()
            .find(|(name, _)| *name == "authorization")
            .map(|(_, value)| value.expose().to_owned())
            .unwrap();
        assert!(authorization.starts_with(
            "AWS4-HMAC-SHA256 Credential=ASIAIOSFODNN7EXAMPLE/20261212/eu-west-1/sts/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-security-token, Signature="
        ));
        assert_eq!(
            request.header("authorization"),
            Some(authorization.as_str())
        );
    }

    #[tokio::test]
    async fn one_identity_serves_every_cluster_of_a_region_and_every_cluster_of_a_role() {
        let (fake, _, _, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );
        fake.answer(
            200,
            XML,
            sts_answer("AssumeRole", POD_KEYS, "2026-12-12T11:00:00Z"),
        );

        pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap();
        pod_credentials(&env, "eu-west-1")
            .unwrap()
            .credentials()
            .await
            .unwrap();
        pod_role(&env, "eu-west-1", VIEWER)
            .unwrap()
            .credentials()
            .await
            .unwrap();
        pod_role(&env, "eu-west-1", VIEWER)
            .unwrap()
            .credentials()
            .await
            .unwrap();

        assert_eq!(fake.seen().len(), 2);
    }

    #[test]
    fn aws_credentials_debug_shows_no_secret() {
        let credentials = AwsCredentials {
            access_key_id: Secret::new(ACCESS_KEY_ID),
            secret_access_key: Secret::new(SECRET_ACCESS_KEY),
            session_token: Secret::new(SESSION_TOKEN),
            expires_at: at("2026-12-12T11:00:00Z"),
            renew_at: at("2026-12-12T10:45:00Z"),
        };
        let debug = format!("{credentials:?}");
        assert!(debug.contains("expires_at"));
        for secret in [ACCESS_KEY_ID, SECRET_ACCESS_KEY, SESSION_TOKEN] {
            assert!(!debug.contains(secret));
        }
    }

    /// A base source that gives the pod's keys after `delay` on Tokio's clock, or never when
    /// `delay` is `None`.
    struct SlowBase {
        delay: Option<Duration>,
    }

    impl AwsCredentialSource for SlowBase {
        fn credentials(&self) -> BoxFuture<'_, CoreResult<AwsCredentials>> {
            let delay = self.delay;
            Box::pin(async move {
                let Some(delay) = delay else {
                    return std::future::pending::<CoreResult<AwsCredentials>>().await;
                };
                tokio::time::sleep(delay).await;
                Ok(AwsCredentials {
                    access_key_id: Secret::new(ACCESS_KEY_ID),
                    secret_access_key: Secret::new(SECRET_ACCESS_KEY),
                    session_token: Secret::new(SESSION_TOKEN),
                    expires_at: at("2026-12-12T11:00:00Z"),
                    renew_at: at("2026-12-12T10:45:00Z"),
                })
            })
        }

        fn step(&self) -> &'static str {
            "Test base step"
        }
    }

    fn viewer_over(base: Arc<dyn AwsCredentialSource>, fake: &FakeCloud) -> AssumedRole {
        AssumedRole::new(
            base,
            "eu-west-1",
            VIEWER,
            fake.base.clone(),
            CloudIo {
                http: transport::cloud_http_client().unwrap(),
                files: FakeFiles::new(),
                clock: FixedClock::at(NOW),
            },
        )
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_base_step_that_never_answers_is_named_at_the_deadline() {
        let fake = FakeCloud::start().await;
        let role = viewer_over(Arc::new(SlowBase { delay: None }), &fake);
        let started = tokio::time::Instant::now();

        let error = tokio::time::timeout(Duration::from_secs(120), role.credentials())
            .await
            .expect("cut at its deadline, not hung")
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(error.message, "Test base step did not answer in time.");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= transport::CLOUD_TIMEOUT
                && elapsed < transport::CLOUD_TIMEOUT + Duration::from_secs(1),
            "{elapsed:?}"
        );
        assert!(fake.seen().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn one_deadline_covers_the_base_step_and_assume_role() {
        let fake = FakeCloud::start().await;
        fake.answer_after(
            Duration::from_secs(60),
            200,
            XML,
            sts_answer("AssumeRole", POD_KEYS, "2026-12-12T11:00:00Z"),
        );
        let role = viewer_over(
            Arc::new(SlowBase {
                delay: Some(Duration::from_secs(6)),
            }),
            &fake,
        );
        let started = tokio::time::Instant::now();

        let error = tokio::time::timeout(Duration::from_secs(120), role.credentials())
            .await
            .expect("cut at its deadline, not hung")
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(error.message, "STS AssumeRole did not answer in time.");
        let elapsed = started.elapsed();
        // 6 s for the base and 4 s for AssumeRole: one 10 s deadline, not 6 s and then 10 s.
        assert!(
            elapsed >= transport::CLOUD_TIMEOUT
                && elapsed < transport::CLOUD_TIMEOUT + Duration::from_secs(1),
            "{elapsed:?}"
        );
    }
}
