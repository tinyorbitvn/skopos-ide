//! The credential source in production (spec 5.11). In a pod: the registry's token cells, the
//! cloud kinds and the in-cluster token (`source.rs`), with the credential jobs (`jobs.rs`)
//! running as one late job. Outside a pod: `BuiltinCredentials`.

pub mod cell;
pub mod cloud;
pub mod jobs;
pub mod owner;
pub mod source;
pub mod status;
pub mod target;

use std::sync::Arc;
use std::time::Duration;

use k8s_openapi::api::core::v1::Secret;
use kube::Api;
use skopos_core::auth_providers::CloudEnv;

use self::jobs::{CredentialJobs, JOB_TICK};
use self::source::KubeCredentials;
use super::in_cluster::InClusterEnv;
use super::{BuiltinCredentials, CredentialSource};
use crate::production::{ProductionEnv, StartError};
use crate::registry::production::pod_client::pod_client;

/// The `StartError` part of the credential source.
pub const PART: &str = "credentials";

pub async fn credentials(env: &ProductionEnv) -> Result<Arc<dyn CredentialSource>, StartError> {
    let (Some(namespace), Some(in_cluster)) = (&env.namespace, &env.in_cluster) else {
        return Ok(Arc::new(BuiltinCredentials::new(env.in_cluster.clone())));
    };
    let cloud = CloudEnv::from_process().map_err(|error| StartError::new(PART, error.message))?;
    let source: Arc<dyn CredentialSource> =
        credentials_with(env, namespace, in_cluster, cloud, JOB_TICK).await?;
    Ok(source)
}

/// The pod's credential source, with its jobs registered as one late job of
/// `env.background` that reads the clock every `tick`.
pub async fn credentials_with(
    env: &ProductionEnv,
    namespace: &str,
    in_cluster: &InClusterEnv,
    cloud: CloudEnv,
    tick: Duration,
) -> Result<Arc<KubeCredentials>, StartError> {
    let (source, jobs) = kube_credentials(env, namespace, in_cluster, cloud).await?;
    env.background
        .spawn_late(move |parts| jobs.run(parts, tick));
    Ok(source)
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
