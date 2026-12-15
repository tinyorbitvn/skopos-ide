//! The credential source in production. Package F1 replaces this body to add the cloud kinds
//! (and adds its files under `credentials/production/`).

pub mod cell;
pub mod cloud;
pub mod status;
pub mod target;

use std::sync::Arc;

use super::{BuiltinCredentials, CredentialSource};
use crate::production::{ProductionEnv, StartError};

pub async fn credentials(env: &ProductionEnv) -> Result<Arc<dyn CredentialSource>, StartError> {
    Ok(Arc::new(BuiltinCredentials::new(env.in_cluster.clone())))
}
