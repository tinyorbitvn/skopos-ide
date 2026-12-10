//! Sign in again (spec §9): which sign-in a cluster's exec plugin needs. Only these are
//! known: `aws … eks get-token`, `kubelogin get-token` in `azurecli` mode, and
//! `gke-gcloud-auth-plugin`. Only the variables that pick the CLI's account or config are kept, and the account a GKE entry is pinned to.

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
    /// The account the entry is pinned to (GKE, plan deviation 38), when it passes
    /// `validate::gcloud_account`: the sign-in runs `gcloud auth login --force <account>`.
    pub(crate) account: Option<String>,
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
                account: None,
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
                account: None,
            })
        }
        "gke-gcloud-auth-plugin" => {
            // ADC ignores the account, and `gcloud auth login` does not refresh it (plan
            // deviation 50): the plugin's own message shows instead.
            if uses_adc(args) {
                return None;
            }
            let env = kept(env, &["CLOUDSDK_ACTIVE_CONFIG_NAME", "CLOUDSDK_CONFIG"]);
            if var(&env, "CLOUDSDK_ACTIVE_CONFIG_NAME")
                .is_some_and(|name| validate::profile_name(&name).is_err())
            {
                return None;
            }
            // An account the rule refuses is neither shown nor passed on: the entry signs in
            // plainly, like one without a pin (plan deviation 38).
            let account =
                flag(args, "--account").filter(|account| validate::gcloud_account(account).is_ok());
            let key = format!(
                "gcloud\n{}\n{}\n{}",
                var(&env, "CLOUDSDK_CONFIG").unwrap_or_default(),
                var(&env, "CLOUDSDK_ACTIVE_CONFIG_NAME").unwrap_or_default(),
                account.as_deref().unwrap_or_default()
            );
            // `--force` runs the web flow even when gcloud holds the account's credentials, with
            // the account as the login hint, and gcloud refuses another account (plan deviation
            // 38). The rule starts the account with a letter, digit or `_`, so it is never read
            // as a flag.
            let mut login = vec!["auth".to_owned(), "login".to_owned()];
            if let Some(account) = &account {
                login.extend(["--force".to_owned(), account.clone()]);
            }
            Some(Recognized {
                tool: CloudTool::Gcloud,
                display: format!("gcloud {}", login.join(" ")),
                args: login,
                key,
                env,
                account,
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
        assert_eq!(found.account, None);
        assert!(recognize("/bin/sh", &[], &[]).is_none());
    }

    fn gke_env() -> Vec<(String, String)> {
        pairs(&[
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
            ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true"),
        ])
    }

    #[test]
    fn gke_accounts_split_the_key_and_adc_is_not_recognised() {
        let env = gke_env();
        let pinned = recognize(
            "gke-gcloud-auth-plugin",
            &strings(&["--account=dev@example.com"]),
            &env,
        )
        .unwrap();
        // Another account never shares the sign-in (plan deviation 38).
        let other = recognize(
            "gke-gcloud-auth-plugin",
            &strings(&["--account", "ops@example.com"]),
            &env,
        )
        .unwrap();
        assert_eq!(other.account.as_deref(), Some("ops@example.com"));
        assert_ne!(pinned.key, other.key);
        let unpinned = recognize("gke-gcloud-auth-plugin", &[], &env).unwrap();
        assert_ne!(unpinned.key, pinned.key);
        // Application default credentials ignore the account, and gcloud auth login does not
        // refresh them (plan deviation 50).
        for adc in [
            "--use_application_default_credentials",
            "--use_application_default_credentials=true",
        ] {
            assert!(recognize("gke-gcloud-auth-plugin", &strings(&[adc]), &env).is_none());
        }
        assert!(recognize(
            "gke-gcloud-auth-plugin",
            &strings(&["--use_application_default_credentials=false"]),
            &env
        )
        .is_some());
    }

    #[test]
    fn a_pinned_gke_entry_signs_in_with_force_as_its_account() {
        // What the wizard writes: gcloud's args, then the pin (plan deviation 37).
        let pinned = recognize(
            "/opt/sdk/bin/gke-gcloud-auth-plugin",
            &strings(&[
                "--impersonate_service_account=sa@p.iam.gserviceaccount.com",
                "--account=dev@example.com",
            ]),
            &gke_env(),
        )
        .unwrap();
        assert_eq!(pinned.tool, CloudTool::Gcloud);
        // `--force` runs the web flow with the account as the hint (plan deviation 38), and the
        // panel shows the exact command.
        assert_eq!(
            pinned.args,
            strings(&["auth", "login", "--force", "dev@example.com"])
        );
        assert_eq!(pinned.display, "gcloud auth login --force dev@example.com");
        assert_eq!(pinned.account.as_deref(), Some("dev@example.com"));
        assert_eq!(
            pinned.env,
            pairs(&[("CLOUDSDK_ACTIVE_CONFIG_NAME", "work")])
        );
        // Workforce accounts pass the rule too (plan deviation 36).
        let principal =
            "principal://iam.googleapis.com/locations/global/workforcePools/p/subject/u";
        let arg = format!("--account={principal}");
        let workforce = recognize(
            "gke-gcloud-auth-plugin",
            &strings(&[arg.as_str()]),
            &gke_env(),
        )
        .unwrap();
        assert_eq!(
            workforce.args,
            strings(&["auth", "login", "--force", principal])
        );
    }

    #[test]
    fn a_gke_entry_without_an_account_signs_in_plainly() {
        let unpinned = recognize(
            "gke-gcloud-auth-plugin",
            &strings(&["--project=my-proj"]),
            &gke_env(),
        )
        .unwrap();
        assert_eq!(unpinned.args, strings(&["auth", "login"]));
        assert_eq!(unpinned.display, "gcloud auth login");
        assert_eq!(unpinned.account, None);
        assert_eq!(unpinned.key, "gcloud\n\nwork\n");
    }

    #[test]
    fn a_refused_gke_account_falls_back_to_a_plain_sign_in() {
        let env = gke_env();
        let unpinned = recognize("gke-gcloud-auth-plugin", &[], &env).unwrap();
        // The rule's refusals (plan deviation 36) are neither shown nor passed on: the entry
        // signs in plainly, under the unpinned key (plan deviation 38).
        for refused in [
            "--account=-x",
            "--account=a b",
            "--account=a&calc@x.com",
            "--account=a%PATH%@x.com",
        ] {
            let found = recognize("gke-gcloud-auth-plugin", &strings(&[refused]), &env)
                .unwrap_or_else(|| panic!("{refused}"));
            assert_eq!(found.args, strings(&["auth", "login"]), "{refused}");
            assert_eq!(found.display, "gcloud auth login", "{refused}");
            assert_eq!(found.account, None, "{refused}");
            assert_eq!(found.key, unpinned.key, "{refused}");
        }
    }
}
