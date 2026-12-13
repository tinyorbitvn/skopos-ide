//! Amazon EKS (web spec §5.11): the pod's AWS credentials, the EKS token made from them, and
//! the cluster's address and CA from EKS DescribeCluster.

pub mod credentials;
pub mod eks;
mod sts;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::auth_providers::aws::credentials::AwsCredentialSource;
use crate::auth_providers::env::CloudEnv;
use crate::auth_providers::lookup::EndpointLookup;
use crate::auth_providers::{ids, TokenProvider};
use crate::error::CoreResult;

/// The fields of an `aws` cluster entry (web spec §5.11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsFields {
    pub region: String,
    pub cluster_name: String,
    /// A role to assume with the pod's credentials; blank means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_arn: Option<String>,
}

impl AwsFields {
    fn role_arn(&self) -> Option<&str> {
        self.role_arn
            .as_deref()
            .map(str::trim)
            .filter(|role_arn| !role_arn.is_empty())
    }

    /// Every field checked first, then the identity that signs for the cluster.
    fn credentials(&self, env: &CloudEnv) -> CoreResult<Arc<dyn AwsCredentialSource>> {
        ids::aws_region(&self.region)?;
        ids::eks_cluster_name(&self.cluster_name)?;
        match self.role_arn() {
            Some(role_arn) => {
                ids::aws_role_arn(role_arn)?;
                credentials::pod_role(env, &self.region, role_arn)
            }
            None => credentials::pod_credentials(env, &self.region),
        }
    }
}

/// The token provider of an `aws` cluster (contracts §8.3).
pub fn aws_token_provider(
    fields: &AwsFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn TokenProvider>> {
    let credentials = fields.credentials(env)?;
    Ok(Arc::new(eks::EksTokenProvider::new(
        &fields.region,
        &fields.cluster_name,
        credentials,
        env.io().clone(),
    )?))
}

/// The endpoint lookup of an `aws` cluster, with the same identity as its token.
pub fn aws_endpoint_lookup(
    fields: &AwsFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn EndpointLookup>> {
    let credentials = fields.credentials(env)?;
    let eks = env.endpoints().aws_eks.url("eks", &fields.region)?;
    Ok(Arc::new(eks::EksEndpointLookup::new(
        &fields.region,
        &fields.cluster_name,
        credentials,
        eks,
        env.io().clone(),
    )?))
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine;
    use url::Url;

    use super::*;
    use crate::auth_providers::fake::{
        cloud_env, sts_answer, test_ca_pem, FakeCloud, FakeFiles, FixedClock, NOW, POD_KEYS,
    };
    use crate::auth_providers::ids::{EKS_CLUSTER_REFUSED, REGION_REFUSED, ROLE_ARN_REFUSED};
    use crate::error::IpcError;

    const XML: &str = "text/xml";
    const JSON: &str = "application/json";
    const TOKEN_PATH: &str = "/var/run/secrets/eks.amazonaws.com/serviceaccount/token";
    const ROLE: &str = "arn:aws:iam::111122223333:role/skopos-web";
    const VIEWER: &str = "arn:aws:iam::444455556666:role/viewer";
    const ROLE_KEYS: [&str; 3] = [
        "ASIAI44QH8DHBEXAMPLE",
        "je7MtGbClwBF/2Zp9Utk/h3yCo8nvbEXAMPLEKEY",
        "IQoJb3JpZ2luX2VjEXAMPLEROLE",
    ];

    fn refused<T>(result: CoreResult<T>) -> IpcError {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error,
        }
    }

    fn fields(role_arn: Option<&str>) -> AwsFields {
        AwsFields {
            region: "eu-west-1".to_owned(),
            cluster_name: "prod-eu".to_owned(),
            role_arn: role_arn.map(str::to_owned),
        }
    }

    async fn irsa() -> (FakeCloud, CloudEnv) {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(TOKEN_PATH, "pod-web-identity-7Hq2\n");
        let env = cloud_env(
            &fake,
            &[
                ("AWS_ROLE_ARN", ROLE),
                ("AWS_WEB_IDENTITY_TOKEN_FILE", TOKEN_PATH),
            ],
            files,
            FixedClock::at(NOW),
        );
        (fake, env)
    }

    fn token_credential(bearer: &str) -> String {
        let encoded = bearer.strip_prefix("k8s-aws-v1.").unwrap();
        let url =
            Url::parse(std::str::from_utf8(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap())
                .unwrap();
        url.query_pairs()
            .find(|(name, _)| name == "X-Amz-Credential")
            .map(|(_, value)| value.into_owned())
            .unwrap()
    }

    #[tokio::test]
    async fn a_cluster_with_a_role_uses_web_identity_then_assume_role_then_describe_cluster() {
        let (fake, env) = irsa().await;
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
            sts_answer("AssumeRole", ROLE_KEYS, "2026-12-12T11:00:00Z"),
        );
        let pem = test_ca_pem();
        fake.answer(
            200,
            JSON,
            format!(
                r#"{{"cluster":{{"name":"prod-eu","endpoint":"https://ABCD1234EXAMPLE.gr7.eu-west-1.eks.amazonaws.com","certificateAuthority":{{"data":"{}"}},"status":"ACTIVE"}}}}"#,
                STANDARD.encode(&pem)
            ),
        );
        let fields = fields(Some(VIEWER));

        let token = aws_token_provider(&fields, &env)
            .unwrap()
            .token()
            .await
            .unwrap();
        let endpoint = aws_endpoint_lookup(&fields, &env)
            .unwrap()
            .endpoint()
            .await
            .unwrap();

        assert_eq!(
            token_credential(token.bearer.expose()),
            "ASIAI44QH8DHBEXAMPLE/20261212/eu-west-1/sts/aws4_request"
        );
        assert_eq!(
            token.expires_at,
            Some("2026-12-12T10:15:00Z".parse().unwrap())
        );
        assert_eq!(
            endpoint.server,
            "https://abcd1234example.gr7.eu-west-1.eks.amazonaws.com"
        );
        assert_eq!(endpoint.ca_pem, pem.as_bytes());
        let seen = fake.seen();
        assert_eq!(seen.len(), 3);
        assert!(seen[0]
            .form()
            .contains(&("Action".to_owned(), "AssumeRoleWithWebIdentity".to_owned())));
        assert!(seen[1]
            .form()
            .contains(&("Action".to_owned(), "AssumeRole".to_owned())));
        assert_eq!(seen[2].path, "/clusters/prod-eu");
        assert!(seen[2]
            .header("authorization")
            .unwrap()
            .contains("Credential=ASIAI44QH8DHBEXAMPLE/20261212/eu-west-1/eks/aws4_request"));
    }

    #[tokio::test]
    async fn a_blank_role_arn_is_no_role() {
        let (fake, env) = irsa().await;
        fake.answer(
            200,
            XML,
            sts_answer(
                "AssumeRoleWithWebIdentity",
                POD_KEYS,
                "2026-12-12T11:00:00Z",
            ),
        );

        let token = aws_token_provider(&fields(Some("  ")), &env)
            .unwrap()
            .token()
            .await
            .unwrap();

        assert_eq!(
            token_credential(token.bearer.expose()),
            "ASIAIOSFODNN7EXAMPLE/20261212/eu-west-1/sts/aws4_request"
        );
        assert_eq!(fake.seen().len(), 1);
    }

    #[tokio::test]
    async fn bad_fields_are_refused_before_the_pod_identity_is_looked_at() {
        let fake = FakeCloud::start().await;
        let env = cloud_env(&fake, &[], FakeFiles::new(), FixedClock::at(NOW));
        let mut region = fields(None);
        region.region = "cn-north-1".to_owned();
        let mut name = fields(None);
        name.cluster_name = "-bad".to_owned();
        let role = fields(Some("arn:aws-cn:iam::444455556666:role/viewer"));

        for (bad, message) in [
            (&region, REGION_REFUSED),
            (&name, EKS_CLUSTER_REFUSED),
            (&role, ROLE_ARN_REFUSED),
        ] {
            assert_eq!(refused(aws_token_provider(bad, &env)).message, message);
            assert_eq!(refused(aws_endpoint_lookup(bad, &env)).message, message);
        }
        assert_eq!(
            refused(aws_token_provider(&fields(None), &env)).message,
            credentials::NO_POD_IDENTITY
        );
        assert!(fake.seen().is_empty());
    }

    #[test]
    fn aws_fields_use_the_spec_names() {
        let fields: AwsFields = serde_json::from_str(
            r#"{"region":"eu-west-1","clusterName":"prod-eu","roleArn":"arn:aws:iam::444455556666:role/viewer"}"#,
        )
        .unwrap();
        assert_eq!(
            fields,
            AwsFields {
                region: "eu-west-1".to_owned(),
                cluster_name: "prod-eu".to_owned(),
                role_arn: Some(VIEWER.to_owned()),
            }
        );
        let bare: AwsFields =
            serde_json::from_str(r#"{"region":"eu-west-1","clusterName":"prod-eu"}"#).unwrap();
        assert_eq!(bare.role_arn, None);
        assert_eq!(
            serde_json::to_string(&bare).unwrap(),
            r#"{"region":"eu-west-1","clusterName":"prod-eu"}"#
        );
    }
}
