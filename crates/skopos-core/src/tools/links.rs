//! Link folders (cluster tools spec §5.6): a folder holding one `kubectl` or `helm` that
//! points at a binary the person chose, so a file with another name runs under the tool's
//! name. Unix uses a symlink and Windows a hard link.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::ToolName;

/// `<data>/tools/links`
pub(crate) const LINKS: &str = "links";

/// The folder name for `target`: it changes when the file is replaced, so a Windows hard link
/// to an old copy is never reused. `None` when the file cannot be read.
pub(crate) fn link_key(tool: ToolName, target: &Path) -> Option<String> {
    let metadata = std::fs::metadata(target).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    let mut hasher = Sha256::new();
    hasher.update(tool.as_str().as_bytes());
    hasher.update([0]);
    hasher.update(target.as_os_str().as_encoded_bytes());
    hasher.update([0]);
    hasher.update(metadata.len().to_le_bytes());
    hasher.update(modified.to_le_bytes());
    Some(
        hasher.finalize()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// The binary's own folder, since the file carries the tool's name.
    ParentFolder(PathBuf),
    /// Why terminals cannot run it.
    Refused(String),
}

/// What a link that could not be made leaves (Windows: a hard link across drives).
pub(crate) fn fallback(_tool: ToolName, target: &Path, binary_name: &str) -> Fallback {
    let named = target
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(binary_name));
    match target.parent() {
        Some(parent) if named => Fallback::ParentFolder(parent.to_path_buf()),
        _ => Fallback::Refused(format!(
            "Terminals cannot run {}: it is on another drive than the app's data and is not named {binary_name}.",
            target.display()
        )),
    }
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::fs::hard_link(target, link)
}

/// The folder to put on `PATH` so `tool` runs `target`. `root` is `<data>/tools/links`.
/// Made in a staging folder and renamed into place, so callers at once agree. Blocks.
pub(crate) fn link_folder(root: &Path, tool: ToolName, target: &Path) -> Result<PathBuf, String> {
    let key =
        link_key(tool, target).ok_or_else(|| format!("{} does not exist.", target.display()))?;
    let binary = tool.binary();
    let folder = root.join(&key);
    if folder.join(&binary).exists() {
        return Ok(folder);
    }
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let staging = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(root)
        .map_err(|error| error.to_string())?;
    if let Err(error) = make_link(target, &staging.path().join(&binary)) {
        tracing::warn!("cannot link {}: {error}", target.display());
        return match fallback(tool, target, &binary) {
            Fallback::ParentFolder(parent) => Ok(parent),
            Fallback::Refused(problem) => Err(problem),
        };
    }
    let kept = staging.keep();
    match std::fs::rename(&kept, &folder) {
        Ok(()) => Ok(folder),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&kept);
            if folder.join(&binary).exists() {
                Ok(folder)
            } else {
                Err(error.to_string())
            }
        }
    }
}

/// Removes every entry of `root` but `keep`: stale link folders and staging leftovers.
pub(crate) fn remove_link_folders(root: &Path, keep: &[String]) {
    let Ok(read) = std::fs::read_dir(root) else {
        return;
    };
    for item in read.flatten() {
        if keep.iter().any(|name| item.file_name() == name.as_str()) {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(item.path()) {
            tracing::warn!("cannot remove {}: {error}", item.path().display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hard_link_that_failed_falls_back_to_a_folder_named_right() {
        let target = Path::new("D:/tools/kubectl.EXE");
        assert_eq!(
            fallback(ToolName::Kubectl, target, "kubectl.exe"),
            Fallback::ParentFolder(PathBuf::from("D:/tools"))
        );
        match fallback(
            ToolName::Kubectl,
            Path::new("D:/tools/kubectl-1.24.exe"),
            "kubectl.exe",
        ) {
            Fallback::Refused(text) => {
                assert!(text.contains("kubectl-1.24.exe"), "{text}");
                assert!(text.contains("not named kubectl.exe"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_link_folder_runs_the_target_under_the_tools_name() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("bin/kubectl-1.24");
        script(&target, "echo one");
        let root = dir.path().join("links");

        let folder = link_folder(&root, ToolName::Kubectl, &target).unwrap();

        assert_eq!(folder.parent(), Some(root.as_path()));
        assert_eq!(std::fs::read_link(folder.join("kubectl")).unwrap(), target);
        assert_eq!(
            link_folder(&root, ToolName::Kubectl, &target).unwrap(),
            folder
        );
        script(&target, "echo a longer body");
        assert_ne!(
            link_folder(&root, ToolName::Kubectl, &target).unwrap(),
            folder
        );
    }

    #[test]
    fn callers_at_once_get_the_same_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("bin/helm3");
        script(&target, "echo helm");
        let root = dir.path().join("links");
        let folders: Vec<PathBuf> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| link_folder(&root, ToolName::Helm, &target).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(
            folders.windows(2).all(|pair| pair[0] == pair[1]),
            "{folders:?}"
        );
        assert!(folders[0].join("helm").exists());
        let names: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().collect();
        assert_eq!(names.len(), 1, "staging folders were left: {names:?}");
    }

    #[test]
    fn removing_link_folders_keeps_the_listed_ones() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("links");
        for name in ["keep", "stale", ".staging-x"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        remove_link_folders(&root, &["keep".to_owned()]);
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["keep"]);
    }
}
