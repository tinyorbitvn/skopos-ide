//! `Host` names in an ssh config file and the files it includes (host suggestions spec §6.1).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::coder::{parse_coder_pattern, CoderPattern};
use super::display_path;
use crate::tunnels::model::ssh_word_ok;

/// OpenSSH's limit on nested `Include`s.
const MAX_DEPTH: usize = 16;

/// What one ssh config file and its includes name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SshConfigHosts {
    /// Concrete `Host` names and Coder deployment patterns, in file order.
    pub entries: Vec<ConfigEntry>,
    /// `<path with ~>: <OS error>` for each file that exists but could not be read.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEntry {
    Host(String),
    Coder(CoderPattern),
}

/// Reads `config` and the files it includes; `~` and relative `Include` paths resolve against
/// `home`. Only host names leave this function (spec §6.1).
pub fn read_ssh_config(config: &Path, home: &Path) -> SshConfigHosts {
    let mut reader = Reader {
        home,
        seen: HashSet::new(),
        found: SshConfigHosts::default(),
    };
    reader.file(config, 0);
    reader.found
}

struct Reader<'a> {
    home: &'a Path,
    seen: HashSet<PathBuf>,
    found: SshConfigHosts,
}

impl Reader<'_> {
    fn file(&mut self, path: &Path, depth: usize) {
        if depth > MAX_DEPTH || path.is_dir() || !self.seen.insert(path.to_path_buf()) {
            return;
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => {
                let message = format!("{}: {error}", display_path(path, self.home));
                tracing::debug!("ssh host list: {message}");
                self.found.problems.push(message);
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        for line in text.lines() {
            let Some((keyword, args)) = split_line(line) else {
                continue;
            };
            if keyword.eq_ignore_ascii_case("host") {
                for pattern in &args {
                    self.host_pattern(pattern);
                }
            } else if keyword.eq_ignore_ascii_case("include") {
                for arg in &args {
                    for included in self.include_paths(arg) {
                        self.file(&included, depth + 1);
                    }
                }
            }
        }
    }

    fn host_pattern(&mut self, pattern: &str) {
        if let Some(coder) = parse_coder_pattern(pattern) {
            self.found.entries.push(ConfigEntry::Coder(coder));
        } else if !pattern.is_empty()
            && !has_wildcard(pattern)
            && !pattern.starts_with('!')
            && ssh_word_ok(pattern)
        {
            self.found
                .entries
                .push(ConfigEntry::Host(pattern.to_owned()));
        }
    }

    /// The files one `Include` argument names; a glob's matches in sorted order.
    fn include_paths(&self, arg: &str) -> Vec<PathBuf> {
        if arg.contains('%') || arg.contains("${") {
            return Vec::new();
        }
        let path = if arg == "~" {
            self.home.to_path_buf()
        } else if let Some(rest) = arg.strip_prefix("~/") {
            self.home.join(rest)
        } else if arg.starts_with('~') {
            // `~user/…` names another account's home.
            return Vec::new();
        } else if Path::new(arg).is_absolute() {
            PathBuf::from(arg)
        } else {
            self.home.join(".ssh").join(arg)
        };
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return vec![path];
        };
        if has_wildcard(&dir.to_string_lossy()) {
            return Vec::new();
        }
        if !has_wildcard(name) {
            return vec![path];
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut matches: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|found| glob_match(name, found))
            })
            .map(|entry| entry.path())
            .collect();
        matches.sort();
        matches
    }
}

fn has_wildcard(text: &str) -> bool {
    text.contains(['*', '?'])
}

/// The keyword and its arguments, or `None` for a blank or comment line.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    Some((keyword.to_owned(), split_args(rest)))
}

/// Whitespace-separated arguments; `"…"` keeps spaces; an unquoted word starting with `#` ends
/// the line.
fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            break;
        };
        if first == '#' {
            break;
        }
        let mut arg = String::new();
        if first == '"' {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                arg.push(c);
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                arg.push(c);
            }
        }
        args.push(arg);
    }
    args
}

/// `*` and `?` against one file name, as glob(3) reads them; a leading dot must match literally.
fn glob_match(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((star_p, star_n)) => {
                    p = star_p + 1;
                    n = star_n + 1;
                    star = Some((star_p, star_n + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn names(found: &SshConfigHosts) -> Vec<String> {
        found
            .entries
            .iter()
            .map(|entry| match entry {
                ConfigEntry::Host(host) => host.clone(),
                ConfigEntry::Coder(pattern) => format!("coder:{}", pattern.prefix),
            })
            .collect()
    }

    /// A temp home whose `~/.ssh/config` holds `text`.
    fn home_with(text: &str) -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".ssh").join("config");
        write(&config, text);
        (home, config)
    }

    #[test]
    fn host_lines_give_concrete_names_in_file_order() {
        let (home, config) = home_with(concat!(
            "# a comment\n",
            "Host bastion jump.corp\n",
            "  HostName 10.0.0.5\n",
            "  User admin\n",
            "  IdentityFile ~/.ssh/id_secret\n",
            "host=lower\n",
            "HOST   \"quoted.corp\" # trailing comment\n",
            "Host *.corp !nope db? \"two words\" -oProxyCommand=sh\n",
            "Host *\n",
            "Match host x\n",
            "Host after-match\n",
        ));
        let found = read_ssh_config(&config, home.path());
        assert_eq!(
            names(&found),
            [
                "bastion",
                "jump.corp",
                "lower",
                "quoted.corp",
                "after-match"
            ]
        );
        assert_eq!(found.problems, Vec::<String>::new());
        let all = format!("{found:?}");
        for value in ["10.0.0.5", "admin", "id_secret"] {
            assert!(!all.contains(value), "{value} left the reader: {all}");
        }
    }

    #[test]
    fn a_missing_config_gives_nothing() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".ssh").join("config");
        assert_eq!(
            read_ssh_config(&config, home.path()),
            SshConfigHosts::default()
        );
    }

    #[test]
    fn crlf_bom_and_non_utf8_bytes_are_read() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".ssh").join("config");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            &config,
            b"\xEF\xBB\xBFHost first\r\n# caf\xE9\r\nHost second\r\n",
        )
        .unwrap();
        assert_eq!(
            names(&read_ssh_config(&config, home.path())),
            ["first", "second"]
        );
    }

    #[test]
    fn includes_resolve_against_the_home_and_globs_read_in_sorted_order() {
        let (home, config) = home_with(concat!(
            "Include config.d/*.conf\n",
            "Include ~/extra/one ~/extra/missing\n",
            "Host main\n",
        ));
        let dir = home.path().join(".ssh").join("config.d");
        write(&dir.join("b.conf"), "Host from-b\n");
        write(&dir.join("a.conf"), "Host from-a\n");
        write(&dir.join("skip.txt"), "Host from-txt\n");
        write(&dir.join(".hidden.conf"), "Host from-hidden\n");
        write(&home.path().join("extra").join("one"), "Host from-one\n");
        let found = read_ssh_config(&config, home.path());
        assert_eq!(names(&found), ["from-a", "from-b", "from-one", "main"]);
        assert_eq!(found.problems, Vec::<String>::new());
    }

    #[test]
    fn an_absolute_include_is_read_in_place() {
        let (home, config) = home_with("");
        let other = tempfile::tempdir().unwrap();
        let included = other.path().join("coder.conf");
        write(&included, "Host in-place\n");
        write(
            &config,
            &format!(
                "Host before\nInclude \"{}\"\nHost after\n",
                included.display()
            ),
        );
        assert_eq!(
            names(&read_ssh_config(&config, home.path())),
            ["before", "in-place", "after"]
        );
    }

    #[test]
    fn unsupported_include_paths_are_skipped() {
        let (home, config) = home_with(concat!(
            "Include */config\n",
            "Include %d/.ssh/extra\n",
            "Include ${HOME}/.ssh/extra\n",
            "Include ~other/.ssh/extra\n",
            "Host main\n",
        ));
        let ssh = home.path().join(".ssh");
        write(&ssh.join("dir").join("config"), "Host from-glob-dir\n");
        write(&ssh.join("extra"), "Host from-extra\n");
        let found = read_ssh_config(&config, home.path());
        assert_eq!(names(&found), ["main"]);
        assert_eq!(found.problems, Vec::<String>::new());
    }

    #[test]
    fn an_include_glob_matching_a_directory_is_skipped() {
        let (home, config) = home_with("Include config.d/*\nHost main\n");
        let dir = home.path().join(".ssh").join("config.d");
        write(&dir.join("nested").join("x"), "Host nested\n");
        write(&dir.join("work"), "Host work\n");
        let found = read_ssh_config(&config, home.path());
        assert_eq!(names(&found), ["work", "main"]);
        assert_eq!(found.problems, Vec::<String>::new());
    }

    #[test]
    fn loops_read_each_file_once_and_depth_stops_at_sixteen() {
        let (home, config) = home_with("Include loop\nHost top\n");
        write(
            &home.path().join(".ssh").join("loop"),
            "Include config\nHost in-loop\n",
        );
        assert_eq!(
            names(&read_ssh_config(&config, home.path())),
            ["in-loop", "top"]
        );

        // c0 is the top file; c17 sits 17 levels below it.
        let deep = tempfile::tempdir().unwrap();
        let ssh = deep.path().join(".ssh");
        for level in 0..=17 {
            write(
                &ssh.join(format!("c{level}")),
                &format!("Host h{level}\nInclude c{}\n", level + 1),
            );
        }
        let found = names(&read_ssh_config(&ssh.join("c0"), deep.path()));
        assert_eq!(found.len(), 17);
        assert_eq!(found.first().map(String::as_str), Some("h0"));
        assert_eq!(found.last().map(String::as_str), Some("h16"));
    }

    #[test]
    fn the_coder_extensions_include_gives_one_deployment_pattern() {
        let (home, config) = home_with(concat!(
            "Host bastion\n",
            "\n",
            "# --- START CODER INCLUDE CODER-REMOTE ---\n",
            "Include \"~/.local/share/coder.coder-remote/ssh/*.conf\"\n",
            "# --- END CODER INCLUDE CODER-REMOTE ---\n",
        ));
        let ssh_dir = home
            .path()
            .join(".local")
            .join("share")
            .join("coder.coder-remote")
            .join("ssh");
        write(
            &ssh_dir.join("vscode--coder.example.com.conf"),
            concat!(
                "Host coder-vscode.coder.example.com--*\n",
                "  ConnectTimeout 0\n",
                "  ProxyCommand coder ssh --stdio %h\n",
            ),
        );
        let found = read_ssh_config(&config, home.path());
        assert_eq!(
            names(&found),
            ["bastion", "coder:coder-vscode.coder.example.com--"]
        );
        assert!(!format!("{found:?}").contains("--stdio"));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_include_is_a_problem_and_reading_goes_on() {
        use std::os::unix::fs::PermissionsExt;

        let (home, config) = home_with("Include config.d/*\nHost main\n");
        let dir = home.path().join(".ssh").join("config.d");
        write(&dir.join("a"), "Host from-a\n");
        let locked = dir.join("work");
        write(&locked, "Host secret-name\n");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&locked).is_ok() {
            return; // Root reads every file; nothing to check.
        }
        let found = read_ssh_config(&config, home.path());
        assert_eq!(names(&found), ["from-a", "main"]);
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        let prefix = format!(
            "{}: ",
            Path::new("~")
                .join(".ssh")
                .join("config.d")
                .join("work")
                .display()
        );
        assert!(
            found.problems[0].starts_with(&prefix),
            "{:?}",
            found.problems
        );
        assert!(!found.problems[0].contains("secret-name"));
    }
    #[test]
    fn the_glob_matcher_reads_star_and_question_mark() {
        for (pattern, name) in [
            ("*.conf", "a.conf"),
            ("c?", "c1"),
            ("*", "x"),
            ("a*b*c", "aXbYc"),
            (".*", ".x"),
        ] {
            assert!(glob_match(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [
            ("*.conf", "a.txt"),
            ("c?", "c12"),
            ("*", ".hidden"),
            ("a*b", "ac"),
        ] {
            assert!(!glob_match(pattern, name), "{pattern} {name}");
        }
    }
}
