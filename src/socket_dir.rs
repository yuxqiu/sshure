//! Where the agent's sockets are: one directory, `sshure`, in the user's
//! runtime directory, `$XDG_RUNTIME_DIR`, which only its user can enter
//! (mode 0700, XDG Base Directory Specification 0.8). The agent, the
//! wrapper and the tests all find them here.

use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};

/// The directory holding the agent's sockets.
pub struct SocketDir(PathBuf);

/// Why there is no usable socket directory (`SocketDir::from_env`), in
/// words: the wrapper and `sshure shell-init` say it again later, so it is
/// kept as one message that can be copied.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NoSocketDir(String);

impl std::fmt::Display for NoSocketDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoSocketDir {}

/// The agent's socket in the directory, as `docs/manual-setup.md` and
/// `nix/check-session-socket.sh` name it.
const AGENT_SOCKET_NAME: &str = "agent.sock";

impl SocketDir {
    /// The one in `runtime_dir`.
    pub fn in_runtime_dir(runtime_dir: &Path) -> Self {
        Self(runtime_dir.join("sshure"))
    }

    /// The one in `$XDG_RUNTIME_DIR`.
    /// It is used only if only this user can use the runtime directory,
    /// as the XDG Base Directory Specification 0.8 requires ("MUST be
    /// owned by the user, and he MUST be the only one having read and
    /// write access to it. Its Unix access mode MUST be 0700."): otherwise
    /// another user could listen where the agent's socket goes, and the
    /// keys a person adds through it would reach that user. Links to it
    /// are followed.
    pub(crate) fn from_env() -> Result<Self, NoSocketDir> {
        Self::from_runtime_dir_variable().map_err(|e| NoSocketDir(format!("{e:#}")))
    }

    fn from_runtime_dir_variable() -> anyhow::Result<Self> {
        let runtime_dir = runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"))?;
        let meta = std::fs::metadata(&runtime_dir)
            .with_context(|| format!("reading XDG_RUNTIME_DIR, {}", runtime_dir.display()))?;
        ensure!(
            private_to_this_user(&meta),
            "XDG_RUNTIME_DIR, {}, must be a directory owned by this user with mode 0700; \
             it holds the agent's sockets",
            runtime_dir.display()
        );
        Ok(Self::in_runtime_dir(&runtime_dir))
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
            private_to_this_user(&meta),
            "{} must be a directory owned by this user with mode 0700",
            dir.display()
        );
        Ok(())
    }

    /// Whether `path` names a file directly in this directory: one of
    /// sshure's sockets, asking or not (the backend's), and never an agent
    /// forwarded from elsewhere. Not a path through `..`.
    pub(crate) fn contains(&self, path: &Path) -> bool {
        path.parent() == Some(self.0.as_path())
    }

    /// Whether `path` is a wrapped terminal's socket, directly in this
    /// directory: not the agent's or the backend's, and not a path
    /// through `..`.
    pub(crate) fn is_terminal_socket(&self, path: &Path) -> bool {
        self.contains(path)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_terminal_socket_name)
    }

    /// The socket the agent listens on, which every client not in a
    /// wrapped terminal uses and every wrapper registers through.
    pub fn agent(&self) -> PathBuf {
        self.0.join(AGENT_SOCKET_NAME)
    }

    /// The file a running agent holds locked, so one agent at a time claims
    /// the sockets.
    pub(crate) fn agent_lock(&self) -> PathBuf {
        self.0.join("agent.lock")
    }

    /// The socket of a backend agent that sshure starts.
    pub fn backend(&self) -> PathBuf {
        self.0.join("backend.sock")
    }

    /// The paths in this directory named as terminals' sockets are, of any
    /// agent: sockets or the links left in their place.
    pub(crate) fn terminal_sockets(&self) -> std::io::Result<Vec<PathBuf>> {
        self.files_named(is_terminal_socket_name)
    }

    /// The paths in this directory named as links in the making are
    /// (`link_in_making`), of any agent.
    pub(crate) fn links_in_making(&self) -> std::io::Result<Vec<PathBuf>> {
        self.files_named(|name| {
            name.strip_suffix(LINK_IN_MAKING_EXTENSION)
                .is_some_and(|stem| is_terminal_socket_name(&format!("{stem}sock")))
        })
    }

    fn files_named(&self, named: impl Fn(&str) -> bool) -> std::io::Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.0)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(&named) {
                found.push(entry.path());
            }
        }
        Ok(found)
    }

    /// The socket of the `number`th terminal registered with the agent
    /// whose process is `agent_pid`.
    pub fn terminal(&self, agent_pid: u32, number: u64) -> PathBuf {
        self.0.join(format!("terminal-{agent_pid}-{number}.sock"))
    }
}

/// What a terminal socket's file name ends in for the link made to
/// replace it (`link_in_making`), in place of `sock`.
const LINK_IN_MAKING_EXTENSION: &str = "link";

/// Where the link that replaces the terminal socket `socket` is made
/// before it is renamed over the socket.
pub fn link_in_making(socket: &Path) -> PathBuf {
    socket.with_extension(LINK_IN_MAKING_EXTENSION)
}

/// Whether `meta` is of a directory only this user can use: owned by this
/// (effective) user, with mode 0700.
fn private_to_this_user(meta: &std::fs::Metadata) -> bool {
    meta.is_dir()
        && meta.uid() == rustix::process::geteuid().as_raw()
        && meta.permissions().mode() & 0o777 == 0o700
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
pub(crate) mod tests {
    use super::*;

    /// No socket directory, for the made-up reason `why`.
    pub(crate) fn no_socket_dir(why: &str) -> NoSocketDir {
        NoSocketDir(why.to_owned())
    }

    #[test]
    fn only_terminal_socket_names_in_the_directory_are_terminal_sockets() {
        let dir = SocketDir::in_runtime_dir(Path::new("/r"));
        let terminal = |path: &str| dir.is_terminal_socket(Path::new(path));
        assert!(terminal("/r/sshure/terminal-1-2.sock"));
        assert!(terminal(
            &dir.terminal(4_000_000, u64::MAX).to_string_lossy()
        ));
        assert!(!terminal(&dir.agent().to_string_lossy()));
        assert!(!terminal("/r/sshure/backend.sock"));
        assert!(!terminal("/r/sshure/../terminal-1-2.sock"));
        assert!(!terminal("/r/sshure/x/terminal-1-2.sock"));
        assert!(!terminal("/r/sshure/terminal-1.sock"));
        assert!(!terminal("/r/sshure/terminal-a-2.sock"));
        assert!(!terminal("/r/sshure"));
        assert!(!terminal("/elsewhere/terminal-1-2.sock"));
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
