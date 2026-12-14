//! The registry from a folder, for a local run outside a pod: one sub-folder per cluster,
//! named as the entry, holding the entry's keys as files (`config.yaml`, `ca.crt`, `token`,
//! `renewed-token`). Read once at start.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use super::entry::{CA_KEY, CONFIG_KEY, RENEWED_TOKEN_KEY, TOKEN_KEY};
use super::EntryFiles;
use crate::secret::SecretString;

fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// A key that is not UTF-8 counts as missing; the entry's check then refuses it.
fn text(bytes: Option<Vec<u8>>) -> Option<String> {
    bytes.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Every sub-folder of `root` as an entry; plain files and names that are not UTF-8 are
/// skipped.
pub fn read_dev_folder(root: &Path) -> std::io::Result<BTreeMap<String, EntryFiles>> {
    let mut entries = BTreeMap::new();
    for item in std::fs::read_dir(root)? {
        let item = item?;
        if !item.file_type()?.is_dir() {
            continue;
        }
        let Some(name) = item.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let folder = item.path();
        entries.insert(
            name,
            EntryFiles {
                config_yaml: text(read_optional(&folder.join(CONFIG_KEY))?),
                ca_crt: read_optional(&folder.join(CA_KEY))?,
                token: text(read_optional(&folder.join(TOKEN_KEY))?).map(SecretString::new),
                renewed_token: text(read_optional(&folder.join(RENEWED_TOKEN_KEY))?)
                    .map(SecretString::new),
            },
        );
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_folder_is_an_entry_and_its_files_are_its_keys() {
        let dir = tempfile::tempdir().expect("temp dir");
        let alpha = dir.path().join("alpha");
        std::fs::create_dir_all(&alpha).expect("folder");
        std::fs::write(
            alpha.join("config.yaml"),
            "credential:\n  kind: inCluster\n",
        )
        .expect("config");
        std::fs::write(alpha.join("ca.crt"), "ca bytes").expect("ca");
        std::fs::write(alpha.join("token"), "alpha-token\n").expect("token");
        let beta = dir.path().join("beta");
        std::fs::create_dir_all(&beta).expect("folder");
        std::fs::write(beta.join("config.yaml"), "credential:\n  kind: inCluster\n")
            .expect("config");
        std::fs::write(dir.path().join("README"), "not an entry").expect("file");
        let entries = read_dev_folder(dir.path()).expect("the folder reads");
        assert_eq!(
            entries.keys().cloned().collect::<Vec<_>>(),
            ["alpha", "beta"]
        );
        let alpha = &entries["alpha"];
        assert_eq!(alpha.ca_crt.as_deref(), Some(&b"ca bytes"[..]));
        assert_eq!(
            alpha.token.as_ref().map(SecretString::expose),
            Some("alpha-token\n")
        );
        assert_eq!(alpha.renewed_token, None);
        assert_eq!(entries["beta"].token, None);
        assert!(read_dev_folder(&dir.path().join("missing")).is_err());
    }
}
