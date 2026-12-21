//! Where the agent's sockets are: one directory, `sshure`, in the user's
//! runtime directory, `$XDG_RUNTIME_DIR`, which only its user can enter
//! (mode 0700, XDG Base Directory Specification 0.8). The agent, the
//! wrapper and the tests all find them here.

use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};

/// The directory holding the agent's sockets.
pub struct SocketDir(PathBuf);

/// The agent's socket in the directory, as `docs/manual-setup.md` and
/// `nix/check-session-socket.sh` name it.
const AGENT_SOCKET_NAME: &str = "agent.sock";

impl SocketDir {
    /// The one in `runtime_dir`.
    pub fn in_runtime_dir(runtime_dir: &Path) -> Self {
        Self(runtime_dir.join("sshure"))
    }

    /// The one in `$XDG_RUNTIME_DIR`.
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self::in_runtime_dir(&runtime_dir_from(std::env::var_os(
            "XDG_RUNTIME_DIR",
        ))?))
    }

    /// Creates the directory if it is missing, and checks that only this
    /// user can enter it.
    pub fn create(&self) -> anyhow::Result<()> {
        let dir = &self.0;
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
        let meta = std::fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.permissions().mode() & 0o777 == 0o700,
            "{} must be a directory owned by this user with mode 0700",
            dir.display()
        );
        Ok(())
    }

    /// Whether `path` is a socket on which sshure asks: the agent's own
    /// or a terminal's, directly in this directory. Not the backend's,
    /// which never asks, and not a path through `..`.
    pub fn is_asking_socket(&self, path: &Path) -> bool {
        let in_this_dir = path.parent() == Some(self.0.as_path());
        let name = path.file_name().and_then(|name| name.to_str());
        in_this_dir
            && name.is_some_and(|name| name == AGENT_SOCKET_NAME || is_terminal_socket_name(name))
    }

    /// The socket the agent listens on, which every client not in a
    /// wrapped terminal uses and every wrapper registers through.
    pub fn agent(&self) -> PathBuf {
        self.0.join(AGENT_SOCKET_NAME)
    }

    /// The socket of a backend agent that sshure starts.
    pub fn backend(&self) -> PathBuf {
        self.0.join("backend.sock")
    }

    /// The socket of the `number`th terminal registered with the agent
    /// whose process is `agent_pid`.
    pub fn terminal(&self, agent_pid: u32, number: u64) -> PathBuf {
        self.0.join(format!("terminal-{agent_pid}-{number}.sock"))
    }
}

/// Whether `name` is a terminal socket's file name, as `SocketDir::terminal`
/// makes them.
fn is_terminal_socket_name(name: &str) -> bool {
    let numbers = name
        .strip_prefix("terminal-")
        .and_then(|rest| rest.strip_suffix(".sock"));
    numbers
        .and_then(|numbers| numbers.split_once('-'))
        .is_some_and(|(pid, number)| pid.parse::<u32>().is_ok() && number.parse::<u64>().is_ok())
}

/// The runtime directory named by `value`, the value of `XDG_RUNTIME_DIR`.
/// A relative path is not one (the specification says to ignore it), and
/// an empty value is relative.
fn runtime_dir_from(value: Option<std::ffi::OsString>) -> anyhow::Result<PathBuf> {
    let dir =
        PathBuf::from(value.context("XDG_RUNTIME_DIR is not set; it holds the agent's sockets")?);
    ensure!(
        dir.is_absolute(),
        "XDG_RUNTIME_DIR is {dir:?}, not an absolute path; it holds the agent's sockets"
    );
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_agents_and_the_terminals_sockets_ask() {
        let dir = SocketDir::in_runtime_dir(Path::new("/r"));
        let asks = |path: &str| dir.is_asking_socket(Path::new(path));
        // The path the manual setup gives, and the one the agent listens on.
        assert!(asks("/r/sshure/agent.sock"));
        assert!(asks(&dir.agent().to_string_lossy()));
        assert!(asks("/r/sshure/terminal-1-2.sock"));
        assert!(asks(&dir.terminal(4_000_000, u64::MAX).to_string_lossy()));
        assert!(!asks("/r/sshure/backend.sock"));
        assert!(!asks("/r/sshure/../agent.sock"));
        assert!(!asks("/r/sshure/x/agent.sock"));
        assert!(!asks("/r/sshure/terminal-1.sock"));
        assert!(!asks("/r/sshure/terminal-a-2.sock"));
        assert!(!asks("/r/sshure"));
        assert!(!asks("/elsewhere/agent.sock"));
    }

    #[test]
    fn the_runtime_dir_must_be_an_absolute_path() {
        let from = |value: &str| runtime_dir_from(Some(value.into()));
        assert_eq!(from("/run/user/1000").unwrap(), Path::new("/run/user/1000"));
        assert!(from("").is_err());
        assert!(from("run/user").is_err());
        assert!(runtime_dir_from(None).is_err());
    }
}
