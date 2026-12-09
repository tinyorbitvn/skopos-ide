//! Reading the AWS config file, and appending an `[sso-session]` section to it (spec §6.1.1,
//! D15). Profiles are written by `aws configure set`, never here. The parser follows the
//! CLI's: `#` and `;` comment lines, `[default]`, `[profile NAME]`, `[sso-session NAME]`, and
//! indented lines that belong to the key above them.

use std::io::Write;
use std::path::Path;

use crate::cloud::{validate, AwsConfigView, AwsProfile, AwsSsoSession};
use crate::error::{CoreResult, ErrorCode, IpcError};

/// More than any AWS config file holds.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Header {
    Profile(String),
    Session(String),
    Other,
}

#[derive(Debug)]
struct Section {
    header: Header,
    keys: Vec<(String, String)>,
}

impl Section {
    fn get(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }
}

#[derive(Debug, Default)]
struct Parsed {
    sections: Vec<Section>,
    skipped: usize,
}

fn parse(text: &str) -> Parsed {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parsed = Parsed::default();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        // An indented line belongs to the key above it, as in a nested `s3 =` block.
        if line.starts_with([' ', '\t']) && !trimmed.starts_with('[') {
            continue;
        }
        if let Some(inner) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            parsed.sections.push(Section {
                header: header(inner),
                keys: Vec::new(),
            });
            continue;
        }
        match (trimmed.split_once('='), parsed.sections.last_mut()) {
            (Some((key, value)), Some(section)) => {
                section
                    .keys
                    .push((key.trim().to_owned(), value.trim().to_owned()));
            }
            _ => parsed.skipped += 1,
        }
    }
    parsed
}

fn header(inner: &str) -> Header {
    let words: Vec<&str> = inner.split_whitespace().collect();
    match words.as_slice() {
        ["default"] => Header::Profile("default".to_owned()),
        ["profile", name] => Header::Profile((*name).to_owned()),
        ["sso-session", name] => Header::Session((*name).to_owned()),
        _ => Header::Other,
    }
}

fn view(path: &Path, parsed: &Parsed) -> AwsConfigView {
    let mut sessions: Vec<AwsSsoSession> = Vec::new();
    for section in &parsed.sections {
        let Header::Session(name) = &section.header else {
            continue;
        };
        if validate::profile_name(name).is_err() || sessions.iter().any(|s| s.name == *name) {
            continue;
        }
        let (Some(start_url), Some(region)) =
            (section.get("sso_start_url"), section.get("sso_region"))
        else {
            continue;
        };
        sessions.push(AwsSsoSession {
            name: name.clone(),
            start_url: start_url.to_owned(),
            region: region.to_owned(),
        });
    }
    let mut profiles: Vec<AwsProfile> = Vec::new();
    let mut profile_names: Vec<String> = Vec::new();
    for section in &parsed.sections {
        let Header::Profile(name) = &section.header else {
            continue;
        };
        if profile_names.contains(name) {
            continue;
        }
        profile_names.push(name.clone());
        if validate::profile_name(name).is_err() {
            continue;
        }
        let (Some(account_id), Some(role_name)) =
            (section.get("sso_account_id"), section.get("sso_role_name"))
        else {
            continue;
        };
        let (sso_session, start_url, sso_region) = match section.get("sso_session") {
            Some(wanted) => match sessions.iter().find(|s| s.name == wanted) {
                Some(found) => (
                    Some(found.name.clone()),
                    found.start_url.clone(),
                    found.region.clone(),
                ),
                None => continue,
            },
            None => match (section.get("sso_start_url"), section.get("sso_region")) {
                (Some(url), Some(region)) => (None, url.to_owned(), region.to_owned()),
                _ => continue,
            },
        };
        profiles.push(AwsProfile {
            name: name.clone(),
            sso_session,
            start_url,
            sso_region,
            account_id: account_id.to_owned(),
            role_name: role_name.to_owned(),
            region: section.get("region").map(str::to_owned),
        });
    }
    AwsConfigView {
        config_path: path.display().to_string(),
        sessions,
        profiles,
        profile_names,
        note: (parsed.skipped > 0).then(|| {
            format!(
                "Some lines of {} could not be read and were skipped.",
                path.display()
            )
        }),
    }
}

fn read_text(path: &Path) -> CoreResult<String> {
    let fail = |e: std::io::Error| {
        IpcError::new(
            ErrorCode::Internal,
            format!("cannot read {}: {e}", path.display()),
        )
    };
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(fail(e)),
        Ok(meta) if meta.len() > MAX_CONFIG_BYTES => {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                format!(
                    "{} is over 1 MiB, more than an AWS config file holds.",
                    path.display()
                ),
            ));
        }
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(fail)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn read(path: &Path) -> CoreResult<AwsConfigView> {
    Ok(view(path, &parse(&read_text(path)?)))
}

/// Adds the session at the end of the file in one write, keeping every byte before it and the
/// file's line ending, then reads it back.
pub(crate) fn append_session(path: &Path, session: &AwsSsoSession) -> CoreResult<()> {
    validate::profile_name(&session.name)?;
    let start_url = validate::start_url(&session.start_url)?;
    validate::aws_region(&session.region)?;
    let text = read_text(path)?;
    let taken = Header::Session(session.name.clone());
    if parse(&text)
        .sections
        .iter()
        .any(|section| section.header == taken)
    {
        return Err(IpcError::new(
            ErrorCode::Conflict,
            format!(
                "An SSO session named {} already exists in {}.",
                session.name,
                path.display()
            ),
        ));
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lead = if text.is_empty() {
        String::new()
    } else if text.ends_with('\n') {
        eol.to_owned()
    } else {
        format!("{eol}{eol}")
    };
    let block = format!(
        "{lead}[sso-session {name}]{eol}sso_start_url = {start_url}{eol}sso_region = {region}{eol}\
         sso_registration_scopes = sso:account:access{eol}",
        name = session.name,
        region = session.region,
    );
    append(path, block.as_bytes())?;
    let written = read(path)?;
    let found = written
        .sessions
        .iter()
        .any(|s| s.name == session.name && s.start_url == start_url && s.region == session.region);
    if !found {
        return Err(IpcError::new(
            ErrorCode::Internal,
            format!(
                "The SSO session was added to {} but could not be read back. Check the file.",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn append(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let fail = |e: std::io::Error| {
        IpcError::new(
            ErrorCode::Internal,
            format!("cannot write {}: {e}", path.display()),
        )
    };
    if let Some(parent) = path.parent() {
        create_private_dir(parent).map_err(fail)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(fail)?;
    file.write_all(bytes).map_err(fail)?;
    file.sync_all().map_err(fail)
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() || dir.exists() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIXED: &str = "\u{feff}# made by hand\r\n[default]\r\nregion = us-east-1\r\n\r\n\
        [sso-session corp]\r\nsso_start_url = https://example.awsapps.com/start\r\n\
        sso_region = us-east-1\r\n; a comment\r\n[profile   prod-admin ]\r\nsso_session = corp\r\n\
        sso_account_id = 111122223333\r\nsso_role_name = AdministratorAccess\r\nregion = eu-west-1\r\n\
        s3 =\r\n  max_concurrent_requests = 20\r\n[profile legacy]\r\n\
        sso_start_url = https://old.awsapps.com/start\r\nsso_region = eu-west-1\r\n\
        sso_account_id = 444455556666\r\nsso_role_name = ReadOnly\r\n[profile plain]\r\noutput = json\r\n\
        this is not a key\r\n[profile orphan]\r\nsso_session = missing\r\nsso_account_id = 111122223333\r\n\
        sso_role_name = R";

    #[test]
    fn parses_crlf_bom_and_comments() {
        let view = view(Path::new("/x/config"), &parse(MIXED));
        assert_eq!(
            view.sessions,
            vec![AwsSsoSession {
                name: "corp".into(),
                start_url: "https://example.awsapps.com/start".into(),
                region: "us-east-1".into(),
            }]
        );
        let names: Vec<&str> = view.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["prod-admin", "legacy"]);
        assert_eq!(view.profiles[0].sso_session.as_deref(), Some("corp"));
        assert_eq!(view.profiles[0].sso_region, "us-east-1");
        assert_eq!(view.profiles[0].region.as_deref(), Some("eu-west-1"));
        assert_eq!(view.profiles[1].sso_session, None);
        assert_eq!(view.profiles[1].start_url, "https://old.awsapps.com/start");
        assert_eq!(
            view.profile_names,
            ["default", "prod-admin", "legacy", "plain", "orphan"]
        );
        assert_eq!(
            view.note.as_deref(),
            Some("Some lines of /x/config could not be read and were skipped.")
        );
    }

    #[test]
    fn a_missing_file_is_an_empty_view() {
        let dir = tempfile::tempdir().unwrap();
        let view = read(&dir.path().join("config")).unwrap();
        assert!(view.sessions.is_empty() && view.profiles.is_empty() && view.note.is_none());
    }

    fn corp() -> AwsSsoSession {
        AwsSsoSession {
            name: "corp".into(),
            start_url: "https://example.awsapps.com/start".into(),
            region: "us-east-1".into(),
        }
    }

    #[test]
    fn append_keeps_bytes_and_line_ending() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        let before = "[default]\r\nregion = us-east-1";
        std::fs::write(&path, before).unwrap();
        append_session(&path, &corp()).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after,
            format!(
                "{before}\r\n\r\n[sso-session corp]\r\nsso_start_url = https://example.awsapps.com/start\r\n\
                 sso_region = us-east-1\r\nsso_registration_scopes = sso:account:access\r\n"
            )
        );

        let lf = dir.path().join("lf");
        std::fs::write(&lf, "[default]\nregion = us-east-1\n").unwrap();
        append_session(&lf, &corp()).unwrap();
        assert!(std::fs::read_to_string(&lf)
            .unwrap()
            .starts_with("[default]\nregion = us-east-1\n\n[sso-session corp]\n"));

        let fresh = dir.path().join("new").join("config");
        append_session(&fresh, &corp()).unwrap();
        assert!(std::fs::read_to_string(&fresh)
            .unwrap()
            .starts_with("[sso-session corp]\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn append_refuses_a_duplicate_and_bad_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        append_session(&path, &corp()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let again = append_session(&path, &corp()).unwrap_err();
        assert_eq!(again.code, ErrorCode::Conflict);
        let mut bad = corp();
        bad.name = "other".into();
        bad.start_url = "http://example.awsapps.com/start".into();
        assert_eq!(
            append_session(&path, &bad).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        bad.start_url = corp().start_url;
        bad.region = "../x".into();
        assert_eq!(
            append_session(&path, &bad).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}
