//! One-request actions on workloads, pods, CronJobs, nodes, PersistentVolumeClaims, Secrets
//! and ConfigMaps.
//! Scale and evict go through subresources; the others patch the object.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use k8s_openapi::api::networking::v1::IngressClass;
use k8s_openapi::jiff::Timestamp;
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams, Preconditions};
use kube::Api;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::ops::{invalid, object_request, send};
use super::types::ResourceRef;
use crate::app_core::AppCore;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::kubeconfig::ClusterId;
use crate::metrics::parse_quantity;

const RESTARTED_AT: &str = "kubectl.kubernetes.io/restartedAt";
const INSTANTIATE: &str = "cronjob.kubernetes.io/instantiate";
const DEFAULT_CLASS: &str = "ingressclass.kubernetes.io/is-default-class";
const NAME_LIMIT: usize = 63;
const MANUAL_SUFFIX_LENGTH: usize = "-manual-xxxxx".len();

/// One Secret value, shown because the user asked for that key.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SecretValue {
    /// The text, or the base64 form when the bytes are not UTF-8.
    pub value: String,
    pub binary: bool,
}

/// A change to one key of a ConfigMap. `None` removes the key.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct DataChange {
    pub key: String,
    pub value: Option<String>,
}

/// A change to one key of a Secret. `None` removes the key.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SecretChange {
    pub key: String,
    pub value: Option<SecretData>,
}

/// The new value of a Secret key: `{ text }` is stored as its UTF-8 bytes,
/// `{ base64 }` as the bytes it encodes.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum SecretData {
    Text(String),
    /// Standard base64 with padding. Whitespace and line breaks are ignored.
    Base64(String),
}

pub(crate) fn scalable(r: &ResourceRef) -> bool {
    r.group == "apps"
        && matches!(
            r.plural.as_str(),
            "deployments" | "statefulsets" | "replicasets"
        )
}

pub(crate) fn restartable(r: &ResourceRef) -> bool {
    r.group == "apps"
        && matches!(
            r.plural.as_str(),
            "deployments" | "statefulsets" | "daemonsets"
        )
}

/// The Job a manual run creates, as `kubectl create job --from=cronjob/<name>` builds it.
fn manual_job(cronjob: &Value, suffix: &str) -> CoreResult<Value> {
    let text = |pointer: &str| cronjob.pointer(pointer).and_then(Value::as_str);
    let (Some(name), Some(uid)) = (text("/metadata/name"), text("/metadata/uid")) else {
        return Err(IpcError::new(
            ErrorCode::Internal,
            "the CronJob has no name or uid",
        ));
    };
    let Some(template) = cronjob.pointer("/spec/jobTemplate") else {
        return Err(invalid("the CronJob has no job template"));
    };
    let base: String = name
        .chars()
        .take(NAME_LIMIT - MANUAL_SUFFIX_LENGTH)
        .collect();
    let mut annotations = template
        .pointer("/metadata/annotations")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    annotations[INSTANTIATE] = json!("manual");
    let mut metadata = json!({
        "name": format!("{}-manual-{suffix}", base.trim_end_matches('-')),
        "annotations": annotations,
        "ownerReferences": [{
            "apiVersion": "batch/v1", "kind": "CronJob", "name": name, "uid": uid,
            "controller": true, "blockOwnerDeletion": true,
        }],
    });
    if let Some(labels) = template.pointer("/metadata/labels") {
        metadata["labels"] = labels.clone();
    }
    Ok(json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": metadata,
        "spec": template.get("spec").cloned().unwrap_or_else(|| json!({})),
    }))
}

type DataMap = serde_json::Map<String, Value>;

/// A merge patch of `data`. The `resourceVersion` makes the server refuse it when
/// the object has changed since the user started editing.
fn data_patch(resource_version: &str, data: DataMap) -> Value {
    json!({ "metadata": { "resourceVersion": resource_version }, "data": data })
}

/// A ConfigMap's `data` keeps the text as it is.
fn configmap_data(changes: &[DataChange]) -> DataMap {
    changes
        .iter()
        .map(|change| {
            let value = change.value.clone().map_or(Value::Null, Value::String);
            (change.key.clone(), value)
        })
        .collect()
}

/// A Secret's `data` holds every value as base64 without whitespace. A value
/// given as base64 that does not decode refuses the whole change.
fn secret_data(changes: &[SecretChange]) -> CoreResult<DataMap> {
    changes
        .iter()
        .map(|change| {
            let bytes = match &change.value {
                None => return Ok((change.key.clone(), Value::Null)),
                Some(SecretData::Text(text)) => text.as_bytes().to_vec(),
                Some(SecretData::Base64(encoded)) => {
                    let compact: String = encoded
                        .chars()
                        .filter(|c| !c.is_ascii_whitespace())
                        .collect();
                    STANDARD.decode(compact).map_err(|_| {
                        invalid(format!("the value of {} is not valid base64", change.key))
                    })?
                }
            };
            Ok((change.key.clone(), Value::String(STANDARD.encode(bytes))))
        })
        .collect()
}

fn core_resource(
    kind: &str,
    plural: &str,
    group: &str,
    version: &str,
    namespaced: bool,
) -> ResourceRef {
    ResourceRef {
        group: group.into(),
        version: version.into(),
        plural: plural.into(),
        kind: kind.into(),
        namespaced,
    }
}

/// The POST that asks the API server to evict a pod.
/// With `uid`, the API server answers 409 instead of evicting a pod that has another one.
pub(super) fn eviction_request(
    namespace: &str,
    name: &str,
    uid: Option<&str>,
) -> CoreResult<http::Request<Vec<u8>>> {
    let pods = core_resource("Pod", "pods", "", "v1", true);
    let request = object_request(&pods, Some(namespace), name)?;
    let mut body = json!({
        "apiVersion": "policy/v1",
        "kind": "Eviction",
        "metadata": { "name": name, "namespace": namespace },
    });
    if let Some(uid) = uid {
        body["deleteOptions"] = json!({ "preconditions": { "uid": uid } });
    }
    let body = serde_json::to_vec(&body).map_err(|e| invalid(e.to_string()))?;
    let request = request
        .create_subresource("eviction", name, &PostParams::default(), body)
        .map_err(kube::Error::BuildRequest)?;
    Ok(request)
}

impl AppCore {
    async fn patch_object(
        &self,
        id: &ClusterId,
        r: &ResourceRef,
        namespace: Option<&str>,
        name: &str,
        patch: Patch<Value>,
    ) -> CoreResult<()> {
        let request = object_request(r, namespace, name)?;
        let client = self.cluster_client(id)?;
        send(
            &client,
            request.patch(name, &PatchParams::default(), &patch),
        )
        .await?;
        Ok(())
    }

    pub async fn workload_scale(
        &self,
        id: &ClusterId,
        r: &ResourceRef,
        namespace: &str,
        name: &str,
        replicas: i32,
    ) -> CoreResult<()> {
        if replicas < 0 {
            return Err(invalid("the replica count cannot be negative"));
        }
        if !scalable(r) {
            return Err(invalid(format!("{} cannot be scaled", r.kind)));
        }
        let request = object_request(r, Some(namespace), name)?;
        let client = self.cluster_client(id)?;
        let patch = Patch::Merge(json!({ "spec": { "replicas": replicas } }));
        send(
            &client,
            request.patch_subresource("scale", name, &PatchParams::default(), &patch),
        )
        .await?;
        Ok(())
    }

    pub async fn workload_restart(
        &self,
        id: &ClusterId,
        r: &ResourceRef,
        namespace: &str,
        name: &str,
    ) -> CoreResult<()> {
        if !restartable(r) {
            return Err(invalid(format!("{} cannot be restarted", r.kind)));
        }
        let stamp = Timestamp::now().to_string();
        let patch = json!({ "spec": { "template": { "metadata": {
            "annotations": { RESTARTED_AT: stamp },
        } } } });
        self.patch_object(id, r, Some(namespace), name, Patch::Strategic(patch))
            .await
    }

    pub async fn pod_evict(&self, id: &ClusterId, namespace: &str, name: &str) -> CoreResult<()> {
        let request = eviction_request(namespace, name, None)?;
        let client = self.cluster_client(id)?;
        send(&client, Ok(request)).await?;
        Ok(())
    }

    /// Creates a Job from the CronJob's template and returns the Job's name.
    pub async fn cronjob_trigger(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
    ) -> CoreResult<String> {
        let cronjobs = core_resource("CronJob", "cronjobs", "batch", "v1", true);
        let cronjob = self
            .fetch_object(id, &cronjobs, Some(namespace), name)
            .await?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                elapsed.subsec_nanos() ^ (elapsed.as_secs() as u32)
            });
        let job = manual_job(&cronjob, &format!("{:05x}", nanos & 0xf_ffff))?;
        let jobs = core_resource("Job", "jobs", "batch", "v1", true);
        let request = object_request(&jobs, Some(namespace), "job")?;
        let body = serde_json::to_vec(&job).map_err(|e| invalid(e.to_string()))?;
        let client = self.cluster_client(id)?;
        let created = send(&client, request.create(&PostParams::default(), body)).await?;
        created
            .pointer("/metadata/name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| IpcError::new(ErrorCode::Internal, "the API did not return the Job"))
    }

    pub async fn cronjob_set_suspend(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        suspend: bool,
    ) -> CoreResult<()> {
        let cronjobs = core_resource("CronJob", "cronjobs", "batch", "v1", true);
        let patch = Patch::Merge(json!({ "spec": { "suspend": suspend } }));
        self.patch_object(id, &cronjobs, Some(namespace), name, patch)
            .await
    }

    /// Suspends or resumes a Job.
    pub async fn job_set_suspend(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        suspend: bool,
    ) -> CoreResult<()> {
        let jobs = core_resource("Job", "jobs", "batch", "v1", true);
        let patch = Patch::Merge(json!({ "spec": { "suspend": suspend } }));
        self.patch_object(id, &jobs, Some(namespace), name, patch)
            .await
    }

    /// Deletes a pod with `gracePeriodSeconds: 0`, without waiting for the kubelet. The uid
    /// is a precondition, so a pod that replaced it under the same name, as a StatefulSet's
    /// does, gets a `Conflict` instead of being deleted.
    pub async fn pod_force_delete(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        uid: &str,
    ) -> CoreResult<()> {
        let pods = core_resource("Pod", "pods", "", "v1", true);
        let request = object_request(&pods, Some(namespace), name)?;
        let client = self.cluster_client(id)?;
        let params = DeleteParams::background()
            .grace_period(0)
            .preconditions(Preconditions {
                uid: Some(uid.to_string()),
                resource_version: None,
            });
        send(&client, request.delete(name, &params)).await?;
        Ok(())
    }

    /// Clears an object's finalizers so that its deletion can finish. Refused unless it is
    /// being deleted. The patch carries the uid it read, and the API server refuses that on any
    /// other object, so a replacement under the same name keeps its finalizers.
    pub async fn resource_force_finalize(
        &self,
        id: &ClusterId,
        r: &ResourceRef,
        namespace: Option<&str>,
        name: &str,
    ) -> CoreResult<()> {
        let current = self.fetch_object(id, r, namespace, name).await?;
        if current.pointer("/metadata/deletionTimestamp").is_none() {
            return Err(invalid(format!(
                "{name} is not being deleted, so its finalizers stay"
            )));
        }
        let uid = current
            .pointer("/metadata/uid")
            .cloned()
            .unwrap_or(Value::Null);
        let patch = Patch::Merge(json!({ "metadata": { "uid": uid, "finalizers": null } }));
        self.patch_object(id, r, namespace, name, patch).await
    }

    /// Marks an IngressClass as the default, then removes the mark from the others. In this
    /// order a failure can leave two defaults for a moment, which the API server tolerates, but
    /// never none.
    pub async fn ingress_class_set_default(&self, id: &ClusterId, name: &str) -> CoreResult<()> {
        let classes = core_resource(
            "IngressClass",
            "ingressclasses",
            "networking.k8s.io",
            "v1",
            false,
        );
        let mark =
            Patch::Merge(json!({ "metadata": { "annotations": { DEFAULT_CLASS: "true" } } }));
        self.patch_object(id, &classes, None, name, mark).await?;

        let listed = Api::<IngressClass>::all(self.cluster_client(id)?)
            .list(&ListParams::default())
            .await
            .map_err(|error| {
                let error = IpcError::from(error);
                IpcError::new(
                    error.code,
                    format!("{name} is now the default, but the other classes could not be read"),
                )
                .with_details(error.message)
            })?;
        let mut unchanged = Vec::new();
        let mut first_failure = None;
        for other in listed.items {
            let is_marked = other
                .metadata
                .annotations
                .as_ref()
                .is_some_and(|annotations| annotations.contains_key(DEFAULT_CLASS));
            let Some(other_name) = other
                .metadata
                .name
                .filter(|other| is_marked && other != name)
            else {
                continue;
            };
            let clear =
                Patch::Merge(json!({ "metadata": { "annotations": { DEFAULT_CLASS: null } } }));
            if let Err(error) = self
                .patch_object(id, &classes, None, &other_name, clear)
                .await
            {
                first_failure.get_or_insert(error);
                unchanged.push(other_name);
            }
        }
        match first_failure {
            None => Ok(()),
            Some(error) => Err(IpcError::new(
                error.code,
                format!(
                    "{name} is now the default, but these classes were left unchanged: {}",
                    unchanged.join(", ")
                ),
            )
            .with_details(error.message)),
        }
    }

    /// Cordons or uncordons a node. Uncordon removes the field, as `kubectl uncordon` does.
    pub async fn node_set_unschedulable(
        &self,
        id: &ClusterId,
        name: &str,
        unschedulable: bool,
    ) -> CoreResult<()> {
        let nodes = core_resource("Node", "nodes", "", "v1", false);
        let value = if unschedulable {
            json!(true)
        } else {
            Value::Null
        };
        let patch = Patch::Merge(json!({ "spec": { "unschedulable": value } }));
        self.patch_object(id, &nodes, None, name, patch).await
    }

    /// Asks for a larger volume by patching the claim's `spec.resources.requests.storage`.
    /// The API server refuses a size smaller than the current one, a claim that is not bound
    /// and a StorageClass that does not allow volume expansion; its message says which.
    pub async fn pvc_resize(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        storage: &str,
    ) -> CoreResult<()> {
        let storage = storage.trim();
        if !parse_quantity(storage).is_some_and(|size| size > 0.0) {
            return Err(invalid(format!("{storage:?} is not a size such as 20Gi")));
        }
        let claims = core_resource(
            "PersistentVolumeClaim",
            "persistentvolumeclaims",
            "",
            "v1",
            true,
        );
        let patch = Patch::Merge(json!({ "spec": { "resources": {
            "requests": { "storage": storage },
        } } }));
        self.patch_object(id, &claims, Some(namespace), name, patch)
            .await
    }

    /// One key of a Secret, decoded.
    pub async fn secret_reveal(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        key: &str,
    ) -> CoreResult<SecretValue> {
        self.require_shown_secrets(id)?;
        let secrets = core_resource("Secret", "secrets", "", "v1", true);
        let secret = self
            .fetch_object(id, &secrets, Some(namespace), name)
            .await?;
        let Some(encoded) = secret
            .get("data")
            .and_then(|data| data.get(key))
            .and_then(Value::as_str)
        else {
            return Err(IpcError::new(
                ErrorCode::NotFound,
                "the Secret has no such key",
            ));
        };
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| IpcError::new(ErrorCode::Internal, "the Secret value is not base64"))?;
        Ok(match String::from_utf8(bytes) {
            Ok(value) => SecretValue {
                value,
                binary: false,
            },
            Err(_) => SecretValue {
                value: encoded.to_owned(),
                binary: true,
            },
        })
    }

    pub async fn secret_update(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        resource_version: &str,
        changes: Vec<SecretChange>,
    ) -> CoreResult<()> {
        self.require_secret_writes(id)?;
        let secrets = core_resource("Secret", "secrets", "", "v1", true);
        let data = secret_data(&changes)?;
        self.update_data(id, &secrets, namespace, name, resource_version, data)
            .await
    }

    pub async fn configmap_update(
        &self,
        id: &ClusterId,
        namespace: &str,
        name: &str,
        resource_version: &str,
        changes: Vec<DataChange>,
    ) -> CoreResult<()> {
        let configmaps = core_resource("ConfigMap", "configmaps", "", "v1", true);
        let data = configmap_data(&changes);
        self.update_data(id, &configmaps, namespace, name, resource_version, data)
            .await
    }

    async fn update_data(
        &self,
        id: &ClusterId,
        r: &ResourceRef,
        namespace: &str,
        name: &str,
        resource_version: &str,
        data: DataMap,
    ) -> CoreResult<()> {
        if resource_version.is_empty() {
            return Err(invalid("the resource version is missing"));
        }
        let patch = Patch::Merge(data_patch(resource_version, data));
        self.patch_object(id, r, Some(namespace), name, patch).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_job_ignores_non_object_template_annotations() {
        let cronjob = json!({
            "metadata": {"name": "nightly", "uid": "u1"},
            "spec": {"jobTemplate": {
                "metadata": {"annotations": "x"},
                "spec": {}
            }},
        });
        let job = manual_job(&cronjob, "abcde").unwrap();
        assert_eq!(
            job.pointer("/metadata/annotations"),
            Some(&json!({ INSTANTIATE: "manual" }))
        );
    }

    fn secret_change(key: &str, value: Option<SecretData>) -> SecretChange {
        SecretChange {
            key: key.into(),
            value,
        }
    }

    #[test]
    fn secret_data_writes_text_and_base64_as_normalized_base64() {
        let data = secret_data(&[
            secret_change("text", Some(SecretData::Text("value".into()))),
            secret_change("bytes", Some(SecretData::Base64(" /w\n=\r\n=\t".into()))),
            secret_change("empty", Some(SecretData::Base64(String::new()))),
            secret_change("gone", None),
        ])
        .unwrap();
        assert_eq!(
            Value::Object(data),
            json!({ "text": "dmFsdWU=", "bytes": "/w==", "empty": "", "gone": null })
        );
    }

    #[test]
    fn secret_data_refuses_a_value_that_is_not_base64() {
        for bad in ["S3CRET!", "YQ", "YR==", "YQ==YQ=="] {
            let error = secret_data(&[
                secret_change("a", Some(SecretData::Text("fine".into()))),
                secret_change("b", Some(SecretData::Base64(bad.into()))),
            ])
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
            assert!(error.message.contains("base64"), "{}", error.message);
            assert!(!error.message.contains(bad), "{}", error.message);
        }
    }

    #[test]
    fn a_secret_change_is_text_or_base64_by_its_field_name() {
        let change: SecretChange =
            serde_json::from_value(json!({ "key": "a", "value": { "base64": "/w==" } })).unwrap();
        assert!(matches!(change.value, Some(SecretData::Base64(ref b)) if b == "/w=="));
        let change: SecretChange =
            serde_json::from_value(json!({ "key": "a", "value": { "text": "x" } })).unwrap();
        assert!(matches!(change.value, Some(SecretData::Text(ref t)) if t == "x"));
        let change: SecretChange =
            serde_json::from_value(json!({ "key": "a", "value": null })).unwrap();
        assert!(change.value.is_none());
    }
}
