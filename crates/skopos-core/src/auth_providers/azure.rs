//! Azure AKS (web spec §5.11, §3 fact 3): Microsoft Entra tokens from the pod's workload
//! identity (its projected token as the client assertion of the client credentials grant), for
//! the AKS server application and for Azure Resource Manager, and the cluster's address and CA
//! from listClusterUserCredential.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH};
use serde::{Deserialize, Serialize};
use url::{form_urlencoded, Url};
use zeroize::Zeroizing;

use crate::auth_providers::env::{CloudEnv, CloudIo};
use crate::auth_providers::lookup::{checked_endpoint, ClusterEndpoint, EndpointLookup};
use crate::auth_providers::refresh::{bearer_answer, Refreshing, Renewing};
use crate::auth_providers::transport::{self, FORM};
use crate::auth_providers::{ids, BoxFuture, Token, TokenProvider};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

pub const CLIENT_ID: &str = "AZURE_CLIENT_ID";
pub const TENANT_ID: &str = "AZURE_TENANT_ID";
pub const FEDERATED_TOKEN_FILE: &str = "AZURE_FEDERATED_TOKEN_FILE";
pub const AUTHORITY_HOST: &str = "AZURE_AUTHORITY_HOST";

/// The AKS server application of AKS-managed Microsoft Entra integration (spec §3 fact 3),
/// the default `serverAppId`.
pub const AKS_SERVER_APP_ID: &str = "6dae42f8-4368-4678-94ff-3960e28e3630";
/// The scope of an Azure Resource Manager token.
pub const ARM_SCOPE: &str = "https://management.azure.com/.default";
/// The API version of listClusterUserCredential this code was written against.
pub const AKS_API_VERSION: &str = "2026-09-01";
pub const CLIENT_ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

pub const STEP_ENTRA: &str = "The Microsoft Entra token endpoint";
pub const STEP_LIST_CREDENTIAL: &str = "Azure Resource Manager listClusterUserCredential";

pub const NO_AZURE_IDENTITY: &str = "No Azure workload identity is set up for this pod. Set AZURE_CLIENT_ID, AZURE_TENANT_ID and AZURE_FEDERATED_TOKEN_FILE (Microsoft Entra Workload ID).";
pub const SOVEREIGN_AZURE: &str = "AZURE_AUTHORITY_HOST names a Microsoft Entra ID authority other than the global one (https://login.microsoftonline.com). National clouds are not supported in this beta.";

const GLOBAL_AUTHORITY: &str = "https://login.microsoftonline.com";

/// The fields of an `azure` cluster entry (web spec §5.11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureFields {
    pub subscription_id: String,
    pub resource_group: String,
    pub cluster_name: String,
    /// The tenant to ask tokens from; blank means the pod's `AZURE_TENANT_ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    /// The application whose token the cluster takes; blank means `AKS_SERVER_APP_ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_app_id: Option<String>,
}

fn set(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

impl AzureFields {
    fn tenant(&self) -> Option<&str> {
        set(&self.tenant_id)
    }

    fn server_app(&self) -> Option<&str> {
        set(&self.server_app_id)
    }

    fn checked(&self) -> CoreResult<()> {
        ids::azure_id("subscription ID", &self.subscription_id)?;
        ids::azure_resource_group(&self.resource_group)?;
        ids::aks_cluster_name(&self.cluster_name)?;
        if let Some(tenant) = self.tenant() {
            ids::azure_id("tenant ID", tenant)?;
        }
        if let Some(app) = self.server_app() {
            ids::azure_id("server app ID", app)?;
        }
        Ok(())
    }
}

/// The token provider of an `azure` cluster (contracts §8.3): an Entra token for
/// `<serverAppId>/.default`.
pub fn azure_token_provider(
    fields: &AzureFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn TokenProvider>> {
    fields.checked()?;
    let app = fields.server_app().unwrap_or(AKS_SERVER_APP_ID);
    entra_token(env, fields.tenant(), &format!("{app}/.default"))
}

/// An Entra token for `scope` from the pod's workload identity, asked from `tenant` (else the
/// pod's `AZURE_TENANT_ID`, needed only then), shared by every cluster that asks for the same
/// tenant and scope.
pub fn entra_token(
    env: &CloudEnv,
    tenant: Option<&str>,
    scope: &str,
) -> CoreResult<Arc<dyn TokenProvider>> {
    let (Some(client_id), Some(token_file)) =
        (env.variable(CLIENT_ID), env.variable(FEDERATED_TOKEN_FILE))
    else {
        return Err(IpcError::new(ErrorCode::Unauthorized, NO_AZURE_IDENTITY));
    };
    ids::azure_id("client ID", client_id)
        .map_err(|_| IpcError::new(ErrorCode::InvalidInput, "AZURE_CLIENT_ID is not a GUID."))?;
    // The pod's tenant is needed only when the entry names none.
    let tenant = match tenant {
        Some(tenant) => {
            ids::azure_id("tenant ID", tenant)?;
            tenant
        }
        None => {
            let Some(pod_tenant) = env.variable(TENANT_ID) else {
                return Err(IpcError::new(ErrorCode::Unauthorized, NO_AZURE_IDENTITY));
            };
            ids::azure_id("tenant ID", pod_tenant).map_err(|_| {
                IpcError::new(ErrorCode::InvalidInput, "AZURE_TENANT_ID is not a GUID.")
            })?;
            pod_tenant
        }
    };
    if let Some(authority) = env.variable(AUTHORITY_HOST) {
        if !authority
            .trim_end_matches('/')
            .eq_ignore_ascii_case(GLOBAL_AUTHORITY)
        {
            return Err(IpcError::new(ErrorCode::Unsupported, SOVEREIGN_AZURE));
        }
    }
    let url = transport::join(
        &env.endpoints().azure_authority,
        &[tenant, "oauth2", "v2.0", "token"],
    )?;
    env.shared(&format!("entra {tenant} {scope}"), || {
        let provider: Arc<dyn TokenProvider> = Arc::new(EntraToken {
            url,
            client_id: client_id.to_owned(),
            scope: scope.to_owned(),
            token_file: token_file.to_owned(),
            io: env.io().clone(),
            cache: Refreshing::new(),
        });
        Ok(provider)
    })
}

/// The client credentials grant with the pod's federated token as the client assertion.
struct EntraToken {
    url: Url,
    client_id: String,
    scope: String,
    token_file: String,
    io: CloudIo,
    cache: Refreshing<Renewing>,
}

impl EntraToken {
    async fn exchange(&self) -> CoreResult<Renewing> {
        let assertion = self
            .io
            .read_token_file(FEDERATED_TOKEN_FILE, &self.token_file)
            .await?;
        let body = Zeroizing::new(
            form_urlencoded::Serializer::new(String::new())
                .append_pair("scope", &self.scope)
                .append_pair("client_id", &self.client_id)
                .append_pair("client_assertion_type", CLIENT_ASSERTION_TYPE)
                .append_pair("client_assertion", assertion.expose())
                .append_pair("grant_type", "client_credentials")
                .finish(),
        );
        let request = self
            .io
            .http
            .post(self.url.clone())
            .header("content-type", FORM)
            .body(body.as_bytes().to_vec());
        let answer = transport::send(STEP_ENTRA, request).await?;
        if !answer.status.is_success() {
            return Err(transport::json_error(
                STEP_ENTRA,
                &answer,
                &[&["error"]],
                &[&["error_description"]],
            ));
        }
        bearer_answer(STEP_ENTRA, &answer, self.io.clock.now())
    }
}

impl TokenProvider for EntraToken {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        Box::pin(async move {
            let renewing = self.cache.get(&*self.io.clock, self.exchange()).await?;
            Ok(renewing.token)
        })
    }
}

/// The endpoint lookup of an `azure` cluster (contracts §8.3): listClusterUserCredential with
/// an Azure Resource Manager token of the same identity as the cluster token.
pub fn azure_endpoint_lookup(
    fields: &AzureFields,
    env: &CloudEnv,
) -> CoreResult<Arc<dyn EndpointLookup>> {
    fields.checked()?;
    let management = entra_token(env, fields.tenant(), ARM_SCOPE)?;
    Ok(Arc::new(AksEndpointLookup::new(
        fields,
        &env.endpoints().azure_management,
        management,
        env.io().clone(),
    )?))
}

/// One AKS cluster's endpoint from listClusterUserCredential, kept until `forget`.
pub struct AksEndpointLookup {
    url: Url,
    management: Arc<dyn TokenProvider>,
    io: CloudIo,
    cache: Refreshing<ClusterEndpoint>,
}

impl AksEndpointLookup {
    /// `management_base` is the Azure Resource Manager address; `management` gives its tokens.
    pub fn new(
        fields: &AzureFields,
        management_base: &Url,
        management: Arc<dyn TokenProvider>,
        io: CloudIo,
    ) -> CoreResult<AksEndpointLookup> {
        fields.checked()?;
        let mut url = transport::join(
            management_base,
            &[
                "subscriptions",
                fields.subscription_id.as_str(),
                "resourceGroups",
                fields.resource_group.as_str(),
                "providers",
                "Microsoft.ContainerService",
                "managedClusters",
                fields.cluster_name.as_str(),
                "listClusterUserCredential",
            ],
        )?;
        url.query_pairs_mut()
            .append_pair("api-version", AKS_API_VERSION);
        Ok(AksEndpointLookup {
            url,
            management,
            io,
            cache: Refreshing::new(),
        })
    }

    async fn list(&self) -> CoreResult<ClusterEndpoint> {
        let token = self.management.token().await?;
        let authorization = Secret::new(format!("Bearer {}", token.bearer.expose()));
        let request = self
            .io
            .http
            .post(self.url.clone())
            .header(AUTHORIZATION, transport::sensitive_header(&authorization)?)
            .header(CONTENT_LENGTH, "0");
        let answer = transport::send(STEP_LIST_CREDENTIAL, request).await?;
        if !answer.status.is_success() {
            return Err(transport::json_error(
                STEP_LIST_CREDENTIAL,
                &answer,
                &[&["error", "code"]],
                &[&["error", "message"]],
            ));
        }
        endpoint_from_credentials(&answer.body)
    }
}

impl EndpointLookup for AksEndpointLookup {
    fn endpoint(&self) -> BoxFuture<'_, CoreResult<ClusterEndpoint>> {
        Box::pin(self.cache.get(&*self.io.clock, self.list()))
    }

    fn forget(&self) {
        self.cache.forget();
    }
}

#[derive(Deserialize)]
struct CredentialResults {
    #[serde(default)]
    kubeconfigs: Vec<CredentialResult>,
}

#[derive(Deserialize)]
struct CredentialResult {
    #[serde(default)]
    value: Option<Secret>,
}

/// The part of a kubeconfig read here; `users` is skipped.
#[derive(Deserialize)]
struct Kubeconfig {
    #[serde(default)]
    clusters: Vec<NamedCluster>,
    #[serde(default)]
    contexts: Vec<NamedContext>,
    #[serde(default, rename = "current-context")]
    current_context: Option<String>,
}

#[derive(Deserialize)]
struct NamedCluster {
    name: String,
    cluster: KubeconfigCluster,
}

#[derive(Deserialize)]
struct KubeconfigCluster {
    #[serde(default)]
    server: Option<String>,
    #[serde(default, rename = "certificate-authority-data")]
    certificate_authority_data: Option<String>,
}

#[derive(Deserialize)]
struct NamedContext {
    name: String,
    context: KubeconfigContext,
}

#[derive(Deserialize)]
struct KubeconfigContext {
    cluster: String,
}

/// The endpoint in the first kubeconfig of a listClusterUserCredential answer.
fn endpoint_from_credentials(body: &[u8]) -> CoreResult<ClusterEndpoint> {
    let gave = |what: &str| {
        IpcError::new(
            ErrorCode::Internal,
            format!("{STEP_LIST_CREDENTIAL} gave {what}."),
        )
    };
    let results: CredentialResults =
        serde_json::from_slice(body).map_err(|_| transport::unreadable(STEP_LIST_CREDENTIAL))?;
    let Some(encoded) = results
        .kubeconfigs
        .into_iter()
        .find_map(|result| result.value)
    else {
        return Err(gave("no kubeconfig"));
    };
    let compact: Zeroizing<String> = Zeroizing::new(
        encoded
            .expose()
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect(),
    );
    let decoded = Zeroizing::new(
        STANDARD
            .decode(compact.as_bytes())
            .map_err(|_| transport::unreadable(STEP_LIST_CREDENTIAL))?,
    );
    let text =
        std::str::from_utf8(&decoded).map_err(|_| transport::unreadable(STEP_LIST_CREDENTIAL))?;
    let kubeconfig: Kubeconfig =
        serde_yaml_ng::from_str(text).map_err(|_| transport::unreadable(STEP_LIST_CREDENTIAL))?;
    let current = kubeconfig
        .current_context
        .as_deref()
        .and_then(|name| {
            kubeconfig
                .contexts
                .iter()
                .find(|context| context.name == name)
        })
        .and_then(|context| {
            kubeconfig
                .clusters
                .iter()
                .find(|cluster| cluster.name == context.context.cluster)
        });
    let cluster = match (current, kubeconfig.clusters.as_slice()) {
        (Some(cluster), _) => cluster,
        (None, [only]) => only,
        (None, _) => return Err(gave("a kubeconfig without one cluster")),
    };
    let server = cluster
        .cluster
        .server
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let ca = cluster
        .cluster
        .certificate_authority_data
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    match (server, ca) {
        (Some(server), Some(ca)) => checked_endpoint(STEP_LIST_CREDENTIAL, server, ca),
        _ => Err(gave("a kubeconfig without an address and CA")),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use k8s_openapi::jiff::SignedDuration;

    use super::*;
    use crate::auth_providers::fake::{cloud_env, pairs, FakeCloud, FakeFiles, FixedClock, NOW};
    use crate::auth_providers::ids::{AKS_CLUSTER_REFUSED, RESOURCE_GROUP_REFUSED};
    use crate::auth_providers::Timestamp;

    const JSON: &str = "application/json";
    const TENANT: &str = "aaaabbbb-0000-cccc-1111-dddd2222eeee";
    const CLIENT: &str = "11112222-bbbb-3333-cccc-4444dddd5555";
    const SUBSCRIPTION: &str = "a1b2c3d4-0000-1111-2222-333344445555";
    const FEDERATED_PATH: &str = "/var/run/secrets/azure/tokens/azure-identity-token";

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    fn refused<T>(result: CoreResult<T>) -> IpcError {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error,
        }
    }

    fn fields() -> AzureFields {
        AzureFields {
            subscription_id: SUBSCRIPTION.to_owned(),
            resource_group: "rg-prod".to_owned(),
            cluster_name: "prod-aks".to_owned(),
            tenant_id: None,
            server_app_id: None,
        }
    }

    fn entra_answer(access_token: &str, expires_in: i64) -> String {
        format!(
            r#"{{"token_type":"Bearer","expires_in":{expires_in},"ext_expires_in":{expires_in},"access_token":"{access_token}"}}"#
        )
    }

    async fn workload(
        extra: &[(&str, &str)],
    ) -> (FakeCloud, Arc<FakeFiles>, Arc<FixedClock>, CloudEnv) {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(FEDERATED_PATH, "pod-federated-9Kd3\n");
        let clock = FixedClock::at(NOW);
        let mut variables = vec![
            (CLIENT_ID, CLIENT),
            (TENANT_ID, TENANT),
            (FEDERATED_TOKEN_FILE, FEDERATED_PATH),
        ];
        variables.extend_from_slice(extra);
        let env = cloud_env(&fake, &variables, files.clone(), clock.clone());
        (fake, files, clock, env)
    }

    #[tokio::test]
    async fn the_token_request_is_the_documented_client_credentials_grant() {
        let (fake, _, _, env) = workload(&[]).await;
        fake.answer(200, JSON, entra_answer("entra-access-4Lm8", 3599));

        let token = azure_token_provider(&fields(), &env)
            .unwrap()
            .token()
            .await
            .unwrap();

        assert_eq!(token.bearer.expose(), "entra-access-4Lm8");
        assert_eq!(token.expires_at, Some(at("2026-12-12T10:59:59Z")));
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, format!("/{TENANT}/oauth2/v2.0/token"));
        assert_eq!(seen[0].header("content-type"), Some(FORM));
        assert_eq!(
            seen[0].form(),
            pairs(&[
                ("scope", "6dae42f8-4368-4678-94ff-3960e28e3630/.default"),
                ("client_id", CLIENT),
                (
                    "client_assertion_type",
                    "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                ),
                ("client_assertion", "pod-federated-9Kd3"),
                ("grant_type", "client_credentials"),
            ])
        );
    }

    #[tokio::test]
    async fn a_token_is_kept_until_five_minutes_before_it_expires_and_the_file_is_read_again() {
        let (fake, files, clock, env) = workload(&[]).await;
        fake.answer(200, JSON, entra_answer("entra-access-4Lm8", 3599));
        let provider = azure_token_provider(&fields(), &env).unwrap();
        provider.token().await.unwrap();

        clock.advance(SignedDuration::from_secs(54 * 60));
        assert_eq!(
            provider.token().await.unwrap().bearer.expose(),
            "entra-access-4Lm8"
        );
        assert_eq!(fake.seen().len(), 1);

        files.set(FEDERATED_PATH, "pod-federated-0Ab1\n");
        fake.answer(200, JSON, entra_answer("entra-access-5Mn9", 3599));
        clock.advance(SignedDuration::from_secs(60));
        assert_eq!(
            provider.token().await.unwrap().bearer.expose(),
            "entra-access-5Mn9"
        );
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].form().contains(&(
            "client_assertion".to_owned(),
            "pod-federated-0Ab1".to_owned()
        )));
    }

    #[tokio::test]
    async fn two_callers_make_one_request_and_a_failure_is_not_kept() {
        let (fake, _, _, env) = workload(&[]).await;
        fake.answer_after(
            Duration::from_millis(100),
            200,
            JSON,
            entra_answer("entra-access-4Lm8", 3599),
        );
        let provider = azure_token_provider(&fields(), &env).unwrap();
        let (first, second) = tokio::join!(provider.token(), provider.token());
        assert_eq!(first.unwrap().bearer.expose(), "entra-access-4Lm8");
        assert_eq!(second.unwrap().bearer.expose(), "entra-access-4Lm8");
        assert_eq!(fake.seen().len(), 1);

        let (fake, _, _, env) = workload(&[]).await;
        fake.answer(503, JSON, "");
        fake.answer(200, JSON, entra_answer("entra-access-4Lm8", 3599));
        let provider = azure_token_provider(&fields(), &env).unwrap();
        assert_eq!(
            provider.token().await.unwrap_err().message,
            "The Microsoft Entra token endpoint answered HTTP 503."
        );
        assert!(provider.token().await.is_ok());
        assert_eq!(fake.seen().len(), 2);
    }

    #[tokio::test]
    async fn an_entra_error_names_the_code_and_the_description() {
        let (fake, _, _, env) = workload(&[]).await;
        fake.answer(
            400,
            JSON,
            r#"{"error":"invalid_client","error_description":"AADSTS700016: Application with identifier '11112222-bbbb-3333-cccc-4444dddd5555' was not found in the directory 'Contoso'.\r\nTrace ID: 0000aaaa-11bb-cccc-dd22-eeeeee333333\r\nCorrelation ID: aaaa0000-bb11-2222-33cc-444444dddddd\r\nTimestamp: 2026-12-12 10:00:00Z","error_codes":[700016],"timestamp":"2026-12-12 10:00:00Z","trace_id":"0000aaaa-11bb-cccc-dd22-eeeeee333333","correlation_id":"aaaa0000-bb11-2222-33cc-444444dddddd"}"#,
        );

        let error = azure_token_provider(&fields(), &env)
            .unwrap()
            .token()
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.message,
            "The Microsoft Entra token endpoint answered HTTP 400 (invalid_client). AADSTS700016: \
             Application with identifier '11112222-bbbb-3333-cccc-4444dddd5555' was not found in \
             the directory 'Contoso'. Trace ID: 0000aaaa-11bb-cccc-dd22-eeeeee333333 Correlation \
             ID: aaaa0000-bb11-2222-33cc-444444dddddd Timestamp: 2026-12-12 10:00:00Z"
        );
        assert!(!format!("{error:?}").contains("pod-federated"));
    }

    #[tokio::test]
    async fn a_national_cloud_authority_is_refused() {
        let (fake, _, _, env) =
            workload(&[(AUTHORITY_HOST, "https://login.microsoftonline.us/")]).await;
        let error = refused(azure_token_provider(&fields(), &env));
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, SOVEREIGN_AZURE);

        let (_, _, _, global) =
            workload(&[(AUTHORITY_HOST, "https://login.microsoftonline.com/")]).await;
        assert!(azure_token_provider(&fields(), &global).is_ok());
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn a_pod_without_a_workload_identity_or_with_a_bad_one_is_refused() {
        let fake = FakeCloud::start().await;
        let env_with = |variables: &[(&str, &str)]| {
            cloud_env(&fake, variables, FakeFiles::new(), FixedClock::at(NOW))
        };

        let none = refused(azure_token_provider(&fields(), &env_with(&[])));
        assert_eq!(none.code, ErrorCode::Unauthorized);
        assert_eq!(none.message, NO_AZURE_IDENTITY);
        let client = env_with(&[
            (CLIENT_ID, "not-a-guid"),
            (TENANT_ID, TENANT),
            (FEDERATED_TOKEN_FILE, FEDERATED_PATH),
        ]);
        assert_eq!(
            refused(azure_token_provider(&fields(), &client)).message,
            "AZURE_CLIENT_ID is not a GUID."
        );
        let tenant = env_with(&[
            (CLIENT_ID, CLIENT),
            (TENANT_ID, "contoso.onmicrosoft.com"),
            (FEDERATED_TOKEN_FILE, FEDERATED_PATH),
        ]);
        assert_eq!(
            refused(azure_token_provider(&fields(), &tenant)).message,
            "AZURE_TENANT_ID is not a GUID."
        );
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn a_tenant_from_the_fields_needs_no_pod_tenant() {
        let fake = FakeCloud::start().await;
        let files = FakeFiles::new();
        files.set(FEDERATED_PATH, "pod-federated-9Kd3\n");
        let env = cloud_env(
            &fake,
            &[(CLIENT_ID, CLIENT), (FEDERATED_TOKEN_FILE, FEDERATED_PATH)],
            files,
            FixedClock::at(NOW),
        );
        fake.answer(200, JSON, entra_answer("entra-access-4Lm8", 3599));
        let mut fields = fields();
        fields.tenant_id = Some("ccccdddd-1111-2222-3333-444455556666".to_owned());

        azure_token_provider(&fields, &env)
            .unwrap()
            .token()
            .await
            .unwrap();

        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].path,
            "/ccccdddd-1111-2222-3333-444455556666/oauth2/v2.0/token"
        );
    }

    #[tokio::test]
    async fn without_a_tenant_in_the_fields_or_the_pod_no_identity_is_set_up() {
        let fake = FakeCloud::start().await;
        let env = cloud_env(
            &fake,
            &[(CLIENT_ID, CLIENT), (FEDERATED_TOKEN_FILE, FEDERATED_PATH)],
            FakeFiles::new(),
            FixedClock::at(NOW),
        );

        let error = refused(azure_token_provider(&fields(), &env));

        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert_eq!(error.message, NO_AZURE_IDENTITY);
        assert!(fake.seen().is_empty());
    }

    #[tokio::test]
    async fn a_tenant_and_a_server_app_from_the_fields_are_used() {
        let (fake, _, _, env) = workload(&[]).await;
        fake.answer(200, JSON, entra_answer("entra-access-4Lm8", 3599));
        let mut fields = fields();
        fields.tenant_id = Some("ccccdddd-1111-2222-3333-444455556666".to_owned());
        fields.server_app_id = Some("eeeeffff-1111-2222-3333-444455556666".to_owned());

        azure_token_provider(&fields, &env)
            .unwrap()
            .token()
            .await
            .unwrap();

        let seen = fake.seen();
        assert_eq!(
            seen[0].path,
            "/ccccdddd-1111-2222-3333-444455556666/oauth2/v2.0/token"
        );
        assert!(seen[0].form().contains(&(
            "scope".to_owned(),
            "eeeeffff-1111-2222-3333-444455556666/.default".to_owned()
        )));
    }

    #[tokio::test]
    async fn bad_fields_are_refused() {
        let (fake, _, _, env) = workload(&[]).await;
        let with = |change: fn(&mut AzureFields)| {
            let mut fields = fields();
            change(&mut fields);
            refused(azure_token_provider(&fields, &env)).message
        };
        assert_eq!(
            with(|f| f.subscription_id = "nope".to_owned()),
            "The subscription ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
        );
        assert_eq!(
            with(|f| f.resource_group = "rg.".to_owned()),
            RESOURCE_GROUP_REFUSED
        );
        assert_eq!(
            with(|f| f.cluster_name = "-a".to_owned()),
            AKS_CLUSTER_REFUSED
        );
        assert_eq!(
            with(|f| f.tenant_id = Some("contoso".to_owned())),
            "The tenant ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
        );
        assert_eq!(
            with(|f| f.server_app_id = Some("x".to_owned())),
            "The server app ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
        );
        assert!(fake.seen().is_empty());
    }

    #[test]
    fn azure_fields_use_the_spec_names() {
        let parsed: AzureFields = serde_json::from_str(&format!(
            r#"{{"subscriptionId":"{SUBSCRIPTION}","resourceGroup":"rg-prod","clusterName":"prod-aks","tenantId":"{TENANT}","serverAppId":"6dae42f8-4368-4678-94ff-3960e28e3630"}}"#
        ))
        .unwrap();
        assert_eq!(parsed.tenant_id.as_deref(), Some(TENANT));
        assert_eq!(
            parsed.server_app_id.as_deref(),
            Some("6dae42f8-4368-4678-94ff-3960e28e3630")
        );
        assert_eq!(
            serde_json::to_string(&fields()).unwrap(),
            format!(
                r#"{{"subscriptionId":"{SUBSCRIPTION}","resourceGroup":"rg-prod","clusterName":"prod-aks"}}"#
            )
        );
    }

    const ARM_PATH: &str = "/subscriptions/a1b2c3d4-0000-1111-2222-333344445555/resourceGroups/rg-prod/providers/Microsoft.ContainerService/managedClusters/prod-aks/listClusterUserCredential";
    const AKS_SERVER: &str = "https://prod-aks-dns-a1b2c3d4.hcp.westeurope.azmk8s.io:443";

    /// A kubeconfig as listClusterUserCredential gives one, with a user credential that must
    /// never show.
    fn kubeconfig(server: &str, ca: &str) -> String {
        format!(
            "apiVersion: v1\nkind: Config\nclusters:\n- cluster:\n    certificate-authority-data: {ca}\n    server: {server}\n  name: prod-aks\ncontexts:\n- context:\n    cluster: prod-aks\n    user: clusterUser_rg-prod_prod-aks\n  name: prod-aks\ncurrent-context: prod-aks\nusers:\n- name: clusterUser_rg-prod_prod-aks\n  user:\n    token: users-secret-value\n"
        )
    }

    fn credentials_answer(kubeconfig: &str) -> String {
        format!(
            r#"{{"kubeconfigs":[{{"name":"clusterUser","value":"{}"}}]}}"#,
            STANDARD.encode(kubeconfig)
        )
    }

    #[tokio::test]
    async fn the_lookup_lists_the_user_credential_with_an_arm_token() {
        let (fake, _, _, env) = workload(&[]).await;
        let pem = crate::auth_providers::fake::test_ca_pem();
        let config = kubeconfig(AKS_SERVER, &STANDARD.encode(&pem));
        fake.answer(200, JSON, entra_answer("arm-access-7Yu2", 3599));
        fake.answer(200, JSON, credentials_answer(&config));
        fake.answer(200, JSON, credentials_answer(&config));
        let lookup = azure_endpoint_lookup(&fields(), &env).unwrap();

        let endpoint = lookup.endpoint().await.unwrap();
        assert_eq!(
            endpoint.server,
            "https://prod-aks-dns-a1b2c3d4.hcp.westeurope.azmk8s.io"
        );
        assert_eq!(endpoint.ca_pem, pem.as_bytes());
        assert_eq!(lookup.endpoint().await.unwrap(), endpoint);
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].form().contains(&(
            "scope".to_owned(),
            "https://management.azure.com/.default".to_owned()
        )));
        assert_eq!(seen[1].method, "POST");
        assert_eq!(seen[1].path, ARM_PATH);
        assert_eq!(seen[1].query.as_deref(), Some("api-version=2026-09-01"));
        assert_eq!(
            seen[1].header("authorization"),
            Some("Bearer arm-access-7Yu2")
        );
        assert_eq!(seen[1].header("content-length"), Some("0"));
        assert!(seen[1].body.is_empty());

        // After a connection failure the endpoint is asked again; the ARM token is still kept.
        lookup.forget();
        lookup.endpoint().await.unwrap();
        let seen = fake.seen();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[2].path, ARM_PATH);
    }

    #[tokio::test]
    async fn an_arm_error_names_the_code_and_the_message() {
        let (fake, _, _, env) = workload(&[]).await;
        fake.answer(200, JSON, entra_answer("arm-access-7Yu2", 3599));
        fake.answer(
            403,
            JSON,
            r#"{"error":{"code":"AuthorizationFailed","message":"The client 'aaaabbbb-0000-cccc-1111-dddd2222eeee' with object id 'aaaabbbb-0000-cccc-1111-dddd2222eeee' does not have authorization to perform action 'Microsoft.ContainerService/managedClusters/listClusterUserCredential/action'."}}"#,
        );

        let error = azure_endpoint_lookup(&fields(), &env)
            .unwrap()
            .endpoint()
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "Azure Resource Manager listClusterUserCredential answered HTTP 403 \
             (AuthorizationFailed). The client 'aaaabbbb-0000-cccc-1111-dddd2222eeee' with object \
             id 'aaaabbbb-0000-cccc-1111-dddd2222eeee' does not have authorization to perform \
             action 'Microsoft.ContainerService/managedClusters/listClusterUserCredential/action'."
        );
        assert!(!format!("{error:?}").contains("arm-access"));
    }

    #[tokio::test]
    async fn a_kubeconfig_without_one_cluster_is_refused_and_quotes_nothing() {
        let (fake, _, _, env) = workload(&[]).await;
        let ca = STANDARD.encode(crate::auth_providers::fake::test_ca_pem());
        fake.answer(200, JSON, entra_answer("arm-access-7Yu2", 3599));
        fake.answer(200, JSON, r#"{"kubeconfigs":[]}"#);
        fake.answer(
            200,
            JSON,
            r#"{"kubeconfigs":[{"name":"clusterUser","value":"not base64 users-secret-value!"}]}"#,
        );
        let two = format!(
            "apiVersion: v1\nkind: Config\nclusters:\n- name: a\n  cluster:\n    server: https://a.example\n    certificate-authority-data: {ca}\n- name: b\n  cluster:\n    server: https://b.example\n    certificate-authority-data: {ca}\nusers:\n- name: u\n  user:\n    token: users-secret-value\n"
        );
        fake.answer(200, JSON, credentials_answer(&two));
        let no_ca = "apiVersion: v1\nkind: Config\nclusters:\n- name: prod-aks\n  cluster:\n    server: https://prod-aks.example\nusers:\n- name: u\n  user:\n    token: users-secret-value\n";
        fake.answer(200, JSON, credentials_answer(no_ca));
        let lookup = azure_endpoint_lookup(&fields(), &env).unwrap();

        for expected in [
            "Azure Resource Manager listClusterUserCredential gave no kubeconfig.",
            "Azure Resource Manager listClusterUserCredential sent an answer that could not be read.",
            "Azure Resource Manager listClusterUserCredential gave a kubeconfig without one cluster.",
            "Azure Resource Manager listClusterUserCredential gave a kubeconfig without an address and CA.",
        ] {
            let error = lookup.endpoint().await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Internal, "{expected}");
            assert_eq!(error.message, expected);
            assert!(!format!("{error:?}").contains("users-secret-value"));
        }
        assert_eq!(fake.seen().len(), 5);
    }

    #[tokio::test]
    async fn path_segments_are_percent_encoded() {
        let fake = FakeCloud::start().await;
        let env = cloud_env(&fake, &[], FakeFiles::new(), FixedClock::at(NOW));
        let mut fields = fields();
        fields.resource_group = "grupo-ñ(prod)".to_owned();
        let lookup = AksEndpointLookup::new(
            &fields,
            &fake.base,
            Arc::new(crate::auth_providers::StaticToken::new("arm-access-7Yu2")),
            env.io().clone(),
        )
        .unwrap();
        fake.answer(
            403,
            JSON,
            r#"{"error":{"code":"AuthorizationFailed","message":"denied"}}"#,
        );

        lookup.endpoint().await.unwrap_err();

        assert_eq!(
            fake.seen()[0].path,
            "/subscriptions/a1b2c3d4-0000-1111-2222-333344445555/resourceGroups/grupo-%C3%B1(prod)/providers/Microsoft.ContainerService/managedClusters/prod-aks/listClusterUserCredential"
        );
    }
}
