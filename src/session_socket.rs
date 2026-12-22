//! Where a session's SSH key requests go without a terminal of their own
//! to ask in, by one rule (`SessionEnv::session_socket`): the `SSH_AUTH_SOCK`
//! the shells' startup files set (`sshure shell-init`, and `sshure
//! session-socket` for nushell), and the one `sshure wrap` gives a program
//! it runs without prompts.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::socket_dir::{NoSocketDir, SocketDir};

/// The session's variables that decide where its SSH key requests go.
#[derive(Debug)]
pub(crate) struct SessionEnv {
    /// `SSH_CONNECTION`, set in an SSH session.
    ssh_connection: Option<OsString>,
    /// `SSH_AUTH_SOCK`.
    auth_sock: AuthSock,
}

/// `SSH_AUTH_SOCK`, and whether a file is at its path: an agent that ends
/// removes every terminal's socket, so a terminal's socket that is gone
/// leads nowhere.
#[derive(Debug)]
enum AuthSock {
    /// Not set, or empty (which OpenSSH takes for no agent).
    Unset,
    /// A path no file is at.
    Gone(PathBuf),
    /// A path a file is at.
    Present(PathBuf),
}

impl AuthSock {
    /// The path, whether a file is there or not.
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Unset => None,
            Self::Gone(path) | Self::Present(path) => Some(path),
        }
    }
}

impl SessionEnv {
    /// This process's environment.
    pub(crate) fn here() -> Self {
        let auth_sock = match std::env::var_os("SSH_AUTH_SOCK") {
            None => AuthSock::Unset,
            Some(value) if value.is_empty() => AuthSock::Unset,
            Some(value) => {
                let path = PathBuf::from(value);
                if std::fs::symlink_metadata(&path).is_ok() {
                    AuthSock::Present(path)
                } else {
                    AuthSock::Gone(path)
                }
            }
        };
        Self {
            ssh_connection: std::env::var_os("SSH_CONNECTION"),
            auth_sock,
        }
    }

    /// The agent forwarded into this SSH session (`ssh -A`), which is kept:
    /// in an SSH session, an `SSH_AUTH_SOCK` outside sshure's socket
    /// directory here. Inside it, the backend's socket, which never asks,
    /// is not taken for a forwarded agent. Home Manager's `sshAuthSock`
    /// keeps one by a like rule (home-manager
    /// `modules/misc/ssh-auth-sock.nix`).
    fn forwarded_agent(&self, socket_dir: Option<&SocketDir>) -> Option<PathBuf> {
        let auth_sock = self.auth_sock.path()?;
        let in_ssh_session = self
            .ssh_connection
            .as_deref()
            .is_some_and(|value| !value.is_empty());
        let ours = socket_dir.is_some_and(|dir| dir.contains(auth_sock));
        (in_ssh_session && !ours).then(|| auth_sock.to_owned())
    }

    /// Where requests go without prompts of their own: a wrapped
    /// terminal's socket already set (by the wrapper of a terminal this
    /// runs in) is kept while it is there, since sshure's sockets always
    /// ask someone; else a forwarded agent is kept; else the agent's own
    /// socket in `socket_dir`.
    pub(crate) fn session_socket(&self, socket_dir: &SocketDir) -> SessionSocket {
        if let AuthSock::Present(auth_sock) = &self.auth_sock
            && socket_dir.is_terminal_socket(auth_sock)
        {
            return SessionSocket::Inherited(auth_sock.to_owned());
        }
        match self.forwarded_agent(Some(socket_dir)) {
            Some(forwarded) => SessionSocket::Forwarded(forwarded),
            None => SessionSocket::Agent(socket_dir.agent()),
        }
    }

    /// As `session_socket`, given the socket directory or why there is none:
    /// without one only a forwarded agent is kept, and otherwise there is
    /// no agent, rather than one that does not ask: `SSH_AUTH_SOCK` is
    /// then unset.
    pub(crate) fn session_socket_or_no_agent(
        &self,
        socket_dir: Result<&SocketDir, &NoSocketDir>,
    ) -> Result<SessionSocket, NoAgent> {
        match socket_dir {
            Ok(socket_dir) => Ok(self.session_socket(socket_dir)),
            Err(why) => self
                .forwarded_agent(None)
                .map(SessionSocket::Forwarded)
                .ok_or_else(|| NoAgent(why.clone())),
        }
    }
}

/// The session's socket: the `SSH_AUTH_SOCK` a shell or program gets when
/// no terminal of its own registered with the agent (what `sshure
/// session-socket` prints). Displayed, the end of the sentence the
/// wrapper says it with.
#[derive(Debug, PartialEq)]
pub(crate) enum SessionSocket {
    /// A wrapped terminal's socket the program inherited, which asks in
    /// that terminal about the programs its wrapper started, and in the
    /// askpass window about the rest.
    Inherited(PathBuf),
    /// The agent forwarded into this SSH session, which asks on the machine
    /// the person sits at.
    Forwarded(PathBuf),
    /// The agent's own socket: requests fail until the agent runs, and are
    /// asked about in the askpass window after, never passed by.
    Agent(PathBuf),
}

impl SessionSocket {
    /// The `SSH_AUTH_SOCK` to set.
    pub(crate) fn socket(&self) -> &Path {
        match self {
            Self::Inherited(socket) | Self::Forwarded(socket) | Self::Agent(socket) => socket,
        }
    }
}

impl std::fmt::Display for SessionSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Inherited(socket) => {
                write!(f, "keep going to {}", socket.display())
            }
            Self::Forwarded(socket) => {
                write!(f, "go to the forwarded agent at {}", socket.display())
            }
            Self::Agent(socket) => {
                write!(f, "go to {} and the askpass window", socket.display())
            }
        }
    }
}

/// No agent for the session: there is no socket directory, for the reason
/// held, and no forwarded agent. `SSH_AUTH_SOCK` is left unset, so
/// requests fail. Displayed, the end of the wrapper's sentence, as for
/// `SessionSocket`; the reason is said once, before it (`why`, which the
/// wrapper and `say_no_agent` print).
#[derive(Debug, PartialEq)]
pub(crate) struct NoAgent(NoSocketDir);

impl NoAgent {
    /// Why there is no socket directory.
    pub(crate) fn why(&self) -> &NoSocketDir {
        &self.0
    }
}

impl std::fmt::Display for NoAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("fail (SSH_AUTH_SOCK is unset)")
    }
}

/// Says `why` on standard error when that is a terminal, as the startup
/// line's commands say what went wrong: a person starting a shell sees
/// it, while scripts (a zsh or fish script under cron runs a startup file
/// too) stay quiet.
pub(crate) fn say_to_a_person(why: impl std::fmt::Display) {
    if std::io::stderr().is_terminal() {
        eprintln!("sshure: {why}");
    }
}

/// Where this process's session's requests go, by the one rule
/// (`SessionEnv::session_socket_or_no_agent`), read from this process's
/// environment and socket directory once.
pub(crate) fn session_socket_here() -> Result<SessionSocket, NoAgent> {
    SessionEnv::here().session_socket_or_no_agent(SocketDir::from_env().as_ref())
}

/// Says why the session has no agent (`say_to_a_person`), as the line
/// that leaves `SSH_AUTH_SOCK` unset is written; `ssh-add` still says it
/// cannot reach an agent.
pub(crate) fn say_no_agent(no_agent: &NoAgent) {
    say_to_a_person(format_args!(
        "{}; no SSH agent for this session",
        no_agent.why()
    ));
}

/// `sshure session-socket`, for nushell, whose startup file cannot run
/// code a command prints: prints the session's socket (`session_socket_here`)
/// without a newline, or nothing, saying why, without one. It exits 0
/// either way, so a shell's startup does not stop over it (nushell fails
/// a subexpression whose command fails).
pub fn print() -> anyhow::Result<()> {
    match session_socket_here() {
        Ok(session_socket) => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(session_socket.socket().as_os_str().as_bytes())?;
            stdout.flush()?;
        }
        Err(no_agent) => say_no_agent(&no_agent),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;
    use crate::socket_dir::tests::no_socket_dir;

    /// A session whose `SSH_AUTH_SOCK`, if set and not empty, names a file
    /// that is there.
    fn env(ssh_connection: Option<&OsStr>, auth_sock: Option<&OsStr>) -> SessionEnv {
        SessionEnv {
            ssh_connection: ssh_connection.map(OsStr::to_owned),
            auth_sock: match auth_sock {
                Some(path) if !path.is_empty() => AuthSock::Present(path.into()),
                _ => AuthSock::Unset,
            },
        }
    }

    #[test]
    fn a_forwarded_agent_is_kept_only_in_an_ssh_session_and_when_not_ours() {
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let session = Some(OsStr::new("10.0.0.1 50000 10.0.0.2 22"));
        let forwarded = Some(OsStr::new("/tmp/ssh-made-up/agent.7"));
        assert_eq!(
            env(session, forwarded)
                .forwarded_agent(Some(&ours))
                .as_deref(),
            Some(Path::new("/tmp/ssh-made-up/agent.7"))
        );
        assert_eq!(
            env(session, forwarded).forwarded_agent(None).as_deref(),
            Some(Path::new("/tmp/ssh-made-up/agent.7"))
        );
        // Not in an SSH session.
        assert_eq!(env(None, forwarded).forwarded_agent(Some(&ours)), None);
        assert_eq!(
            env(Some(OsStr::new("")), forwarded).forwarded_agent(Some(&ours)),
            None
        );
        // No agent forwarded.
        assert_eq!(env(session, None).forwarded_agent(Some(&ours)), None);
        assert_eq!(
            env(session, Some(OsStr::new(""))).forwarded_agent(Some(&ours)),
            None
        );
        // One of sshure's own sockets, inherited inside the session.
        let agent = ours.agent();
        assert_eq!(
            env(session, Some(agent.as_os_str())).forwarded_agent(Some(&ours)),
            None
        );
        let terminal = ours.terminal(1, 2);
        assert_eq!(
            env(session, Some(terminal.as_os_str())).forwarded_agent(Some(&ours)),
            None
        );
    }

    #[test]
    fn without_prompts_a_forwarded_agent_is_kept_else_the_agents_socket_is_used() {
        let none = no_socket_dir("made-up: no runtime directory");
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let session = Some(OsStr::new("10.0.0.1 50000 10.0.0.2 22"));
        let forwarded = Some(OsStr::new("/tmp/ssh-made-up/agent.7"));
        let forwarded_path = Path::new("/tmp/ssh-made-up/agent.7").to_owned();
        for dir in [Some(&ours), None] {
            assert_eq!(
                env(session, forwarded).session_socket_or_no_agent(dir.ok_or(&none)),
                Ok(SessionSocket::Forwarded(forwarded_path.clone()))
            );
        }
        assert_eq!(
            env(None, forwarded).session_socket(&ours),
            SessionSocket::Agent(ours.agent())
        );
        assert_eq!(
            env(None, forwarded).session_socket_or_no_agent(Err(&none)),
            Err(NoAgent(none.clone()))
        );
    }

    #[test]
    fn a_session_keeps_a_forwarded_agent_or_sshures_socket_else_uses_the_agents() {
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let session = Some(OsStr::new("10.0.0.1 50000 10.0.0.2 22"));
        let terminal = ours.terminal(1, 2);
        let none = no_socket_dir("made-up: no runtime directory");
        let socket = |ssh_connection, auth_sock: Option<&OsStr>, dir: Option<&SocketDir>| {
            env(ssh_connection, auth_sock)
                .session_socket_or_no_agent(dir.ok_or(&none))
                .ok()
                .map(|session_socket| session_socket.socket().to_owned())
        };
        // Nothing set, or another agent's socket: the agent's own.
        assert_eq!(socket(None, None, Some(&ours)), Some(ours.agent()));
        assert_eq!(
            socket(None, Some(OsStr::new("")), Some(&ours)),
            Some(ours.agent())
        );
        assert_eq!(
            socket(
                None,
                Some(OsStr::new("/run/user/4242/ssh-agent")),
                Some(&ours)
            ),
            Some(ours.agent())
        );
        // The backend, which never asks, is not kept, in an SSH session or
        // not: it is not a forwarded agent.
        for ssh_connection in [None, session] {
            assert_eq!(
                socket(
                    ssh_connection,
                    Some(ours.backend().as_os_str()),
                    Some(&ours)
                ),
                Some(ours.agent())
            );
        }
        // A wrapped terminal's socket is kept, in an SSH session or not.
        for ssh_connection in [None, session] {
            assert_eq!(
                socket(ssh_connection, Some(terminal.as_os_str()), Some(&ours)),
                Some(terminal.clone())
            );
        }
        // Not once it is gone: the agent that made it has ended.
        let gone = SessionEnv {
            auth_sock: AuthSock::Gone(terminal.clone()),
            ..env(None, None)
        };
        assert_eq!(
            gone.session_socket_or_no_agent(Ok(&ours)),
            Ok(SessionSocket::Agent(ours.agent()))
        );
        // So is one named through a runtime directory ending in `/`.
        let slashed = SocketDir::in_runtime_dir(Path::new("/run/user/4242/"));
        assert_eq!(
            socket(None, Some(terminal.as_os_str()), Some(&slashed)),
            Some(terminal.clone())
        );
        // A forwarded agent is kept, with a socket directory or without.
        let forwarded = Some(OsStr::new("/tmp/ssh-made-up/agent.7"));
        for dir in [Some(&ours), None] {
            assert_eq!(
                socket(session, forwarded, dir).as_deref(),
                Some(Path::new("/tmp/ssh-made-up/agent.7"))
            );
        }
        // No socket directory and nothing forwarded: none.
        assert_eq!(socket(None, forwarded, None), None);
        assert_eq!(socket(None, None, None), None);
        // The error says why there is no socket directory.
        assert_eq!(
            env(None, None).session_socket_or_no_agent(Err(&none)),
            Err(NoAgent(none.clone()))
        );
    }

    #[test]
    fn a_program_without_prompts_in_a_wrapped_terminal_keeps_its_socket() {
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let terminal = ours.terminal(1, 2);
        let session_socket = env(None, Some(terminal.as_os_str())).session_socket(&ours);
        assert_eq!(session_socket, SessionSocket::Inherited(terminal.clone()));
        assert_eq!(
            session_socket.to_string(),
            format!("keep going to {}", terminal.display())
        );
        // The agent's own socket, inherited, is named as the agent's.
        assert_eq!(
            env(None, Some(ours.agent().as_os_str())).session_socket(&ours),
            SessionSocket::Agent(ours.agent())
        );
    }
}
