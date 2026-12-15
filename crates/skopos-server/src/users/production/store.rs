//! The settings store in a pod: one ConfigMap per person (`configmap.rs`). Each call is one
//! future with its own five-second limit and no task of its own, so `Users` may drop it; the
//! `resourceVersion` it last read or wrote goes with every patch, so a late patch of an older
//! save is refused instead of undoing a newer one (F2 brief, decision 7).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use futures::FutureExt as _;
use k8s_openapi::api::core::v1::ConfigMap;
use kube::api::{Api, ListParams, Patch, PatchParams, PostParams};
use serde_json::Value;

use super::configmap::{
    config_map_name, data_of, data_patch, files_of, new_config_map, SaveData, USER_SELECTOR,
};
use crate::readiness::ReadyGate;
use crate::sessions::production::pod_client::{ask, within, Failure, Pause, StoreTimings};
use crate::users::settings::{SettingsError, SettingsFiles, SettingsStore};
use crate::users::PersonHash;

/// After a refused patch (409) or a ConfigMap gone since (404) the store reads again and tries
/// again at most this many times; then the save fails.
pub const CONFLICT_RETRIES: usize = 3;

pub struct ConfigMapSettingsStore {
    api: Api<ConfigMap>,
    timings: StoreTimings,
    gate: ReadyGate,
    seen: Mutex<HashMap<PersonHash, Seen>>,
}

/// A person's ConfigMap as this store last read or wrote it.
#[derive(Clone)]
struct Seen {
    version: String,
    data: BTreeMap<String, String>,
}

fn seen_of(map: &ConfigMap) -> Seen {
    Seen {
        version: map.metadata.resource_version.clone().unwrap_or_default(),
        data: map.data.clone().unwrap_or_default(),
    }
}

fn unavailable(failure: Failure) -> SettingsError {
    SettingsError::Unavailable(failure.text)
}

impl ConfigMapSettingsStore {
    pub fn new(
        client: kube::Client,
        namespace: &str,
        timings: StoreTimings,
        gate: ReadyGate,
    ) -> ConfigMapSettingsStore {
        ConfigMapSettingsStore {
            api: Api::namespaced(client, namespace),
            timings,
            gate,
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// Lists the namespace's settings ConfigMaps (one at most) until a list succeeds, then
    /// turns the `settings` gate ready: the first read of the namespace (F2 brief, decision
    /// 9). Runs on the production parts' tasks.
    pub fn probe(&self) -> BoxFuture<'static, ()> {
        let api = self.api.clone();
        let timings = self.timings;
        let gate = self.gate.clone();
        async move { probe_until_read(api, timings, gate).await }.boxed()
    }

    fn lock_seen(&self) -> MutexGuard<'_, HashMap<PersonHash, Seen>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remember(&self, person: &PersonHash, map: &ConfigMap) -> Seen {
        let seen = seen_of(map);
        self.lock_seen().insert(person.clone(), seen.clone());
        seen
    }

    fn forget(&self, person: &PersonHash) {
        self.lock_seen().remove(person);
    }

    fn remembered(&self, person: &PersonHash) -> Option<Seen> {
        self.lock_seen().get(person).cloned()
    }

    async fn restore_files(&self, person: &PersonHash) -> Result<SettingsFiles, SettingsError> {
        let name = config_map_name(person);
        let read = within(
            self.timings.call_limit,
            "restore",
            ask("restore", self.api.get_opt(&name)),
        )
        .await
        .map_err(unavailable)?;
        self.gate.set_ready();
        let Some(map) = read else {
            self.forget(person);
            return Ok(SettingsFiles::default());
        };
        Ok(files_of(&self.remember(person, &map).data))
    }

    async fn save_files(
        &self,
        person: &PersonHash,
        files: SettingsFiles,
    ) -> Result<(), SettingsError> {
        let wanted = data_of(&files);
        within(
            self.timings.call_limit,
            "save",
            self.save_data(person, &wanted),
        )
        .await
        .map_err(unavailable)?;
        self.gate.set_ready();
        Ok(())
    }

    /// Patches from what the store last saw, or reads first, or creates; reads again after a
    /// refused write, at most [`CONFLICT_RETRIES`] times. Skips the write only when a copy read
    /// by this call says nothing changed.
    async fn save_data(&self, person: &PersonHash, wanted: &SaveData) -> Result<(), Failure> {
        let name = config_map_name(person);
        let mut retries = 0;
        loop {
            // `fresh`: read by this call. A remembered copy can be stale when an earlier save
            // was dropped after its write reached the API server.
            let (seen, fresh) = match self.remembered(person) {
                Some(seen) => (seen, false),
                None => match ask("save", self.api.get_opt(&name)).await? {
                    Some(map) => (self.remember(person, &map), true),
                    None => {
                        let map = new_config_map(person, wanted.texts.clone());
                        let params = PostParams::default();
                        match ask("save", self.api.create(&params, &map)).await {
                            Ok(created) => {
                                self.remember(person, &created);
                                return Ok(());
                            }
                            Err(failure) if failure.is(409) && retries < CONFLICT_RETRIES => {
                                retries += 1;
                                continue;
                            }
                            Err(failure) => return Err(failure),
                        }
                    }
                },
            };
            let Some(patch) = data_patch(&seen.data, wanted, &seen.version) else {
                if fresh {
                    return Ok(());
                }
                // Nothing to send by the remembered copy: read once to be sure.
                self.forget(person);
                continue;
            };
            match self.merge(&name, &patch).await {
                Ok(saved) => {
                    self.remember(person, &saved);
                    return Ok(());
                }
                Err(failure) => {
                    self.forget(person);
                    let again = failure.is(409) || failure.is(404);
                    if !again || retries >= CONFLICT_RETRIES {
                        return Err(failure);
                    }
                    retries += 1;
                }
            }
        }
    }

    async fn merge(&self, name: &str, patch: &Value) -> Result<ConfigMap, Failure> {
        let params = PatchParams::default();
        ask("save", self.api.patch(name, &params, &Patch::Merge(patch))).await
    }
}

impl SettingsStore for ConfigMapSettingsStore {
    fn restore<'a>(
        &'a self,
        person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(self.restore_files(person))
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        Box::pin(self.save_files(person, files))
    }
}

async fn probe_until_read(api: Api<ConfigMap>, timings: StoreTimings, gate: ReadyGate) {
    let params = ListParams::default().labels(USER_SELECTOR).limit(1);
    let mut pause = Pause::new(&timings);
    loop {
        match within(timings.call_limit, "probe", ask("probe", api.list(&params))).await {
            Ok(_) => {
                gate.set_ready();
                return;
            }
            Err(failure) => {
                tracing::warn!(
                    "the settings store cannot read the namespace yet: {}",
                    failure.text
                );
            }
        }
        tokio::time::sleep(pause.wait()).await;
    }
}
