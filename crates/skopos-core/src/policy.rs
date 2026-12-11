//! What a core lets the people who use it do (web spec §5.2 items 4 and 5). The desktop runs
//! every cluster with `ClusterPolicy::PERMISSIVE` and its settings with
//! `SettingsPolicy::Desktop`, and behaves as before. The web server passes each cluster's
//! policy from its registry, and `SettingsPolicy::Web`.

use crate::metrics::MetricsProviderSetting;
use crate::prefs::{ClusterSettings, Prefs};

/// Whether core shows the values of Secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretValues {
    Shown,
    /// Every value under `data` and `stringData` of a Secret is blanked in every object core
    /// returns, and core refuses to reveal, change or apply a Secret.
    Hidden,
}

/// What core lets anyone do on one cluster, checked inside core so that no caller can forget
/// it (web spec §5.2 item 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterPolicy {
    /// `false` refuses the node shell.
    pub node_shell: bool,
    pub secret_values: SecretValues,
    /// `false` refuses to make a ServiceAccount kubeconfig.
    pub service_account_kubeconfig: bool,
}

impl ClusterPolicy {
    /// The desktop's policy: everything as before.
    pub const PERMISSIVE: ClusterPolicy = ClusterPolicy {
        node_shell: true,
        secret_values: SecretValues::Shown,
        service_account_kubeconfig: true,
    };

    /// Everything off, for a cluster whose policy is not known.
    pub const STRICT: ClusterPolicy = ClusterPolicy {
        node_shell: false,
        secret_values: SecretValues::Hidden,
        service_account_kubeconfig: false,
    };
}

/// Which settings a person may use (web spec §5.2 item 5). Some settings make the process
/// dial an address or read a file the person chose, which a shared server must not do. With
/// `Web`, core resets them to their defaults when they are set and when they are loaded, and
/// so never acts on them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsPolicy {
    /// One trusted person on their own machine: every setting is theirs.
    #[default]
    Desktop,
    Web,
}

impl SettingsPolicy {
    /// Resets the preferences this policy does not allow. Gives the same value when applied
    /// twice.
    pub fn apply_to_prefs(self, prefs: &mut Prefs) {
        if self == SettingsPolicy::Desktop {
            return;
        }
        let defaults = Prefs::default();
        prefs.sync_sources = defaults.sync_sources;
        prefs.http_proxy = defaults.http_proxy;
        prefs.terminal_shell = defaults.terminal_shell;
        prefs.helm_path = defaults.helm_path;
        prefs.kubectl_path = defaults.kubectl_path;
        prefs.ssh_path = defaults.ssh_path;
    }

    /// Resets the cluster settings this policy does not allow; a `Remote` metrics setting,
    /// which holds a URL and a CA file path, reads as `Auto`. Gives the same value when
    /// applied twice.
    pub fn apply_to_cluster_settings(self, settings: &mut ClusterSettings) {
        if self == SettingsPolicy::Desktop {
            return;
        }
        let defaults = ClusterSettings::default();
        settings.proxy_url = defaults.proxy_url;
        settings.tunnel = defaults.tunnel;
        settings.terminal_cwd = defaults.terminal_cwd;
        settings.terminal_env = defaults.terminal_env;
        settings.tools = defaults.tools;
        settings.agent = defaults.agent;
        if matches!(
            settings.metrics_provider,
            MetricsProviderSetting::Remote { .. }
        ) {
            settings.metrics_provider = MetricsProviderSetting::Auto;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kubeconfig::SyncSource;
    use crate::metrics::RemoteAuth;
    use crate::prefs::{ClusterAgentSettings, ClusterTools, TerminalEnvVar, ToolChoice};

    fn chosen_prefs() -> Prefs {
        Prefs {
            sync_sources: vec![SyncSource::File("/etc/kubernetes/admin.conf".to_owned())],
            terminal_shell: Some("/bin/zsh".to_owned()),
            helm_path: Some("/opt/helm".to_owned()),
            kubectl_path: Some("/opt/kubectl".to_owned()),
            ssh_path: Some("/opt/ssh".to_owned()),
            http_proxy: Some("http://169.254.169.254:80".to_owned()),
            update_check: false,
            ..Prefs::default()
        }
    }

    fn chosen_settings() -> ClusterSettings {
        ClusterSettings {
            display_name: Some("Production".to_owned()),
            default_namespace: Some("shop".to_owned()),
            accessible_namespaces: vec!["shop".to_owned()],
            terminal_cwd: Some("/srv".to_owned()),
            proxy_url: Some("http://10.0.0.1:3128".to_owned()),
            tunnel: Some("bastion".to_owned()),
            node_shell_image: Some("busybox:1.37".to_owned()),
            metrics_provider: MetricsProviderSetting::Remote {
                url: "https://mimir.example.com/prometheus".to_owned(),
                tenant: None,
                matcher: None,
                auth: RemoteAuth::Anonymous,
                ca_path: Some("/etc/ssl/ca.pem".to_owned()),
            },
            agent: ClusterAgentSettings {
                namespaces: Some(vec!["shop".to_owned()]),
                ..ClusterAgentSettings::default()
            },
            tools: ClusterTools {
                kubectl: ToolChoice::Path {
                    path: "/opt/kubectl".to_owned(),
                },
                helm: ToolChoice::Default,
            },
            terminal_env: vec![TerminalEnvVar {
                name: "AWS_PROFILE".to_owned(),
                value: "prod".to_owned(),
                secret: false,
            }],
            ..ClusterSettings::default()
        }
    }

    #[test]
    fn web_resets_what_dials_or_reads_files() {
        let mut prefs = chosen_prefs();
        SettingsPolicy::Web.apply_to_prefs(&mut prefs);
        assert_eq!(
            prefs,
            Prefs {
                update_check: false,
                ..Prefs::default()
            }
        );

        let mut settings = chosen_settings();
        SettingsPolicy::Web.apply_to_cluster_settings(&mut settings);
        assert_eq!(
            settings,
            ClusterSettings {
                display_name: Some("Production".to_owned()),
                default_namespace: Some("shop".to_owned()),
                accessible_namespaces: vec!["shop".to_owned()],
                node_shell_image: Some("busybox:1.37".to_owned()),
                ..ClusterSettings::default()
            }
        );
    }

    #[test]
    fn web_keeps_the_in_cluster_metrics_choices() {
        let mut settings = ClusterSettings {
            metrics_provider: MetricsProviderSetting::MetricsServer,
            ..ClusterSettings::default()
        };
        SettingsPolicy::Web.apply_to_cluster_settings(&mut settings);
        assert_eq!(
            settings.metrics_provider,
            MetricsProviderSetting::MetricsServer
        );
    }

    #[test]
    fn the_desktop_changes_nothing() {
        let mut prefs = chosen_prefs();
        SettingsPolicy::Desktop.apply_to_prefs(&mut prefs);
        assert_eq!(prefs, chosen_prefs());
        let mut settings = chosen_settings();
        SettingsPolicy::Desktop.apply_to_cluster_settings(&mut settings);
        assert_eq!(settings, chosen_settings());
        assert_eq!(SettingsPolicy::default(), SettingsPolicy::Desktop);
    }

    #[test]
    fn the_two_cluster_policies() {
        assert_eq!(
            ClusterPolicy::PERMISSIVE,
            ClusterPolicy {
                node_shell: true,
                secret_values: SecretValues::Shown,
                service_account_kubeconfig: true,
            }
        );
        assert_eq!(
            ClusterPolicy::STRICT,
            ClusterPolicy {
                node_shell: false,
                secret_values: SecretValues::Hidden,
                service_account_kubeconfig: false,
            }
        );
    }
}
