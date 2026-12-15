//! The credential source in production (spec 5.11). In a pod: the registry's token cells, the
//! cloud kinds and the in-cluster token (`source.rs`). Outside a pod: `BuiltinCredentials`.

pub mod cell;
pub mod cloud;
pub mod source;
pub mod status;
pub mod target;

use std::sync::Arc;

use skopos_core::auth_providers::CloudEnv;

use self::source::KubeCredentials;
use super::{BuiltinCredentials, CredentialSource};
use crate::production::{ProductionEnv, StartError};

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
