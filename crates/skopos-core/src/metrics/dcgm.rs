//! GPU use per Pod from dcgm-exporter's series in Prometheus (spec §6.5).

use std::collections::BTreeMap;

use super::prometheus::Sample;
use super::PodUsage;

const UTIL_PERCENT: &str = "DCGM_FI_DEV_GPU_UTIL";
const UTIL_RATIO: &str = "DCGM_FI_DEV_GPU_UTIL_RATIO";
const FB_MIB: &str = "DCGM_FI_DEV_FB_USED";
const FB_BYTES: &str = "DCGM_FI_DEV_FB_USED_BYTES";
const MIB: f64 = 1_048_576.0;

/// One Pod's GPU use: the mean utilization of its GPUs (0 to 1) and their framebuffer in use.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct GpuReading {
    pub(crate) utilization: Option<f64>,
    pub(crate) memory_bytes: Option<f64>,
}

/// One Pod's values per metric name, already in ratio and bytes.
#[derive(Default)]
struct Values {
    util_percent: Vec<f64>,
    util_ratio: Vec<f64>,
    fb_mib: Vec<f64>,
    fb_bytes: Vec<f64>,
}

/// The workload a series is about: `exported_namespace` and `exported_pod` when the scrape kept
/// dcgm-exporter's own labels apart (a ServiceMonitor with `honorLabels: false`, the chart's
/// default), else `namespace` and `pod`.
fn workload(labels: &BTreeMap<String, String>) -> Option<(String, String)> {
    let pair = |namespace: &str, pod: &str| {
        let namespace = labels.get(namespace).filter(|v| !v.is_empty())?;
        let pod = labels.get(pod).filter(|v| !v.is_empty())?;
        Some((namespace.clone(), pod.clone()))
    };
    pair("exported_namespace", "exported_pod").or_else(|| pair("namespace", "pod"))
}

fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

/// Each Pod's reading, keyed by namespace and name. When a Pod has series under both the newer
/// and the older name of a metric, the newer one is used, so an exporter that sends both is not
/// counted twice. Negative values are dropped; utilization is at most 1.
pub(crate) fn readings(samples: &[Sample]) -> BTreeMap<(String, String), GpuReading> {
    let mut by_pod: BTreeMap<(String, String), Values> = BTreeMap::new();
    for sample in samples {
        if !(sample.value.is_finite() && sample.value >= 0.0) {
            continue;
        }
        let Some(key) = workload(&sample.labels) else {
            continue;
        };
        let values = by_pod.entry(key).or_default();
        match sample.labels.get("__name__").map(String::as_str) {
            Some(UTIL_PERCENT) => values.util_percent.push(sample.value / 100.0),
            Some(UTIL_RATIO) => values.util_ratio.push(sample.value),
            Some(FB_MIB) => values.fb_mib.push(sample.value * MIB),
            Some(FB_BYTES) => values.fb_bytes.push(sample.value),
            _ => {}
        }
    }
    by_pod
        .into_iter()
        .map(|(key, values)| {
            let util = if values.util_ratio.is_empty() {
                values.util_percent
            } else {
                values.util_ratio
            };
            let framebuffer = if values.fb_bytes.is_empty() {
                values.fb_mib
            } else {
                values.fb_bytes
            };
            let reading = GpuReading {
                utilization: mean(&util).map(|u| u.min(1.0)),
                memory_bytes: (!framebuffer.is_empty()).then(|| framebuffer.iter().sum()),
            };
            (key, reading)
        })
        .collect()
}

/// Puts each GPU Pod's reading on it. A Pod allocated no GPU takes none, so the series of an
/// unmapped GPU, which name the exporter's own Pod, never land on the exporter.
pub(crate) fn apply(pods: &mut [PodUsage], readings: &BTreeMap<(String, String), GpuReading>) {
    for pod in pods {
        let key = (pod.namespace.clone(), pod.name.clone());
        let (Some(gpu), Some(reading)) = (pod.gpu.as_mut(), readings.get(&key)) else {
            continue;
        };
        gpu.utilization = reading.utilization;
        gpu.memory_bytes = reading.memory_bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{GpuUsage, UsageAmount};
    use super::*;

    fn sample(name: &str, labels: &[(&str, &str)], value: f64) -> Sample {
        let mut labels: BTreeMap<String, String> = labels
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        labels.insert("__name__".to_owned(), name.to_owned());
        Sample { labels, value }
    }

    fn key(namespace: &str, pod: &str) -> (String, String) {
        (namespace.to_owned(), pod.to_owned())
    }

    fn usage(namespace: &str, name: &str, gpus: Option<f64>) -> PodUsage {
        PodUsage {
            namespace: namespace.to_owned(),
            name: name.to_owned(),
            uid: format!("uid-{name}"),
            cpu: UsageAmount::default(),
            memory: UsageAmount::default(),
            disk: UsageAmount::default(),
            gpu: gpus.map(|allocated| GpuUsage {
                allocated,
                resource: "nvidia.com/gpu".to_owned(),
                utilization: None,
                memory_bytes: None,
            }),
        }
    }

    #[test]
    fn old_names_are_scaled_and_two_gpus_give_the_mean_and_the_sum() {
        let gpu = |index| [("namespace", "ml"), ("pod", "train"), ("gpu", index)];
        let found = readings(&[
            sample(UTIL_PERCENT, &gpu("0"), 50.0),
            sample(UTIL_PERCENT, &gpu("1"), 100.0),
            sample(FB_MIB, &gpu("0"), 1024.0),
            sample(FB_MIB, &gpu("1"), 512.0),
        ]);
        assert_eq!(
            found[&key("ml", "train")],
            GpuReading {
                utilization: Some(0.75),
                memory_bytes: Some(1536.0 * MIB),
            }
        );
    }

    #[test]
    fn exported_labels_win_and_new_names_are_not_counted_twice() {
        let labels = [
            ("namespace", "gpu-operator"),
            ("pod", "dcgm-exporter-x"),
            ("exported_namespace", "ml"),
            ("exported_pod", "train"),
        ];
        let found = readings(&[
            sample(UTIL_PERCENT, &labels, 40.0),
            sample(UTIL_RATIO, &labels, 0.5),
            sample(FB_MIB, &labels, 1024.0),
            sample(FB_BYTES, &labels, 2048.0),
        ]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[&key("ml", "train")],
            GpuReading {
                utilization: Some(0.5),
                memory_bytes: Some(2048.0),
            }
        );
    }

    #[test]
    fn values_that_are_not_numbers_or_negative_are_dropped_and_utilization_stops_at_one() {
        let pod = [("namespace", "ml"), ("pod", "train")];
        let found = readings(&[
            sample(UTIL_RATIO, &pod, f64::NAN),
            sample(UTIL_RATIO, &pod, -1.0),
            sample(UTIL_RATIO, &pod, 1.5),
            sample(FB_BYTES, &pod, f64::INFINITY),
            sample(UTIL_RATIO, &[("pod", "no-namespace")], 0.5),
            sample("DCGM_FI_DEV_SM_CLOCK", &pod, 1000.0),
        ]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[&key("ml", "train")],
            GpuReading {
                utilization: Some(1.0),
                memory_bytes: None,
            }
        );
    }

    #[test]
    fn a_series_for_a_pod_without_gpus_is_ignored() {
        let mut pods = vec![
            usage("gpu-operator", "dcgm-exporter-x", None),
            usage("ml", "train", Some(1.0)),
            usage("ml", "eval", Some(1.0)),
        ];
        let found = BTreeMap::from([
            (
                key("gpu-operator", "dcgm-exporter-x"),
                GpuReading {
                    utilization: Some(0.9),
                    memory_bytes: Some(1.0),
                },
            ),
            (
                key("ml", "train"),
                GpuReading {
                    utilization: Some(0.25),
                    memory_bytes: None,
                },
            ),
        ]);
        apply(&mut pods, &found);
        assert_eq!(pods[0].gpu, None);
        assert_eq!(pods[1].gpu.as_ref().unwrap().utilization, Some(0.25));
        assert_eq!(pods[2].gpu.as_ref().unwrap().utilization, None);
    }
}
