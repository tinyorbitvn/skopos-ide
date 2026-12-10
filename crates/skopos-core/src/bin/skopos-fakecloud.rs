//! A scripted stand-in for the cloud CLIs (`aws`, `az`, `gcloud`, `kubelogin`,
//! `gke-gcloud-auth-plugin`) in tests. It plays the CLI its file is named after, so tests link or
//! copy it under those names. It reads `fakecloud.json` and appends to `fakecloud.log` in its own
//! folder. The `gkePlugin` rule plays `gke-gcloud-auth-plugin`: it runs the fake `gcloud` beside
//! it through `PATH`, as the real plugin does.
//! Never shipped.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

#[derive(Deserialize)]
struct Script {
    rules: Vec<Rule>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Rule {
    tool: String,
    args: Vec<String>,
    if_file: Option<String>,
    unless_file: Option<String>,
    stdout: String,
    stderr: String,
    exit: i32,
    sleep_ms: u64,
    write_files: Vec<WriteFile>,
    kubeconfig: Option<String>,
    builtin: Option<String>,
}

#[derive(Deserialize)]
struct WriteFile {
    path: String,
    content: String,
}

const LOGGED_ENV: [&str; 9] = [
    "AWS_PROFILE",
    "AWS_CONFIG_FILE",
    "AZURE_CONFIG_DIR",
    "AZURE_CORE_LOGIN_EXPERIENCE_V2",
    "CLOUDSDK_ACTIVE_CONFIG_NAME",
    "CLOUDSDK_CONFIG",
    "CLOUDSDK_CORE_DISABLE_PROMPTS",
    "GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION",
    "KUBECONFIG",
];

fn main() {
    let mut argv = std::env::args();
    let me = argv.next().unwrap_or_default();
    let args: Vec<String> = argv.collect();
    let folder = own_folder(&me);
    let tool = Path::new(&me)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    log(&folder, &tool, &args);

    let text = std::fs::read_to_string(folder.join("fakecloud.json")).unwrap_or_else(|e| {
        fail(
            2,
            &format!("skopos-fakecloud: cannot read fakecloud.json: {e}"),
        )
    });
    let script: Script = serde_json::from_str(&text)
        .unwrap_or_else(|e| fail(2, &format!("skopos-fakecloud: bad fakecloud.json: {e}")));
    let Some(rule) = script.rules.iter().find(|rule| matches(rule, &tool, &args)) else {
        fail(
            99,
            &format!("skopos-fakecloud: no rule for {tool} {}", args.join(" ")),
        )
    };

    if rule.sleep_ms > 0 {
        std::thread::sleep(Duration::from_millis(rule.sleep_ms));
    }
    for file in &rule.write_files {
        write(
            &expand(&fill(&file.path, &me, &args)),
            &fill(&file.content, &me, &args),
        );
    }
    if let Some(template) = &rule.kubeconfig {
        let target = arg_after(&args, "--kubeconfig")
            .or_else(|| arg_after(&args, "--file"))
            .map(str::to_owned)
            .or_else(|| std::env::var("KUBECONFIG").ok())
            .unwrap_or_else(|| fail(2, "skopos-fakecloud: no kubeconfig path"));
        write(Path::new(&target), &fill(template, &me, &args));
    }
    if rule.builtin.as_deref() == Some("awsConfigureSet") {
        aws_configure_set(&args);
    }
    if rule.builtin.as_deref() == Some("gkePlugin") {
        gke_plugin(&folder, &args);
    }
    print!("{}", fill(&rule.stdout, &me, &args));
    eprint!("{}", fill(&rule.stderr, &me, &args));
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(rule.exit);
}

fn fail(code: i32, message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(code)
}

/// The folder the fake was started from, which holds its script and log. A bare name (a fake
/// that the fake plugin ran through `PATH`) is looked up on `PATH`, because `current_exe`
/// resolves a test's link to the build folder.
fn own_folder(me: &str) -> PathBuf {
    let path = Path::new(me);
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        return parent.to_path_buf();
    }
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(me))
            .find(|candidate| candidate.is_file())
    });
    on_path
        .and_then(|found| found.parent().map(Path::to_path_buf))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_default()
}

/// Plays `gke-gcloud-auth-plugin` (plan deviation 49): `gcloud config config-helper` by bare
/// name through a `PATH` that holds only this folder, so a test never reaches a real gcloud,
/// in this process's environment, as the real plugin runs it.
fn gke_plugin(folder: &Path, args: &[String]) -> ! {
    let mut gcloud_args: Vec<String> = vec![
        "config".into(),
        "config-helper".into(),
        "--format=json".into(),
    ];
    for (flag, forwarded) in [
        ("--project=", "--project="),
        ("--account=", "--account="),
        (
            "--impersonate_service_account=",
            "--impersonate-service-account=",
        ),
    ] {
        if let Some(value) = args.iter().find_map(|arg| arg.strip_prefix(flag)) {
            gcloud_args.push(format!("{forwarded}{value}"));
        }
    }
    let ran = std::process::Command::new("gcloud")
        .args(&gcloud_args)
        .env("PATH", folder)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap_or_else(|e| fail(1, &format!("skopos-fakecloud: cannot run gcloud: {e}")));
    if !ran.status.success() {
        fail(
            1,
            &format!(
                "print credential failed with error: failed to retrieve access token: failure \
                 while executing gcloud, with args [{}]: exit status {} (err: {})",
                gcloud_args.join(" "),
                ran.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&ran.stderr).trim()
            ),
        );
    }
    let answer: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap_or_else(|e| {
        fail(
            1,
            &format!("skopos-fakecloud: bad config-helper answer: {e}"),
        )
    });
    let token = answer
        .pointer("/credential/access_token")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| fail(1, "skopos-fakecloud: config-helper printed no access_token"));
    let expiry = answer
        .pointer("/credential/token_expiry")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("2099-01-01T00:00:00Z");
    let credential = serde_json::json!({
        "kind": "ExecCredential",
        "apiVersion": "client.authentication.k8s.io/v1beta1",
        "spec": { "interactive": false },
        "status": { "expirationTimestamp": expiry, "token": token },
    });
    println!("{credential}");
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

fn matches(rule: &Rule, tool: &str, args: &[String]) -> bool {
    rule.tool == tool
        && rule.args.len() <= args.len()
        && rule.args.iter().zip(args).all(|(want, got)| want == got)
        && rule
            .if_file
            .as_ref()
            .is_none_or(|path| expand(path).exists())
        && rule
            .unless_file
            .as_ref()
            .is_none_or(|path| !expand(path).exists())
}

fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1).map(String::as_str)
}

/// Replaces `{{self}}`, `{{arg:--flag}}` and `{{env:NAME}}`.
fn fill(text: &str, me: &str, args: &[String]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = &rest[start + 2..start + end];
        let value = if key == "self" {
            me.to_owned()
        } else if let Some(flag) = key.strip_prefix("arg:") {
            arg_after(args, flag).unwrap_or_default().to_owned()
        } else if let Some(name) = key.strip_prefix("env:") {
            std::env::var(name).unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&value);
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    out
}

fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .unwrap_or_else(|| fail(2, "skopos-fakecloud: no HOME for a ~/ path"));
            PathBuf::from(home).join(rest)
        }
        None => PathBuf::from(path),
    }
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, content).unwrap_or_else(|e| {
        fail(
            2,
            &format!("skopos-fakecloud: cannot write {}: {e}", path.display()),
        )
    });
}

fn log(folder: &Path, tool: &str, args: &[String]) {
    let env: BTreeMap<&str, String> = LOGGED_ENV
        .iter()
        .filter_map(|name| std::env::var(name).ok().map(|value| (*name, value)))
        .collect();
    let line = serde_json::json!({ "tool": tool, "args": args, "env": env });
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("fakecloud.log"))
    {
        // One write call, so lines from concurrent fakes never interleave in the log.
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

/// `aws configure set KEY VALUE --profile NAME` on `$AWS_CONFIG_FILE`, like the real one.
fn aws_configure_set(args: &[String]) {
    let (Some(key), Some(value), Some(profile)) =
        (args.get(2), args.get(3), arg_after(args, "--profile"))
    else {
        fail(252, "usage: aws configure set KEY VALUE --profile NAME")
    };
    let Some(file) = std::env::var_os("AWS_CONFIG_FILE") else {
        fail(2, "skopos-fakecloud: AWS_CONFIG_FILE is not set")
    };
    let file = PathBuf::from(file);
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let header = if profile == "default" {
        "[default]".to_owned()
    } else {
        format!("[profile {profile}]")
    };
    let line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    match lines.iter().position(|l| l.trim() == header) {
        Some(start) => {
            let end = lines[start + 1..]
                .iter()
                .position(|l| l.trim_start().starts_with('['))
                .map_or(lines.len(), |i| start + 1 + i);
            let existing = lines[start + 1..end]
                .iter()
                .position(|l| l.split('=').next().map(str::trim) == Some(key.as_str()));
            match existing {
                Some(i) => lines[start + 1 + i] = line,
                None => lines.insert(end, line),
            }
        }
        None => {
            lines.push(header);
            lines.push(line);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    write(&file, &out);
}
