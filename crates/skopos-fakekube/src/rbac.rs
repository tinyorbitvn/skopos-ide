//! The RBAC kinds (`rbac.authorization.k8s.io/v1`), which the fake does not serve by default.

use crate::{FakeKube, FakeResource};

/// Role, RoleBinding, ClusterRole and ClusterRoleBinding.
pub fn rbac_resources() -> Vec<FakeResource> {
    const GROUP: &str = "rbac.authorization.k8s.io";
    vec![
        FakeResource::new(GROUP, "v1", "Role", "roles", true),
        FakeResource::new(GROUP, "v1", "RoleBinding", "rolebindings", true),
        FakeResource::new(GROUP, "v1", "ClusterRole", "clusterroles", false),
        FakeResource::new(
            GROUP,
            "v1",
            "ClusterRoleBinding",
            "clusterrolebindings",
            false,
        ),
    ]
}

impl FakeKube {
    /// Serves the four RBAC kinds from now on, with the same create, replace, patch, delete,
    /// list and watch as every other kind.
    pub fn serve_rbac(&self) {
        for resource in rbac_resources() {
            self.serve_resource(resource);
        }
    }
}
