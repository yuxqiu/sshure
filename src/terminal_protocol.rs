//! How a wrapper and the agent talk about a terminal: how a wrapper gets a
//! socket for its terminal, what each request carries and what the
//! wrapper says back, and the wording of each request that the prompt,
//! the askpass window and the log all show ([`Action::question`],
//! [`Action::subject`]).
//!
//! Protocol:
//! 1. The wrapper connects to the agent's socket
//!    ([`crate::socket_dir::SocketDir::agent`]) and
//!    sends the agent extension message [`TERMINAL_EXTENSION`]. The agent
//!    replies with the path of a socket of the wrapper's own, which the
//!    wrapper gives its program as `SSH_AUTH_SOCK` ([`register_terminal`]).
//! 2. The connection stays open as the wrapper's channel. For each request
//!    from a client of that socket, the agent sends the wrapper one end of a
//!    new socket pair over it ([`send_request_stream`]); either side closing
//!    the channel ends the terminal's socket.
//! 3. On that pair, the agent writes one [`ConfirmRequest`] as JSON, shuts
//!    down its writing half, and reads one line: `allow` or
//!    `refuse <reason>`. The agent closing its end withdraws the request.

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

use crate::agent_protocol::{self, SSH_AGENT_EXTENSION_RESPONSE, SSH_AGENTC_EXTENSION, ssh_string};
use serde::{Deserialize, Serialize};

use crate::shown_text::sanitize;

/// What the person is asked to confirm, as it travels from the agent to the
/// wrapper. It is drawn only as a [`ShownRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmRequest {
    pub action: Action,
    /// Command lines (argv) of the processes that asked, outermost first;
    /// the last is the process that connected to the agent.
    pub requested_by: Vec<Vec<String>>,
    /// The host keys of the hosts an agent forwarded with `ssh -A` carried
    /// the request from, in the order the connection was bound: the host
    /// the local `ssh` forwards to first. Empty for a request made here.
    pub forwarded_from: Vec<HostKey>,
}

/// A host's key, as the agent read it from the `session-bind@openssh.com`
/// that `ssh` sends for a forwarded agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum HostKey {
    Known(KeyName),
    /// A key sshure cannot read, and why.
    Unreadable(String),
}

/// What the person is asked to allow: one agent message that uses or
/// takes away keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Action {
    /// Sign with the key.
    Sign(KeyIdentity),
    /// Remove the key from the agent.
    Remove(KeyIdentity),
    /// Remove every key from the agent.
    RemoveAll,
    /// Remove the keys of a PKCS#11 provider (a smartcard reader).
    RemoveSmartcard { provider: String },
    /// Lock the agent with a password, until it is unlocked with it.
    Lock,
}

impl Action {
    /// The question a person is asked about it, in the prompt and in the
    /// askpass window.
    pub fn question(&self) -> &'static str {
        match self {
            Action::Sign(_) => SIGN_QUESTION,
            Action::Remove(_) => REMOVE_QUESTION,
            Action::RemoveAll => "Remove every SSH key from the agent?",
            Action::RemoveSmartcard { .. } => "Remove this reader's SSH keys?",
            Action::Lock => "Lock the SSH agent?",
        }
    }

    /// The key or reader it is about; `None` for removing every key or
    /// locking.
    pub fn subject(&self) -> Option<Subject<'_>> {
        match self {
            Action::Sign(key) | Action::Remove(key) => Some(Subject::Key(key)),
            Action::RemoveSmartcard { provider } => Some(Subject::Reader(provider)),
            Action::RemoveAll | Action::Lock => None,
        }
    }
}

/// What an [`Action`] is about, as the prompt, the askpass window and the
/// log name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject<'a> {
    Key(&'a KeyIdentity),
    /// A smartcard reader: its PKCS#11 provider.
    Reader(&'a str),
}

impl Subject<'_> {
    pub fn label(self) -> &'static str {
        match self {
            Subject::Key(_) => KEY_LABEL,
            Subject::Reader(_) => READER_LABEL,
        }
    }

    /// On one line after its label, for the askpass window and the log.
    pub fn one_line(self) -> String {
        let parts = match self {
            Subject::Key(key) => vec![
                key.comment.as_str(),
                key.name.algorithm.as_str(),
                key.name.fingerprint.as_str(),
            ],
            Subject::Reader(provider) => vec![provider],
        };
        // The comment may be empty.
        std::iter::once(self.label())
            .chain(parts.into_iter().filter(|part| !part.is_empty()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The question [`Action::Sign`] asks.
pub const SIGN_QUESTION: &str = "Allow use of SSH key?";
/// The question [`Action::Remove`] asks.
pub const REMOVE_QUESTION: &str = "Remove this SSH key from the agent?";

/// What labels a key, in the prompt and in [`Action::subject`].
pub const KEY_LABEL: &str = "Key";
/// What labels a smartcard reader (a PKCS#11 provider), in the prompt and in
/// [`Action::subject`].
pub const READER_LABEL: &str = "Reader";
/// What labels the processes that asked, in the prompt and the askpass
/// message.
pub const CHAIN_LABEL: &str = "Asked by";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyIdentity {
    /// The comment stored with the key; may be empty.
    pub comment: String,
    pub name: KeyName,
}

/// A key's type and fingerprint, as `ssh-keygen -l` shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyName {
    /// As `ssh-keygen -l` prints it, e.g. `ED25519`.
    pub algorithm: String,
    /// As `ssh-keygen -l` prints it, e.g. `SHA256:…`.
    pub fingerprint: String,
}

impl KeyName {
    /// The name as a person is shown it ([`sanitize`]).
    fn shown(self) -> Self {
        KeyName {
            algorithm: sanitize(&self.algorithm),
            fingerprint: sanitize(&self.fingerprint),
        }
    }
}

impl ConfirmRequest {
    /// The request with every string as a person is shown it
    /// ([`sanitize`]). The agent calls this when it builds a request and the
    /// wrapper when it reads one.
    pub fn shown(self) -> ShownRequest {
        // Taken apart field by field, so a new field cannot be missed.
        let ConfirmRequest {
            action,
            requested_by,
            forwarded_from,
        } = self;
        let shown_key = |key: KeyIdentity| {
            let KeyIdentity { comment, name } = key;
            KeyIdentity {
                comment: sanitize(&comment),
                name: name.shown(),
            }
        };
        let action = match action {
            Action::Sign(key) => Action::Sign(shown_key(key)),
            Action::Remove(key) => Action::Remove(shown_key(key)),
            Action::RemoveAll => Action::RemoveAll,
            Action::RemoveSmartcard { provider } => Action::RemoveSmartcard {
                provider: sanitize(&provider),
            },
            Action::Lock => Action::Lock,
        };
        ShownRequest(ConfirmRequest {
            action,
            requested_by: requested_by
                .iter()
                .map(|argv| argv.iter().map(|arg| sanitize(arg)).collect())
                .collect(),
            forwarded_from: forwarded_from
                .into_iter()
                .map(|key| match key {
                    HostKey::Known(name) => HostKey::Known(name.shown()),
                    HostKey::Unreadable(why) => HostKey::Unreadable(sanitize(&why)),
                })
                .collect(),
        })
    }
}

/// A request whose every string is shown text, so the prompt and the
/// askpass window draw each field as it is. Only [`ConfirmRequest::shown`]
/// makes one. It is sent as the request it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownRequest(ConfirmRequest);

/// One line of "Asked by", as the prompt and the askpass window show it.
#[derive(Debug, PartialEq, Eq)]
pub enum ShownCaller {
    /// A process's command line, quoted as a shell would take it.
    CommandLine(String),
    /// A stand-in where there is no command line to show.
    Missing(&'static str),
    /// A host a forwarded agent carried the request from, whose program
    /// sshure cannot name.
    Forwarded(String),
}

impl ShownCaller {
    pub fn text(&self) -> &str {
        match self {
            ShownCaller::CommandLine(text) | ShownCaller::Forwarded(text) => text,
            ShownCaller::Missing(text) => text,
        }
    }
}

impl ShownRequest {
    /// Who asked, outermost first, as in `requested_by`: the local
    /// processes, each one's command line, "(no command line)" for one
    /// that has none (a zombie's), or "(no process named)" alone when none
    /// is named; then, for a request a forwarded agent carried, the hosts
    /// it passed through and last the one it came from.
    pub fn callers(&self) -> Vec<ShownCaller> {
        let host = |key: &HostKey| match key {
            HostKey::Known(KeyName {
                algorithm,
                fingerprint,
            }) => format!("the host with key {algorithm} {fingerprint}"),
            HostKey::Unreadable(why) => format!("a host whose key sshure cannot read ({why})"),
        };
        let hosts = self.forwarded_from.len();
        let remote = self.forwarded_from.iter().enumerate().map(|(i, key)| {
            ShownCaller::Forwarded(if i + 1 == hosts {
                format!("a program on {}", host(key))
            } else {
                format!("forwarded through {}", host(key))
            })
        });
        let local: Vec<ShownCaller> = if self.requested_by.is_empty() {
            vec![ShownCaller::Missing("(no process named)")]
        } else {
            self.requested_by
                .iter()
                .map(|argv| {
                    if argv.is_empty() {
                        ShownCaller::Missing("(no command line)")
                    } else {
                        ShownCaller::CommandLine(crate::shown_text::command_line(argv))
                    }
                })
                .collect()
        };
        local.into_iter().chain(remote).collect()
    }
}

impl std::ops::Deref for ShownRequest {
    type Target = ConfirmRequest;

    fn deref(&self) -> &ConfirmRequest {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Refuse(String),
}

impl Verdict {
    pub fn encode(&self) -> String {
        match self {
            Verdict::Allow => "allow\n".to_owned(),
            // The reason is ours, but keep the reply one line whatever it is.
            Verdict::Refuse(reason) => format!("refuse {}\n", reason.replace('\n', " ")),
        }
    }

    /// Reads a wrapper's whole reply: exactly one verdict line. On failure,
    /// the reason it is not one.
    pub fn decode(reply: &str) -> Result<Self, String> {
        if reply.is_empty() {
            return Err("the wrapper closed the connection without an answer".to_owned());
        }
        let not_a_verdict = || format!("the wrapper's reply is not a verdict: {reply:?}");
        let line = reply
            .strip_suffix('\n')
            .filter(|line| !line.contains('\n'))
            .ok_or_else(not_a_verdict)?;
        if line == "allow" {
            return Ok(Verdict::Allow);
        }
        match line.strip_prefix("refuse ") {
            Some(reason) => Ok(Verdict::Refuse(reason.to_owned())),
            None => Err(not_a_verdict()),
        }
    }
}

/// The name of the agent extension message (`SSH_AGENTC_EXTENSION`) by
/// which a wrapper asks for a socket for its terminal. Extensions of one
/// implementation carry its domain (draft-ietf-sshm-ssh-agent-16, 3.8);
/// sshure has none, so it uses the reserved `.invalid` (RFC 2606).
pub const TERMINAL_EXTENSION: &str = "terminal@sshure.invalid";

/// A wrapper's [`TERMINAL_EXTENSION`] message: the extension's name and
/// nothing else.
pub fn terminal_registration() -> Vec<u8> {
    [
        &[SSH_AGENTC_EXTENSION][..],
        &ssh_string(TERMINAL_EXTENSION.as_bytes()),
    ]
    .concat()
}

/// The agent's reply to [`TERMINAL_EXTENSION`]: the extension's name, then
/// the terminal's socket.
pub fn terminal_registered(socket: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    [
        &[SSH_AGENT_EXTENSION_RESPONSE][..],
        &ssh_string(TERMINAL_EXTENSION.as_bytes()),
        &ssh_string(socket.as_os_str().as_bytes()),
    ]
    .concat()
}

/// The terminal's socket in the agent's reply to [`TERMINAL_EXTENSION`],
/// or why there is none.
fn registered_socket(reply: &[u8]) -> Result<PathBuf, String> {
    use ssh_encoding::Decode;
    use std::os::unix::ffi::OsStrExt;
    let not_sshure =
        "the process listening there does not know the extension, so it is not an sshure agent";
    let (&reply_type, mut contents) = reply.split_first().ok_or("its reply is empty")?;
    if reply_type != SSH_AGENT_EXTENSION_RESPONSE {
        return Err(not_sshure.to_owned());
    }
    let name = Vec::<u8>::decode(&mut contents).map_err(|e| format!("its reply: {e}"))?;
    let socket = Vec::<u8>::decode(&mut contents).map_err(|e| format!("its reply: {e}"))?;
    if name != TERMINAL_EXTENSION.as_bytes() || !contents.is_empty() {
        return Err(format!("its reply is not one to {TERMINAL_EXTENSION}"));
    }
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&socket)))
}

/// How long registering with the agent may take (`register_terminal`).
/// The agent replies right after binding a socket, so this bounds only an
/// agent that is stopped or stuck; then the wrapper warns and goes on.
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(2);

/// Asks the agent at `agent` for a socket for a wrapper's terminal: the
/// wrapper's channel, and the socket to give its program as
/// `SSH_AUTH_SOCK`.
pub fn register_terminal(agent: &Path) -> anyhow::Result<(UnixStream, PathBuf)> {
    let context = || {
        format!(
            "asking the sshure agent at {} for a socket",
            agent.display()
        )
    };
    let mut channel = UnixStream::connect(agent).with_context(context)?;
    // The agent answers as soon as it has bound the terminal's socket; the
    // bound only keeps a stopped agent from holding up the program's start.
    // The channel then waits for requests with no time limit.
    channel
        .set_read_timeout(Some(REGISTRATION_TIMEOUT))
        .and_then(|()| channel.set_write_timeout(Some(REGISTRATION_TIMEOUT)))
        .with_context(context)?;
    let reply =
        agent_protocol::exchange(&mut channel, &terminal_registration()).with_context(context)?;
    channel
        .set_read_timeout(None)
        .and_then(|()| channel.set_write_timeout(None))
        .with_context(context)?;
    match registered_socket(&reply) {
        Ok(socket) => Ok((channel, socket)),
        Err(reason) => Err(anyhow::Error::msg(reason).context(context())),
    }
}

/// Sends `stream` over a wrapper's `channel`, as one byte with the stream
/// as ancillary data (SCM_RIGHTS, unix(7)).
pub fn send_request_stream(channel: &UnixStream, stream: &UnixStream) -> std::io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let fds = [stream.as_fd()];
    assert!(
        control.push(SendAncillaryMessage::ScmRights(&fds)),
        "the buffer holds one descriptor"
    );
    rustix::net::sendmsg(
        channel,
        &[IoSlice::new(&[0])],
        &mut control,
        SendFlags::NOSIGNAL,
    )?;
    Ok(())
}

/// What the agent sent next over a wrapper's channel.
pub enum FromAgent {
    /// A request's stream.
    Request(UnixStream),
    /// A request whose stream did not arrive: the kernel closes a passed
    /// descriptor that would take the receiver past its open-file limit
    /// (unix(7), man-pages 6.20). The agent's end of it then fails, and the
    /// agent refuses that request; the channel serves the next one.
    Lost,
    /// The agent closed the channel.
    Closed,
}

pub fn receive_request_stream(channel: &UnixStream) -> std::io::Result<FromAgent> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0];
    let received = loop {
        match rustix::net::recvmsg(
            channel,
            &mut [IoSliceMut::new(&mut byte)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        ) {
            Err(rustix::io::Errno::INTR) => {}
            received => break received?,
        }
    };
    if received.bytes == 0 {
        return Ok(FromAgent::Closed);
    }
    // The agent sends one descriptor per byte; with fewer, the kernel
    // dropped it, and with CTRUNC it may also have dropped part of it.
    let stream = control
        .drain()
        .filter_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
            _ => None,
        })
        .next();
    Ok(match stream {
        Some(stream) if !received.flags.contains(ReturnFlags::CTRUNC) => {
            FromAgent::Request(UnixStream::from(stream))
        }
        _ => FromAgent::Lost,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A made-up Ed25519 key with `comment`.
    pub(crate) fn made_up_key(comment: &str) -> KeyIdentity {
        KeyIdentity {
            comment: comment.to_owned(),
            name: KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:3f9aQm1x0pVd2Lr8u7Kc41eZbN6yTqWj5sHgFo0c41e".to_owned(),
            },
        }
    }

    /// A made-up request to sign with an Ed25519 key with `comment`, asked
    /// by the processes whose command lines are `requested_by`.
    pub(crate) fn made_up_request(comment: &str, requested_by: Vec<Vec<String>>) -> ConfirmRequest {
        ConfirmRequest {
            action: Action::Sign(made_up_key(comment)),
            requested_by,
            forwarded_from: Vec::new(),
        }
    }

    #[test]
    fn callers_without_a_command_line_get_a_stand_in() {
        let callers = |requested_by: Vec<Vec<String>>| {
            made_up_request("demo@laptop", requested_by)
                .shown()
                .callers()
        };
        assert_eq!(
            callers(vec![]),
            [ShownCaller::Missing("(no process named)")]
        );
        assert_eq!(
            callers(vec![vec![], vec!["ssh".to_owned(), "demo host".to_owned()]]),
            [
                ShownCaller::Missing("(no command line)"),
                ShownCaller::CommandLine("ssh 'demo host'".to_owned()),
            ]
        );
    }

    #[test]
    fn a_forwarded_request_names_the_hosts_after_the_local_processes() {
        let mut request = made_up_request("demo@laptop", vec![vec!["ssh".to_owned()]]);
        request.forwarded_from = vec![
            HostKey::Known(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up-near".to_owned(),
            }),
            HostKey::Unreadable("made-up\nreason".to_owned()),
            HostKey::Known(KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up-far".to_owned(),
            }),
        ];
        assert_eq!(
            request.shown().callers(),
            [
                ShownCaller::CommandLine("ssh".to_owned()),
                ShownCaller::Forwarded(
                    "forwarded through the host with key ED25519 SHA256:made-up-near".to_owned()
                ),
                ShownCaller::Forwarded(
                    "forwarded through a host whose key sshure cannot read (made-up?reason)"
                        .to_owned()
                ),
                ShownCaller::Forwarded(
                    "a program on the host with key ED25519 SHA256:made-up-far".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn verdicts_are_one_line() {
        assert_eq!(Verdict::Allow.encode(), "allow\n");
        assert_eq!(Verdict::Refuse("a\nb".to_owned()).encode(), "refuse a b\n");
    }

    #[test]
    fn verdicts_decode_back() {
        for verdict in [
            Verdict::Allow,
            Verdict::Refuse("refused at the prompt".to_owned()),
        ] {
            assert_eq!(Verdict::decode(&verdict.encode()), Ok(verdict));
        }
    }

    #[test]
    fn a_reply_that_is_not_one_verdict_line_is_an_error() {
        assert_eq!(
            Verdict::decode(""),
            Err("the wrapper closed the connection without an answer".to_owned())
        );
        for reply in [
            "allow",
            "allow\nallow\n",
            "yes\n",
            "refuse\n",
            "refuse a\nb\n",
        ] {
            assert!(Verdict::decode(reply).is_err(), "{reply:?}");
        }
    }

    #[test]
    fn the_agent_answers_a_registration_with_the_terminal_socket() {
        let socket = &crate::socket_dir::SocketDir::in_runtime_dir(Path::new("/run/user/1000"))
            .terminal(4242, 7);
        assert_eq!(
            registered_socket(&terminal_registered(socket)),
            Ok(socket.to_owned())
        );
    }

    #[test]
    fn an_agent_that_does_not_know_the_extension_is_not_sshure() {
        // As ssh-agent replies to an unknown extension.
        let refused = registered_socket(&[agent_protocol::SSH_AGENT_FAILURE]).unwrap_err();
        assert!(refused.contains("not an sshure agent"), "{refused}");
        assert!(registered_socket(&[]).is_err());
        let mut longer = terminal_registered(Path::new("/s"));
        longer.push(0);
        assert!(registered_socket(&longer).is_err());
    }

    #[test]
    fn a_stream_sent_over_the_channel_arrives_and_a_closed_channel_ends() {
        use std::io::{Read, Write};
        let (agent, wrapper) = UnixStream::pair().unwrap();
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        send_request_stream(&agent, &theirs).unwrap();
        drop(theirs);
        let FromAgent::Request(mut received) = receive_request_stream(&wrapper).unwrap() else {
            panic!("no stream arrived");
        };
        ours.write_all(b"hi").unwrap();
        let mut two = [0; 2];
        received.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"hi");
        drop(agent);
        assert!(matches!(
            receive_request_stream(&wrapper).unwrap(),
            FromAgent::Closed
        ));
    }

    #[test]
    fn registering_with_an_agent_that_never_answers_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sock");
        // Listening, as a stopped agent's socket does, but never answering.
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let started = std::time::Instant::now();
        assert!(register_terminal(&path).is_err());
        assert!(started.elapsed() >= REGISTRATION_TIMEOUT);
    }

    #[test]
    fn a_request_whose_stream_did_not_arrive_is_lost_and_the_next_one_arrives() {
        use std::io::Write;
        let (mut agent, wrapper) = UnixStream::pair().unwrap();
        // The byte without its descriptor, as when the kernel dropped it.
        agent.write_all(&[0]).unwrap();
        assert!(matches!(
            receive_request_stream(&wrapper).unwrap(),
            FromAgent::Lost
        ));
        let (_ours, theirs) = UnixStream::pair().unwrap();
        send_request_stream(&agent, &theirs).unwrap();
        assert!(matches!(
            receive_request_stream(&wrapper).unwrap(),
            FromAgent::Request(_)
        ));
    }
}
