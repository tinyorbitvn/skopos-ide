//! The cloud kinds (decision 9 of the F1 brief): one token provider and one endpoint lookup per
//! entry content, from package G's constructors and the process's one `CloudEnv`.

use std::sync::Arc;

use skopos_core::auth_providers::env::Clock as CloudClockTrait;
use skopos_core::auth_providers::{
    aws_endpoint_lookup, aws_token_provider, azure_endpoint_lookup, azure_token_provider,
    gcp_endpoint_lookup, gcp_token_provider, AwsFields, AzureFields, CloudEnv, EndpointLookup,
    GcpFields, Timestamp, TokenProvider,
};
use skopos_core::error::CoreResult;

use crate::clock::Clock;
use crate::registry::CredentialSpec;

/// Core's cloud clock read from the server's clock, so a test's manual clock drives the
/// providers' caches too.
pub struct CloudClock(Arc<dyn Clock>);

impl CloudClock {
    pub fn new(clock: Arc<dyn Clock>) -> CloudClock {
        CloudClock(clock)
    }
}

impl CloudClockTrait for CloudClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.now().timestamp()).unwrap_or(Timestamp::MIN)
    }
}

/// What a cloud entry's connections hold: the same `Arc`s for the same entry content.
#[derive(Clone)]
pub struct CloudParts {
    pub provider: Arc<dyn TokenProvider>,
    pub lookup: Arc<dyn EndpointLookup>,
}

/// The parts of a cloud entry; `None` for `serviceAccountToken` and `inCluster`. Builds without
/// a network call; a refusal (an identity the pod lacks, a field core refuses) is core's
/// message.
pub fn cloud_parts(spec: &CredentialSpec, env: &CloudEnv) -> Option<CoreResult<CloudParts>> {
    let parts = match spec {
        CredentialSpec::ServiceAccountToken | CredentialSpec::InCluster => return None,
        CredentialSpec::Aws {
            region,
            cluster_name,
            role_arn,
        } => {
            let fields = AwsFields {
                region: region.clone(),
                cluster_name: cluster_name.clone(),
                role_arn: role_arn.clone(),
            };
            both(aws_token_provider(&fields, env), || {
                aws_endpoint_lookup(&fields, env)
            })
        }
        CredentialSpec::Azure {
            subscription_id,
            resource_group,
            cluster_name,
            tenant_id,
            server_app_id,
        } => {
            let fields = AzureFields {
                subscription_id: subscription_id.clone(),
                resource_group: resource_group.clone(),
                cluster_name: cluster_name.clone(),
                tenant_id: tenant_id.clone(),
                server_app_id: server_app_id.clone(),
            };
            both(azure_token_provider(&fields, env), || {
                azure_endpoint_lookup(&fields, env)
            })
        }
        CredentialSpec::Gcp {
            project,
            location,
            cluster_name,
        } => {
            let fields = GcpFields {
                project: project.clone(),
                location: location.clone(),
                cluster_name: cluster_name.clone(),
            };
            both(gcp_token_provider(&fields, env), || {
                gcp_endpoint_lookup(&fields, env)
            })
        }
    };
    Some(parts)
}

fn both(
    provider: CoreResult<Arc<dyn TokenProvider>>,
    lookup: impl FnOnce() -> CoreResult<Arc<dyn EndpointLookup>>,
) -> CoreResult<CloudParts> {
    Ok(CloudParts {
        provider: provider?,
        lookup: lookup()?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta};
    use skopos_core::auth_providers::aws::credentials::NO_POD_IDENTITY;
    use skopos_core::auth_providers::env::{AwsBase, CloudEndpoints, CloudIo, OsFiles};
    use skopos_core::auth_providers::transport::cloud_http_client;
    use skopos_core::auth_providers::{CloudEnv, Timestamp};
    use url::Url;

    use super::*;
    use crate::clock::ManualClock;
    use crate::registry::CredentialSpec;

    const START: i64 = 1_796_979_600;

    fn empty_env(clock: Arc<ManualClock>) -> CloudEnv {
        let base = Url::parse("http://127.0.0.1:1/").expect("url");
        CloudEnv::new(
            BTreeMap::new(),
            CloudIo {
                http: cloud_http_client().expect("client"),
                files: Arc::new(OsFiles),
                clock: Arc::new(CloudClock::new(clock)),
            },
            CloudEndpoints {
                aws_sts: AwsBase::Fixed(base.clone()),
                aws_eks: AwsBase::Fixed(base.clone()),
                azure_authority: base.clone(),
                azure_management: base.clone(),
                gcp_metadata: base.clone(),
                gcp_container: base,
            },
        )
    }

    #[test]
    fn the_cloud_clock_is_the_servers_clock() {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(START, 0).expect("start"),
        ));
        let cloud = CloudClock::new(clock.clone());
        assert_eq!(cloud.now(), Timestamp::from_second(START).expect("time"));
        clock.advance(TimeDelta::seconds(90));
        assert_eq!(
            cloud.now(),
            Timestamp::from_second(START + 90).expect("time")
        );
    }

    #[test]
    fn only_the_three_cloud_kinds_have_cloud_parts() {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(START, 0).expect("start"),
        ));
        let env = empty_env(clock);
        assert!(cloud_parts(&CredentialSpec::ServiceAccountToken, &env).is_none());
        assert!(cloud_parts(&CredentialSpec::InCluster, &env).is_none());
        let gcp = CredentialSpec::Gcp {
            project: "my-project-123".to_string(),
            location: "europe-west1".to_string(),
            cluster_name: "prod-gke".to_string(),
        };
        assert!(
            matches!(cloud_parts(&gcp, &env), Some(Ok(_))),
            "built without a call"
        );
        let aws = CredentialSpec::Aws {
            region: "eu-west-1".to_string(),
            cluster_name: "prod-eu".to_string(),
            role_arn: None,
        };
        let Some(Err(error)) = cloud_parts(&aws, &env) else {
            panic!("an AWS entry was built without an identity");
        };
        assert_eq!(error.message, NO_POD_IDENTITY);
    }
}
