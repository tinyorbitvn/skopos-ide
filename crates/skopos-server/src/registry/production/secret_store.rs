//! The registry's store in a pod (spec 5.10, contracts 8.6): one Secret per `clusters[]` entry
//! in the pod's namespace, named `skopos-cluster-<name>`, labelled `skopos-ide.app/kind:
//! cluster`, holding the keys of `EntryFiles`. The server writes to it only what
//! `credentials::production` writes (`renewed-token` and four status annotations).

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::Secret;

use crate::registry::{EntryFiles, EntryRefusal, CA_KEY, CONFIG_KEY, RENEWED_TOKEN_KEY, TOKEN_KEY};
use crate::secret::SecretString;

/// The label of every object the server keeps in its namespace (contracts 8.6).
pub const KIND_LABEL: &str = "skopos-ide.app/kind";
/// The label's value on a registry entry.
pub const CLUSTER_KIND: &str = "cluster";
/// `KIND_LABEL=CLUSTER_KIND`: the selector of the store's list and watch.
pub const CLUSTER_SELECTOR: &str = "skopos-ide.app/kind=cluster";
/// A registry entry's Secret is this prefix and the entry's name.
pub const ENTRY_PREFIX: &str = "skopos-cluster-";
/// Why a labelled Secret whose name lacks the prefix is left out.
pub const WRONG_NAME_REASON: &str = "its Secret name does not start with skopos-cluster-";

/// The Secret of registry entry `entry`.
pub fn secret_name(entry: &str) -> String {
    format!("{ENTRY_PREFIX}{entry}")
}

/// The files of each labelled Secret, keyed by entry name, and the Secrets left out. A text key
/// (`config.yaml`, `token`, `renewed-token`) that is not UTF-8 is `None`, as in the dev folder.
pub fn files_of<'a>(
    secrets: impl IntoIterator<Item = &'a Secret>,
) -> (BTreeMap<String, EntryFiles>, Vec<EntryRefusal>) {
    let mut files = BTreeMap::new();
    let mut refusals = Vec::new();
    for secret in secrets {
        let Some(secret_name) = secret.metadata.name.as_deref() else {
            continue;
        };
        let Some(entry) = secret_name.strip_prefix(ENTRY_PREFIX) else {
            refusals.push(EntryRefusal {
                name: secret_name.to_string(),
                reason: WRONG_NAME_REASON.to_string(),
            });
            continue;
        };
        let data = secret.data.as_ref();
        let bytes = |key: &str| {
            data.and_then(|data| data.get(key))
                .map(|value| value.0.clone())
        };
        let text = |key: &str| bytes(key).and_then(|value| String::from_utf8(value).ok());
        files.insert(
            entry.to_string(),
            EntryFiles {
                config_yaml: text(CONFIG_KEY),
                ca_crt: bytes(CA_KEY),
                token: text(TOKEN_KEY).map(SecretString::new),
                renewed_token: text(RENEWED_TOKEN_KEY).map(SecretString::new),
            },
        );
    }
    (files, refusals)
}

#[cfg(test)]
mod tests {
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    use k8s_openapi::ByteString;

    use super::*;

    fn secret(name: &str, data: &[(&str, &str)]) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(name.to_string()),
                ..ObjectMeta::default()
            },
            data: Some(
                data.iter()
                    .map(|(key, value)| ((*key).to_string(), ByteString(value.as_bytes().to_vec())))
                    .collect(),
            ),
            ..Secret::default()
        }
    }

    #[test]
    fn a_secret_gives_the_files_of_its_entry() {
        let secrets = [secret(
            "skopos-cluster-alpha",
            &[
                (CONFIG_KEY, "credential:\n  kind: inCluster\n"),
                (CA_KEY, "ca bytes"),
                (TOKEN_KEY, "first"),
                (RENEWED_TOKEN_KEY, "second"),
            ],
        )];
        let (files, refusals) = files_of(&secrets);
        assert!(refusals.is_empty());
        assert_eq!(
            files.get("alpha"),
            Some(&EntryFiles {
                config_yaml: Some("credential:\n  kind: inCluster\n".to_string()),
                ca_crt: Some(b"ca bytes".to_vec()),
                token: Some(SecretString::new("first")),
                renewed_token: Some(SecretString::new("second")),
            })
        );
    }

    #[test]
    fn a_text_key_that_is_not_utf8_is_left_out_and_the_ca_is_kept() {
        let mut bad = secret("skopos-cluster-alpha", &[(TOKEN_KEY, "token")]);
        if let Some(data) = bad.data.as_mut() {
            data.insert(CONFIG_KEY.to_string(), ByteString(vec![0xff, 0xfe]));
            data.insert(CA_KEY.to_string(), ByteString(vec![0xff, 0xfe]));
        }
        let (files, _) = files_of([&bad]);
        let alpha = files.get("alpha").expect("alpha");
        assert_eq!(alpha.config_yaml, None);
        assert_eq!(alpha.ca_crt, Some(vec![0xff, 0xfe]));
        assert_eq!(alpha.token, Some(SecretString::new("token")));
    }

    #[test]
    fn a_secret_without_the_prefix_is_refused_and_the_others_kept() {
        let secrets = [
            secret("other-secret", &[(TOKEN_KEY, "x")]),
            secret("skopos-cluster-alpha", &[(TOKEN_KEY, "y")]),
        ];
        let (files, refusals) = files_of(&secrets);
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["alpha"]
        );
        assert_eq!(
            refusals,
            [EntryRefusal {
                name: "other-secret".to_string(),
                reason: WRONG_NAME_REASON.to_string(),
            }]
        );
        assert_eq!(
            refusals[0].to_string(),
            "the registry entry \"other-secret\" is left out: its Secret name does not start with skopos-cluster-"
        );
    }

    #[test]
    fn the_selector_is_the_label_and_its_value() {
        assert_eq!(CLUSTER_SELECTOR, format!("{KIND_LABEL}={CLUSTER_KIND}"));
        assert_eq!(KIND_LABEL, "skopos-ide.app/kind");
        assert_eq!(secret_name("alpha"), "skopos-cluster-alpha");
        assert!(WRONG_NAME_REASON.ends_with(ENTRY_PREFIX));
    }
}
