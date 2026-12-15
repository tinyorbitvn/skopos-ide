//! A person's saved settings (spec 5.8). The store's copy is written into the person's config
//! folder before their core starts and read back after it shut down; while it runs, the timed
//! save saves the files five quiet seconds after they changed. Over 256 KiB nothing is saved.
//! Package F2 adds the store in the pod's namespace.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, TimeDelta, Utc};
use futures::future::BoxFuture;

use super::PersonHash;

/// The most a person's settings files may hold together; over it they are not saved.
pub const SETTINGS_MAX_BYTES: usize = 256 * 1024;
/// What the person's tabs are told, as `store://warning`, when the timed save finds their
/// settings over [`SETTINGS_MAX_BYTES`] (contracts 8.5).
pub const SETTINGS_TOO_LARGE_MESSAGE: &str = "Settings are larger than 256 KiB and were not saved";
/// The `file` of that warning.
pub const SETTINGS_WARNING_FILE: &str = "settings";
/// Seconds the timed save waits after a save that failed or ran out of time.
pub const SETTINGS_RETRY_SECONDS: i64 = 30;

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

impl SettingsFiles {
    /// The sum of the files' content lengths.
    pub fn total_len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }
}

/// Name, length and modified time of each settings file of a folder, sorted by name. Two
/// fingerprints differ when a file was added, removed or written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fingerprint(Vec<(String, u64, Option<SystemTime>)>);

impl Fingerprint {
    /// The sum of the files' lengths.
    pub fn total_len(&self) -> u64 {
        self.0.iter().map(|(_, len, _)| len).sum()
    }
}

/// The fingerprint of the settings files of `dir`; empty when it does not exist. Reads no
/// content; run it off the Tokio workers.
pub fn fingerprint(dir: &Path) -> std::io::Result<Fingerprint> {
    let items = match std::fs::read_dir(dir) {
        Ok(items) => items,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Fingerprint::default()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for item in items {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_settings_file(&name) {
            continue;
        }
        let metadata = match item.metadata() {
            Ok(metadata) => metadata,
            // Removed since the folder was listed.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if metadata.is_file() {
            files.push((name, metadata.len(), metadata.modified().ok()));
        }
    }
    files.sort();
    Ok(Fingerprint(files))
}

/// What the timed save knows of one running core's settings files.
pub(crate) struct TimedSave {
    /// The files as last saved, or as restored when the core started.
    saved: Fingerprint,
    /// Files that differ from `saved`, and since when (server clock) they have looked so.
    changed: Option<(Fingerprint, DateTime<Utc>)>,
    /// The files over the cap the person was last warned about.
    warned: Option<Fingerprint>,
    /// No save is tried before this, after one that failed.
    retry_at: Option<DateTime<Utc>>,
}

impl TimedSave {
    pub(crate) fn new(saved: Fingerprint) -> TimedSave {
        TimedSave {
            saved,
            changed: None,
            warned: None,
            retry_at: None,
        }
    }

    /// Whether the files `seen` at `now` are to be saved: they differ from the last save, have
    /// looked like this for `quiet` or longer, and no failed save waits for its retry.
    pub(crate) fn is_due(
        &mut self,
        seen: &Fingerprint,
        now: DateTime<Utc>,
        quiet: Duration,
    ) -> bool {
        if *seen == self.saved {
            self.changed = None;
            return false;
        }
        let since = match &self.changed {
            Some((last, since)) if last == seen => *since,
            _ => {
                self.changed = Some((seen.clone(), now));
                return false;
            }
        };
        let quiet_for = now
            .signed_duration_since(since)
            .to_std()
            .is_ok_and(|elapsed| elapsed >= quiet);
        quiet_for && self.retry_at.is_none_or(|at| now >= at)
    }

    /// `seen` was saved.
    pub(crate) fn saved(&mut self, seen: Fingerprint) {
        self.saved = seen;
        self.changed = None;
        self.warned = None;
        self.retry_at = None;
    }

    /// A save failed at `now`: the next one is tried [`SETTINGS_RETRY_SECONDS`] later.
    pub(crate) fn failed(&mut self, now: DateTime<Utc>) {
        self.retry_at = now.checked_add_signed(TimeDelta::seconds(SETTINGS_RETRY_SECONDS));
    }

    /// Whether to warn that `seen` is over the cap: once per fingerprint.
    pub(crate) fn warn_once(&mut self, seen: &Fingerprint) -> bool {
        if self.warned.as_ref() == Some(seen) {
            return false;
        }
        self.warned = Some(seen.clone());
        true
    }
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

    fn seen(name: &str, len: u64) -> Fingerprint {
        Fingerprint(vec![(name.to_string(), len, None)])
    }

    #[test]
    fn the_timed_save_waits_for_quiet_files_and_after_a_failure() {
        let at = |seconds: i64| DateTime::from_timestamp(seconds, 0).expect("a time");
        let quiet = Duration::from_secs(5);
        let mut save = TimedSave::new(Fingerprint::default());
        assert!(
            !save.is_due(&Fingerprint::default(), at(0), quiet),
            "no change"
        );
        let one = seen("prefs.json", 1);
        assert!(!save.is_due(&one, at(0), quiet), "first seen");
        assert!(!save.is_due(&one, at(4), quiet));
        assert!(save.is_due(&one, at(5), quiet));
        save.failed(at(5));
        assert!(!save.is_due(&one, at(34), quiet), "a failure waits 30 s");
        assert!(save.is_due(&one, at(35), quiet));
        save.saved(one.clone());
        assert!(!save.is_due(&one, at(100), quiet), "saved");
        let two = seen("prefs.json", 2);
        assert!(save.warn_once(&two));
        assert!(!save.warn_once(&two), "once per fingerprint");
        assert!(save.warn_once(&seen("prefs.json", 3)));
    }

    #[test]
    fn a_fingerprint_names_each_settings_file_and_its_length() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = dir.path().join("config");
        assert_eq!(
            fingerprint(&config).expect("a missing folder"),
            Fingerprint::default()
        );
        write_files(
            &config,
            &files(&[("prefs.json", "{}"), ("ui-state.json", "[1]")]),
        )
        .expect("written");
        std::fs::write(config.join(".tmpA1b2"), "x").expect("temp file");
        let print = fingerprint(&config).expect("read");
        assert_eq!(print.total_len(), 5);
        let names: Vec<&str> = print.0.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["prefs.json", "ui-state.json"]);
        assert_eq!(
            files(&[("prefs.json", "{}"), ("ui-state.json", "[1]")]).total_len(),
            5
        );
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
