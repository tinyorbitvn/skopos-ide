//! StorageClasses, PersistentVolumes and PersistentVolumeClaims (map layouts spec §4.1, §4.2).

use serde_json::Value;

use super::{items, text, Item};
use crate::graph::kinds::Kind;
use crate::graph::types::{GraphRel, GraphStatus};

const DEFAULT_STORAGE_CLASS: &str =
    "/metadata/annotations/storageclass.kubernetes.io~1is-default-class";

fn access_modes(object: &Value) -> Option<String> {
    let modes: Vec<String> = items(object, "/spec/accessModes")
        .iter()
        .filter_map(|mode| mode.as_str().map(str::to_owned))
        .collect();
    (!modes.is_empty()).then(|| modes.join(", "))
}

pub(super) fn storage_class(item: &mut Item, object: &Value) {
    item.status = GraphStatus::Neutral;
    item.fact_if("Provisioner", text(object, "/provisioner"));
    item.fact_if("Reclaim policy", text(object, "/reclaimPolicy"));
    item.fact_if("Binding mode", text(object, "/volumeBindingMode"));
    if text(object, DEFAULT_STORAGE_CLASS).as_deref() == Some("true") {
        item.fact("Default", "Yes");
    }
}

pub(super) fn volume(item: &mut Item, object: &Value) {
    let phase = text(object, "/status/phase");
    (item.status, item.status_text) = match phase.as_deref() {
        Some("Bound" | "Available") => (GraphStatus::Nominal, None),
        Some("Released") => (GraphStatus::Neutral, Some("Released".to_owned())),
        Some("Failed") => (GraphStatus::Critical, Some("Failed".to_owned())),
        Some("Pending") => (GraphStatus::Warning, Some("Pending".to_owned())),
        _ => (GraphStatus::Neutral, None),
    };
    item.bound_volume = phase.as_deref() == Some("Bound");
    item.fact_if("Capacity", text(object, "/spec/capacity/storage"));
    item.fact_if("Access modes", access_modes(object));
    item.fact_if(
        "Reclaim policy",
        text(object, "/spec/persistentVolumeReclaimPolicy"),
    );
    let claim = text(object, "/spec/claimRef/name").map(|name| {
        match text(object, "/spec/claimRef/namespace") {
            Some(namespace) => format!("{namespace}/{name}"),
            None => name,
        }
    });
    item.fact_if("Claim", claim);
    if let Some(class) = text(object, "/spec/storageClassName") {
        item.refer(GraphRel::Class, Kind::StorageClass, &class);
    }
}

pub(super) fn claim(item: &mut Item, object: &Value) {
    let phase = text(object, "/status/phase");
    item.status = match phase.as_deref() {
        Some("Pending") => GraphStatus::Warning,
        Some("Lost") => GraphStatus::Critical,
        _ => GraphStatus::Neutral,
    };
    item.status_text.clone_from(&phase);
    item.fact_if("Status", phase);
    item.fact_if("Capacity", text(object, "/status/capacity/storage"));
    let class = text(object, "/spec/storageClassName");
    item.fact_if("Storage class", class.clone());
    let volume = text(object, "/spec/volumeName");
    item.fact_if("Volume", volume.clone());
    item.fact_if("Access modes", access_modes(object));
    // A bound claim reaches its class through its volume; one that is not bound yet points
    // at the class it waits for.
    match (volume, class) {
        (Some(volume), _) => item.refer(GraphRel::Volume, Kind::PersistentVolume, &volume),
        (None, Some(class)) => item.refer(GraphRel::Class, Kind::StorageClass, &class),
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::graph::extract::test_support::{facts, item, refs};
    use crate::graph::kinds::Kind;
    use crate::graph::types::{GraphRel, GraphStatus};

    #[test]
    fn a_storage_class_names_its_provisioner_and_says_when_it_is_the_default() {
        let class = item(
            Kind::StorageClass,
            json!({
                "metadata": { "name": "standard", "annotations": { "storageclass.kubernetes.io/is-default-class": "true" } },
                "provisioner": "rancher.io/local-path",
                "reclaimPolicy": "Delete",
                "volumeBindingMode": "WaitForFirstConsumer",
            }),
        );
        assert_eq!(class.status, GraphStatus::Neutral);
        assert_eq!(class.namespace, "");
        assert_eq!(
            facts(&class),
            [
                ("Provisioner", "rancher.io/local-path"),
                ("Reclaim policy", "Delete"),
                ("Binding mode", "WaitForFirstConsumer"),
                ("Default", "Yes"),
            ]
        );
        let plain = item(
            Kind::StorageClass,
            json!({ "metadata": { "name": "slow" }, "provisioner": "p" }),
        );
        assert_eq!(facts(&plain), [("Provisioner", "p")]);
    }

    #[test]
    fn a_volume_reads_its_phase_claim_and_class() {
        let volume = |phase: &str| {
            item(
                Kind::PersistentVolume,
                json!({
                    "metadata": { "name": "pv-1" },
                    "spec": {
                        "capacity": { "storage": "1Gi" },
                        "accessModes": ["ReadWriteOnce"],
                        "persistentVolumeReclaimPolicy": "Delete",
                        "storageClassName": "standard",
                        "claimRef": { "namespace": "a", "name": "data" },
                    },
                    "status": { "phase": phase },
                }),
            )
        };
        let bound = volume("Bound");
        assert_eq!(
            (bound.status, bound.status_text.as_deref()),
            (GraphStatus::Nominal, None)
        );
        assert!(bound.bound_volume);
        assert_eq!(
            facts(&bound),
            [
                ("Capacity", "1Gi"),
                ("Access modes", "ReadWriteOnce"),
                ("Reclaim policy", "Delete"),
                ("Claim", "a/data"),
            ]
        );
        assert_eq!(
            refs(&bound),
            [(GraphRel::Class, "StorageClass//standard".to_owned(), false)]
        );
        let available = volume("Available");
        assert_eq!(available.status, GraphStatus::Nominal);
        assert!(!available.bound_volume);
        let released = volume("Released");
        assert_eq!(
            (released.status, released.status_text.as_deref()),
            (GraphStatus::Neutral, Some("Released"))
        );
        let failed = volume("Failed");
        assert_eq!(
            (failed.status, failed.status_text.as_deref()),
            (GraphStatus::Critical, Some("Failed"))
        );
        let pending = volume("Pending");
        assert_eq!(
            (pending.status, pending.status_text.as_deref()),
            (GraphStatus::Warning, Some("Pending"))
        );
    }

    #[test]
    fn a_claim_reads_its_phase() {
        let claim = |phase: Option<&str>| {
            item(
                Kind::PersistentVolumeClaim,
                json!({
                    "metadata": { "name": "data", "namespace": "a" },
                    "spec": { "storageClassName": "standard", "accessModes": ["ReadWriteOnce", "ReadOnlyMany"] },
                    "status": { "phase": phase, "capacity": { "storage": "1Gi" } },
                }),
            )
        };
        let bound = claim(Some("Bound"));
        assert_eq!(
            (bound.status, bound.status_text.as_deref()),
            (GraphStatus::Neutral, Some("Bound"))
        );
        assert_eq!(
            facts(&bound),
            [
                ("Status", "Bound"),
                ("Capacity", "1Gi"),
                ("Storage class", "standard"),
                ("Access modes", "ReadWriteOnce, ReadOnlyMany"),
            ]
        );
        let pending = claim(Some("Pending"));
        assert_eq!(pending.status, GraphStatus::Warning);
        let lost = claim(Some("Lost"));
        assert_eq!(lost.status, GraphStatus::Critical);
        let unknown = claim(None);
        assert_eq!(
            (unknown.status, unknown.status_text.as_deref()),
            (GraphStatus::Neutral, None)
        );
    }

    #[test]
    fn a_bound_claim_points_at_its_volume_and_an_unbound_one_at_its_class() {
        let bound = item(
            Kind::PersistentVolumeClaim,
            json!({
                "metadata": { "name": "data", "namespace": "a" },
                "spec": { "storageClassName": "standard", "volumeName": "pv-1" },
                "status": { "phase": "Bound" },
            }),
        );
        assert_eq!(
            facts(&bound),
            [
                ("Status", "Bound"),
                ("Storage class", "standard"),
                ("Volume", "pv-1")
            ]
        );
        assert_eq!(
            refs(&bound),
            [(GraphRel::Volume, "PersistentVolume//pv-1".to_owned(), false)]
        );
        let pending = item(
            Kind::PersistentVolumeClaim,
            json!({
                "metadata": { "name": "new", "namespace": "a" },
                "spec": { "storageClassName": "standard" },
                "status": { "phase": "Pending" },
            }),
        );
        assert_eq!(
            refs(&pending),
            [(GraphRel::Class, "StorageClass//standard".to_owned(), false)]
        );
        let classless = item(
            Kind::PersistentVolumeClaim,
            json!({ "metadata": { "name": "bare", "namespace": "a" } }),
        );
        assert!(refs(&classless).is_empty());
    }
}
