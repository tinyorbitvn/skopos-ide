//! A Pod's requests and limits as the scheduler counts them, in plain numbers (spec §6.3):
//! cores for CPU, bytes for memory and ephemeral storage, and a count of GPUs.

use serde_json::Value;

use super::parse_quantity;

/// GPU resource names: exact names, then prefixes (MIG profiles, Intel's device kinds).
const GPU_NAMES: [&str; 2] = ["nvidia.com/gpu", "amd.com/gpu"];
const GPU_PREFIXES: [&str; 2] = ["nvidia.com/mig-", "gpu.intel.com/"];

/// What a Pod asks for one resource. `None` when nothing in the Pod sets it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Bounds {
    pub(crate) request: Option<f64>,
    pub(crate) limit: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PodResources {
    /// Cores.
    pub(crate) cpu: Bounds,
    /// Bytes.
    pub(crate) memory: Bounds,
    /// Bytes of `ephemeral-storage`.
    pub(crate) disk: Bounds,
    /// The GPUs allocated and the first GPU resource name the Pod uses; `None` without GPUs.
    pub(crate) gpu: Option<(f64, String)>,
}

/// Whether a resource name is a GPU.
pub(crate) fn is_gpu(name: &str) -> bool {
    GPU_NAMES.contains(&name) || GPU_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// A quantity as a plain number, finite and not negative.
fn amount(value: &Value) -> Option<f64> {
    value
        .as_str()
        .and_then(parse_quantity)
        .or_else(|| value.as_f64())
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// The scheduler's rule over one number per container. App containers and restartable init
/// containers (sidecars) run together and add up; a plain init container runs beside the
/// sidecars started before it; the Pod needs the larger of the two, plus `overhead`. With
/// `every`, an app or sidecar container without the number leaves the Pod without one, as a
/// missing limit does; otherwise it counts zero. `None` when no container and no overhead
/// sets the number.
fn scheduled(
    spec: &Value,
    read: &dyn Fn(&Value) -> Option<f64>,
    overhead: Option<f64>,
    every: bool,
) -> Option<f64> {
    let mut set = overhead.is_some();
    let mut running = 0.0;
    let mut sidecars = 0.0;
    let mut init_peak: f64 = 0.0;
    for container in list(&spec["containers"]) {
        match read(container) {
            Some(n) => {
                running += n;
                set = true;
            }
            None if every => return None,
            None => {}
        }
    }
    for container in list(&spec["initContainers"]) {
        let own = read(container);
        if container["restartPolicy"] == "Always" {
            match own {
                Some(n) => {
                    running += n;
                    sidecars += n;
                    set = true;
                }
                None if every => return None,
                None => {}
            }
            init_peak = init_peak.max(sidecars);
        } else if let Some(n) = own {
            set = true;
            init_peak = init_peak.max(n + sidecars);
        }
    }
    set.then(|| running.max(init_peak) + overhead.unwrap_or(0.0))
}

fn bounds(spec: &Value, name: &str) -> Bounds {
    let overhead = amount(&spec["overhead"][name]);
    let request = |container: &Value| amount(&container["resources"]["requests"][name]);
    let limit = |container: &Value| amount(&container["resources"]["limits"][name]);
    Bounds {
        request: scheduled(spec, &request, overhead, false),
        limit: scheduled(spec, &limit, overhead, true),
    }
}

/// A container's GPUs: the sum over the GPU names in its limits, or in its requests when its
/// limits name none (Kubernetes requires the two to be equal when both are set).
fn container_gpus(container: &Value) -> Option<f64> {
    let sum = |map: &Value| {
        let mut found: Option<f64> = None;
        for (name, value) in map.as_object().into_iter().flatten() {
            if let (true, Some(n)) = (is_gpu(name), amount(value)) {
                *found.get_or_insert(0.0) += n;
            }
        }
        found
    };
    let resources = &container["resources"];
    sum(&resources["limits"]).or_else(|| sum(&resources["requests"]))
}

/// The first GPU resource name in the Pod's containers, then its init containers.
fn gpu_name(spec: &Value) -> Option<String> {
    for container in list(&spec["containers"]).chain(list(&spec["initContainers"])) {
        let resources = &container["resources"];
        for map in [&resources["limits"], &resources["requests"]] {
            let found = map
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, _)| name)
                .find(|name| is_gpu(name));
            if let Some(name) = found {
                return Some(name.clone());
            }
        }
    }
    None
}

/// What the Pod asks for CPU, memory, ephemeral storage and GPUs.
pub(crate) fn pod_resources(pod: &Value) -> PodResources {
    let spec = &pod["spec"];
    let gpus = scheduled(spec, &container_gpus, None, false).filter(|n| *n > 0.0);
    PodResources {
        cpu: bounds(spec, "cpu"),
        memory: bounds(spec, "memory"),
        disk: bounds(spec, "ephemeral-storage"),
        gpu: gpus.zip(gpu_name(spec)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MIB: f64 = 1_048_576.0;

    fn container(requests: Value, limits: Value) -> Value {
        json!({ "name": "c", "resources": { "requests": requests, "limits": limits } })
    }

    #[test]
    fn app_containers_add_up_and_a_resource_nobody_sets_is_none() {
        let pod = json!({ "spec": { "containers": [
            container(json!({ "cpu": "250m", "memory": "64Mi" }), json!({ "cpu": "1", "memory": "128Mi" })),
            container(json!({ "cpu": "250m", "memory": "64Mi" }), json!({ "cpu": "500m", "memory": "128Mi" })),
        ] } });
        let found = pod_resources(&pod);
        assert_eq!(
            found.cpu,
            Bounds {
                request: Some(0.5),
                limit: Some(1.5)
            }
        );
        assert_eq!(
            found.memory,
            Bounds {
                request: Some(128.0 * MIB),
                limit: Some(256.0 * MIB)
            }
        );
        assert_eq!(found.disk, Bounds::default());
        assert_eq!(found.gpu, None);
    }

    #[test]
    fn a_counted_container_without_a_limit_leaves_the_pod_without_one() {
        let pod = json!({ "spec": { "containers": [
            container(json!({ "memory": "64Mi" }), json!({ "memory": "128Mi" })),
            container(json!({ "memory": "64Mi" }), json!({})),
        ] } });
        assert_eq!(
            pod_resources(&pod).memory,
            Bounds {
                request: Some(128.0 * MIB),
                limit: None
            }
        );
        // A sidecar without a limit counts too; a plain init container without one does not.
        let sidecar = json!({ "spec": {
            "initContainers": [{ "name": "side", "restartPolicy": "Always", "resources": {} }],
            "containers": [container(json!({}), json!({ "memory": "128Mi" }))],
        } });
        assert_eq!(pod_resources(&sidecar).memory.limit, None);
        let init = json!({ "spec": {
            "initContainers": [{ "name": "init", "resources": {} }],
            "containers": [container(json!({}), json!({ "memory": "128Mi" }))],
        } });
        assert_eq!(pod_resources(&init).memory.limit, Some(128.0 * MIB));
    }

    #[test]
    fn sidecars_add_and_a_plain_init_container_needs_its_own_peak() {
        let pod = json!({ "spec": {
            "initContainers": [
                { "name": "side", "restartPolicy": "Always",
                  "resources": { "requests": { "cpu": "250m" }, "limits": { "cpu": "250m" } } },
                { "name": "init", "resources": { "requests": { "cpu": "1" }, "limits": { "cpu": "2" } } },
            ],
            "containers": [container(json!({ "cpu": "250m" }), json!({ "cpu": "500m" }))],
            "overhead": { "cpu": "125m" },
        } });
        let found = pod_resources(&pod);
        // Requests: max(250m app + 250m sidecar, 1 init + 250m sidecar) + 125m overhead.
        assert_eq!(found.cpu.request, Some(1.375));
        // Limits: max(500m + 250m, 2 + 250m) + 125m.
        assert_eq!(found.cpu.limit, Some(2.375));
        // A sidecar started after a plain init container does not run beside it.
        let later = json!({ "spec": {
            "initContainers": [
                { "name": "init", "resources": { "requests": { "cpu": "1" } } },
                { "name": "side", "restartPolicy": "Always", "resources": { "requests": { "cpu": "250m" } } },
            ],
            "containers": [container(json!({ "cpu": "250m" }), json!({}))],
        } });
        assert_eq!(pod_resources(&later).cpu.request, Some(1.0));
    }

    #[test]
    fn gpus_come_from_limits_or_requests_under_every_gpu_name() {
        for name in [
            "nvidia.com/gpu",
            "nvidia.com/mig-1g.5gb",
            "amd.com/gpu",
            "gpu.intel.com/i915",
        ] {
            let pod =
                json!({ "spec": { "containers": [container(json!({}), json!({ name: "2" }))] } });
            assert_eq!(
                pod_resources(&pod).gpu,
                Some((2.0, name.to_owned())),
                "{name}"
            );
        }
        let in_requests = json!({ "spec": { "containers": [
            container(json!({ "nvidia.com/gpu": "1" }), json!({})),
        ] } });
        assert_eq!(
            pod_resources(&in_requests).gpu,
            Some((1.0, "nvidia.com/gpu".to_owned()))
        );
        let two = json!({ "spec": { "containers": [
            container(json!({}), json!({ "nvidia.com/gpu": "1" })),
            container(json!({}), json!({ "nvidia.com/gpu": "1" })),
        ] } });
        assert_eq!(
            pod_resources(&two).gpu,
            Some((2.0, "nvidia.com/gpu".to_owned()))
        );
        let none = json!({ "spec": { "containers": [
            container(json!({ "example.com/fpga": "1" }), json!({ "nvidia.com/gpu": "0" })),
        ] } });
        assert_eq!(pod_resources(&none).gpu, None);
        assert_eq!(pod_resources(&json!({})), PodResources::default());
    }
}
