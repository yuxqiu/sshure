//! `sshure agent`: an SSH agent in front of a backend agent that holds
//! the keys (OpenSSH's `ssh-agent`, which it can start itself). It passes
//! every message through to the backend, asks a person before each
//! signature and before keys are removed or the agent locked, and drops the
//! confirm constraint from keys added through it.
//!
//! Who asks depends on the socket a client came to: each wrapped terminal
//! has its own (`terminal`), whose wrapper draws the prompt; the agent's
//! own socket, used outside wrapped terminals, asks through the desktop
//! askpass.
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

use std::ffi::OsStr;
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
use crate::shown_text::sanitize;
use crate::socket_dir::SocketDir;
use crate::terminal_protocol::{
    self, Action, ConfirmRequest, HostKey, KeyIdentity, REMOVE_QUESTION, SIGN_QUESTION,
    ShownRequest, Verdict,
};
pub use backend::Backend;
use listening::{ListeningSocket, SocketFiles, SpareDescriptor, serve_clients_forever};
use message::{Asked, Handling};

/// How asking a person ended.
enum Outcome {
    Answered(Verdict),
    /// The caller closed its connection to the agent before the answer.
    CallerGone,
}

/// The socket a client came to, which decides who asks the person about
/// its requests and whether it may register a terminal.
#[derive(Clone)]
enum ClientSocket {
    /// The agent's own socket: the desktop askpass (`SSH_ASKPASS`, if set)
    /// asks, and wrappers register their terminals here.
    Agent { askpass: Option<Arc<OsStr>> },
    /// A terminal's socket: its wrapper asks.
    Terminal(Arc<terminal::Terminal>),
}

impl ClientSocket {
    /// Whether a client may register a terminal, its connection becoming
    /// the terminal's channel. Only on the agent's own socket: on a
    /// terminal's, the message is an extension like any other, which the
    /// backend refuses.
    fn takes_registrations(&self) -> bool {
        matches!(self, ClientSocket::Agent { .. })
    }

    /// The wrapper's process, which the question's chain of callers stops
    /// at.
    fn wrapper_pid(&self) -> Option<u32> {
        match self {
            ClientSocket::Agent { .. } => None,
            ClientSocket::Terminal(terminal) => Some(terminal.wrapper_pid),
        }
    }

    /// Asks about `request` for `caller`, whose hanging up withdraws it.
    /// An error is the reason it is refused unanswered.
    fn ask(&self, request: &ShownRequest, caller: &UnixStream) -> Result<Outcome, String> {
        match self {
            ClientSocket::Agent { askpass } => askpass::ask(askpass.as_deref(), request, caller),
            ClientSocket::Terminal(terminal) => terminal.ask(request, caller),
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
    /// Removes the sockets and sends the backend SIGTERM. The kernel's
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
    });
    announce(socket.path())?;
    let client_socket = ClientSocket::Agent {
        askpass: std::env::var_os("SSH_ASKPASS").map(Arc::from),
    };
    match serve_clients_forever(
        &socket,
        &agent.spare_descriptor,
        serving(&agent, client_socket),
    )? {}
}

/// Prints where the agent listens as `ssh-agent -D` does, for a shell to
/// `eval` (OpenSSH 10.6p2 `ssh-agent.c`, line 2531).
fn announce(socket: &Path) -> anyhow::Result<()> {
    let path = socket
        .to_str()
        .with_context(|| format!("{} is not UTF-8", socket.display()))?;
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "SSH_AUTH_SOCK={}; export SSH_AUTH_SOCK;",
        shell_words::quote(path)
    )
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
/// loop (`serve_clients_forever`, `serve_clients_until_hangup`).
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
    if socket.takes_registrations() && first == terminal_protocol::terminal_registration() {
        return terminal::serve(agent, client, caller_pid);
    }
    let mut backend = backend::connect(&agent.backend)?;

    // The verdict on removing every key (the person's answer, or a refusal
    // when nobody could be asked) holds for one remove-all right after it:
    // `ssh-add -D` sends two remove-all messages, one after the other,
    // whatever the first got (OpenSSH 10.6p2 `ssh-add.c` `delete_all`). An
    // allow holds only if the backend lists no keys when checked, as right
    // after the removal it allowed; keys added before the check, over any
    // connection, are asked about again. A key added over another
    // connection between the check and the removal is removed unasked: a
    // window of one round trip to the backend, which removes a key but
    // never uses one. Any other message, or a third remove-all, is asked
    // about again too.
    let mut removing_all: Option<Verdict> = None;
    // The host keys this connection was bound to for agent forwarding, as
    // the backend accepted them.
    let mut forwarded_from: Vec<HostKey> = Vec::new();
    let mut request = first;
    loop {
        let handling = message::handling(&request);
        let earlier_remove_all = match removing_all
            .take()
            .filter(|_| matches!(handling, Handling::Confirm(Asked::RemoveAll)))
        {
            Some(Verdict::Allow) => {
                // Counted over a new connection: the client's may have sent
                // `session-bind@openssh.com`, and then the backend leaves
                // keys restricted to other hosts out of its list but removes
                // them with the rest (OpenSSH 10.6p2 `ssh-agent.c`:
                // `process_request_identities` skips a key
                // `identity_permitted` refuses; `process_remove_all_identities`
                // removes every key). A connection that bound no session
                // sees every key (`identity_permitted`, "local use").
                let listed = request_identities(&mut backend::connect(&agent.backend)?)?;
                agent_protocol::identities(&listed)
                    .is_ok_and(|keys| keys.is_empty())
                    .then_some(Verdict::Allow)
            }
            earlier => earlier,
        };
        let to_forward = match handling {
            Handling::Forward(request) => Ok(request),
            Handling::Refuse(reason) => Err(reason),
            Handling::Confirm(asked) => {
                let verdict = match earlier_remove_all {
                    Some(earlier) => earlier,
                    None => {
                        let caller = Caller {
                            stream: &client,
                            pid: caller_pid,
                            socket,
                            forwarded_from: &forwarded_from,
                        };
                        let verdict = match confirm(&caller, &mut backend, &asked)? {
                            Outcome::Answered(verdict) => verdict,
                            Outcome::CallerGone => return Ok(()),
                        };
                        if asked == Asked::RemoveAll {
                            removing_all = Some(verdict.clone());
                        }
                        verdict
                    }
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

/// Asks whether `caller` may do what `asked` says.
fn confirm(caller: &Caller, backend: &mut UnixStream, asked: &Asked) -> anyhow::Result<Outcome> {
    let action = match asked {
        Asked::Sign { key_blob } => {
            key_action(KeyUse::Sign, key_blob, &request_identities(backend)?)
        }
        Asked::Remove { key_blob } => {
            key_action(KeyUse::Remove, key_blob, &request_identities(backend)?)
        }
        Asked::RemoveAll => Ok(Action::RemoveAll),
        Asked::RemoveSmartcard { provider } => Ok(Action::RemoveSmartcard {
            provider: provider.clone(),
        }),
        Asked::Lock => Ok(Action::Lock),
    };
    let (named, outcome) = match action {
        Ok(action) => {
            let named = logged(&action);
            let outcome = ask(caller, action)
                .unwrap_or_else(|reason| Outcome::Answered(Verdict::Refuse(reason)));
            (named, outcome)
        }
        Err(Unasked { named, reason }) => (named, Outcome::Answered(Verdict::Refuse(reason))),
    };
    // Every refusal names what it was for.
    Ok(match outcome {
        Outcome::Answered(Verdict::Refuse(reason)) => {
            Outcome::Answered(Verdict::Refuse(format!("{named}: {reason}")))
        }
        outcome => outcome,
    })
}

/// What a request about one key asks for.
#[derive(Debug, Clone, Copy)]
enum KeyUse {
    Sign,
    Remove,
}

impl KeyUse {
    fn question(self) -> &'static str {
        match self {
            KeyUse::Sign => SIGN_QUESTION,
            KeyUse::Remove => REMOVE_QUESTION,
        }
    }

    fn action(self, key: KeyIdentity) -> Action {
        match self {
            KeyUse::Sign => Action::Sign(key),
            KeyUse::Remove => Action::Remove(key),
        }
    }
}

/// A request refused without asking anyone: what the log names it by, and
/// why.
#[derive(Debug, PartialEq, Eq)]
struct Unasked {
    named: String,
    reason: String,
}

/// The action to ask about for the key in `key_blob`, with its comment
/// from the backend's list of keys (`answer`, its reply to
/// `SSH2_AGENTC_REQUEST_IDENTITIES`), or why it is refused
/// unasked. Such a refusal is named by the key when it can be described
/// (with no comment if the backend does not list it), else by the question
/// alone.
fn key_action(key_use: KeyUse, key_blob: &[u8], answer: &[u8]) -> Result<Action, Unasked> {
    // The key's comment, or why the key is refused unasked.
    let listed = agent_protocol::identities(answer).and_then(|keys| {
        keys.into_iter()
            .find(|key| key.key_blob == key_blob)
            .map(|key| key.comment)
            .ok_or_else(|| "the backend agent does not list this key".to_owned())
    });
    let comment = listed.clone().unwrap_or_default();
    let name = key::name(key_blob).map_err(|reason| Unasked {
        named: key_use.question().to_owned(),
        reason,
    })?;
    let action = key_use.action(KeyIdentity { comment, name });
    match listed {
        Ok(_) => Ok(action),
        Err(reason) => Err(Unasked {
            named: logged(&action),
            reason,
        }),
    }
}

/// `action` on one line, for the log: its question and what it is about.
fn logged(action: &Action) -> String {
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

/// Asks, as the caller's socket says, whether the caller may take `action`.
fn ask(caller: &Caller, action: Action) -> Result<Outcome, String> {
    let ancestry =
        caller::ancestry(caller.pid).map_err(|e| format!("reading the caller's ancestry: {e}"))?;
    let requested_by = caller::shown_chain(&ancestry, caller.socket.wrapper_pid())
        .into_iter()
        .map(caller::command_line)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("reading the callers' command lines: {e}"))?;
    let request = ConfirmRequest {
        action,
        requested_by,
        forwarded_from: caller.forwarded_from.to_vec(),
    }
    .shown();
    caller.socket.ask(&request, caller.stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_protocol::ssh_string as string;
    use crate::agent_protocol::tests::identities_answer;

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
    fn a_listed_key_is_asked_about_with_its_comment() {
        let blob = ed25519_blob();
        let listed = identities_answer(&[(&blob, "demo@laptop")]);
        let Ok(Action::Sign(key)) = key_action(KeyUse::Sign, &blob, &listed) else {
            panic!("not asked about");
        };
        assert_eq!(key.comment, "demo@laptop");
        assert_eq!(key.name.algorithm, "ED25519");
    }

    #[test]
    fn a_key_the_backend_does_not_list_is_refused_unasked_by_name() {
        let blob = ed25519_blob();
        let listed = identities_answer(&[(&[1, 2], "other")]);
        let refusal = key_action(KeyUse::Remove, &blob, &listed).unwrap_err();
        assert!(
            refusal
                .named
                .starts_with("Remove this SSH key from the agent? Key ED25519 SHA256:"),
            "{refusal:?}"
        );
        assert_eq!(refusal.reason, "the backend agent does not list this key");
    }

    #[test]
    fn a_key_that_cannot_be_described_is_refused_by_its_question() {
        let listed = identities_answer(&[]);
        let refusal = key_action(KeyUse::Sign, &[3, 4], &listed).unwrap_err();
        assert_eq!(refusal.named, "Allow use of SSH key?");
        assert!(
            refusal.reason.starts_with("the key is not valid"),
            "{refusal:?}"
        );
    }
}
