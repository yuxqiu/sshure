//! `sshure agent`: an SSH agent in front of a backend agent that holds
//! the keys (OpenSSH's `ssh-agent`, which it can start itself). It passes
//! every message through to the backend, asks a person before each
//! signature and before keys are removed or the agent locked, and drops the
//! confirm constraint from keys added through it.
//!
//! Who asks depends on the socket a client came to and on who started
//! the client: each wrapped terminal has its own socket (`terminal`),
//! whose wrapper draws the prompt for the clients it started; every other
//! client, of a terminal's socket or of the agent's own, is asked through
//! the desktop askpass.
//!
//! Each client connection gets its own thread and its own connection to the
//! backend, so a prompt waiting for an answer holds up no one else, and
//! per-connection state in `ssh-agent` (session binding) stays per client.

mod askpass;
mod backend;
mod caller;
mod key;
mod key_type;
mod listening;
mod message;
mod peer;
mod terminal;

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

use anyhow::Context;
use signal_hook::iterator::Signals;

use crate::agent_protocol;
use crate::poll::Awaited;
use crate::proc::{self, Ancestry, StartedBy};
use crate::shown_text::sanitize;
use crate::socket_dir::SocketDir;
use crate::terminal_protocol::{self, Action, ConfirmRequest, HostKey, KeyIdentity, Verdict};
use askpass::NoTerminal;
pub use backend::Backend;
use listening::{ListeningSocket, SocketFiles, SpareDescriptor, Until, serve_clients};
use message::Handling;

/// The socket a client came to, which decides whether its wrapper may ask
/// the person about its requests and whether it may register a terminal.
#[derive(Clone)]
enum ClientSocket {
    /// The agent's own socket: the desktop askpass asks, and wrappers
    /// register their terminals here.
    Agent,
    /// A terminal's socket: its wrapper asks the clients it started.
    Terminal(Arc<terminal::Terminal>),
}

impl ClientSocket {
    /// Whether a client may register a terminal, its connection becoming
    /// the terminal's channel. Only on the agent's own socket: on a
    /// terminal's, the message is an extension like any other, which the
    /// backend refuses.
    fn takes_registrations(&self) -> bool {
        matches!(self, ClientSocket::Agent)
    }

    /// The terminal that asks a client with `ancestry` (`proc::ancestry`)
    /// that came to this socket, or why none does: a terminal asks only
    /// clients its wrapper started. A client whose walk left parents out
    /// without finding the wrapper counts as not started by it: its request
    /// goes to the askpass.
    fn asking_terminal(&self, ancestry: &Ancestry) -> Result<&terminal::Terminal, NoTerminal> {
        match self {
            ClientSocket::Agent => Err(NoTerminal::AgentSocket),
            ClientSocket::Terminal(terminal) => match ancestry.started_by(terminal.wrapper_pid) {
                StartedBy::Wrapper => Ok(terminal),
                StartedBy::Other | StartedBy::CannotTell => Err(NoTerminal::NotStartedByWrapper),
            },
        }
    }
}

/// A client being served, as a question about its requests needs it.
struct Caller<'a> {
    stream: &'a UnixStream,
    pid: u32,
    socket: &'a ClientSocket,
    /// The connection's forwarding binds, for `ConfirmRequest::forwarded_from`.
    forwarded_from: &'a [HostKey],
}

struct Agent {
    backend: PathBuf,
    socket_dir: SocketDir,
    sockets: Arc<SocketFiles>,
    /// Numbers the terminals' sockets.
    terminals_opened: AtomicU64,
    uid: rustix::process::Uid,
    spare_descriptor: SpareDescriptor,
    /// `SSH_ASKPASS`, if set.
    askpass: Option<OsString>,
}

impl Agent {
    /// A path for a new terminal's socket. The agent's pid in it keeps it
    /// apart from one an earlier agent left.
    fn terminal_socket(&self) -> PathBuf {
        let number = self.terminals_opened.fetch_add(1, Ordering::Relaxed);
        self.socket_dir.terminal(std::process::id(), number)
    }
}

/// What the agent leaves when it ends, cleared on every way it ends that
/// runs its code: its sockets, and the backend it started.
#[derive(Default)]
struct Leftovers {
    sockets: Arc<SocketFiles>,
    /// The backend's pidfd, once sshure has started one.
    backend: OnceLock<OwnedFd>,
    /// Set by `clear`: the agent is ending, so a backend that ends now was
    /// stopped by it.
    stopping: AtomicBool,
}

impl Leftovers {
    /// Removes the agent's files (its sockets, and the links left in place
    /// of closed terminals' sockets) and sends the backend SIGTERM. The kernel's
    /// parent-death signal alone does not reach a set-group-ID
    /// `ssh-agent` (`backend::spawn`), which would go on signing at its
    /// socket. A backend that has ended and been waited for is left alone.
    fn clear(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.sockets.remove_all();
        if let Some(pidfd) = self.backend.get() {
            match rustix::process::pidfd_send_signal(pidfd, rustix::process::Signal::TERM) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                Err(e) => eprintln!("sshure: stopping the backend agent: {e}"),
            }
        }
    }
}

pub fn run(backend: Backend) -> anyhow::Result<ExitCode> {
    let socket_dir = SocketDir::from_env()?;
    socket_dir.create()?;
    // Held until the sockets are removed, so another agent claims none of
    // them before this one has let them go.
    let _only_agent = listening::lock_as_the_only_agent(&socket_dir.agent_lock())?;
    let leftovers = Arc::new(Leftovers::default());
    clear_on_signal(Arc::clone(&leftovers))?;
    let served = serve_agent(backend, socket_dir, &leftovers);
    leftovers.clear();
    served
}

/// Binds the agent's socket, starts the backend, says where the agent
/// listens, and serves clients until that fails.
fn serve_agent(
    backend: Backend,
    socket_dir: SocketDir,
    leftovers: &Arc<Leftovers>,
) -> anyhow::Result<ExitCode> {
    // Bound before the backend starts, so a second agent stops here.
    let socket = ListeningSocket::bind(
        &leftovers.sockets,
        &socket_dir.agent(),
        "another sshure agent",
    )?;
    listening::remove_dead_terminal_sockets(&socket_dir);
    // Raised first, so a backend sshure starts has it too: it holds a
    // connection for each client waiting at a prompt.
    raise_open_file_limit()?;
    let backend = backend::start(backend, &socket_dir.backend())?;
    if let Some(process) = backend.process {
        leftovers
            .backend
            .set(process.pidfd)
            .expect("the backend starts once");
        end_with_backend(process.child, Arc::clone(leftovers))?;
    }
    let agent = Arc::new(Agent {
        backend: backend.socket,
        socket_dir,
        sockets: Arc::clone(&leftovers.sockets),
        terminals_opened: AtomicU64::new(0),
        // The effective uid, as SO_PEERCRED reports the peer's (Linux 6.18
        // `net/core/sock.c` `cred_to_ucred`).
        uid: rustix::process::geteuid(),
        spare_descriptor: SpareDescriptor::open()?,
        askpass: std::env::var_os("SSH_ASKPASS"),
    });
    announce(socket.path())?;
    serve_clients(
        &socket,
        &agent.spare_descriptor,
        serving(&agent, ClientSocket::Agent),
        Until::Never,
    )?;
    unreachable!("serving until never ends only with an error")
}

/// Prints where the agent listens as `ssh-agent -D` does, for a shell to
/// `eval` (OpenSSH 10.6p2 `ssh-agent.c`, line 2531), the path quoted as
/// `sshure shell-init` quotes it.
fn announce(socket: &Path) -> anyhow::Result<()> {
    let line = [
        &b"SSH_AUTH_SOCK="[..],
        &crate::shell_syntax::quoted(socket.as_os_str(), crate::shell_syntax::Syntax::Sh),
        b"; export SSH_AUTH_SOCK;\n",
    ]
    .concat();
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&line)
        .and_then(|()| stdout.flush())
        .context("printing the agent's socket")
}

/// Ends the agent when the backend it started exits: every request would
/// fail from then on. A backend the agent stopped as it ends is left to
/// that ending, which sets the exit status.
fn end_with_backend(mut process: Child, leftovers: Arc<Leftovers>) -> anyhow::Result<()> {
    thread::Builder::new()
        .spawn(move || {
            let status = process.wait();
            if leftovers.stopping.load(Ordering::SeqCst) {
                return;
            }
            eprintln!("sshure: the backend agent ended ({status:?}); ending too");
            leftovers.clear();
            std::process::exit(1);
        })
        .context("starting a thread to watch the backend agent")?;
    Ok(())
}

/// Raises the soft limit on open files to the hard limit, which an
/// unprivileged process may do (setrlimit(2), man-pages 6.20).
fn raise_open_file_limit() -> anyhow::Result<()> {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = limit.maximum;
    setrlimit(Resource::Nofile, limit).context("raising the limit on open files")
}

/// Clears what the agent leaves and exits on any of `STOP_SIGNALS`.
fn clear_on_signal(leftovers: Arc<Leftovers>) -> anyhow::Result<()> {
    let mut signals = Signals::new(crate::STOP_SIGNALS)?;
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            leftovers.clear();
            std::process::exit(0);
        }
    });
    Ok(())
}

/// What serves each client of the socket `socket` says, for the listening
/// loop (`listening::serve_clients`).
fn serving(
    agent: &Arc<Agent>,
    socket: ClientSocket,
) -> impl Fn(UnixStream) -> anyhow::Result<()> + Clone + Send + 'static {
    let agent = Arc::clone(agent);
    move |client| serve(&agent, client, &socket)
}

fn serve(agent: &Arc<Agent>, mut client: UnixStream, socket: &ClientSocket) -> anyhow::Result<()> {
    let peer = peer::peer(&client).context("reading the client's credentials")?;
    let caller_pid = admit(&peer, agent.uid).map_err(anyhow::Error::msg)?;
    let Some(first) = agent_protocol::read(&mut client).context("reading from the client")? else {
        return Ok(());
    };
    // A wrapper registers with its connection's first message; the backend
    // is not involved.
    if socket.takes_registrations()
        && let Some(registration) = terminal_protocol::read_registration(&first)
    {
        return terminal::serve(agent, client, caller_pid, registration);
    }
    let mut backend = backend::connect(&agent.backend)?;

    // The host keys this connection was bound to for agent forwarding, as
    // the backend accepted them.
    let mut forwarded_from: Vec<HostKey> = Vec::new();
    let mut request = first;
    loop {
        let to_forward = match message::handling(&request) {
            Handling::Forward(request) => Ok(request),
            Handling::Refuse(reason) => Err(reason),
            Handling::Confirm(asked) => {
                let caller = Caller {
                    stream: &client,
                    pid: caller_pid,
                    socket,
                    forwarded_from: &forwarded_from,
                };
                let askpass = agent.askpass.as_deref();
                let verdict = match confirm(&caller, askpass, &mut backend, asked)? {
                    Awaited::Answer(verdict) => verdict,
                    Awaited::CallerGone => return Ok(()),
                };
                match verdict {
                    Verdict::Allow => Ok(request.as_slice().into()),
                    Verdict::Refuse(reason) => Err(reason),
                }
            }
        };
        let reply = match to_forward {
            Ok(forwarded) => agent_protocol::exchange(&mut backend, &forwarded)
                .context("forwarding to the backend agent")?,
            Err(reason) => {
                // The reason holds text from the request (the key comment),
                // shown as the prompt shows it so it stays one log line.
                eprintln!(
                    "sshure: refused a request from process {caller_pid}: {}",
                    sanitize(&reason)
                );
                vec![agent_protocol::SSH_AGENT_FAILURE]
            }
        };
        if let Some(host_key) = message::bound_for_forwarding(&request, &reply) {
            forwarded_from.push(read_host_key(&host_key));
        }
        agent_protocol::write(&mut client, &reply).context("replying to the client")?;
        match agent_protocol::read(&mut client).context("reading from the client")? {
            Some(next) => request = next,
            None => return Ok(()),
        }
    }
}

/// A host key's type and fingerprint, or why it cannot be read.
fn read_host_key(key_blob: &[u8]) -> HostKey {
    key::name(key_blob).map_or_else(HostKey::Unreadable, HostKey::Known)
}

/// The process id of a client allowed to use the agent, or why it is not:
/// it must run as this agent's (effective) user, as `ssh-agent` requires
/// (OpenSSH 10.6p2 `ssh-agent.c` `handle_socket_read`) but with no exception
/// for root, and its process must be visible here, since the prompt names
/// it.
fn admit(peer: &peer::Peer, uid: rustix::process::Uid) -> Result<u32, String> {
    if peer.uid != uid {
        return Err(format!("refusing a client of user {}", peer.uid.as_raw()));
    }
    peer.pid
        .ok_or_else(|| "refusing a client whose process is outside this pid namespace".to_owned())
}

/// Asks whether `caller` may do what `asked` says, through `askpass`
/// (`SSH_ASKPASS`) when no terminal asks.
fn confirm(
    caller: &Caller,
    askpass: Option<&OsStr>,
    backend: &mut UnixStream,
    asked: Action<Vec<u8>>,
) -> anyhow::Result<Awaited<Verdict>> {
    let (named, action) = described(asked, || request_identities(backend))?;
    let outcome = action
        .and_then(|action| ask(caller, askpass, &action))
        .unwrap_or_else(|reason| Awaited::Answer(Verdict::Refuse(reason)));
    // Every refusal names what it was for.
    Ok(match outcome {
        Awaited::Answer(Verdict::Refuse(reason)) => {
            Awaited::Answer(Verdict::Refuse(format!("{named}: {reason}")))
        }
        outcome => outcome,
    })
}

/// What the log names a request by, and the action to ask about, its key
/// (if it is about one) described with its comment from the backend's
/// list of keys (`list_keys`, which gives its reply to
/// `SSH2_AGENTC_REQUEST_IDENTITIES` and is called only for an action about
/// a key), or why it is refused unasked. It is named by the action, the
/// key described with no comment when the backend does not list it, or by
/// the question alone when the key cannot be described. An error is
/// `list_keys`'s.
fn described(
    asked: Action<Vec<u8>>,
    list_keys: impl FnOnce() -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<(String, Result<Action<KeyIdentity>, String>)> {
    let question = asked.question();
    // The key's comment (none for an action about no key), or why the
    // backend's list does not give one.
    let listed = match asked.key() {
        Some(key_blob) => agent_protocol::identities(&list_keys()?).and_then(|keys| {
            keys.into_iter()
                .find(|key| &key.key_blob == key_blob)
                .map(|key| key.comment)
                .ok_or_else(|| "the backend agent does not list this key".to_owned())
        }),
        None => Ok(String::new()),
    };
    // A key the backend does not list is described with no comment.
    let action = asked.try_map_key(|key_blob| {
        Ok(KeyIdentity {
            comment: listed.clone().unwrap_or_default(),
            name: key::name(&key_blob)?,
        })
    });
    Ok(match (action, listed) {
        (Err(not_described), _) => (question.to_owned(), Err(not_described)),
        (Ok(action), Err(not_listed)) => (logged(&action), Err(not_listed)),
        (Ok(action), Ok(_)) => (logged(&action), Ok(action)),
    })
}

/// `action` on one line, for the log: its question and what it is about.
fn logged(action: &Action<KeyIdentity>) -> String {
    match action.subject() {
        Some(subject) => format!("{} {}", action.question(), subject.one_line()),
        None => action.question().to_owned(),
    }
}

/// The backend's list of keys: its reply to
/// `SSH2_AGENTC_REQUEST_IDENTITIES`.
fn request_identities(backend: &mut UnixStream) -> anyhow::Result<Vec<u8>> {
    agent_protocol::exchange(backend, &[agent_protocol::SSH2_AGENTC_REQUEST_IDENTITIES])
        .context("asking the backend agent for its keys")
}

/// Asks whether the caller may take `action`: in the terminal
/// `ClientSocket::asking_terminal` names, while its wrapper takes
/// requests; otherwise through `askpass`. The caller's hanging up
/// withdraws the question.
fn ask(
    caller: &Caller,
    askpass: Option<&OsStr>,
    action: &Action<KeyIdentity>,
) -> Result<Awaited<Verdict>, String> {
    let ancestry =
        proc::ancestry(caller.pid).map_err(|e| format!("reading the caller's ancestry: {e}"))?;
    // The request with `wrapper` (the asking terminal's, if any) as the
    // last process shown, built before a stream is opened, since the wrapper waits only
    // briefly for a request once it has the stream (`terminal_protocol`'s
    // REQUEST_TRANSFER_TIMEOUT), and reading command lines can take longer.
    let request_for = |wrapper: Option<u32>| -> Result<_, String> {
        let requested_by = caller::shown_chain(&ancestry.pids, wrapper)
            .into_iter()
            .map(caller::command_line)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("reading the callers' command lines: {e}"))?;
        Ok(ConfirmRequest {
            action: action.clone(),
            requested_by,
            forwarded_from: caller.forwarded_from.to_vec(),
        })
    };
    let no_terminal = match caller.socket.asking_terminal(&ancestry) {
        Ok(terminal) => {
            let request = request_for(Some(terminal.wrapper_pid))?;
            match terminal.open_request() {
                Ok(stream) => return stream.ask(&request, caller.stream),
                Err(e) => {
                    let no_terminal = NoTerminal::WrapperNotTaking(e);
                    eprintln!(
                        "sshure: asking process {} through the askpass: {no_terminal}",
                        caller.pid
                    );
                    no_terminal
                }
            }
        }
        Err(no_terminal) => no_terminal,
    };
    askpass::ask(
        askpass,
        &no_terminal,
        &request_for(None)?.shown(),
        caller.stream,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_protocol::ssh_string as string;
    use crate::agent_protocol::tests::identities_answer;
    use terminal::tests::made_up_terminal;

    #[test]
    fn only_a_visible_client_of_this_user_is_admitted() {
        let uid = rustix::process::Uid::from_raw;
        let peer = |pid, raw_uid| peer::Peer {
            pid,
            uid: uid(raw_uid),
        };
        assert_eq!(admit(&peer(Some(42), 1000), uid(1000)), Ok(42));
        assert!(admit(&peer(Some(42), 0), uid(1000)).is_err(), "root too");
        assert!(admit(&peer(Some(42), 1001), uid(1000)).is_err());
        assert!(admit(&peer(None, 1000), uid(1000)).is_err());
    }

    /// A made-up Ed25519 public key blob.
    fn ed25519_blob() -> Vec<u8> {
        [string(b"ssh-ed25519"), string([7; 32])].concat()
    }

    #[test]
    fn a_terminal_asks_only_the_clients_its_wrapper_started() {
        use crate::proc::{WalkEnd, tests::walk_that_stopped as walked};
        let terminal = ClientSocket::Terminal(Arc::new(made_up_terminal(30)));
        assert!(matches!(
            ClientSocket::Agent.asking_terminal(&walked(&[40, 30, 1], WalkEnd::Top)),
            Err(NoTerminal::AgentSocket)
        ));
        assert!(matches!(
            terminal.asking_terminal(&walked(&[40, 30, 1], WalkEnd::Top)),
            Ok(asking) if asking.wrapper_pid == 30
        ));
        // Not among its parents, or not among those `/proc` showed.
        for end in [WalkEnd::Top, WalkEnd::Unread] {
            assert!(matches!(
                terminal.asking_terminal(&walked(&[40, 20], end)),
                Err(NoTerminal::NotStartedByWrapper)
            ));
        }
    }

    #[test]
    fn a_listed_key_is_asked_about_with_its_comment() {
        let blob = ed25519_blob();
        let listed = identities_answer(&[(&blob, "demo@laptop")]);
        let (_, Ok(Action::Sign(key))) = described(Action::Sign(blob), || Ok(listed)).unwrap()
        else {
            panic!("not asked about");
        };
        assert_eq!(key.comment, "demo@laptop");
        assert_eq!(key.name.algorithm, "ED25519");
    }

    #[test]
    fn a_key_the_backend_does_not_list_is_refused_unasked_by_name() {
        let blob = ed25519_blob();
        let listed = identities_answer(&[(&[1, 2], "other")]);
        let (named, refusal) = described(Action::Remove(blob), || Ok(listed)).unwrap();
        assert!(
            named.starts_with("Remove this SSH key from the agent? Key ED25519 SHA256:"),
            "{named}"
        );
        assert_eq!(
            refusal.unwrap_err(),
            "the backend agent does not list this key"
        );
    }

    #[test]
    fn a_key_that_cannot_be_described_is_refused_by_its_question() {
        let listed = identities_answer(&[]);
        let (named, refusal) = described(Action::Sign(vec![3, 4]), || Ok(listed)).unwrap();
        assert_eq!(named, "Allow use of SSH key?");
        let reason = refusal.unwrap_err();
        assert!(reason.starts_with("the key is not valid"), "{reason}");
    }

    #[test]
    fn an_action_about_no_key_is_asked_without_listing_keys() {
        let (named, action) = described(Action::Lock, || panic!("the keys were listed")).unwrap();
        assert_eq!(named, Action::<KeyIdentity>::Lock.question());
        assert!(matches!(action, Ok(Action::Lock)));
    }
}
