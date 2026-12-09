//! The cloud wizard's and Sign in again's calls on `AppCore`.

use super::{CloudProvider, CloudTestHooks, CloudTool, CloudToolStatus};
use crate::app_core::AppCore;

impl AppCore {
    /// Tests and e2e builds point the cloud CLIs, the portal and the AWS config elsewhere.
    pub fn set_cloud_test_hooks(&self, hooks: CloudTestHooks) {
        self.cloud().cli.set_hooks(hooks);
    }

    /// The tools `provider`'s wizard needs, whether each is on the search path, and its version.
    pub async fn cloud_tools(&self, provider: CloudProvider) -> Vec<CloudToolStatus> {
        let mut statuses = Vec::new();
        for tool in CloudTool::for_provider(provider).iter().copied() {
            statuses.push(self.cloud().cli.status(tool).await);
        }
        statuses
    }
}
