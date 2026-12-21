//! Where a session's SSH key requests go when sshure does not register a
//! terminal for it: `sshure session-socket`, which the shells' startup
//! files run to set `SSH_AUTH_SOCK`, and `sshure wrap` for a terminal
//! without prompts.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::socket_dir::SocketDir;

/// The session's variables that decide where its SSH key requests go.
#[derive(Debug)]
pub struct SessionEnv {
    /// `SSH_CONNECTION`, set in an SSH session.
    ssh_connection: Option<OsString>,
    /// `SSH_AUTH_SOCK`.
    auth_sock: Option<OsString>,
}

impl SessionEnv {
    /// This process's environment.
    pub fn here() -> Self {
        Self {
            ssh_connection: std::env::var_os("SSH_CONNECTION"),
            auth_sock: std::env::var_os("SSH_AUTH_SOCK"),
        }
    }

    /// `SSH_AUTH_SOCK` as a path, if it is set and not empty.
    fn auth_sock(&self) -> Option<&Path> {
        self.auth_sock
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(Path::new)
    }

    /// The agent forwarded into this SSH session (`ssh -A`), which is kept:
    /// in an SSH session, an `SSH_AUTH_SOCK` that is not a socket on which
    /// sshure here asks. Home Manager's `sshAuthSock` keeps one by the
    /// same rule (home-manager `modules/misc/ssh-auth-sock.nix`).
    fn forwarded_agent(&self, socket_dir: Option<&SocketDir>) -> Option<PathBuf> {
        let auth_sock = self.auth_sock()?;
        let in_ssh_session = self
            .ssh_connection
            .as_deref()
            .is_some_and(|value| !value.is_empty());
        let ours = socket_dir.is_some_and(|dir| dir.is_asking_socket(auth_sock));
        (in_ssh_session && !ours).then(|| auth_sock.to_owned())
    }

    /// Where requests go without prompts: a forwarded agent is kept;
    /// otherwise the agent's own socket in `socket_dir`.
    pub fn unprompted(&self, socket_dir: &SocketDir) -> Unprompted {
        match self.forwarded_agent(Some(socket_dir)) {
            Some(forwarded) => Unprompted::Forwarded(forwarded),
            None => Unprompted::AgentSocket(socket_dir.agent()),
        }
    }

    /// As `unprompted`, given the socket directory or why there is none:
    /// without one only a forwarded agent is kept, and otherwise there is
    /// no agent.
    pub fn unprompted_or_no_agent(
        &self,
        socket_dir: Result<&SocketDir, &anyhow::Error>,
    ) -> Result<Unprompted, NoAgent> {
        match socket_dir {
            Ok(socket_dir) => Ok(self.unprompted(socket_dir)),
            Err(why) => self
                .forwarded_agent(None)
                .map(Unprompted::Forwarded)
                .ok_or_else(|| NoAgent(format!("{why:#}"))),
        }
    }

    /// The socket a session's programs use: one of sshure's sockets
    /// already set (a wrapped terminal's, which `sshure wrap` gave the
    /// shell running this), else where `unprompted_or_no_agent` says: no
    /// agent, rather than one that does not ask, when there is no socket
    /// directory and nothing is forwarded.
    pub fn session_socket(
        &self,
        socket_dir: Result<&SocketDir, &anyhow::Error>,
    ) -> Result<PathBuf, NoAgent> {
        if let (Ok(dir), Some(auth_sock)) = (socket_dir, self.auth_sock())
            && dir.is_asking_socket(auth_sock)
        {
            return Ok(auth_sock.to_owned());
        }
        self.unprompted_or_no_agent(socket_dir)
            .map(|unprompted| unprompted.socket().to_owned())
    }
}

/// Where SSH key requests go without a terminal's prompts; displayed, the
/// end of the sentence the wrapper says it with.
#[derive(Debug, PartialEq)]
pub enum Unprompted {
    /// The agent forwarded into this SSH session, which asks on the machine
    /// the person sits at.
    Forwarded(PathBuf),
    /// The agent's own socket: requests fail until the agent runs, and are
    /// asked about in the askpass window after, never passed by.
    AgentSocket(PathBuf),
}

impl Unprompted {
    /// The `SSH_AUTH_SOCK` to set.
    pub fn socket(&self) -> &Path {
        match self {
            Self::Forwarded(socket) | Self::AgentSocket(socket) => socket,
        }
    }
}

impl std::fmt::Display for Unprompted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forwarded(socket) => {
                write!(f, "go to the forwarded agent at {}", socket.display())
            }
            Self::AgentSocket(socket) => {
                write!(f, "go to {} and the askpass window", socket.display())
            }
        }
    }
}

/// No agent for the session: there is no socket directory, for the reason
/// held, and no forwarded agent. `SSH_AUTH_SOCK` is left unset, so
/// requests fail. Displayed, the end of the wrapper's sentence, as for
/// `Unprompted`.
#[derive(Debug, PartialEq)]
pub struct NoAgent(String);

impl NoAgent {
    /// Why there is no socket directory.
    pub fn why(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for NoAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("fail (SSH_AUTH_SOCK is unset)")
    }
}

/// `sshure session-socket`: prints `SessionEnv::session_socket` for this
/// process's environment, without a newline, for a shell to set
/// `SSH_AUTH_SOCK` to.
/// Without one it prints nothing, which `ssh` takes as no agent (OpenSSH
/// 10.6p2 `authfd.c`, `ssh_get_authentication_socket`), and says why on
/// standard error when that is a terminal: a person starting a shell sees
/// it, while scripts (a zsh or fish script under cron runs this too) stay
/// quiet; `ssh-add` still says it cannot reach an agent. It exits 0 either
/// way, so a shell's startup does not stop over it (nushell fails a
/// subexpression whose command fails).
pub fn print() -> anyhow::Result<()> {
    let socket_dir = SocketDir::from_env();
    match SessionEnv::here().session_socket(socket_dir.as_ref()) {
        Ok(socket) => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(socket.as_os_str().as_bytes())?;
            stdout.flush()?;
        }
        Err(no_agent) if std::io::stderr().is_terminal() => {
            eprintln!("sshure: {}; no SSH agent for this session", no_agent.why())
        }
        Err(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    fn env(ssh_connection: Option<&OsStr>, auth_sock: Option<&OsStr>) -> SessionEnv {
        SessionEnv {
            ssh_connection: ssh_connection.map(OsStr::to_owned),
            auth_sock: auth_sock.map(OsStr::to_owned),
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
        let none = anyhow::anyhow!("made-up: no runtime directory");
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let session = Some(OsStr::new("10.0.0.1 50000 10.0.0.2 22"));
        let forwarded = Some(OsStr::new("/tmp/ssh-made-up/agent.7"));
        let forwarded_path = Path::new("/tmp/ssh-made-up/agent.7").to_owned();
        for dir in [Some(&ours), None] {
            assert_eq!(
                env(session, forwarded).unprompted_or_no_agent(dir.ok_or(&none)),
                Ok(Unprompted::Forwarded(forwarded_path.clone()))
            );
        }
        assert_eq!(
            env(None, forwarded).unprompted(&ours),
            Unprompted::AgentSocket(ours.agent())
        );
        assert_eq!(
            env(None, forwarded).unprompted_or_no_agent(Err(&none)),
            Err(NoAgent("made-up: no runtime directory".to_owned()))
        );
    }

    #[test]
    fn a_session_keeps_a_forwarded_agent_or_sshures_socket_else_uses_the_agents() {
        let ours = SocketDir::in_runtime_dir(Path::new("/run/user/4242"));
        let session = Some(OsStr::new("10.0.0.1 50000 10.0.0.2 22"));
        let terminal = ours.terminal(1, 2);
        let none = anyhow::anyhow!("made-up: no runtime directory");
        let socket = |ssh_connection, auth_sock: Option<&OsStr>, dir: Option<&SocketDir>| {
            env(ssh_connection, auth_sock)
                .session_socket(dir.ok_or(&none))
                .ok()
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
        // The backend, which never asks, is not kept.
        assert_eq!(
            socket(None, Some(ours.backend().as_os_str()), Some(&ours)),
            Some(ours.agent())
        );
        // A wrapped terminal's socket is kept, in an SSH session or not.
        for ssh_connection in [None, session] {
            assert_eq!(
                socket(ssh_connection, Some(terminal.as_os_str()), Some(&ours)),
                Some(terminal.clone())
            );
        }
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
            env(None, None).session_socket(Err(&none)),
            Err(NoAgent("made-up: no runtime directory".to_owned()))
        );
    }
}
