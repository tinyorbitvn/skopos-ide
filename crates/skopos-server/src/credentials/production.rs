//! The credential source in production (spec 5.11). In a pod: the registry's token cells, the
//! cloud kinds and the in-cluster token (`source.rs`), and the credential jobs (`jobs.rs`).
//! Outside a pod: `BuiltinCredentials`.

pub mod cell;
pub mod cloud;
pub mod jobs;
pub mod owner;
pub mod source;
pub mod status;
pub mod target;

use std::sync::Arc;

use k8s_openapi::api::core::v1::Secret;
use kube::Api;
use skopos_core::auth_providers::CloudEnv;

use self::jobs::CredentialJobs;
use self::source::KubeCredentials;
use super::in_cluster::InClusterEnv;
use super::{BuiltinCredentials, CredentialSource};
use crate::production::{ProductionEnv, StartError};
use crate::registry::production::pod_client::pod_client;

/// The `StartError` part of the credential source.
pub const PART: &str = "credentials";

pub async fn credentials(env: &ProductionEnv) -> Result<Arc<dyn CredentialSource>, StartError> {
    let (Some(_), Some(in_cluster)) = (&env.namespace, &env.in_cluster) else {
        return Ok(Arc::new(BuiltinCredentials::new(env.in_cluster.clone())));
    };
    let cloud = CloudEnv::from_process().map_err(|error| StartError::new(PART, error.message))?;
    Ok(Arc::new(KubeCredentials::new(
        in_cluster.clone(),
        Arc::new(cloud),
        Arc::clone(&env.clock),
    )))
}

/// The pod's credential source and the jobs that share it; the jobs write the Secrets of
/// `namespace` through the pod's own client.
pub async fn kube_credentials(
    env: &ProductionEnv,
    namespace: &str,
    in_cluster: &InClusterEnv,
    cloud: CloudEnv,
) -> Result<(Arc<KubeCredentials>, CredentialJobs), StartError> {
    let client = pod_client(in_cluster, namespace)
        .await
        .map_err(|message| StartError::new(PART, message))?;
    let source = Arc::new(KubeCredentials::new(
        in_cluster.clone(),
        Arc::new(cloud),
        Arc::clone(&env.clock),
    ));
    let secrets: Api<Secret> = Api::namespaced(client, namespace);
    let jobs = CredentialJobs::new(
        Arc::clone(&source),
        secrets,
        env.config.credentials.token_lifetime_hours,
        env.replica.clone(),
    );
    Ok((source, jobs))
}
