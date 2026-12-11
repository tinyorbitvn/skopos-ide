//! Every place `skopos-core` starts a process is compiled only with the `desktop` feature (web
//! spec §5.2 item 1, §9), so the web server's binary holds no such code. These tests read the
//! sources: a process start in a file outside the gated modules below, a gated module whose
//! declaration lost its `#[cfg(feature = "desktop")]`, or a `[[bin]]` without
//! `required-features = ["desktop"]` fails them. Test modules are skipped: tests may run
//! programs.

use std::path::{Path, PathBuf};

/// The text of a process start: std and tokio commands and `portable-pty`.
const STARTS: &[&str] = &[
    "Command::new",
    "CommandBuilder",
    "native_pty_system",
    "spawn_command",
    "tokio::process",
    "std::process::Command",
];

/// The modules that may start a process: the path under `src/` (a file, or a folder ending in
/// `/`), the file that declares the module, and the module's name there.
const GATED: &[(&str, &str, &str)] = &[
    ("agents/", "lib.rs", "agents"),
    ("cloud/", "lib.rs", "cloud"),
    ("helm/", "lib.rs", "helm"),
    ("tools/", "lib.rs", "tools"),
    ("process.rs", "lib.rs", "process"),
    ("shell_env.rs", "lib.rs", "shell_env"),
    ("sessions/pty.rs", "sessions/mod.rs", "pty"),
    ("cluster/exec_auth.rs", "cluster/mod.rs", "exec_auth"),
    ("tunnels/ssh.rs", "tunnels/mod.rs", "ssh"),
];

/// Files known to start a process, so a scan that finds nothing fails instead of passing.
const KNOWN: &[&str] = &[
    "process.rs",
    "shell_env.rs",
    "sessions/pty.rs",
    "cluster/exec_auth.rs",
    "tunnels/ssh.rs",
];

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` file under `dir`, relative to `src/`, with `/` between the parts.
fn rust_files(dir: &Path, out: &mut Vec<String>) {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let relative = path.strip_prefix(src()).unwrap();
            let parts: Vec<String> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push(parts.join("/"));
        }
    }
}

/// The text before the file's `#[cfg(test)]` + `mod tests` pair, or all of it.
fn without_tests(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    for (at, pair) in lines.windows(2).enumerate() {
        if pair[0].trim() == "#[cfg(test)]" && pair[1].trim_start().starts_with("mod tests") {
            return lines[..at].join("\n");
        }
    }
    text.to_owned()
}

fn is_gated(file: &str) -> bool {
    GATED.iter().any(|(path, _, _)| {
        if path.ends_with('/') {
            file.starts_with(path)
        } else {
            file == *path
        }
    })
}

/// `mod name;`, with or without a visibility in front.
fn declares(line: &str, name: &str) -> bool {
    let wanted = format!("mod {name};");
    line == wanted || (line.starts_with("pub") && line.ends_with(&format!(" {wanted}")))
}

#[test]
fn every_process_start_is_in_a_gated_module() {
    let mut files = Vec::new();
    rust_files(&src(), &mut files);
    let mut found = Vec::new();
    let mut ungated = Vec::new();
    // `src/bin/` holds the binaries, which `every_binary_needs_the_desktop_feature` covers.
    for file in files.iter().filter(|file| !file.starts_with("bin/")) {
        let text = std::fs::read_to_string(src().join(file)).unwrap();
        for (number, line) in without_tests(&text).lines().enumerate() {
            if STARTS.iter().any(|start| line.contains(start)) {
                found.push(file.clone());
                if !is_gated(file) {
                    ungated.push(format!("src/{file}:{}: {}", number + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        ungated.is_empty(),
        "process starts outside the modules the `desktop` feature gates; move the code into \
         one of them, or gate its module and add it to GATED:\n{}",
        ungated.join("\n")
    );
    for known in KNOWN {
        assert!(
            found.iter().any(|file| file == known),
            "the scan found no process start in src/{known}"
        );
    }
}

#[test]
fn every_gated_module_is_declared_under_the_desktop_feature() {
    let mut missing = Vec::new();
    for (_, declared_in, name) in GATED {
        let text = std::fs::read_to_string(src().join(declared_in)).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let Some(at) = lines.iter().position(|line| declares(line, name)) else {
            missing.push(format!("src/{declared_in} declares no module {name}"));
            continue;
        };
        let attribute = lines[..at]
            .iter()
            .rev()
            .find(|line| !line.is_empty() && !line.starts_with("//"));
        let gated = attribute.is_some_and(|line| {
            line.starts_with("#[cfg(")
                && line.contains("feature = \"desktop\"")
                && !line.contains("not(")
        });
        if !gated {
            missing.push(format!(
                "src/{declared_in}: `mod {name};` needs #[cfg(feature = \"desktop\")] on the line above"
            ));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn every_binary_needs_the_desktop_feature() {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let sections: Vec<&str> = manifest.split("[[bin]]").skip(1).collect();
    assert!(!sections.is_empty(), "Cargo.toml has no [[bin]]");
    for section in sections {
        let section = section.split("\n[").next().unwrap_or(section);
        assert!(
            section.contains("required-features = [\"desktop\"]"),
            "a [[bin]] without required-features = [\"desktop\"]:{section}"
        );
    }
}
