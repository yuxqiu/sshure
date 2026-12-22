//! Describing a public key the way `ssh-keygen -l` does.

use base64ct::{Base64Unpadded, Encoding};
use sha2::{Digest, Sha256};
use ssh_encoding::{Decode, Encode};

use super::key_type::{self, KeyForm};
use crate::terminal_protocol::KeyName;

/// The suffix OpenSSH gives certificate types (`PROTOCOL.certkeys`); a type
/// sshure does not know is taken for a certificate if it ends in it.
const CERTIFICATE_SUFFIX: &str = "-cert-v01@openssh.com";

/// The algorithm and SHA-256 fingerprint of the key in `key_blob` (a public
/// key or certificate, as in a sign request or a host key).
pub fn name(key_blob: &[u8]) -> Result<KeyName, String> {
    let not_valid = |e: &dyn std::fmt::Display| format!("the key is not valid: {e}");
    let type_name = String::decode(&mut &key_blob[..]).map_err(|e| not_valid(&e))?;
    // OpenSSH hashes the key as it writes it back: under its type's own
    // name, and a certificate as its plain key (`sshkey_fingerprint_raw`
    // with `force_plain`, OpenSSH 10.6p2 `sshkey.c`). A type sshure does not
    // know is hashed as it came, and shown by its full name. The name
    // shown is the one `ssh-keygen -l` shows.
    let (plain_blob, algorithm) = match key_type::find(&type_name) {
        Some((key_type, form)) => (
            plain_key(key_blob, key_type, form).map_err(|e| not_valid(&e))?,
            shown_name(key_type, form),
        ),
        None if type_name.ends_with(CERTIFICATE_SUFFIX) => {
            return Err(format!(
                "sshure does not know the certificate type {type_name}"
            ));
        }
        None => (key_blob.to_vec(), type_name),
    };
    // `SHA256:` and base64 without padding, as `fingerprint_b64` in OpenSSH
    // 10.6p2 `sshkey.c` writes it.
    let fingerprint = format!(
        "SHA256:{}",
        Base64Unpadded::encode_string(&Sha256::digest(plain_blob))
    );
    Ok(KeyName {
        algorithm,
        fingerprint,
    })
}

/// The name `ssh-keygen -l` shows for a key of `key_type`, or for its
/// certificate.
fn shown_name(key_type: &key_type::KeyType, form: KeyForm) -> String {
    match form {
        KeyForm::Plain => key_type.short_name.to_owned(),
        KeyForm::Certificate => format!("{}-CERT", key_type.short_name),
    }
}

/// The plain key in `key_blob`, of type `key_type`, as OpenSSH writes it:
/// the type's own name, then the public fields that follow the type name
/// (and a certificate's nonce) in `key_blob` (`sshkey_from_blob_internal`
/// and `to_blob_buf` in OpenSSH 10.6p2 `sshkey.c`). The rest of a
/// certificate (its validity, principals and signature) is not read.
fn plain_key(
    key_blob: &[u8],
    key_type: &key_type::KeyType,
    form: KeyForm,
) -> Result<Vec<u8>, ssh_encoding::Error> {
    let mut reader = key_blob;
    String::decode(&mut reader)?;
    if form == KeyForm::Certificate {
        Vec::<u8>::decode(&mut reader)?;
    }
    let mut plain = Vec::new();
    key_type.name.encode(&mut plain)?;
    for _ in 0..key_type.public_fields {
        Vec::<u8>::decode(&mut reader)?.encode(&mut plain)?;
    }
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_encoding::Encode;
    use ssh_key::PublicKey;

    #[test]
    fn an_rsa_key_under_a_signature_name_gets_its_rsa_fingerprint() {
        let blob = |name: &str| {
            let mut blob = Vec::new();
            for field in [name.as_bytes(), &[1, 0, 1], &[0, 0xc3, 0x5f, 0x21]] {
                field.encode(&mut blob).unwrap();
            }
            blob
        };
        let rsa = name(&blob("ssh-rsa")).unwrap();
        for alias in ["rsa-sha2-256", "rsa-sha2-512"] {
            let described = name(&blob(alias)).unwrap();
            assert_eq!(described, rsa, "{alias}");
        }
    }

    #[test]
    fn a_webauthn_key_gets_its_security_key_fingerprint() {
        // Curve, public point, application.
        let blob = |name: &str| {
            let mut blob = Vec::new();
            for field in [name.as_bytes(), b"nistp256", &[4; 65], b"ssh:"] {
                field.encode(&mut blob).unwrap();
            }
            blob
        };
        let sk = name(&blob("sk-ecdsa-sha2-nistp256@openssh.com")).unwrap();
        let webauthn = name(&blob("webauthn-sk-ecdsa-sha2-nistp256@openssh.com")).unwrap();
        assert_eq!(webauthn, sk);
        assert_eq!(sk.algorithm, "ECDSA-SK");
    }

    /// A made-up key, and its fingerprint as `ssh-keygen -l` (OpenSSH
    /// 10.6p2) prints it.
    const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIC1DoTHsnVp9kZKFO4ACiCykB3z0tcK8REZm4Bo97J9i demo@laptop";
    const FINGERPRINT: &str = "SHA256:v9zelGIb+HHtQUGZ5WRdi2GvfAZVKvyrx6jwzw3IBl8";

    #[test]
    fn a_key_is_described_as_ssh_keygen_lists_it() {
        let mut blob = Vec::new();
        PublicKey::from_openssh(PUBLIC_KEY)
            .unwrap()
            .key_data()
            .encode(&mut blob)
            .unwrap();
        assert_eq!(
            name(&blob),
            Ok(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: FINGERPRINT.to_owned(),
            })
        );
    }

    /// `PUBLIC_KEY` signed by a made-up CA (`ssh-keygen -s ca -I demo -n
    /// demo -V always:forever`, OpenSSH 10.6p2), without its type prefix and
    /// comment. `ssh-keygen -l` gives it `FINGERPRINT`, the plain key's.
    const CERTIFICATE: &str = "AAAAIHNzaC1lZDI1NTE5LWNlcnQtdjAxQG9wZW5zc2guY29tAAAAIA++xO65E8Os4x+PPkuIbkpUwq10Vg3+3skEG2zlSKQAAAAAIC1DoTHsnVp9kZKFO4ACiCykB3z0tcK8REZm4Bo97J9iAAAAAAAAAAAAAAABAAAABGRlbW8AAAAIAAAABGRlbW8AAAAAAAAAAP//////////AAAAAAAAAIIAAAAVcGVybWl0LVgxMS1mb3J3YXJkaW5nAAAAAAAAABdwZXJtaXQtYWdlbnQtZm9yd2FyZGluZwAAAAAAAAAWcGVybWl0LXBvcnQtZm9yd2FyZGluZwAAAAAAAAAKcGVybWl0LXB0eQAAAAAAAAAOcGVybWl0LXVzZXItcmMAAAAAAAAAAAAAADMAAAALc3NoLWVkMjU1MTkAAAAgxrmO/lDdDZ4hZwIoMSO1ybB14sAfnJAMTzWB3v6aUYgAAABTAAAAC3NzaC1lZDI1NTE5AAAAQOUSRLgf1vz9sv5DuOfl/WBpJO62IIfsqEHrhz39aVlYd+gnAPTecHpxtescapgC6WQnofvL6a3iDrF9pHQMqQI=";

    #[test]
    fn a_certificate_is_described_by_its_plain_key() {
        let blob = base64ct::Base64::decode_vec(CERTIFICATE).unwrap();
        assert_eq!(
            name(&blob),
            Ok(KeyName {
                algorithm: "ED25519-CERT".to_owned(),
                fingerprint: FINGERPRINT.to_owned(),
            })
        );
    }

    /// Runs `ssh-keygen` in `dir` with `args`; it must succeed. Returns what
    /// it printed.
    fn ssh_keygen(dir: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("ssh-keygen")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("running ssh-keygen");
        assert!(output.status.success(), "ssh-keygen {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Every type `ssh-keygen` makes without a security key, as a
    /// certificate valid forever (its default), against `ssh-keygen -l`.
    #[test]
    fn certificates_of_every_type_get_ssh_keygens_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        ssh_keygen(dir, &["-q", "-t", "ed25519", "-N", "", "-f", "ca"]);
        for (key_type, bits) in [
            ("rsa", "2048"),
            ("ecdsa", "256"),
            ("ecdsa", "384"),
            ("ecdsa", "521"),
            ("ed25519", "0"),
            ("mldsa44-ed25519", "0"),
        ] {
            let name = format!("{key_type}{bits}");
            let mut args = vec![
                "-q",
                "-t",
                key_type,
                "-N",
                "",
                "-C",
                "demo@laptop",
                "-f",
                &name,
            ];
            if bits != "0" {
                args.extend(["-b", bits]);
            }
            ssh_keygen(dir, &args);
            ssh_keygen(
                dir,
                &["-q", "-s", "ca", "-I", "demo", &format!("{name}.pub")],
            );
            let certificate = format!("{name}-cert.pub");
            let listed = ssh_keygen(dir, &["-l", "-f", &certificate]);
            let expected = listed.split(' ').nth(1).unwrap();
            let line = std::fs::read_to_string(dir.join(&certificate)).unwrap();
            let blob = base64ct::Base64::decode_vec(line.split(' ').nth(1).unwrap()).unwrap();
            let described = super::name(&blob).unwrap();
            assert_eq!(described.fingerprint, expected, "{name}");
            assert!(
                listed
                    .trim_end()
                    .ends_with(&format!("({})", described.algorithm)),
                "{listed}"
            );
        }
    }

    #[test]
    fn a_blob_that_is_not_a_key_is_an_error() {
        assert!(name(b"not a key").is_err());
    }

    #[test]
    fn key_types_get_ssh_keygen_short_names() {
        for (type_name, short) in [
            ("ssh-rsa", "RSA"),
            ("ecdsa-sha2-nistp384", "ECDSA"),
            ("ssh-ed25519", "ED25519"),
            ("sk-ssh-ed25519@openssh.com", "ED25519-SK"),
            ("sk-ssh-ed25519-cert-v01@openssh.com", "ED25519-SK-CERT"),
            ("ssh-ed25519-cert-v01@openssh.com", "ED25519-CERT"),
            (
                "sk-ecdsa-sha2-nistp256-cert-v01@openssh.com",
                "ECDSA-SK-CERT",
            ),
            ("ssh-mldsa44-ed25519", "MLDSA44-ED25519"),
            ("ssh-mldsa44-ed25519-cert", "MLDSA44-ED25519-CERT"),
        ] {
            let (key_type, form) = key_type::find(type_name).unwrap();
            assert_eq!(shown_name(key_type, form), short, "{type_name}");
        }
        // A type sshure does not know is shown by its full name.
        let mut unknown = Vec::new();
        "made-up@example.org".encode(&mut unknown).unwrap();
        let key = name(&unknown).unwrap();
        assert_eq!(key.algorithm, "made-up@example.org");
    }
}
