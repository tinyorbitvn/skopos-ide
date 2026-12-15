//! A person's settings as a ConfigMap (contracts 8.6, F2 brief decision 6):
//! `skopos-user-<PersonHash>`, labelled `skopos-ide.app/kind=user`, one `data` key per settings
//! file holding its text. `metadata.annotations` belong to package J (the owner claim): nothing
//! here writes them.

use std::collections::{BTreeMap, BTreeSet};

use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use serde_json::{json, Map, Value};

use crate::sessions::production::record::KIND_LABEL;
use crate::users::settings::{is_settings_file, SettingsFiles};
use crate::users::PersonHash;

pub const USER_PREFIX: &str = "skopos-user-";
pub const USER_KIND: &str = "user";
/// `KIND_LABEL=USER_KIND`.
pub const USER_SELECTOR: &str = "skopos-ide.app/kind=user";
/// The longest key a ConfigMap's `data` takes.
pub const MAX_KEY_LENGTH: usize = 253;

pub fn config_map_name(person: &PersonHash) -> String {
    format!("{USER_PREFIX}{}", person.as_str())
}

/// A name that is a settings file and that a ConfigMap key can hold (`is_settings_file` allows
/// only letters, digits, `-`, `_` and `.`, which a key allows too).
pub fn is_settings_key(name: &str) -> bool {
    is_settings_file(name) && name.len() <= MAX_KEY_LENGTH
}

/// What a save sends: the files' texts, and the names of the files left out because they are
/// not UTF-8 text, whose stored copy the save keeps.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SaveData {
    pub texts: BTreeMap<String, String>,
    pub kept: BTreeSet<String>,
}

/// The save of `files`. A file whose name cannot be a key, or that is not UTF-8 text, is left
/// out with one line; the line names a file only when it is a settings key, never its content.
/// A file that is not text is named in `kept`, so the patch keeps its stored copy.
pub fn data_of(files: &SettingsFiles) -> SaveData {
    let mut data = SaveData::default();
    for (name, bytes) in &files.0 {
        if !is_settings_key(name) {
            tracing::warn!(
                "a settings file whose name a ConfigMap cannot hold is left out of the save"
            );
            continue;
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => {
                data.texts.insert(name.clone(), text.to_string());
            }
            Err(_) => {
                tracing::warn!(
                    "the settings file {name:?} is left out of the save: it is not UTF-8 text"
                );
                data.kept.insert(name.clone());
            }
        }
    }
    data
}

/// The files of a ConfigMap's `data`. Keys that are not settings files are ignored, with one
/// line that counts them and names none; nothing of them reaches the disk.
pub fn files_of(data: &BTreeMap<String, String>) -> SettingsFiles {
    let mut files = BTreeMap::new();
    let mut ignored = 0_usize;
    for (key, text) in data {
        if is_settings_key(key) {
            files.insert(key.clone(), text.as_bytes().to_vec());
        } else {
            ignored += 1;
        }
    }
    if ignored > 0 {
        tracing::warn!(
            "{ignored} keys of a settings ConfigMap are not settings files and were ignored"
        );
    }
    SettingsFiles(files)
}

/// The merge patch from `current` (the `data` at `version`) to `wanted`: changed and new keys
/// set, the keys of removed settings files null, `metadata.resourceVersion` as the
/// precondition, never `metadata.annotations`. A key of `current` that is not a settings file,
/// or that `wanted.kept` names, is left as it is. `None` when nothing changes.
pub fn data_patch(
    current: &BTreeMap<String, String>,
    wanted: &SaveData,
    version: &str,
) -> Option<Value> {
    let mut data = Map::new();
    for (key, text) in &wanted.texts {
        if current.get(key) != Some(text) {
            data.insert(key.clone(), Value::String(text.clone()));
        }
    }
    for key in current.keys() {
        let removed = !wanted.texts.contains_key(key) && !wanted.kept.contains(key);
        if removed && is_settings_key(key) {
            data.insert(key.clone(), Value::Null);
        }
    }
    if data.is_empty() {
        return None;
    }
    Some(json!({
        "metadata": { "resourceVersion": version },
        "data": Value::Object(data),
    }))
}

/// The ConfigMap a first save creates: its name, its label and the data, no annotation.
pub fn new_config_map(person: &PersonHash, data: BTreeMap<String, String>) -> ConfigMap {
    ConfigMap {
        metadata: ObjectMeta {
            name: Some(config_map_name(person)),
            labels: Some(BTreeMap::from([(
                KIND_LABEL.to_string(),
                USER_KIND.to_string(),
            )])),
            ..ObjectMeta::default()
        },
        data: Some(data),
        ..ConfigMap::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> PersonHash {
        PersonHash::of("https://issuer.test", "alice")
    }

    fn texts(items: &[(&str, &str)]) -> BTreeMap<String, String> {
        items
            .iter()
            .map(|(key, text)| (key.to_string(), text.to_string()))
            .collect()
    }

    #[test]
    fn a_new_config_map_has_the_name_the_label_and_the_data_and_no_annotation() {
        let person = person();
        let map = new_config_map(&person, texts(&[("a.json", "{}")]));
        let value = serde_json::to_value(&map).expect("JSON");
        assert_eq!(
            value["metadata"],
            json!({
                "name": format!("skopos-user-{}", person.as_str()),
                "labels": { "skopos-ide.app/kind": "user" },
            })
        );
        assert_eq!(value["data"], json!({ "a.json": "{}" }));
    }

    fn save(items: &[(&str, &str)], kept: &[&str]) -> SaveData {
        SaveData {
            texts: texts(items),
            kept: kept.iter().map(|name| name.to_string()).collect(),
        }
    }

    #[test]
    fn data_leaves_out_files_that_are_not_text_or_whose_name_is_no_key() {
        let mut files = BTreeMap::new();
        files.insert("good.json".to_string(), b"{\"a\":1}".to_vec());
        files.insert("broken.json".to_string(), vec![0xff, 0xfe, b'{']);
        files.insert(format!("{}.json", "a".repeat(250)), b"{}".to_vec());
        files.insert("notes.txt".to_string(), b"text".to_vec());
        assert_eq!(
            data_of(&SettingsFiles(files)),
            save(&[("good.json", "{\"a\":1}")], &["broken.json"])
        );
    }

    #[test]
    fn files_ignore_keys_that_are_not_settings_files() {
        let data = texts(&[
            ("ok.json", "{}"),
            ("notes.txt", "x"),
            (".hidden.json", "{}"),
        ]);
        let mut expected = BTreeMap::new();
        expected.insert("ok.json".to_string(), b"{}".to_vec());
        assert_eq!(files_of(&data), SettingsFiles(expected));
    }

    #[test]
    fn the_patch_sets_changed_and_new_keys_nulls_removed_files_and_sends_the_version() {
        let current = texts(&[
            ("kept.json", "1"),
            ("changed.json", "2"),
            ("removed.json", "3"),
        ]);
        let wanted = save(
            &[
                ("kept.json", "1"),
                ("changed.json", "22"),
                ("new.json", "4"),
            ],
            &[],
        );
        assert_eq!(
            data_patch(&current, &wanted, "17"),
            Some(json!({
                "metadata": { "resourceVersion": "17" },
                "data": { "changed.json": "22", "new.json": "4", "removed.json": null },
            }))
        );
    }

    #[test]
    fn the_patch_leaves_foreign_keys_alone_and_is_none_without_a_change() {
        let current = texts(&[("a.json", "1"), ("notes.txt", "x")]);
        assert_eq!(
            data_patch(&current, &save(&[("a.json", "1")], &[]), "5"),
            None
        );
        assert_eq!(
            data_patch(&current, &save(&[], &[]), "5"),
            Some(json!({
                "metadata": { "resourceVersion": "5" },
                "data": { "a.json": null },
            }))
        );
    }

    #[test]
    fn the_patch_keeps_the_stored_copy_of_a_file_that_is_not_text() {
        let current = texts(&[("a.json", "1"), ("broken.json", "{\"ok\":1}")]);
        assert_eq!(
            data_patch(&current, &save(&[("a.json", "1")], &["broken.json"]), "5"),
            None
        );
        assert_eq!(
            data_patch(&current, &save(&[("a.json", "2")], &["broken.json"]), "5"),
            Some(json!({
                "metadata": { "resourceVersion": "5" },
                "data": { "a.json": "2" },
            }))
        );
    }
}
