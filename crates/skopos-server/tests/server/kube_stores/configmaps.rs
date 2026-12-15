//! The ConfigMap settings store against the fake API server. Real clock: the fake answers at
//! once; the dropped save waits with `eventually` (10 s) for its create to reach the fake.

use std::collections::BTreeMap;
use std::time::Duration;

use kube::api::{Patch, PatchParams};
use serde_json::json;
use skopos_server::readiness::{Readiness, GATE_SETTINGS};
use skopos_server::sessions::production::record::KIND_LABEL;
use skopos_server::users::production::configmap::{config_map_name, USER_KIND};
use skopos_server::users::production::store::ConfigMapSettingsStore;
use skopos_server::users::settings::{SettingsFiles, SettingsStore};

use super::fixture::{
    config_map_path, eventually, files, fixture, person, test_timings, CONFIG_MAPS_PATH, NAMESPACE,
};
use super::logs::{assert_holds_none, capture};

fn texts(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items
        .iter()
        .map(|(key, text)| (key.to_string(), text.to_string()))
        .collect()
}

#[tokio::test]
async fn saved_files_come_back_from_a_new_store_as_one_labelled_config_map() {
    let fixture = fixture().await;
    let person = person();
    let saved = files(&[("catalog.json", "{\"a\":1}"), ("prefs.json", "{\"b\":2}")]);
    fixture
        .settings()
        .save(&person, saved.clone())
        .await
        .expect("save");
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        saved
    );
    let map = fixture
        .config_maps()
        .get(&config_map_name(&person))
        .await
        .expect("the ConfigMap");
    let labels = map.metadata.labels.clone().unwrap_or_default();
    assert_eq!(labels.get(KIND_LABEL).map(String::as_str), Some(USER_KIND));
    assert_eq!(
        map.data.clone().unwrap_or_default(),
        texts(&[("catalog.json", "{\"a\":1}"), ("prefs.json", "{\"b\":2}")])
    );
    assert!(map
        .metadata
        .annotations
        .clone()
        .unwrap_or_default()
        .is_empty());
    let created = fixture.fake.writes("POST", CONFIG_MAPS_PATH);
    assert_eq!(created.len(), 1);
    assert!(created[0].body["metadata"].get("annotations").is_none());
}

#[tokio::test]
async fn a_removed_file_is_a_removed_key_and_an_unchanged_one_is_not_sent() {
    let fixture = fixture().await;
    let person = person();
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "{}"), ("b.json", "[]")]))
        .await
        .expect("save");
    store
        .save(&person, files(&[("a.json", "{}")]))
        .await
        .expect("save");
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("a.json", "{}")])
    );
    let patches = fixture
        .fake
        .writes("PATCH", &config_map_path(&config_map_name(&person)));
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].body["data"], json!({ "b.json": null }));
}

#[tokio::test]
async fn an_annotation_set_from_outside_survives_a_save_and_costs_it_one_retry() {
    let fixture = fixture().await;
    let person = person();
    let name = config_map_name(&person);
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "1")]))
        .await
        .expect("save");
    let claim = json!({ "metadata": { "annotations": { "example.test/claim": "replica-2" } } });
    fixture
        .config_maps()
        .patch(&name, &PatchParams::default(), &Patch::Merge(&claim))
        .await
        .expect("the outside write");
    store
        .save(&person, files(&[("a.json", "2")]))
        .await
        .expect("save");
    let map = fixture
        .config_maps()
        .get(&name)
        .await
        .expect("the ConfigMap");
    let annotations = map.metadata.annotations.clone().unwrap_or_default();
    assert_eq!(
        annotations.get("example.test/claim").map(String::as_str),
        Some("replica-2")
    );
    assert_eq!(
        map.data.clone().unwrap_or_default(),
        texts(&[("a.json", "2")])
    );
    let patches = fixture.fake.writes("PATCH", &config_map_path(&name));
    assert_eq!(
        patches.len(),
        3,
        "the outside write, the refused patch and its retry"
    );
    for patch in &patches[1..] {
        assert!(
            patch.body["metadata"].get("annotations").is_none(),
            "a save sends no annotation"
        );
        assert!(patch.body["metadata"]["resourceVersion"]
            .as_str()
            .is_some_and(|version| !version.is_empty()));
    }
    assert_ne!(
        patches[1].body["metadata"]["resourceVersion"],
        patches[2].body["metadata"]["resourceVersion"],
        "the retry carries the version it read again"
    );
}

#[tokio::test]
async fn a_patch_with_an_older_resource_version_is_refused_and_changes_nothing() {
    let fixture = fixture().await;
    let person = person();
    let name = config_map_name(&person);
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "old")]))
        .await
        .expect("save");
    let old_version = fixture
        .config_maps()
        .get(&name)
        .await
        .expect("read")
        .metadata
        .resource_version
        .expect("a version");
    store
        .save(&person, files(&[("a.json", "new")]))
        .await
        .expect("save");
    let late = json!({
        "metadata": { "resourceVersion": old_version },
        "data": { "a.json": "old" },
    });
    let refused = fixture
        .config_maps()
        .patch(&name, &PatchParams::default(), &Patch::Merge(&late))
        .await
        .expect_err("refused");
    assert!(
        matches!(&refused, kube::Error::Api(status) if status.code == 409),
        "a conflict"
    );
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("a.json", "new")])
    );
}

#[tokio::test]
async fn a_refused_patch_is_read_again_three_times_at_most() {
    let fixture = fixture().await;
    let person = person();
    let name = config_map_name(&person);
    let path = config_map_path(&name);
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "1")]))
        .await
        .expect("save");
    fixture
        .fake
        .fail_next_writes_to("configmaps", &name, 409, 3);
    store
        .save(&person, files(&[("a.json", "2")]))
        .await
        .expect("the fourth patch passes");
    assert_eq!(fixture.fake.writes("PATCH", &path).len(), 4);
    fixture
        .fake
        .fail_next_writes_to("configmaps", &name, 409, 4);
    let refused = store
        .save(&person, files(&[("a.json", "3")]))
        .await
        .expect_err("refused")
        .to_string();
    assert_eq!(
        refused,
        "the settings store is unavailable: save failed: HTTP 409 Conflict"
    );
    assert_eq!(fixture.fake.writes("PATCH", &path).len(), 8);
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("a.json", "2")])
    );
}

#[tokio::test]
async fn a_save_dropped_before_its_answer_leaves_the_store_usable() {
    let fixture = fixture().await;
    let person = person();
    let store = fixture.settings();
    fixture
        .fake
        .delay_creates("configmaps", Duration::from_secs(30));
    let dropped = store.save(&person, files(&[("a.json", "first")]));
    tokio::select! {
        _ = dropped => panic!("the create is held for 30 s"),
        () = eventually(|| !fixture.fake.writes("POST", CONFIG_MAPS_PATH).is_empty()) => {}
    }
    fixture.fake.delay_creates("configmaps", Duration::ZERO);
    store
        .save(&person, files(&[("a.json", "second")]))
        .await
        .expect("the next save");
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("a.json", "second")])
    );
}

#[tokio::test]
async fn a_file_that_is_not_text_keeps_its_stored_copy_and_is_named_in_one_line() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let person = person();
    let store = fixture.settings();
    let good = files(&[("good.json", "{}"), ("broken.json", "{\"ok\":1}")]);
    store.save(&person, good.clone()).await.expect("save");
    let mut damaged = files(&[("good.json", "{}")]);
    damaged
        .0
        .insert("broken.json".to_string(), vec![0xff, 0xfe, b'{']);
    store.save(&person, damaged).await.expect("save");
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        good,
        "the stored copy of the damaged file is kept"
    );
    let line = "the settings file \"broken.json\" is left out of the save: it is not UTF-8 text";
    assert_eq!(logs.text().matches(line).count(), 1);
}

#[tokio::test]
async fn a_save_of_the_remembered_files_still_replaces_what_the_api_server_holds() {
    let fixture = fixture().await;
    let person = person();
    let name = config_map_name(&person);
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "1")]))
        .await
        .expect("save");
    // What a save dropped after its patch reached the API server leaves behind.
    let late = json!({ "data": { "a.json": "2" } });
    fixture
        .config_maps()
        .patch(&name, &PatchParams::default(), &Patch::Merge(&late))
        .await
        .expect("the late write");
    store
        .save(&person, files(&[("a.json", "1")]))
        .await
        .expect("save");
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("a.json", "1")])
    );
}

#[tokio::test]
async fn a_missing_config_map_restores_nothing_and_keys_that_are_no_files_are_ignored() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let person = person();
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        SettingsFiles::default()
    );
    fixture.fake.upsert(
        "configmaps",
        json!({
            "metadata": {
                "name": config_map_name(&person),
                "namespace": NAMESPACE,
                "labels": { KIND_LABEL: USER_KIND },
            },
            "data": { "ok.json": "{}", "notes.txt": "hello", ".hidden.json": "{}" },
        }),
    );
    assert_eq!(
        fixture.settings().restore(&person).await.expect("restore"),
        files(&[("ok.json", "{}")])
    );
    let line = "2 keys of a settings ConfigMap are not settings files and were ignored";
    assert_eq!(logs.text().matches(line).count(), 1);
}

#[tokio::test]
async fn a_failed_save_names_the_operation_and_the_status_and_no_content() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let person = person();
    let name = config_map_name(&person);
    let store = fixture.settings();
    store
        .save(&person, files(&[("a.json", "first-content-marker")]))
        .await
        .expect("save");
    fixture.fake.fail_writes_to("configmaps", &name, Some(503));
    let refused = store
        .save(&person, files(&[("a.json", "second-content-marker")]))
        .await
        .expect_err("refused")
        .to_string();
    assert_eq!(
        refused,
        "the settings store is unavailable: save failed: HTTP 503 ServiceUnavailable"
    );
    let everything = format!("{refused}\n{}", logs.text());
    assert_holds_none(
        &everything,
        &[
            "first-content-marker",
            "second-content-marker",
            person.as_str(),
        ],
    );
}

#[tokio::test]
async fn the_first_call_that_succeeds_makes_the_settings_gate_ready() {
    let fixture = fixture().await;
    let readiness = Readiness::new();
    let store = ConfigMapSettingsStore::new(
        fixture.client(),
        NAMESPACE,
        test_timings(),
        readiness.gate(GATE_SETTINGS),
    );
    assert_eq!(readiness.pending(), vec![GATE_SETTINGS]);
    store.restore(&person()).await.expect("restore");
    assert!(readiness.pending().is_empty());
}
