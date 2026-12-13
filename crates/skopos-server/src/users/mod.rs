//! People (spec 5.6): one per provider issuer and user name, each with a folder of its own.

pub mod clusters;
pub mod production;
pub mod settings;

use crate::secret::sha256_hex;

/// Where every person's folder `<root>/<person hash>/` is kept by default.
pub const DEFAULT_USERS_ROOT: &str = "/var/lib/skopos/users";
/// Hex characters of a person hash: the first 16 bytes of SHA-256.
const HASH_LENGTH: usize = 32;

/// The lowercase hex of the first 16 bytes of SHA-256 over `<issuer>\n<user name>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonHash(String);

impl PersonHash {
    pub fn of(issuer: &str, user_name: &str) -> PersonHash {
        let mut hex = sha256_hex(format!("{issuer}\n{user_name}").as_bytes());
        hex.truncate(HASH_LENGTH);
        PersonHash(hex)
    }

    /// The hash a person's folder is named after; `None` for any other name.
    pub fn from_folder_name(name: &str) -> Option<PersonHash> {
        let valid = name.len() == HASH_LENGTH
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        valid.then(|| PersonHash(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_their_issuer_and_user_name() {
        assert_eq!(
            PersonHash::of("http://127.0.0.1:9", "alice").as_str(),
            "ae8a468810aaf7fbc4b1b819e0fcb1ef"
        );
        assert_eq!(
            PersonHash::of("https://idp.example", "alice").as_str(),
            "9ac2edb5a830bc9f946a1308498e37c1"
        );
        let hash = PersonHash::of("https://idp.example", "alice");
        assert_eq!(PersonHash::from_folder_name(hash.as_str()), Some(hash));
        assert_eq!(
            PersonHash::from_folder_name("9AC2EDB5A830BC9F946A1308498E37C1"),
            None
        );
        assert_eq!(PersonHash::from_folder_name("9ac2edb5"), None);
        assert_eq!(
            PersonHash::from_folder_name("../../../../../../../../../etc/x"),
            None
        );
    }
}
