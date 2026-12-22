//! The SSH agent protocol's wire format: framing, strings and message
//! numbers, as OpenSSH 10.6p2 uses them (`authfd.h`, `ssh-agent.c`) and
//! draft-ietf-sshm-ssh-agent-16 describes. The agent, the wrapper's
//! registration and the tests all use it.

use std::io::{self, Read, Write};

/// The longest message read from a client or the backend: OpenSSH 10.6p2's
/// own limits, `AGENT_MAX_LEN` (`ssh-agent.c`, requests) and
/// `MAX_AGENT_REPLY_LEN` (`authfd.c`, replies), both 256 KiB.
const MAX_MESSAGE_LEN: usize = 256 * 1024;

// Message numbers, from OpenSSH 10.6p2 `authfd.h`.
pub const SSH_AGENT_FAILURE: u8 = 5;
pub const SSH_AGENT_SUCCESS: u8 = 6;
pub const SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES: u8 = 9;
pub const SSH2_AGENTC_REQUEST_IDENTITIES: u8 = 11;
pub const SSH2_AGENT_IDENTITIES_ANSWER: u8 = 12;
pub const SSH2_AGENTC_SIGN_REQUEST: u8 = 13;
pub const SSH2_AGENT_SIGN_RESPONSE: u8 = 14;
pub const SSH2_AGENTC_ADD_IDENTITY: u8 = 17;
pub const SSH2_AGENTC_REMOVE_IDENTITY: u8 = 18;
pub const SSH2_AGENTC_REMOVE_ALL_IDENTITIES: u8 = 19;
pub const SSH_AGENTC_ADD_SMARTCARD_KEY: u8 = 20;
pub const SSH_AGENTC_REMOVE_SMARTCARD_KEY: u8 = 21;
pub const SSH_AGENTC_LOCK: u8 = 22;
pub const SSH_AGENTC_UNLOCK: u8 = 23;
pub const SSH2_AGENTC_ADD_ID_CONSTRAINED: u8 = 25;
pub const SSH_AGENTC_ADD_SMARTCARD_KEY_CONSTRAINED: u8 = 26;
/// An extension request and its reply (draft-ietf-sshm-ssh-agent-16, 6.1).
pub const SSH_AGENTC_EXTENSION: u8 = 27;
pub const SSH_AGENT_EXTENSION_RESPONSE: u8 = 29;

// Key constraints, from OpenSSH 10.6p2 `authfd.h`.
pub const SSH_AGENT_CONSTRAIN_LIFETIME: u8 = 1;
pub const SSH_AGENT_CONSTRAIN_CONFIRM: u8 = 2;
pub const SSH_AGENT_CONSTRAIN_EXTENSION: u8 = 255;

/// An SSH `string`: its length (four bytes, big-endian), then its bytes.
pub fn ssh_string(bytes: impl AsRef<[u8]>) -> Vec<u8> {
    let bytes = bytes.as_ref();
    let len = u32::try_from(bytes.len()).expect("strings here are shorter than 4 GiB");
    [&len.to_be_bytes()[..], bytes].concat()
}

/// Reads one message (its type byte and contents, without the length).
/// `None` when the peer closed the connection between messages.
pub fn read(stream: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0; 4];
    match stream.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a message of {len} bytes is longer than the limit of {MAX_MESSAGE_LEN}"),
        ));
    }
    let mut message = vec![0; len];
    stream.read_exact(&mut message)?;
    Ok(Some(message))
}

/// Writes one message (its type byte and contents), with its length.
pub fn write(stream: &mut impl Write, message: &[u8]) -> io::Result<()> {
    stream.write_all(&ssh_string(message))
}

/// Sends `message` to an agent and reads its reply.
pub fn exchange(agent: &mut (impl Read + Write), message: &[u8]) -> io::Result<Vec<u8>> {
    write(agent, message)?;
    read(agent)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the agent closed the connection without a reply",
        )
    })
}

/// One key an agent lists.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub key_blob: Vec<u8>,
    /// The key's comment, as UTF-8 with any other bytes replaced.
    pub comment: String,
}

/// The keys an agent lists in `answer`, its reply to
/// `SSH2_AGENTC_REQUEST_IDENTITIES`: a count, then for each key string
/// key_blob, string comment (OpenSSH 10.6p2 `PROTOCOL.agent`).
pub fn identities(answer: &[u8]) -> Result<Vec<Identity>, String> {
    use ssh_encoding::Decode;
    let Some((&SSH2_AGENT_IDENTITIES_ANSWER, mut reader)) = answer.split_first() else {
        return Err(format!(
            "the agent answered the request for its keys with message {:?}",
            answer.first()
        ));
    };
    let not_valid = |e: ssh_encoding::Error| format!("the agent's list of keys is not valid: {e}");
    let count = u32::decode(&mut reader).map_err(not_valid)?;
    // Read one by one rather than allocated for `count`, which the agent
    // sends.
    let mut keys = Vec::new();
    for _ in 0..count {
        let key_blob = Vec::<u8>::decode(&mut reader).map_err(not_valid)?;
        let comment = Vec::<u8>::decode(&mut reader).map_err(not_valid)?;
        keys.push(Identity {
            key_blob,
            comment: String::from_utf8_lossy(&comment).into_owned(),
        });
    }
    Ok(keys)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `SSH2_AGENT_IDENTITIES_ANSWER` listing `keys` (blob, comment).
    pub(crate) fn identities_answer(keys: &[(&[u8], &str)]) -> Vec<u8> {
        let mut answer = vec![SSH2_AGENT_IDENTITIES_ANSWER];
        answer.extend(u32::try_from(keys.len()).unwrap().to_be_bytes());
        for (blob, comment) in keys {
            answer.extend(ssh_string(blob));
            answer.extend(ssh_string(comment));
        }
        answer
    }

    #[test]
    fn an_agents_list_of_keys_is_read_whole() {
        let answer = identities_answer(&[
            (b"first blob", "first@laptop"),
            (b"second blob", "demo@laptop"),
        ]);
        assert_eq!(
            identities(&answer),
            Ok(vec![
                Identity {
                    key_blob: b"first blob".to_vec(),
                    comment: "first@laptop".to_owned(),
                },
                Identity {
                    key_blob: b"second blob".to_vec(),
                    comment: "demo@laptop".to_owned(),
                },
            ])
        );
        assert_eq!(identities(&identities_answer(&[])), Ok(Vec::new()));
        assert!(identities(&[SSH_AGENT_FAILURE]).is_err());
        assert!(identities(&[SSH2_AGENT_IDENTITIES_ANSWER, 0, 0]).is_err());
        // A list cut short, or with fewer keys than its count says.
        assert!(identities(&answer[..answer.len() - 3]).is_err());
        let mut more_than_listed = answer;
        more_than_listed[4] = 3;
        assert!(identities(&more_than_listed).is_err());
    }

    #[test]
    fn messages_round_trip_through_the_framing() {
        let mut wire = Vec::new();
        write(&mut wire, &[SSH2_AGENTC_REQUEST_IDENTITIES]).unwrap();
        assert_eq!(wire, [0, 0, 0, 1, SSH2_AGENTC_REQUEST_IDENTITIES]);
        let mut reader = wire.as_slice();
        assert_eq!(
            read(&mut reader).unwrap(),
            Some(vec![SSH2_AGENTC_REQUEST_IDENTITIES])
        );
        assert_eq!(read(&mut reader).unwrap(), None);
    }

    #[test]
    fn an_overlong_message_is_an_error() {
        let too_long = u32::try_from(MAX_MESSAGE_LEN + 1).unwrap().to_be_bytes();
        assert!(read(&mut too_long.as_slice()).is_err());
    }
}
