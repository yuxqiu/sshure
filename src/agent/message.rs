//! What the agent does with each SSH agent message. Formats are those
//! OpenSSH 10.6p2 uses (`ssh-agent.c`); the wire format and message
//! numbers are in `crate::agent_protocol`.

use std::borrow::Cow;

use ssh_encoding::{Decode, Reader};

use super::key_type::{self, KeyField};
use crate::agent_protocol::*;

/// A message that uses keys or takes them away, as the person is asked
/// about it. Unlocking (`SSH_AGENTC_UNLOCK`) and listing keys are not asked
/// about: they give nothing away.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// `SSH2_AGENTC_SIGN_REQUEST`.
    Sign { key_blob: Vec<u8> },
    /// `SSH2_AGENTC_REMOVE_IDENTITY`.
    Remove { key_blob: Vec<u8> },
    /// `SSH2_AGENTC_REMOVE_ALL_IDENTITIES`, or the protocol 1
    /// `SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES`, which OpenSSH 10.6p2
    /// `ssh-agent.c` `process_message` also sends to
    /// `process_remove_all_identities`.
    RemoveAll,
    /// `SSH_AGENTC_REMOVE_SMARTCARD_KEY`.
    RemoveSmartcard { provider: String },
    /// `SSH_AGENTC_LOCK`.
    Lock,
}

/// What the agent does with a message from a client.
#[derive(Debug, PartialEq, Eq)]
pub enum Handling<'a> {
    /// Send this to the backend and pass its reply back.
    Forward(Cow<'a, [u8]>),
    /// Ask a person first, and forward the message only if they allow it.
    Confirm(Asked),
    /// Answer `SSH_AGENT_FAILURE` without asking the backend.
    Refuse(String),
}

pub fn handling(message: &[u8]) -> Handling<'_> {
    // OpenSSH 10.6p2 `ssh-agent.c` `process_message` waits for a type byte
    // (5 bytes with the length) before it answers, so an empty message
    // forwarded would never get a reply.
    let Some((&message_type, contents)) = message.split_first() else {
        return Handling::Refuse("an empty message has no type".to_owned());
    };
    let added = match message_type {
        // The contents as OpenSSH 10.6p2 `authfd.c` writes them; only what
        // the person is shown is read, the backend checks the rest.
        // string key_blob, string data, uint32 flags.
        SSH2_AGENTC_SIGN_REQUEST => {
            return asked(contents, |key_blob| Asked::Sign { key_blob });
        }
        // string key_blob (`ssh_remove_identity`).
        SSH2_AGENTC_REMOVE_IDENTITY => {
            return asked(contents, |key_blob| Asked::Remove { key_blob });
        }
        SSH2_AGENTC_REMOVE_ALL_IDENTITIES | SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES => {
            return Handling::Confirm(Asked::RemoveAll);
        }
        // string provider, string PIN (`ssh_update_card`).
        SSH_AGENTC_REMOVE_SMARTCARD_KEY => {
            return asked(contents, |provider| Asked::RemoveSmartcard {
                provider: String::from_utf8_lossy(&provider).into_owned(),
            });
        }
        SSH_AGENTC_LOCK => return Handling::Confirm(Asked::Lock),
        // OpenSSH 10.6p2 `ssh-agent.c` reads constraints after the key in
        // plain adds too (`process_message` sends 17 and 25 to
        // `process_add_identity`, 20 and 26 to `process_add_smartcard_key`).
        SSH2_AGENTC_ADD_IDENTITY | SSH2_AGENTC_ADD_ID_CONSTRAINED => Added::Key,
        SSH_AGENTC_ADD_SMARTCARD_KEY | SSH_AGENTC_ADD_SMARTCARD_KEY_CONSTRAINED => Added::Smartcard,
        _ => return Handling::Forward(Cow::Borrowed(message)),
    };
    match without_confirm(added, contents) {
        Ok(None) => Handling::Forward(Cow::Borrowed(message)),
        Ok(Some(kept)) => Handling::Forward(Cow::Owned([&[message_type][..], &kept].concat())),
        Err(reason) => Handling::Refuse(format!(
            "cannot read an added key's constraints, which are checked for confirm: {reason}"
        )),
    }
}

/// The host key a `session-bind@openssh.com` extension binds the
/// connection to, when it binds it for agent forwarding: `ssh -A` sends
/// one on each agent connection it forwards, with the key of the host it
/// forwards to (OpenSSH 10.6p2 `PROTOCOL.agent`, section 1: string
/// hostkey, string session identifier, string signature, bool
/// is_forwarding; `clientloop.c` `client_request_agent`). `None` for any
/// other message, for a bind for logging in, and for one that does not
/// parse, which the backend refuses.
fn forwarding_bind(request: &[u8]) -> Option<Vec<u8>> {
    let (&SSH_AGENTC_EXTENSION, mut reader) = request.split_first()? else {
        return None;
    };
    if String::decode(&mut reader).ok()? != "session-bind@openssh.com" {
        return None;
    }
    let host_key = Vec::<u8>::decode(&mut reader).ok()?;
    let _session_id = Vec::<u8>::decode(&mut reader).ok()?;
    let _signature = Vec::<u8>::decode(&mut reader).ok()?;
    let is_forwarding = u8::decode(&mut reader).ok()?;
    (is_forwarding != 0).then_some(host_key)
}

/// The host key a connection is now bound to for forwarding, after the
/// backend answered `request` with `reply`: a forwarding bind
/// (`forwarding_bind`) that the backend accepted, having checked the host
/// key's signature over the session id (OpenSSH 10.6p2 `ssh-agent.c`
/// `process_ext_session_bind`).
pub fn bound_for_forwarding(request: &[u8], reply: &[u8]) -> Option<Vec<u8>> {
    if reply != [SSH_AGENT_SUCCESS] {
        return None;
    }
    forwarding_bind(request)
}

/// The message whose contents start with a string, as `asked` makes of
/// that string, or a refusal if they do not.
fn asked(contents: &[u8], asked: impl FnOnce(Vec<u8>) -> Asked) -> Handling<'static> {
    match Vec::<u8>::decode(&mut &contents[..]) {
        Ok(first) => Handling::Confirm(asked(first)),
        Err(e) => Handling::Refuse(format!("the message is not valid: {e}")),
    }
}

/// What an add-key message adds.
#[derive(Clone, Copy)]
enum Added {
    /// A private key (17, 25).
    Key,
    /// The keys of a PKCS#11 provider (20, 26).
    Smartcard,
}

/// The contents of an add-key message (after its type) with the confirm
/// constraint removed and every other part kept byte for byte; `None` if it
/// has no confirm constraint. sshure asks before each signature itself;
/// with the constraint, `ssh-agent` would also open its own window.
fn without_confirm(added: Added, contents: &[u8]) -> Result<Option<Vec<u8>>, AddKeyError> {
    // The key comes first, then the constraints, which carry no length of
    // their own: the key has to be read to find where they start.
    let mut rest = contents;
    match added {
        Added::Key => skip_private_key(&mut rest)?,
        Added::Smartcard => {
            // The provider and the PIN, as OpenSSH 10.6p2 `ssh-agent.c`
            // `process_add_smartcard_key` reads them.
            for _ in 0..2 {
                rest.drain_prefixed()?;
            }
        }
    }
    let mut kept = contents[..contents.len() - rest.len()].to_vec();
    let mut found_confirm = false;
    while !rest.is_empty() {
        let constraint_start = rest;
        let is_confirm = skip_constraint(&mut rest)?;
        found_confirm |= is_confirm;
        if !is_confirm {
            kept.extend_from_slice(&constraint_start[..constraint_start.len() - rest.len()]);
        }
    }
    Ok(found_confirm.then_some(kept))
}

/// Why an add-key message cannot be read to its constraints.
#[derive(Debug)]
enum AddKeyError {
    Encoding(ssh_encoding::Error),
    UnknownKeyType(String),
    UnknownConstraint(u8),
    UnknownExtension(String),
}

impl From<ssh_encoding::Error> for AddKeyError {
    fn from(error: ssh_encoding::Error) -> Self {
        AddKeyError::Encoding(error)
    }
}

impl std::fmt::Display for AddKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AddKeyError::Encoding(e) => write!(f, "{e}"),
            AddKeyError::UnknownKeyType(name) => write!(f, "unknown key type {name}"),
            AddKeyError::UnknownConstraint(number) => write!(f, "unknown constraint {number}"),
            AddKeyError::UnknownExtension(name) => {
                write!(f, "unknown constraint extension {name:?}")
            }
        }
    }
}

/// Reads past the key and its comment at the start of an
/// add-key message, as OpenSSH 10.6p2
/// `ssh-agent.c` `process_add_identity` reads them. The fields are skipped,
/// not decoded: OpenSSH writes an mpint in as few bytes as it needs
/// (`sshbuf_put_bignum2_bytes`), which a decoder expecting a fixed size
/// refuses.
fn skip_private_key(reader: &mut &[u8]) -> Result<(), AddKeyError> {
    let type_name = String::decode(reader)?;
    let fields =
        key_type::private_fields(&type_name).ok_or(AddKeyError::UnknownKeyType(type_name))?;
    for field in fields {
        match field {
            KeyField::String => {
                reader.drain_prefixed()?;
            }
            KeyField::Byte => {
                u8::decode(reader)?;
            }
        }
    }
    // The comment.
    reader.drain_prefixed()?;
    Ok(())
}

/// Reads past one key constraint; whether it is the confirm constraint.
/// Follows OpenSSH 10.6p2 `ssh-agent.c` `parse_key_constraints` and
/// `parse_key_constraint_extension`, which reject any constraint or
/// extension not listed here, so nothing else can reach a working agent.
fn skip_constraint(reader: &mut &[u8]) -> Result<bool, AddKeyError> {
    match u8::decode(reader)? {
        SSH_AGENT_CONSTRAIN_LIFETIME => {
            u32::decode(reader)?;
        }
        SSH_AGENT_CONSTRAIN_CONFIRM => return Ok(true),
        SSH_AGENT_CONSTRAIN_EXTENSION => {
            let name = String::decode(reader)?;
            match name.as_str() {
                "sk-provider@openssh.com" | "restrict-destination-v00@openssh.com" => {
                    reader.drain_prefixed()?;
                }
                "associated-certs-v00@openssh.com" => {
                    u8::decode(reader)?;
                    reader.drain_prefixed()?;
                }
                _ => return Err(AddKeyError::UnknownExtension(name)),
            }
        }
        other => return Err(AddKeyError::UnknownConstraint(other)),
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_encoding::Encode;
    use ssh_key::private::{Ed25519Keypair, KeypairData};

    /// `SSH2_AGENTC_ADD_ID_CONSTRAINED` for a made-up Ed25519 key, followed
    /// by `constraints` as they go on the wire.
    fn add_key(constraints: &[u8]) -> Vec<u8> {
        // The key, then its comment (OpenSSH 10.6p2 `PROTOCOL.agent`).
        let key = KeypairData::Ed25519(Ed25519Keypair::from_seed(&[7; 32]));
        let mut message = vec![SSH2_AGENTC_ADD_ID_CONSTRAINED];
        key.encode(&mut message).unwrap();
        "demo@laptop".encode(&mut message).unwrap();
        message.extend_from_slice(constraints);
        message
    }

    fn extension(name: &str, body: &[u8]) -> Vec<u8> {
        [
            &[SSH_AGENT_CONSTRAIN_EXTENSION][..],
            &ssh_string(name),
            body,
        ]
        .concat()
    }

    const LIFETIME_60: &[u8] = &[SSH_AGENT_CONSTRAIN_LIFETIME, 0, 0, 0, 60];
    const CONFIRM: &[u8] = &[SSH_AGENT_CONSTRAIN_CONFIRM];

    #[test]
    fn confirm_is_removed_and_other_constraints_kept() {
        let destination = extension(
            "restrict-destination-v00@openssh.com",
            &ssh_string("made-up destination"),
        );
        let with_confirm = add_key(&[LIFETIME_60, CONFIRM, &destination].concat());
        let without = add_key(&[LIFETIME_60, &destination].concat());
        assert_eq!(
            handling(&with_confirm),
            Handling::Forward(Cow::Owned(without))
        );
    }

    #[test]
    fn a_key_with_only_confirm_is_added_without_constraints() {
        assert_eq!(
            handling(&add_key(CONFIRM)),
            Handling::Forward(Cow::Owned(add_key(&[])))
        );
    }

    #[test]
    fn confirm_is_removed_from_plain_adds_too() {
        let as_type = |message_type: u8, mut message: Vec<u8>| {
            message[0] = message_type;
            message
        };
        assert_eq!(
            handling(&as_type(SSH2_AGENTC_ADD_IDENTITY, add_key(CONFIRM))),
            Handling::Forward(Cow::Owned(as_type(SSH2_AGENTC_ADD_IDENTITY, add_key(&[]))))
        );
        let smartcard = |constraints: &[u8]| {
            [
                &[SSH_AGENTC_ADD_SMARTCARD_KEY][..],
                &ssh_string("/made/up/pkcs11.so"),
                &ssh_string("1234"),
                constraints,
            ]
            .concat()
        };
        assert_eq!(
            handling(&smartcard(CONFIRM)),
            Handling::Forward(Cow::Owned(smartcard(&[])))
        );
    }

    #[test]
    fn a_key_without_confirm_is_forwarded_as_it_is() {
        let message = add_key(LIFETIME_60);
        assert_eq!(
            handling(&message),
            Handling::Forward(Cow::Borrowed(message.as_slice()))
        );
    }

    #[test]
    fn a_smartcard_key_loses_confirm_and_keeps_its_certificates() {
        let smartcard = |constraints: &[u8]| {
            [
                &[SSH_AGENTC_ADD_SMARTCARD_KEY_CONSTRAINED][..],
                &ssh_string("/made/up/pkcs11.so"),
                &ssh_string("1234"),
                constraints,
            ]
            .concat()
        };
        // associated-certs carries a flag and then a string.
        let certificates = extension(
            "associated-certs-v00@openssh.com",
            &[&[1][..], &ssh_string("made-up certificates")].concat(),
        );
        assert_eq!(
            handling(&smartcard(&[CONFIRM, &certificates].concat())),
            Handling::Forward(Cow::Owned(smartcard(&certificates)))
        );
    }

    #[test]
    fn a_constraint_that_cannot_be_read_refuses_the_key() {
        let unknown_extension = extension("made-up@example.org", &ssh_string(""));
        let truncated_lifetime = [SSH_AGENT_CONSTRAIN_LIFETIME, 0];
        for constraints in [&[3][..], &unknown_extension, &truncated_lifetime] {
            let Handling::Refuse(reason) = handling(&add_key(&[CONFIRM, constraints].concat()))
            else {
                panic!("{constraints:?} was not refused");
            };
            assert!(
                reason.starts_with("cannot read an added key's constraints"),
                "{reason}"
            );
        }
    }

    /// `SSH2_AGENTC_ADD_ID_CONSTRAINED` for a key of `type_name` with
    /// made-up `fields`, followed by `constraints`.
    fn add_key_of_type(type_name: &str, fields: &[Vec<u8>], constraints: &[u8]) -> Vec<u8> {
        [
            vec![SSH2_AGENTC_ADD_ID_CONSTRAINED],
            ssh_string(type_name),
            fields.concat(),
            ssh_string("demo@laptop"),
            constraints.to_vec(),
        ]
        .concat()
    }

    #[test]
    fn confirm_is_removed_from_keys_whose_fields_have_any_length() {
        // OpenSSH writes a P-521 scalar with a leading zero byte as 65
        // bytes, not 66; a certificate key starts with the certificate.
        let keys = [
            (
                "ecdsa-sha2-nistp521",
                vec![
                    ssh_string("nistp521"),
                    ssh_string([4; 133]),
                    ssh_string([1; 65]),
                ],
            ),
            (
                "ssh-ed25519-cert-v01@openssh.com",
                vec![
                    ssh_string("made-up certificate"),
                    ssh_string([2; 32]),
                    ssh_string([3; 64]),
                ],
            ),
            (
                "sk-ssh-ed25519@openssh.com",
                vec![
                    ssh_string([2; 32]),
                    ssh_string("ssh:"),
                    vec![1],
                    ssh_string("made-up handle"),
                    ssh_string(""),
                ],
            ),
        ];
        for (type_name, fields) in keys {
            assert_eq!(
                handling(&add_key_of_type(
                    type_name,
                    &fields,
                    &[CONFIRM, LIFETIME_60].concat()
                )),
                Handling::Forward(Cow::Owned(add_key_of_type(type_name, &fields, LIFETIME_60))),
                "{type_name}"
            );
        }
    }

    /// The extension `name` with a session bind's fields (OpenSSH 10.6p2
    /// `PROTOCOL.agent`, section 1), for forwarding if `forwarding` is 1.
    fn bind(name: &str, forwarding: u8) -> Vec<u8> {
        [
            &[SSH_AGENTC_EXTENSION][..],
            &ssh_string(name),
            &ssh_string("made-up host key"),
            &ssh_string("made-up session id"),
            &ssh_string("made-up signature"),
            &[forwarding],
        ]
        .concat()
    }

    #[test]
    fn only_a_bind_for_forwarding_gives_its_host_key() {
        let forwarding = bind("session-bind@openssh.com", 1);
        assert_eq!(
            forwarding_bind(&forwarding),
            Some(b"made-up host key".to_vec())
        );
        // For logging in, another extension, cut short, or not an extension.
        assert_eq!(forwarding_bind(&bind("session-bind@openssh.com", 0)), None);
        assert_eq!(forwarding_bind(&bind("made-up@example.org", 1)), None);
        assert_eq!(forwarding_bind(&forwarding[..forwarding.len() - 1]), None);
        assert_eq!(forwarding_bind(&[SSH2_AGENTC_REQUEST_IDENTITIES]), None);
        // Counted only once the backend accepts it.
        assert_eq!(
            bound_for_forwarding(&forwarding, &[SSH_AGENT_SUCCESS]),
            Some(b"made-up host key".to_vec())
        );
        assert_eq!(
            bound_for_forwarding(&forwarding, &[SSH_AGENT_FAILURE]),
            None
        );
    }

    #[test]
    fn a_key_of_an_unknown_type_refuses_the_key() {
        let message = [
            &[SSH2_AGENTC_ADD_ID_CONSTRAINED][..],
            &ssh_string("made-up@example.org"),
            &ssh_string("public"),
            &ssh_string("private"),
            &ssh_string("demo@laptop"),
            CONFIRM,
        ]
        .concat();
        assert_eq!(
            handling(&message),
            Handling::Refuse(
                "cannot read an added key's constraints, which are checked for confirm: \
                 unknown key type made-up@example.org"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_sign_request_asks_about_its_key() {
        let message = [
            &[SSH2_AGENTC_SIGN_REQUEST][..],
            &ssh_string("key blob"),
            &ssh_string("data"),
            &[0, 0, 0, 0],
        ]
        .concat();
        assert_eq!(
            handling(&message),
            Handling::Confirm(Asked::Sign {
                key_blob: b"key blob".to_vec()
            })
        );
        assert!(matches!(
            handling(&[SSH2_AGENTC_SIGN_REQUEST, 0, 0]),
            Handling::Refuse(_)
        ));
    }

    #[test]
    fn removing_and_locking_keys_are_asked_about() {
        let remove = [&[SSH2_AGENTC_REMOVE_IDENTITY][..], &ssh_string("key blob")].concat();
        assert_eq!(
            handling(&remove),
            Handling::Confirm(Asked::Remove {
                key_blob: b"key blob".to_vec()
            })
        );
        for remove_all in [
            SSH2_AGENTC_REMOVE_ALL_IDENTITIES,
            SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES,
        ] {
            assert_eq!(handling(&[remove_all]), Handling::Confirm(Asked::RemoveAll));
        }
        let smartcard = [
            &[SSH_AGENTC_REMOVE_SMARTCARD_KEY][..],
            &ssh_string("/usr/lib/made-up-pkcs11.so"),
            &ssh_string(""),
        ]
        .concat();
        assert_eq!(
            handling(&smartcard),
            Handling::Confirm(Asked::RemoveSmartcard {
                provider: "/usr/lib/made-up-pkcs11.so".to_owned()
            })
        );
        let lock = [&[SSH_AGENTC_LOCK][..], &ssh_string("made-up password")].concat();
        assert_eq!(handling(&lock), Handling::Confirm(Asked::Lock));
    }

    #[test]
    fn other_messages_are_forwarded() {
        // A bind for forwarding passes on too; `forwarding_bind` reads it.
        let bind = bind("session-bind@openssh.com", 1);
        assert_eq!(handling(&bind), Handling::Forward(Cow::Borrowed(&bind[..])));
        // Listing keys, unlocking, and an extension.
        let unlock = [&[SSH_AGENTC_UNLOCK][..], &ssh_string("made-up password")].concat();
        let extension = [SSH_AGENTC_EXTENSION, 1, 2];
        for message in [&[SSH2_AGENTC_REQUEST_IDENTITIES][..], &unlock, &extension] {
            assert_eq!(handling(message), Handling::Forward(Cow::Borrowed(message)));
        }
    }

    #[test]
    fn an_empty_message_is_refused() {
        assert!(matches!(handling(&[]), Handling::Refuse(_)));
    }
}
