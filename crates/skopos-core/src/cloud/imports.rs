//! The clusters the wizard added (`cloud-imports.json`, spec §7.4). An entry counts while the
//! catalog holds its cluster id; it is never pruned (plan deviation 12). It matches on provider, identity and profile..

use std::collections::HashSet;
use std::path::Path;

use super::{CloudImport, CloudProvider};
use crate::error::CoreResult;
use crate::store::{JsonStore, StoreWarning};

pub(crate) const CLOUD_IMPORTS_FILE: &str = "cloud-imports.json";
const VERSION: u32 = 1;

pub(crate) struct CloudImports {
    store: JsonStore<Vec<CloudImport>>,
}

impl CloudImports {
    pub(crate) fn open(config_dir: &Path, warnings: &mut Vec<StoreWarning>) -> CloudImports {
        let (store, warning) = JsonStore::open(config_dir.join(CLOUD_IMPORTS_FILE), VERSION);
        warnings.extend(warning);
        CloudImports { store }
    }

    /// The identities `provider` imported under `profile` whose cluster the catalog still holds.
    pub(crate) fn added(
        &self,
        catalog: &HashSet<String>,
        provider: CloudProvider,
        profile: &str,
    ) -> HashSet<String> {
        self.store
            .get()
            .into_iter()
            .filter(|import| {
                import.provider == provider
                    && import.profile == profile
                    && catalog.contains(&import.cluster_id)
            })
            .map(|import| import.identity)
            .collect()
    }

    // Task 8 calls this; remove the allow then.
    #[allow(dead_code)]
    /// Keeps `import`, replacing an older import of the same provider, identity and profile.
    pub(crate) fn record(&self, import: CloudImport) -> CoreResult<()> {
        self.store
            .update(|all| {
                all.retain(|old| {
                    !(old.provider == import.provider
                        && old.identity == import.identity
                        && old.profile == import.profile)
                });
                all.push(import);
            })
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::CloudProvider;

    fn import_as(identity: &str, cluster_id: &str, profile: &str) -> CloudImport {
        CloudImport {
            provider: CloudProvider::Aws,
            identity: identity.into(),
            profile: profile.into(),
            cluster_id: cluster_id.into(),
            imported_at: "2026-12-09T10:00:00Z".into(),
        }
    }

    fn import(identity: &str, cluster_id: &str) -> CloudImport {
        import_as(identity, cluster_id, "p")
    }

    #[test]
    fn added_means_still_in_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let mut warnings = Vec::new();
        let imports = CloudImports::open(dir.path(), &mut warnings);
        assert!(warnings.is_empty());
        imports.record(import("arn:a", "c1")).unwrap();
        imports.record(import("arn:b", "c2")).unwrap();
        imports.record(import("arn:a", "c3")).unwrap();
        let catalog: HashSet<String> = ["c2".to_owned(), "c3".to_owned()].into();
        assert_eq!(
            imports.added(&catalog, CloudProvider::Aws, "p"),
            ["arn:a".to_owned(), "arn:b".to_owned()].into()
        );
        let catalog: HashSet<String> = ["c1".to_owned()].into();
        assert!(
            imports.added(&catalog, CloudProvider::Aws, "p").is_empty(),
            "arn:a now belongs to c3"
        );
        // Another profile's import of the same cluster does not count, nor does it replace.
        imports.record(import_as("arn:a", "c9", "q")).unwrap();
        let catalog: HashSet<String> = ["c3".to_owned(), "c9".to_owned()].into();
        assert_eq!(
            imports.added(&catalog, CloudProvider::Aws, "p"),
            ["arn:a".to_owned()].into()
        );
        assert_eq!(
            imports.added(&catalog, CloudProvider::Aws, "q"),
            ["arn:a".to_owned()].into()
        );
        assert!(imports
            .added(&catalog, CloudProvider::Azure, "p")
            .is_empty());
        let reopened = CloudImports::open(dir.path(), &mut warnings);
        assert_eq!(reopened.store.get().len(), 3);
    }
}
