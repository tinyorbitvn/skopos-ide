//! The SSH hosts in VS Code's recently opened list (host suggestions spec §6.2).

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde_json::Value;

use super::authority::{decode_ssh_remote, SshTarget};

pub const MIB: u64 = 1024 * 1024;
const RECENT_KEY: &str = "history.recentlyOpenedPathsList";
/// Entries read from one list; VS Code keeps the most recent first.
const MAX_ENTRIES: usize = 500;

/// One VS Code edition's folder names (spec §6.2's table; gate G2 checks them).
struct Product {
    edition: Option<&'static str>,
    /// `nameShort`: the user data dir under the OS config dir.
    name_short: &'static str,
    /// `sharedDataFolderName`: the shared data dir under the home dir.
    shared_data_folder: &'static str,
}

const STABLE: Product = Product {
    edition: None,
    name_short: "Code",
    shared_data_folder: ".vscode-shared",
};
const INSIDERS: Product = Product {
    edition: Some("Insiders"),
    name_short: "Code - Insiders",
    shared_data_folder: ".vscode-insiders-shared",
};

/// One edition's candidate `state.vscdb` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VscodeInstall {
    /// `None` for stable, `Some("Insiders")`.
    pub edition: Option<String>,
    /// The shared storage first, then the default profile's global storage (spec §6.2).
    pub files: Vec<PathBuf>,
}

/// Stable then Insiders, under `home` and the OS config dir `config`.
pub fn vscode_installs(home: &Path, config: &Path) -> Vec<VscodeInstall> {
    [STABLE, INSIDERS]
        .iter()
        .map(|product| VscodeInstall {
            edition: product.edition.map(str::to_owned),
            files: vec![
                home.join(product.shared_data_folder)
                    .join("sharedStorage")
                    .join("state.vscdb"),
                config
                    .join(product.name_short)
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            ],
        })
        .collect()
}

#[derive(Debug)]
enum ReadError {
    /// The file vanished between the size check and the copy.
    Gone,
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
    Format,
}

impl ReadError {
    /// SQLite saw a damaged file, which a copy taken while VS Code writes can be.
    fn is_corrupt(&self) -> bool {
        matches!(
            self,
            ReadError::Sqlite(rusqlite::Error::SqliteFailure(error, _))
                if matches!(error.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
    }

    fn text(&self) -> String {
        match self {
            ReadError::Gone => "the file vanished while it was read".to_owned(),
            ReadError::Io(error) => error.to_string(),
            ReadError::Sqlite(error) => error.to_string(),
            ReadError::Format => "the recent list has an unknown format".to_owned(),
        }
    }
}

/// The SSH targets in one `state.vscdb`, most recent first. `None` when the file does not exist
/// or vanished before it was copied; `Some(Err(text))` when it could not be read.
pub fn read_recent(db: &Path, max_bytes: u64) -> Option<Result<Vec<SshTarget>, String>> {
    let size = match std::fs::metadata(db) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return None,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => return Some(Err(error.to_string())),
    };
    if size == 0 {
        return Some(Ok(Vec::new()));
    }
    if size > max_bytes {
        return Some(Err(format!(
            "the file is larger than {} MiB",
            max_bytes / MIB
        )));
    }
    let mut result = read_copy(db);
    if result.as_ref().is_err_and(ReadError::is_corrupt) {
        result = read_copy(db);
    }
    match result {
        Ok(targets) => Some(Ok(targets)),
        Err(ReadError::Gone) => None,
        Err(error) => Some(Err(error.text())),
    }
}

/// Reads a private copy of `db`; the temp dir and the copy are removed on return (spec §6.2).
fn read_copy(db: &Path) -> Result<Vec<SshTarget>, ReadError> {
    let dir = tempfile::TempDir::new().map_err(ReadError::Io)?;
    let copy = copy_database(db, dir.path())?;
    match read_value(&copy).map_err(ReadError::Sqlite)? {
        None => Ok(Vec::new()),
        Some(bytes) => parse_recent(&bytes).ok_or(ReadError::Format),
    }
}

/// Copies `db` into `dir` as `state.vscdb`, with its `-wal` and `-journal` beside it under the
/// same names. VS Code's files are only read, never opened by SQLite (spec D5, §8).
fn copy_database(db: &Path, dir: &Path) -> Result<PathBuf, ReadError> {
    let copy = dir.join("state.vscdb");
    match std::fs::copy(db, &copy) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ReadError::Gone),
        Err(error) => return Err(ReadError::Io(error)),
    }
    for suffix in ["-wal", "-journal"] {
        match std::fs::copy(with_suffix(db, suffix), with_suffix(&copy, suffix)) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(ReadError::Io(error)),
        }
    }
    Ok(copy)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

/// The recent list's JSON bytes (BLOB or TEXT), or `None` when the key is absent. The copy is
/// opened read-write without create, so SQLite can roll back a journal it caught mid-write (D5).
fn read_value(copy: &Path) -> Result<Option<Vec<u8>>, rusqlite::Error> {
    let connection = Connection::open_with_flags(
        copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let value = connection
        .query_row(
            "SELECT value FROM ItemTable WHERE key = ?1",
            [RECENT_KEY],
            |row| {
                Ok(match row.get_ref(0)? {
                    ValueRef::Blob(bytes) | ValueRef::Text(bytes) => Some(bytes.to_vec()),
                    _ => None,
                })
            },
        )
        .optional()?
        .flatten();
    Ok(value)
}

/// The SSH targets of the list's first 500 entries; `None` when it is not `{"entries": [...]}`.
fn parse_recent(bytes: &[u8]) -> Option<Vec<SshTarget>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let entries = value.get("entries")?.as_array()?;
    Some(
        entries
            .iter()
            .take(MAX_ENTRIES)
            .filter_map(ssh_entry)
            .collect(),
    )
}

/// One entry's SSH target: its `remoteAuthority`, else its URI's authority. Nothing else of the
/// entry is kept (spec §6.2, §8).
fn ssh_entry(entry: &Value) -> Option<SshTarget> {
    let authority = match entry.get("remoteAuthority").and_then(Value::as_str) {
        Some(authority) => authority.to_owned(),
        None => uri_authority(entry)?,
    };
    decode_ssh_remote(authority.strip_prefix("ssh-remote+")?)
}

/// The percent-decoded authority of the entry's `vscode-remote://` URI: `folderUri`, else
/// `workspace.configPath`, else `fileUri`.
fn uri_authority(entry: &Value) -> Option<String> {
    let uri = entry
        .get("folderUri")
        .or_else(|| {
            entry
                .get("workspace")
                .and_then(|workspace| workspace.get("configPath"))
        })
        .or_else(|| entry.get("fileUri"))
        .and_then(Value::as_str)?;
    let rest = uri.strip_prefix("vscode-remote://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    percent_decode(rest.get(..end)?)
}

/// `%XX` escapes to bytes, read as UTF-8; `None` for a bad escape or bad UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let (pair, after) = (tail.get(..2)?, tail.get(2..)?);
            let high = char::from(*pair.first()?).to_digit(16)?;
            let low = char::from(*pair.get(1)?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
            rest = after;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use rusqlite::params;
    use rusqlite::types::Value as Sql;

    use super::*;

    /// A `state.vscdb` like VS Code's, holding `value` under the recent list's key.
    fn database(path: &Path, value: Option<Sql>) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            )
            .unwrap();
        if let Some(value) = value {
            connection
                .execute(
                    "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                    params![RECENT_KEY, value],
                )
                .unwrap();
        }
    }

    fn text(json: &str) -> Option<Sql> {
        Some(Sql::Text(json.into()))
    }

    fn target(host: &str, user: Option<&str>, port: Option<u16>) -> SshTarget {
        SshTarget {
            host: host.into(),
            user: user.map(Into::into),
            port,
        }
    }

    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    const CAP: u64 = 256 * MIB;

    #[test]
    fn install_paths_follow_the_product_names() {
        let home = Path::new("/home/me");
        let config = home.join(".config");
        let at = |base: &Path, parts: &[&str]| {
            parts
                .iter()
                .fold(base.to_path_buf(), |path, part| path.join(part))
        };
        assert_eq!(
            vscode_installs(home, &config),
            vec![
                VscodeInstall {
                    edition: None,
                    files: vec![
                        at(home, &[".vscode-shared", "sharedStorage", "state.vscdb"]),
                        at(&config, &["Code", "User", "globalStorage", "state.vscdb"]),
                    ],
                },
                VscodeInstall {
                    edition: Some("Insiders".into()),
                    files: vec![
                        at(
                            home,
                            &[".vscode-insiders-shared", "sharedStorage", "state.vscdb"]
                        ),
                        at(
                            &config,
                            &["Code - Insiders", "User", "globalStorage", "state.vscdb"]
                        ),
                    ],
                },
            ]
        );
    }

    #[test]
    fn only_ssh_entries_are_kept_in_order_and_remote_authority_wins() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        let lab = hex(r#"{"hostName":"lab","port":2200}"#);
        let json = serde_json::json!({ "entries": [
            { "folderUri": "file:///home/me/project", "label": "secret-label" },
            { "folderUri": "vscode-remote://ssh-remote%2Bbastion.corp/home/me" },
            { "workspace": { "id": "1", "configPath":
                "vscode-remote://ssh-remote%2Bme@build.corp:2222/home/me/w.code-workspace" } },
            { "folderUri": "vscode-remote://ssh-remote%2Bmixedcase.corp/x",
              "remoteAuthority": "ssh-remote+MixedCase.corp" },
            { "folderUri": "vscode-remote://dev-container%2B7b7d/workspaces/x" },
            { "fileUri": format!("vscode-remote://ssh-remote%2B{lab}/etc/hosts") },
            { "folderUri":
                "vscode-remote://ssh-remote%2Bcoder-vscode.coder.example.com--alice--dev/home/coder" }
        ]});
        database(&db, text(&json.to_string()));
        let read = read_recent(&db, CAP).unwrap().unwrap();
        assert_eq!(
            read,
            vec![
                target("bastion.corp", None, None),
                target("build.corp", Some("me"), Some(2222)),
                target("MixedCase.corp", None, None),
                target("lab", None, Some(2200)),
                target("coder-vscode.coder.example.com--alice--dev", None, None),
            ]
        );
        assert!(!format!("{read:?}").contains("secret-label"));
    }

    #[test]
    fn the_value_may_be_a_blob_or_text_and_may_be_missing() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{"entries":[{"folderUri":"vscode-remote://ssh-remote%2Bbastion/x"}]}"#;
        let blob = dir.path().join("blob").join("state.vscdb");
        database(&blob, Some(Sql::Blob(json.as_bytes().to_vec())));
        assert_eq!(
            read_recent(&blob, CAP),
            Some(Ok(vec![target("bastion", None, None)]))
        );
        let as_text = dir.path().join("text").join("state.vscdb");
        database(&as_text, text(json));
        assert_eq!(
            read_recent(&as_text, CAP),
            Some(Ok(vec![target("bastion", None, None)]))
        );
        let no_row = dir.path().join("none").join("state.vscdb");
        database(&no_row, None);
        assert_eq!(read_recent(&no_row, CAP), Some(Ok(Vec::new())));
        assert_eq!(read_recent(&dir.path().join("absent.vscdb"), CAP), None);
    }

    #[test]
    fn malformed_entries_are_skipped() {
        let mut entries = vec![
            serde_json::json!({ "folderUri": "vscode-remote://ssh-remote%2/x" }),
            serde_json::json!({ "folderUri": "vscode-remote://ssh-remote%ZZbastion/x" }),
            serde_json::json!({ "folderUri": "vscode-remote://ssh-remote%2B/x" }),
            serde_json::json!({ "folderUri": "vscode-remote://ssh-remote%2B-oProxyCommand=sh/x" }),
            serde_json::json!({ "remoteAuthority": 5, "folderUri": "file:///x" }),
            serde_json::json!({ "folderUri": 7 }),
            serde_json::json!("not an object"),
            serde_json::json!({ "folderUri": "vscode-remote://ssh-remote%2Bkept/x" }),
        ];
        for n in 0..600 {
            entries.push(serde_json::json!({
                "folderUri": format!("vscode-remote://ssh-remote%2Bhost{n}/x")
            }));
        }
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        database(
            &db,
            text(&serde_json::json!({ "entries": entries }).to_string()),
        );
        let read = read_recent(&db, CAP).unwrap().unwrap();
        assert_eq!(read.first(), Some(&target("kept", None, None)));
        // 500 entries are read: the eight above, then host0 to host491.
        assert_eq!(read.len(), 1 + 492);
        assert_eq!(read.last(), Some(&target("host491", None, None)));
    }

    #[test]
    fn a_list_in_an_unknown_format_is_a_problem() {
        for value in ["not json", r#"{"entries":"no"}"#, "[1,2]"] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("state.vscdb");
            database(&db, text(value));
            assert_eq!(
                read_recent(&db, CAP),
                Some(Err("the recent list has an unknown format".to_owned())),
                "{value}"
            );
        }
    }

    #[test]
    fn a_file_that_is_not_sqlite_is_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        std::fs::write(
            &db,
            b"plain text, long enough to fill the first page header of a database",
        )
        .unwrap();
        assert_eq!(
            read_recent(&db, CAP),
            Some(Err("file is not a database".to_owned()))
        );
    }

    #[test]
    fn a_database_without_item_table_is_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE Other (a)")
            .unwrap();
        assert_eq!(
            read_recent(&db, CAP),
            Some(Err("no such table: ItemTable".to_owned()))
        );
    }

    #[test]
    fn an_empty_or_vanished_database_gives_no_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        std::fs::write(&db, b"").unwrap();
        assert_eq!(read_recent(&db, CAP), Some(Ok(Vec::new())));
        let into = tempfile::tempdir().unwrap();
        assert!(matches!(
            copy_database(&dir.path().join("gone.vscdb"), into.path()),
            Err(ReadError::Gone)
        ));
    }

    #[test]
    fn a_file_over_the_cap_is_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        database(&db, Some(Sql::Blob(vec![0; 2 * 1024 * 1024])));
        assert_eq!(
            read_recent(&db, MIB),
            Some(Err("the file is larger than 1 MiB".to_owned()))
        );
    }

    #[test]
    fn a_wal_file_beside_the_database_is_read_from_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        let writer = Connection::open(&db).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
                 CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
            )
            .unwrap();
        writer
            .execute(
                "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                params![
                    RECENT_KEY,
                    r#"{"entries":[{"folderUri":"vscode-remote://ssh-remote%2Bbastion/x"}]}"#
                ],
            )
            .unwrap();
        // The writer stays open, as VS Code does, so the row is only in state.vscdb-wal.
        assert!(with_suffix(&db, "-wal").exists());
        assert_eq!(
            read_recent(&db, CAP),
            Some(Ok(vec![target("bastion", None, None)]))
        );
        drop(writer);
    }

    #[test]
    fn the_journal_and_wal_are_copied_beside_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        std::fs::write(&db, b"db").unwrap();
        std::fs::write(with_suffix(&db, "-journal"), b"journal").unwrap();
        std::fs::write(with_suffix(&db, "-wal"), b"wal").unwrap();
        let into = tempfile::tempdir().unwrap();
        let copy = copy_database(&db, into.path()).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"db");
        assert_eq!(
            std::fs::read(with_suffix(&copy, "-journal")).unwrap(),
            b"journal"
        );
        assert_eq!(std::fs::read(with_suffix(&copy, "-wal")).unwrap(), b"wal");
    }

    #[test]
    fn the_source_files_are_left_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.vscdb");
        database(&db, text(r#"{"entries":[]}"#));
        let journal = with_suffix(&db, "-journal");
        std::fs::write(&journal, b"").unwrap();
        let state = |path: &Path| {
            (
                std::fs::read(path).unwrap(),
                std::fs::metadata(path).unwrap().modified().unwrap(),
            )
        };
        let (db_before, journal_before) = (state(&db), state(&journal));
        assert_eq!(read_recent(&db, CAP), Some(Ok(Vec::new())));
        assert_eq!(state(&db), db_before);
        assert_eq!(state(&journal), journal_before);
        assert!(!with_suffix(&db, "-wal").exists());
        assert!(!with_suffix(&db, "-shm").exists());
    }
}
