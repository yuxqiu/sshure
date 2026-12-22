//! How a wrapper and the agent talk about a terminal: how a wrapper gets a
//! socket for its terminal, how each request and its answer travel, and
//! what the wrapper says back. What a request carries, and the wording
//! the prompt, the askpass window and the log all show
//! (`Action::question`, `Action::subject`), is `request`.
//!
//! Protocol:
//! 1. The wrapper connects to the agent's socket
//!    ([`crate::socket_dir::SocketDir::agent`]) and
//!    sends the agent extension message `TERMINAL_EXTENSION`. The agent
//!    replies with the path of a socket of the wrapper's own, which the
//!    wrapper gives its program as `SSH_AUTH_SOCK` ([`register_terminal`]).
//!    A wrapper whose agent ended registers again with the next one and
//!    names that path ([`Registration::SameSocket`]), which its program
//!    still uses; the agent listens there again.
//! 2. The connection stays open as the wrapper's channel. For each request
//!    from a client of that socket that the wrapper started (a descendant
//!    of the wrapper's process; others are asked through the askpass), the
//!    agent sends the wrapper one end of a new socket pair over it
//!    ([`send_request_stream`]). The wrapper closing the channel turns the
//!    terminal's socket into a link to the agent's own; the agent ending
//!    removes it.
//! 3. On that pair, the agent writes one [`ConfirmRequest`] as JSON, shuts
//!    down its writing half (`send_request`, read by [`read_request`]),
//!    and reads one line: `allow` or `refuse <reason>` ([`answer`], read
//!    by `read_answer`). The agent closing its end withdraws the
//!    request.

use std::io::{IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

use crate::agent_protocol::{self, SSH_AGENT_EXTENSION_RESPONSE, SSH_AGENTC_EXTENSION, ssh_string};

mod request;
pub use request::{Action, ConfirmRequest, HostKey, KeyIdentity, KeyName, ShownRequest};
pub(crate) use request::{CHAIN_LABEL, KEY_LABEL, READER_LABEL, ShownCaller, Subject};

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
pub(crate) const TERMINAL_EXTENSION: &str = "terminal@sshure.invalid";

/// What a wrapper asks the agent for when it registers its terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    /// A new socket, for a program about to start.
    NewSocket,
    /// The socket an agent that ended gave the terminal, which its program
    /// still has as `SSH_AUTH_SOCK`.
    SameSocket(PathBuf),
}

/// A wrapper's `TERMINAL_EXTENSION` message: the extension's name, then,
/// for `Registration::SameSocket`, the socket's path.
pub fn terminal_registration(registration: &Registration) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut message = [
        &[SSH_AGENTC_EXTENSION][..],
        &ssh_string(TERMINAL_EXTENSION.as_bytes()),
    ]
    .concat();
    if let Registration::SameSocket(socket) = registration {
        message.extend(ssh_string(socket.as_os_str().as_bytes()));
    }
    message
}

/// The registration `message` asks for, or `None` when it is not a
/// `TERMINAL_EXTENSION` message in the form `terminal_registration`
/// writes.
pub(crate) fn read_registration(message: &[u8]) -> Option<Registration> {
    use ssh_encoding::Decode;
    use std::os::unix::ffi::OsStrExt;
    let (&SSH_AGENTC_EXTENSION, mut contents) = message.split_first()? else {
        return None;
    };
    let name = Vec::<u8>::decode(&mut contents).ok()?;
    if name != TERMINAL_EXTENSION.as_bytes() {
        return None;
    }
    if contents.is_empty() {
        return Some(Registration::NewSocket);
    }
    let socket = Vec::<u8>::decode(&mut contents).ok()?;
    contents
        .is_empty()
        .then(|| Registration::SameSocket(PathBuf::from(std::ffi::OsStr::from_bytes(&socket))))
}

/// The agent's reply to `TERMINAL_EXTENSION`: the extension's name, then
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

/// The terminal's socket in the agent's reply to `TERMINAL_EXTENSION`,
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

/// How long registering a new socket with the agent may take
/// (`register_terminal`) while a person waits for the program to start.
/// The agent replies right after binding a socket, so this bounds only an
/// agent that is stopped or stuck; then the wrapper warns and goes on.
/// The value is chosen, not measured: it only has to be far above a
/// running agent's reply over a local socket, and short enough that a
/// person opening a terminal is hardly kept waiting.
pub const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(2);

/// A wrapper's terminal registered with the agent at `agent`: the
/// `channel` the agent sends its requests over, and the `socket` its
/// program has as `SSH_AUTH_SOCK`.
pub struct RegisteredTerminal {
    pub agent: PathBuf,
    pub channel: UnixStream,
    pub socket: PathBuf,
}

/// Asks the agent at `agent` for a socket for a wrapper's terminal, as
/// `registration` says, waiting at most `timeout` for its reply (`None`:
/// no limit).
pub fn register_terminal(
    agent: &Path,
    registration: &Registration,
    timeout: Option<Duration>,
) -> anyhow::Result<RegisteredTerminal> {
    let context = || {
        format!(
            "asking the sshure agent at {} for a socket",
            agent.display()
        )
    };
    let mut channel = UnixStream::connect(agent).with_context(context)?;
    // The agent answers as soon as it has bound the terminal's socket. The
    // channel then waits for requests with no time limit.
    channel
        .set_read_timeout(timeout)
        .and_then(|()| channel.set_write_timeout(timeout))
        .with_context(context)?;
    let reply = agent_protocol::exchange(&mut channel, &terminal_registration(registration))
        .with_context(context)?;
    channel
        .set_read_timeout(None)
        .and_then(|()| channel.set_write_timeout(None))
        .with_context(context)?;
    let socket = registered_socket(&reply)
        .map_err(|reason| anyhow::Error::msg(reason).context(context()))?;
    if let Registration::SameSocket(asked) = registration {
        anyhow::ensure!(
            socket == *asked,
            "{}: it gave {} rather than {}",
            context(),
            socket.display(),
            asked.display()
        );
    }
    Ok(RegisteredTerminal {
        agent: agent.to_owned(),
        channel,
        socket,
    })
}

/// Sends `stream` over a wrapper's `channel`, as one byte with the stream
/// as ancillary data (SCM_RIGHTS, unix(7)). It never waits: a wrapper
/// that does not take its streams (stopped, say) fills the channel, and
/// the send then fails (EAGAIN) rather than holding up the request, and
/// every later one for the terminal behind it; the agent asks such a
/// request through the askpass.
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
        SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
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
    let stream = control.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
        _ => None,
    });
    Ok(match stream {
        Some(stream) if !received.flags.contains(ReturnFlags::CTRUNC) => {
            FromAgent::Request(UnixStream::from(stream))
        }
        _ => FromAgent::Lost,
    })
}

/// How long a request may take to pass from the agent to the wrapper: the
/// wrapper stops reading it after this, and the agent stops writing it.
/// The agent writes it in one go right after sending the stream, so a
/// running wrapper has it at once; the bound frees both threads when the
/// other side stops, as a paused wrapper does once the socket buffer is
/// full. The request's size has no bound of its own: only the agent
/// sends requests, and it runs as this user. The value is chosen, not
/// measured, as `REGISTRATION_TIMEOUT` is: far above a request's passing
/// over a local socket, and short against a person waiting at a prompt.
const REQUEST_TRANSFER_TIMEOUT: Duration = Duration::from_secs(2);

/// Sends `request` on its stream, as the agent does: the JSON, then the end
/// of the agent's writing half, which tells the wrapper it has all of it.
/// It is sent as the agent read it: the wrapper makes it shown text once,
/// when it reads it ([`read_request`]), since making shown text twice
/// would escape the escapes. Fails when the wrapper has not taken all of
/// it within `REQUEST_TRANSFER_TIMEOUT`, after which the wrapper refuses
/// the request anyway.
pub(crate) fn send_request(
    stream: &mut UnixStream,
    request: &ConfirmRequest,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(request).expect("a ConfirmRequest always serializes");
    let mut unsent = body.as_slice();
    within_transfer_time(stream, UnixStream::set_write_timeout, |stream| match stream
        .write(unsent)?
    {
        0 => Err(std::io::ErrorKind::WriteZero.into()),
        n => {
            unsent = &unsent[n..];
            Ok(unsent.is_empty())
        }
    })?;
    stream.shutdown(std::net::Shutdown::Write)
}

/// Runs `step` on `stream` until it says it is done, within
/// [`REQUEST_TRANSFER_TIMEOUT`] in all, or fails with `TimedOut`. A socket's
/// timeout (`set_timeout`) bounds one call, and a call that moved part of
/// the data before timing out returns that part as success, so each step
/// gets the time left as its timeout (measured: `write_all` with a fixed
/// timeout took two timeouts for a body larger than the socket buffer).
/// An interrupted step is run again.
fn within_transfer_time(
    stream: &mut UnixStream,
    set_timeout: fn(&UnixStream, Option<Duration>) -> std::io::Result<()>,
    mut step: impl FnMut(&mut UnixStream) -> std::io::Result<bool>,
) -> std::io::Result<()> {
    let deadline = Instant::now() + REQUEST_TRANSFER_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        set_timeout(stream, Some(left))?;
        match step(stream) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            // A socket timeout ends a call with EAGAIN (socket(7)).
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Err(e) => return Err(e),
        }
    }
}

/// Reads the wrapper's answer, as the agent does: everything up to the end
/// the wrapper sends after its one line. On failure, the reason the
/// request is refused.
pub(crate) fn read_answer(stream: &mut UnixStream) -> Result<Verdict, String> {
    let mut reply = String::new();
    stream
        .read_to_string(&mut reply)
        .map_err(|e| format!("reading the wrapper's answer: {e}"))?;
    Verdict::decode(&reply)
}

/// Answers a request with `verdict` and shuts its stream down, so the
/// agent, which reads to the end, sees the end even while another clone
/// of the stream is open (the hangup watcher holds one). A client that
/// gave up gets no answer; nothing is left to do then.
pub fn answer(stream: &mut UnixStream, verdict: &Verdict) {
    let _ = stream.write_all(verdict.encode().as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// Reads one request, as the wrapper does; on failure, the reason to
/// refuse it.
pub fn read_request(stream: &mut UnixStream) -> Result<ShownRequest, String> {
    let mut bytes = Vec::new();
    // Any size reads the same bytes; it only sets how many reads a request
    // takes.
    let mut chunk = [0; 4096];
    within_transfer_time(stream, UnixStream::set_read_timeout, |stream| {
        let n = stream.read(&mut chunk)?;
        bytes.extend_from_slice(&chunk[..n]);
        Ok(n == 0)
    })
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => format!(
            "the request was not finished within {} s",
            REQUEST_TRANSFER_TIMEOUT.as_secs()
        ),
        _ => format!("reading the request: {e}"),
    })?;
    serde_json::from_slice(&bytes)
        .map(ConfirmRequest::shown)
        .map_err(|e| format!("the request is not valid: {e}"))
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
    fn a_registration_is_read_back_and_nothing_else_is_one() {
        let again = Registration::SameSocket("/run/made-up/sshure/terminal-7-3.sock".into());
        for registration in [Registration::NewSocket, again.clone()] {
            assert_eq!(
                read_registration(&terminal_registration(&registration)),
                Some(registration)
            );
        }
        let mut trailing = terminal_registration(&again);
        trailing.push(0);
        let other_extension = [
            &[SSH_AGENTC_EXTENSION][..],
            &ssh_string(b"session-bind@openssh.com"),
        ]
        .concat();
        for message in [
            trailing,
            other_extension,
            vec![SSH_AGENTC_EXTENSION],
            Vec::new(),
        ] {
            assert_eq!(read_registration(&message), None, "{message:?}");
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
        assert!(
            register_terminal(&path, &Registration::NewSocket, Some(REGISTRATION_TIMEOUT)).is_err()
        );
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

    #[test]
    fn a_request_the_wrapper_does_not_read_stops_being_sent() {
        // Larger than any socket buffer, so a wrapper that reads nothing
        // leaves part of it unsent.
        let long_script = "x".repeat(16 << 20);
        let request = made_up_request("demo@laptop", vec![vec!["bash".to_owned(), long_script]]);
        let (mut agent, _paused_wrapper) = UnixStream::pair().unwrap();
        let started = Instant::now();
        assert!(send_request(&mut agent, &request).is_err());
        assert!(started.elapsed() < 2 * REQUEST_TRANSFER_TIMEOUT);
    }

    #[test]
    fn a_sent_request_is_read_as_shown_text_once() {
        let sent = made_up_request(
            "demo@laptop\x1b[2J line\nC:\\keys",
            vec![vec![
                "ssh".to_owned(),
                "\u{202E}example.org".to_owned(),
                "line one\nline \\two".to_owned(),
            ]],
        );
        let (mut agent, mut wrapper) = UnixStream::pair().unwrap();
        send_request(&mut agent, &sent).unwrap();
        let read = read_request(&mut wrapper).unwrap();
        let Action::Sign(key) = &read.action else {
            panic!("{read:?}")
        };
        assert_eq!(key.comment, r"demo@laptop\u{1b}[2J line\nC:\\keys");
        assert_eq!(
            read.requested_by,
            [["ssh", r"\u{202e}example.org", r"line one\nline \\two"]]
        );
    }

    #[test]
    fn a_channel_nobody_reads_fails_a_send_instead_of_waiting() {
        let (channel, _wrapper) = UnixStream::pair().unwrap();
        let (stream, _) = UnixStream::pair().unwrap();
        // A blocking send would wait here once the channel is full.
        let refused = (0..1_000_000)
            .map(|_| send_request_stream(&channel, &stream))
            .find_map(Result::err)
            .expect("the channel fills");
        assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
    }
}
