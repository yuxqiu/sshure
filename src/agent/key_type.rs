//! The key types OpenSSH 10.6p2 knows, in one table: each one's name, the
//! name `ssh-keygen -l` shows, its certificate type, how many fields its
//! public key has, and the fields of its private key in an add-key
//! message. No I/O here.
//!
//! Sources, all OpenSSH 10.6p2: the `sshkey_impl` tables (`name`,
//! `shortname`) and `deserialize_private` functions in `ssh-rsa.c`,
//! `ssh-ecdsa.c`, `ssh-ed25519.c`, `ssh-ecdsa-sk.c`, `ssh-ed25519-sk.c`
//! and `ssh-mldsa-eddsa.c`, and `sshkey_private_deserialize` in
//! `sshkey.c`, which reads a certificate as one string before the
//! type's own fields. The public fields are those each type's
//! `deserialize_public` reads; `sshkey_from_blob_internal` in `sshkey.c`
//! reads them from a certificate after its nonce.

/// One field of a private key as an add-key message carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyField {
    /// A length-prefixed string; an mpint is one too.
    String,
    /// A single byte.
    Byte,
}

use KeyField::{Byte, String as S};

/// A plain key type and its certificate type.
pub struct KeyType {
    pub name: &'static str,
    /// How many length-prefixed fields follow the name in a public key
    /// blob; a certificate holds the same fields after its nonce.
    pub public_fields: usize,
    /// As `ssh-keygen -l` shows it; its certificate adds `-CERT`.
    pub short_name: &'static str,
    pub certificate_name: &'static str,
    /// The private key's fields after the type name.
    pub private_fields: &'static [KeyField],
    /// The same for the certificate type, the certificate first.
    pub certificate_private_fields: &'static [KeyField],
}

/// The fields a security key adds after its public part: application,
/// flags, key handle, reserved (`sshkey_private_deserialize_sk`).
macro_rules! security_key_fields {
    ($($before:expr),*) => {
        &[$($before,)* S, Byte, S, S]
    };
}

const KEY_TYPES: &[KeyType] = &[
    // n, e, d, iqmp, p, q; a certificate holds n and e.
    KeyType {
        name: "ssh-rsa",
        public_fields: 2,
        short_name: "RSA",
        certificate_name: "ssh-rsa-cert-v01@openssh.com",
        private_fields: &[S, S, S, S, S, S],
        certificate_private_fields: &[S, S, S, S, S],
    },
    // Curve, public point, private scalar; a certificate holds the first two.
    KeyType {
        name: "ecdsa-sha2-nistp256",
        public_fields: 2,
        short_name: "ECDSA",
        certificate_name: "ecdsa-sha2-nistp256-cert-v01@openssh.com",
        private_fields: &[S, S, S],
        certificate_private_fields: &[S, S],
    },
    KeyType {
        name: "ecdsa-sha2-nistp384",
        public_fields: 2,
        short_name: "ECDSA",
        certificate_name: "ecdsa-sha2-nistp384-cert-v01@openssh.com",
        private_fields: &[S, S, S],
        certificate_private_fields: &[S, S],
    },
    KeyType {
        name: "ecdsa-sha2-nistp521",
        public_fields: 2,
        short_name: "ECDSA",
        certificate_name: "ecdsa-sha2-nistp521-cert-v01@openssh.com",
        private_fields: &[S, S, S],
        certificate_private_fields: &[S, S],
    },
    // Public key, private key; the public key is repeated after a
    // certificate.
    KeyType {
        name: "ssh-ed25519",
        public_fields: 1,
        short_name: "ED25519",
        certificate_name: "ssh-ed25519-cert-v01@openssh.com",
        private_fields: &[S, S],
        certificate_private_fields: &[S, S, S],
    },
    // Curve, public point, then the security key's fields; a certificate
    // holds the first two.
    KeyType {
        name: "sk-ecdsa-sha2-nistp256@openssh.com",
        public_fields: 3,
        short_name: "ECDSA-SK",
        certificate_name: "sk-ecdsa-sha2-nistp256-cert-v01@openssh.com",
        private_fields: security_key_fields!(S, S),
        certificate_private_fields: security_key_fields!(S),
    },
    // Public key, then the security key's fields; the public key is
    // repeated after a certificate.
    KeyType {
        name: "sk-ssh-ed25519@openssh.com",
        public_fields: 2,
        short_name: "ED25519-SK",
        certificate_name: "sk-ssh-ed25519-cert-v01@openssh.com",
        private_fields: security_key_fields!(S),
        certificate_private_fields: security_key_fields!(S, S),
    },
    // Public key, private key; a certificate holds the public key, so
    // only the private key follows it (OpenSSH 10.6p2 `ssh-mldsa-eddsa.c`,
    // `ssh_mldsa44_ed25519_deserialize_private`). Its certificate name is
    // not formed like the others'.
    KeyType {
        name: "ssh-mldsa44-ed25519",
        public_fields: 1,
        short_name: "MLDSA44-ED25519",
        certificate_name: "ssh-mldsa44-ed25519-cert",
        private_fields: &[S, S],
        certificate_private_fields: &[S, S],
    },
];

/// Whether a key type's name is that of the plain key or its certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyForm {
    Plain,
    Certificate,
}

/// The key type named `name`, and which of its forms `name` names.
pub fn find(name: &str) -> Option<(&'static KeyType, KeyForm)> {
    let name = ALIASES
        .iter()
        .find_map(|&(alias, canonical)| (alias == name).then_some(canonical))
        .unwrap_or(name);
    KEY_TYPES.iter().find_map(|key_type| {
        if key_type.name == name {
            Some((key_type, KeyForm::Plain))
        } else if key_type.certificate_name == name {
            Some((key_type, KeyForm::Certificate))
        } else {
            None
        }
    })
}

/// Other names `sshkey_type_from_name` takes for a type, and the type's own
/// name: the signature-only names (`.sigonly = 1` in the `sshkey_impl`
/// tables of OpenSSH 10.6p2 `ssh-rsa.c` and `ssh-ecdsa-sk.c`). A key under
/// one of them is written back under its type's own name, the first in
/// `keyimpls` with its type (`to_blob_buf` and `sshkey_impl_from_type_nid`
/// in `sshkey.c`).
const ALIASES: &[(&str, &str)] = &[
    ("rsa-sha2-256", "ssh-rsa"),
    ("rsa-sha2-512", "ssh-rsa"),
    (
        "rsa-sha2-256-cert-v01@openssh.com",
        "ssh-rsa-cert-v01@openssh.com",
    ),
    (
        "rsa-sha2-512-cert-v01@openssh.com",
        "ssh-rsa-cert-v01@openssh.com",
    ),
    (
        "webauthn-sk-ecdsa-sha2-nistp256@openssh.com",
        "sk-ecdsa-sha2-nistp256@openssh.com",
    ),
    (
        "webauthn-sk-ecdsa-sha2-nistp256-cert-v01@openssh.com",
        "sk-ecdsa-sha2-nistp256-cert-v01@openssh.com",
    ),
];

/// The fields of a private key of type `name` after the name.
pub fn private_fields(name: &str) -> Option<&'static [KeyField]> {
    find(name).map(|(key_type, form)| match form {
        KeyForm::Plain => key_type.private_fields,
        KeyForm::Certificate => key_type.certificate_private_fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_finds_one_key_type() {
        let names: Vec<&str> = KEY_TYPES
            .iter()
            .flat_map(|key_type| [key_type.name, key_type.certificate_name])
            .collect();
        for name in &names {
            assert_eq!(names.iter().filter(|n| *n == name).count(), 1, "{name}");
        }
        assert_eq!(
            find("ssh-ed25519-cert-v01@openssh.com").map(|(t, form)| (t.name, form)),
            Some(("ssh-ed25519", KeyForm::Certificate))
        );
        assert!(find("made-up@example.org").is_none());
        // Every alias names a type in the table.
        for (alias, _) in ALIASES {
            assert!(find(alias).is_some(), "{alias}");
        }
        assert_eq!(
            find("rsa-sha2-512-cert-v01@openssh.com").map(|(t, form)| (t.name, form)),
            Some(("ssh-rsa", KeyForm::Certificate))
        );
    }
}
