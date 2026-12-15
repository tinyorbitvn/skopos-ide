//! Google GKE (web spec §5.11): the access token of the pod's identity from the GKE metadata
//! server, and the cluster's address and CA from GKE clusters.get.

use std::sync::Arc;

use reqwest::header::AUTHORIZATION;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::auth_providers::env::{CloudEnv, CloudIo};
use crate::auth_providers::lookup::{checked_endpoint, ClusterEndpoint, EndpointLookup};
use crate::auth_providers::refresh::{bearer_answer, Refreshing, Renewing};
use crate::auth_providers::transport;
use crate::auth_providers::{ids, BoxFuture, Token, TokenProvider};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

pub const STEP_METADATA: &str = "The GKE metadata server";
pub const STEP_CLUSTERS_GET: &str = "GKE clusters.get";

/// The fields of a `gcp` cluster entry (web spec §5.11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpFields {
    pub project: String,
    pub location: String,
    pub cluster_name: String,
}

impl GcpFields {
    fn checked(&self) -> CoreResult<()> {
        ids::gcp_project(&self.project)?;
        ids::gcp_location(&self.location)?;
        ids::gke_cluster_name(&self.cluster_name)
    }
}

/// The token provider of a `gcp` cluster (contracts §8.3): the pod's Google access token.
pub fn gcp_token_provider(
    fields: &GcpFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn TokenProvider>> {
    fields.checked()?;
    metadata_token(env)
}

/// The endpoint lookup of a `gcp` cluster: clusters.get with the same token.
pub fn gcp_endpoint_lookup(
    fields: &GcpFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn EndpointLookup>> {
    fields.checked()?;
    let token = metadata_token(env)?;
    Ok(Arc::new(GkeEndpointLookup::new(
        fields,
        &env.endpoints().gcp_container,
        token,
        env.io().clone(),
    )?))
}

/// The pod's Google access token from the GKE metadata server, shared by every GKE cluster.
pub fn metadata_token(env: &CloudEnv) -> CoreResult<Arc<dyn TokenProvider>> {
    let url = transport::join(
        &env.endpoints().gcp_metadata,
        &[
            "computeMetadata",
            "v1",
            "instance",
            "service-accounts",
            "default",
            "token",
        ],
    )?;
    env.shared("google metadata", || {
        let provider: Arc<dyn TokenProvider> = Arc::new(MetadataToken {
            url,
            io: env.io().clone(),
            cache: Refreshing::new(),
        });
        Ok(provider)
    })
}

struct MetadataToken {
    url: Url,
    io: CloudIo,
    cache: Refreshing<Renewing>,
}

impl MetadataToken {
    async fn fetch(&self) -> CoreResult<Renewing> {
        let request = self
            .io
            .http
            .get(self.url.clone())
            .header("metadata-flavor", "Google");
        let answer = transport::send(STEP_METADATA, request).await?;
        if !answer.status.is_success() {
            // The metadata server answers errors in plain text, which holds no credential.
            let text = std::str::from_utf8(&answer.body).ok();
            return Err(transport::status_error(
                STEP_METADATA,
                answer.status,
                None,
                text,
            ));
        }
        bearer_answer(STEP_METADATA, &answer, self.io.clock.now())
    }
}

impl TokenProvider for MetadataToken {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        Box::pin(async move {
            let renewing = self.cache.get(&*self.io.clock, self.fetch()).await?;
            Ok(renewing.token)
        })
    }
}

/// One GKE cluster's endpoint from clusters.get, kept until `forget`.
pub struct GkeEndpointLookup {
    url: Url,
    cluster_name: String,
    token: Arc<dyn TokenProvider>,
    io: CloudIo,
    cache: Refreshing<ClusterEndpoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GkeCluster {
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    master_auth: Option<MasterAuth>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MasterAuth {
    #[serde(default)]
    cluster_ca_certificate: Option<String>,
}

impl GkeEndpointLookup {
    /// `container_base` is the GKE API address; `token` gives the bearer token for it.
    pub fn new(
        fields: &GcpFields,
        container_base: &Url,
        token: Arc<dyn TokenProvider>,
        io: CloudIo,
    ) -> CoreResult<GkeEndpointLookup> {
        fields.checked()?;
        let url = transport::join(
            container_base,
            &[
                "v1",
                "projects",
                fields.project.as_str(),
                "locations",
                fields.location.as_str(),
                "clusters",
                fields.cluster_name.as_str(),
            ],
        )?;
        Ok(GkeEndpointLookup {
            url,
            cluster_name: fields.cluster_name.clone(),
            token,
            io,
            cache: Refreshing::new(),
        })
    }

    async fn get(&self) -> CoreResult<ClusterEndpoint> {
        let token = self.token.token().await?;
        let authorization = Secret::new(format!("Bearer {}", token.bearer.expose()));
        let request = self
            .io
            .http
            .get(self.url.clone())
            .header(AUTHORIZATION, transport::sensitive_header(&authorization)?);
        let answer = transport::send(STEP_CLUSTERS_GET, request).await?;
        if !answer.status.is_success() {
            return Err(transport::json_error(
                STEP_CLUSTERS_GET,
                &answer,
                &[&["error", "status"]],
                &[&["error", "message"]],
            ));
        }
        let cluster: GkeCluster = serde_json::from_slice(&answer.body)
            .map_err(|_| transport::unreadable(STEP_CLUSTERS_GET))?;
        let endpoint = cluster.endpoint.filter(|value| !value.trim().is_empty());
        let ca = cluster
            .master_auth
            .and_then(|auth| auth.cluster_ca_certificate)
            .filter(|value| !value.trim().is_empty());
        match (endpoint, ca) {
            (Some(endpoint), Some(ca)) => checked_endpoint(
                STEP_CLUSTERS_GET,
                &format!("https://{}", endpoint.trim()),
                &ca,
            ),
            (Some(_), None) => Err(IpcError::new(
                ErrorCode::Unreachable,
                format!(
                    "GKE cluster {} has no cluster CA certificate yet.",
                    self.cluster_name
                ),
            )),
            (None, _) => Err(IpcError::new(
                ErrorCode::Unreachable,
                format!(
                    "GKE cluster {} has no API server address yet.",
                    self.cluster_name
                ),
            )),
        }
    }
}

impl EndpointLookup for GkeEndpointLookup {
    fn endpoint(&self) -> BoxFuture<'_, CoreResult<ClusterEndpoint>> {
        Box::pin(self.cache.get(&*self.io.clock, self.get()))
    }

    fn forget(&self) {
        self.cache.forget();
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    use super::*;
    use crate::auth_providers::fake::{
        cloud_env, test_ca_pem, FakeCloud, FakeFiles, FixedClock, NOW,
    };
    use crate::auth_providers::ids::{
        GCP_LOCATION_REFUSED, GCP_PROJECT_REFUSED, GKE_CLUSTER_REFUSED,
    };
    use crate::auth_providers::Timestamp;

    const JSON: &str = "application/json";
    const TOKEN_ANSWER: &str =
        r#"{"access_token":"ya29.metadata-5Rt7","expires_in":3599,"token_type":"Bearer"}"#;
    const CLUSTER_PATH: &str =
        "/v1/projects/my-project-123/locations/europe-west1/clusters/prod-gke";

    fn refused<T>(result: CoreResult<T>) -> IpcError {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error,
        }
    }

    fn fields() -> GcpFields {
        GcpFields {
            project: "my-project-123".to_owned(),
            location: "europe-west1".to_owned(),
            cluster_name: "prod-gke".to_owned(),
        }
    }

    async fn pod() -> (FakeCloud, CloudEnv) {
        let fake = FakeCloud::start().await;
        let env = cloud_env(&fake, &[], FakeFiles::new(), FixedClock::at(NOW));
        (fake, env)
    }

    #[tokio::test]
    async fn the_metadata_token_is_asked_with_the_metadata_flavor_header_and_shared() {
        let (fake, env) = pod().await;
        fake.answer(200, JSON, TOKEN_ANSWER);

        let token = gcp_token_provider(&fields(), &env)
            .unwrap()
            .token()
            .await
            .unwrap();
        let mut other = fields();
        other.cluster_name = "other-gke".to_owned();
        let again = gcp_token_provider(&other, &env)
            .unwrap()
            .token()
            .await
            .unwrap();

        assert_eq!(token.bearer.expose(), "ya29.metadata-5Rt7");
        assert_eq!(again.bearer.expose(), "ya29.metadata-5Rt7");
        assert_eq!(
            token.expires_at,
            Some("2026-12-12T10:59:59Z".parse::<Timestamp>().unwrap())
        );
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "GET");
        assert_eq!(
            seen[0].path,
            "/computeMetadata/v1/instance/service-accounts/default/token"
        );
        assert_eq!(seen[0].query, None);
        assert_eq!(seen[0].header("metadata-flavor"), Some("Google"));
    }

    #[tokio::test]
    async fn a_metadata_error_or_an_unreadable_answer_is_named() {
        let (fake, env) = pod().await;
        fake.answer(404, "text/plain", "not found");
        fake.answer(200, JSON, "not json LEAKED-ACCESS-VALUE");
        let provider = gcp_token_provider(&fields(), &env).unwrap();

        let missing = provider.token().await.unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(
            missing.message,
            "The GKE metadata server answered HTTP 404. not found"
        );
        let unreadable = provider.token().await.unwrap_err();
        assert_eq!(
            unreadable.message,
            "The GKE metadata server sent an answer that could not be read."
        );
        assert!(!format!("{unreadable:?}").contains("LEAKED-ACCESS-VALUE"));
    }

    #[tokio::test]
    async fn the_lookup_gets_the_cluster_with_the_metadata_token() {
        let (fake, env) = pod().await;
        let pem = test_ca_pem();
        let cluster = format!(
            r#"{{"name":"prod-gke","endpoint":"34.118.10.20","masterAuth":{{"clusterCaCertificate":"{}"}},"status":"RUNNING"}}"#,
            STANDARD.encode(&pem)
        );
        fake.answer(200, JSON, TOKEN_ANSWER);
        fake.answer(200, JSON, cluster.clone());
        fake.answer(200, JSON, cluster);
        let lookup = gcp_endpoint_lookup(&fields(), &env).unwrap();

        let endpoint = lookup.endpoint().await.unwrap();
        assert_eq!(endpoint.server, "https://34.118.10.20");
        assert_eq!(endpoint.ca_pem, pem.as_bytes());
        assert_eq!(lookup.endpoint().await.unwrap(), endpoint);
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].method, "GET");
        assert_eq!(seen[1].path, CLUSTER_PATH);
        assert_eq!(seen[1].query, None);
        assert_eq!(
            seen[1].header("authorization"),
            Some("Bearer ya29.metadata-5Rt7")
        );
        assert!(seen[1].body.is_empty());

        lookup.forget();
        lookup.endpoint().await.unwrap();
        let seen = fake.seen();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[2].path, CLUSTER_PATH);
    }

    #[tokio::test]
    async fn a_gke_error_names_the_status_and_the_message() {
        let (fake, env) = pod().await;
        fake.answer(200, JSON, TOKEN_ANSWER);
        fake.answer(
            403,
            JSON,
            r#"{"error":{"code":403,"message":"Required \"container.clusters.get\" permission(s) for \"projects/my-project-123/locations/europe-west1/clusters/prod-gke\".","status":"PERMISSION_DENIED"}}"#,
        );

        let error = gcp_endpoint_lookup(&fields(), &env)
            .unwrap()
            .endpoint()
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "GKE clusters.get answered HTTP 403 (PERMISSION_DENIED). Required \
             \"container.clusters.get\" permission(s) for \
             \"projects/my-project-123/locations/europe-west1/clusters/prod-gke\"."
        );
        assert!(!format!("{error:?}").contains("ya29"));
    }

    #[tokio::test]
    async fn a_cluster_without_an_address_yet_or_an_unreadable_answer_is_named() {
        let (fake, env) = pod().await;
        fake.answer(200, JSON, TOKEN_ANSWER);
        fake.answer(200, JSON, r#"{"name":"prod-gke","status":"PROVISIONING"}"#);
        fake.answer(200, JSON, "not json");
        let lookup = gcp_endpoint_lookup(&fields(), &env).unwrap();

        let provisioning = lookup.endpoint().await.unwrap_err();
        assert_eq!(provisioning.code, ErrorCode::Unreachable);
        assert_eq!(
            provisioning.message,
            "GKE cluster prod-gke has no API server address yet."
        );
        assert_eq!(
            lookup.endpoint().await.unwrap_err().message,
            "GKE clusters.get sent an answer that could not be read."
        );
    }

    #[tokio::test]
    async fn an_address_without_a_ca_and_a_ca_without_an_address_are_told_apart() {
        let (fake, env) = pod().await;
        fake.answer(200, JSON, TOKEN_ANSWER);
        fake.answer(
            200,
            JSON,
            r#"{"name":"prod-gke","endpoint":"34.1.2.3","masterAuth":{}}"#,
        );
        fake.answer(
            200,
            JSON,
            r#"{"name":"prod-gke","endpoint":"34.1.2.3","masterAuth":{"clusterCaCertificate":"  "}}"#,
        );
        fake.answer(
            200,
            JSON,
            r#"{"name":"prod-gke","masterAuth":{"clusterCaCertificate":"LS0tLS1CRUdJTg=="}}"#,
        );
        let lookup = gcp_endpoint_lookup(&fields(), &env).unwrap();

        for _ in 0..2 {
            let no_ca = lookup.endpoint().await.unwrap_err();
            assert_eq!(no_ca.code, ErrorCode::Unreachable);
            assert_eq!(
                no_ca.message,
                "GKE cluster prod-gke has no cluster CA certificate yet."
            );
        }
        let no_address = lookup.endpoint().await.unwrap_err();
        assert_eq!(no_address.code, ErrorCode::Unreachable);
        assert_eq!(
            no_address.message,
            "GKE cluster prod-gke has no API server address yet."
        );
    }

    #[tokio::test]
    async fn bad_fields_are_refused() {
        let (fake, env) = pod().await;
        let with = |change: fn(&mut GcpFields)| {
            let mut fields = fields();
            change(&mut fields);
            (
                refused(gcp_token_provider(&fields, &env)).message,
                refused(gcp_endpoint_lookup(&fields, &env)).message,
            )
        };
        let expect = |message: &str| (message.to_owned(), message.to_owned());
        assert_eq!(
            with(|f| f.project = "My-Project".to_owned()),
            expect(GCP_PROJECT_REFUSED)
        );
        assert_eq!(
            with(|f| f.location = "europe_west1".to_owned()),
            expect(GCP_LOCATION_REFUSED)
        );
        assert_eq!(
            with(|f| f.cluster_name = "Prod".to_owned()),
            expect(GKE_CLUSTER_REFUSED)
        );
        assert!(fake.seen().is_empty());
    }

    #[test]
    fn gcp_fields_use_the_spec_names() {
        let parsed: GcpFields = serde_json::from_str(
            r#"{"project":"my-project-123","location":"europe-west1","clusterName":"prod-gke"}"#,
        )
        .unwrap();
        assert_eq!(parsed, fields());
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"project":"my-project-123","location":"europe-west1","clusterName":"prod-gke"}"#
        );
    }
}
