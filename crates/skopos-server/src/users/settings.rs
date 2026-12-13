//! A person's saved settings (spec 5.8). The store's copy is written into the person's config
//! folder before their core starts and read back after it shut down. Package F2 adds the store
//! in the pod's namespace, the timed save and the size limit.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;

use super::PersonHash;

/// File name to content: the `*.json` files core keeps in the config folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsFiles(pub BTreeMap<String, Vec<u8>>);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("the settings store is unavailable: {0}")]
    Unavailable(String),
}

/// Where each person's settings are kept between cores.
pub trait SettingsStore: Send + Sync + 'static {
    /// The saved files; none for a person never saved.
    fn restore<'a>(
        &'a self,
        person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>>;

    /// Replaces the person's saved files.
    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>>;
}

#[derive(Default)]
pub struct MemorySettingsStore {
    saved: Mutex<HashMap<PersonHash, SettingsFiles>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemorySettingsStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, person: &PersonHash) -> Option<SettingsFiles> {
        lock(&self.saved).get(person).cloned()
    }

    pub fn insert(&self, person: &PersonHash, files: SettingsFiles) {
        lock(&self.saved).insert(person.clone(), files);
    }
}

impl SettingsStore for MemorySettingsStore {
    fn restore<'a>(
        &'a self,
        person: &'a PersonHash,
    ) -> BoxFuture<'a, Result<SettingsFiles, SettingsError>> {
        Box::pin(async move { Ok(self.get(person).unwrap_or_default()) })
    }

    fn save<'a>(
        &'a self,
        person: &'a PersonHash,
        files: SettingsFiles,
    ) -> BoxFuture<'a, Result<(), SettingsError>> {
        Box::pin(async move {
            self.insert(person, files);
            Ok(())
        })
    }
}

/// A file core keeps settings in: a plain `*.json` name directly in the config folder. Temp
/// files (`.tmp…`) and set-aside files (`*.json.corrupt-…`) are not.
pub fn is_settings_file(name: &str) -> bool {
    name.len() > ".json".len()
        && name.ends_with(".json")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The settings files of `dir`; none when it does not exist.
pub fn read_files(dir: &Path) -> std::io::Result<SettingsFiles> {
    let items = match std::fs::read_dir(dir) {
        Ok(items) => items,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(SettingsFiles::default()),
        Err(error) => return Err(error),
    };
    let mut files = BTreeMap::new();
    for item in items {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_settings_file(&name) && item.file_type()?.is_file() {
            files.insert(name, std::fs::read(item.path())?);
        }
    }
    Ok(SettingsFiles(files))
}

/// Makes `dir` hold exactly `files` as its settings files; any other file stays.
pub fn write_files(dir: &Path, files: &SettingsFiles) -> std::io::Result<()> {
    if files.0.keys().any(|name| !is_settings_file(name)) {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "a settings file name is not a plain JSON file name",
        ));
    }
    std::fs::create_dir_all(dir)?;
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_settings_file(&name) && !files.0.contains_key(&name) && item.file_type()?.is_file() {
            std::fs::remove_file(item.path())?;
        }
    }
    for (name, bytes) in &files.0 {
        std::fs::write(dir.join(name), bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(entries: &[(&str, &str)]) -> SettingsFiles {
        SettingsFiles(
            entries
                .iter()
                .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()))
                .collect(),
        )
    }

    #[test]
    fn settings_files_are_plain_json_names() {
        assert!(is_settings_file("prefs.json"));
        assert!(is_settings_file("ui-state.json"));
        assert!(!is_settings_file(".json"));
        assert!(!is_settings_file(".tmpA1b2"));
        assert!(!is_settings_file("prefs.json.corrupt-1796979600"));
        assert!(!is_settings_file("../prefs.json"));
        assert!(!is_settings_file("sub/prefs.json"));
    }

    #[test]
    fn the_settings_files_round_trip_through_a_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = dir.path().join("config");
        assert_eq!(
            read_files(&config).expect("a missing folder"),
            SettingsFiles::default()
        );
        let two = files(&[("prefs.json", "{\"v\":1}"), ("windows.json", "{}")]);
        write_files(&config, &two).expect("written");
        std::fs::write(config.join(".tmpA1b2"), "x").expect("temp file");
        std::fs::write(config.join("notes.txt"), "x").expect("other file");
        std::fs::create_dir_all(config.join("sub.json")).expect("a folder");
        assert_eq!(read_files(&config).expect("read"), two);
        let one = files(&[("prefs.json", "{\"v\":2}")]);
        write_files(&config, &one).expect("written");
        assert_eq!(read_files(&config).expect("read"), one);
        assert!(!config.join("windows.json").exists());
        assert!(config.join("notes.txt").exists());
        let escaping = files(&[("../escape.json", "{}")]);
        assert!(write_files(&config, &escaping).is_err());
        assert!(!dir.path().join("escape.json").exists());
    }

    #[tokio::test]
    async fn the_memory_store_keeps_what_was_saved() {
        let store = MemorySettingsStore::new();
        let alice = PersonHash::of("https://idp.example", "alice");
        assert_eq!(store.restore(&alice).await, Ok(SettingsFiles::default()));
        let saved = files(&[("prefs.json", "{}")]);
        store.save(&alice, saved.clone()).await.expect("saved");
        assert_eq!(store.restore(&alice).await, Ok(saved.clone()));
        assert_eq!(store.get(&alice), Some(saved));
        let bob = PersonHash::of("https://idp.example", "bob");
        assert_eq!(store.get(&bob), None);
    }
}
