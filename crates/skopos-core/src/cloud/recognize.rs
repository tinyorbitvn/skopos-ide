//! Sign in again (spec §9): which sign-in a cluster's exec plugin needs. Only these are
//! known: `aws … eks get-token`, `kubelogin get-token` in `azurecli` mode, and
//! `gke-gcloud-auth-plugin`. Only the variables that pick the CLI's account or config are kept.

use super::cli::program_stem;
use super::{validate, CloudTool};

pub(crate) struct Recognized {
    /// The CLI the sign-in runs.
    pub(crate) tool: CloudTool,
    pub(crate) args: Vec<String>,
    /// Kept from the plugin's environment.
    pub(crate) env: Vec<(String, String)>,
    /// The command as shown, such as `aws sso login --profile prod-admin`.
    pub(crate) display: String,
    /// Clusters with the same key share one sign-in.
    pub(crate) key: String,
}

/// The value after `name`, as `name value` or `name=value`.
fn flag(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == name {
            args.get(i + 1).cloned()
        } else {
            arg.strip_prefix(&prefix).map(str::to_owned)
        }
    })
}

fn kept(env: &[(String, String)], names: &[&str]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|name| {
            env.iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(key, value)| (key.clone(), value.clone()))
        })
        .collect()
}

fn var(env: &[(String, String)], name: &str) -> Option<String> {
    env.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

/// The plugin's flag for application default credentials (read from source, `cred.go:116`).
const ADC_FLAG: &str = "--use_application_default_credentials";

/// Whether the plugin's args turn on application default credentials, which ignore
/// `--account` (plan deviation 50): the flag alone, or with any value Go does not read as
/// false.
pub(crate) fn uses_adc(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg == ADC_FLAG
            || arg
                .strip_prefix(ADC_FLAG)
                .and_then(|rest| rest.strip_prefix('='))
                .is_some_and(|value| {
                    !matches!(value, "0" | "f" | "F" | "false" | "FALSE" | "False")
                })
    })
}

pub(crate) fn recognize(
    command: &str,
    args: &[String],
    env: &[(String, String)],
) -> Option<Recognized> {
    let has = |word: &str| args.iter().any(|arg| arg == word);
    match program_stem(command).as_str() {
        "aws" if has("eks") && has("get-token") => {
            let profile = var(env, "AWS_PROFILE").or_else(|| flag(args, "--profile"));
            if profile
                .as_deref()
                .is_some_and(|name| validate::profile_name(name).is_err())
            {
                return None;
            }
            let env = kept(env, &["AWS_CONFIG_FILE"]);
            let mut sign_in = vec!["sso".to_owned(), "login".to_owned()];
            if let Some(profile) = &profile {
                sign_in.extend(["--profile".to_owned(), profile.clone()]);
            }
            let config = var(&env, "AWS_CONFIG_FILE").unwrap_or_default();
            Some(Recognized {
                tool: CloudTool::Aws,
                display: format!("aws {}", sign_in.join(" ")),
                key: format!("aws\n{}\n{config}", profile.unwrap_or_default()),
                args: sign_in,
                env,
            })
        }
        "kubelogin" if is_azurecli_token(command, args) => {
            let dir = var(env, "AZURE_CONFIG_DIR").or_else(|| flag(args, "--azure-config-dir"));
            let mut env: Vec<(String, String)> = dir
                .iter()
                .map(|dir| ("AZURE_CONFIG_DIR".to_owned(), dir.clone()))
                .collect();
            // The run has no terminal to answer the subscription selector (spec §13 item 3).
            env.push((
                "AZURE_CORE_LOGIN_EXPERIENCE_V2".to_owned(),
                "off".to_owned(),
            ));
            Some(Recognized {
                tool: CloudTool::Az,
                args: vec!["login".to_owned()],
                display: "az login".to_owned(),
                key: format!("az\n{}", dir.unwrap_or_default()),
                env,
            })
        }
        "gke-gcloud-auth-plugin" => {
            let env = kept(env, &["CLOUDSDK_ACTIVE_CONFIG_NAME", "CLOUDSDK_CONFIG"]);
            if var(&env, "CLOUDSDK_ACTIVE_CONFIG_NAME")
                .is_some_and(|name| validate::profile_name(&name).is_err())
            {
                return None;
            }
            let key = format!(
                "gcloud\n{}\n{}",
                var(&env, "CLOUDSDK_CONFIG").unwrap_or_default(),
                var(&env, "CLOUDSDK_ACTIVE_CONFIG_NAME").unwrap_or_default()
            );
            Some(Recognized {
                tool: CloudTool::Gcloud,
                args: vec!["auth".to_owned(), "login".to_owned()],
                display: "gcloud auth login".to_owned(),
                key,
                env,
            })
        }
        _ => None,
    }
}

/// kubelogin's `-l`/`--login` mode.
fn login_mode(args: &[String]) -> Option<String> {
    flag(args, "--login").or_else(|| flag(args, "-l"))
}

/// `kubelogin get-token` in `azurecli` mode: the one Azure exec command the wizard adds and
/// Sign in again recognises.
pub(crate) fn is_azurecli_token(command: &str, args: &[String]) -> bool {
    program_stem(command) == "kubelogin"
        && args.iter().any(|arg| arg == "get-token")
        && login_mode(args).as_deref() == Some("azurecli")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn aws_get_token() {
        let args = strings(&[
            "--region",
            "us-east-1",
            "eks",
            "get-token",
            "--cluster-name",
            "web",
        ]);
        let found = recognize(
            "/usr/local/bin/aws",
            &args,
            &pairs(&[("AWS_PROFILE", "prod-admin")]),
        )
        .unwrap();
        assert_eq!(found.tool, CloudTool::Aws);
        assert_eq!(
            found.args,
            strings(&["sso", "login", "--profile", "prod-admin"])
        );
        assert_eq!(found.display, "aws sso login --profile prod-admin");
        assert!(found.env.is_empty());

        let mut with_flag = args.clone();
        with_flag.extend(strings(&["--profile=dev"]));
        let env = pairs(&[("AWS_CONFIG_FILE", "/cfg")]);
        let found = recognize(r"C:\AWS\aws.exe", &with_flag, &env).unwrap();
        assert_eq!(found.display, "aws sso login --profile dev");
        assert_eq!(found.env, env);

        let plain = recognize("aws", &args, &[]).unwrap();
        assert_eq!(plain.display, "aws sso login");
        assert_ne!(plain.key, found.key);
        // A profile name the checks refuse is not passed on.
        assert!(recognize("aws", &args, &pairs(&[("AWS_PROFILE", "a b")])).is_none());
        assert!(recognize("aws", &strings(&["eks", "describe-cluster"]), &[]).is_none());
    }

    #[test]
    fn kubelogin_azurecli_and_gke() {
        for login in [
            vec!["-l", "azurecli"],
            vec!["--login", "azurecli"],
            vec!["--login=azurecli"],
        ] {
            let mut args = strings(&["get-token", "--server-id", "x"]);
            args.extend(strings(&login));
            let found =
                recognize("kubelogin", &args, &pairs(&[("AZURE_CONFIG_DIR", "/az")])).unwrap();
            assert_eq!(found.tool, CloudTool::Az);
            assert_eq!(found.args, strings(&["login"]));
            assert_eq!(found.display, "az login");
            assert_eq!(
                found.env,
                pairs(&[
                    ("AZURE_CONFIG_DIR", "/az"),
                    ("AZURE_CORE_LOGIN_EXPERIENCE_V2", "off")
                ])
            );
        }
        let from_flag = recognize(
            "kubelogin",
            &strings(&["get-token", "-l", "azurecli", "--azure-config-dir", "/b"]),
            &[],
        )
        .unwrap();
        assert_eq!(
            from_flag.env,
            pairs(&[
                ("AZURE_CONFIG_DIR", "/b"),
                ("AZURE_CORE_LOGIN_EXPERIENCE_V2", "off")
            ])
        );
        assert!(recognize(
            "kubelogin",
            &strings(&["get-token", "-l", "devicecode"]),
            &[]
        )
        .is_none());

        let env = pairs(&[
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
            ("CLOUDSDK_CONFIG", "/g"),
            ("OTHER", "x"),
        ]);
        let found = recognize("gke-gcloud-auth-plugin.exe", &[], &env).unwrap();
        assert_eq!(found.tool, CloudTool::Gcloud);
        assert_eq!(found.args, strings(&["auth", "login"]));
        assert_eq!(found.display, "gcloud auth login");
        assert_eq!(
            found.env,
            pairs(&[
                ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
                ("CLOUDSDK_CONFIG", "/g")
            ])
        );
        assert!(recognize("/bin/sh", &[], &[]).is_none());
    }
}
