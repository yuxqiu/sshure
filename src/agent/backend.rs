//! The agent that holds the keys and signs, behind sshure: one sshure
//! starts itself, or one already listening.

use std::ffi::OsString;
use std::io::BufRead;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::Context;

/// Where the backend agent comes from.
pub enum Backend {
    /// A program run as `<program> -D -a <socket>`, as OpenSSH's
    /// `ssh-agent` takes it: in the foreground, listening at `<socket>`.
    Program(OsString),
    /// The socket of an agent that is already running.
    Socket(PathBuf),
}

/// The backend, ready for connections.
pub struct RunningBackend {
    pub socket: PathBuf,
    /// The backend's process, when sshure started it.
    pub process: Option<BackendProcess>,
}

/// A backend sshure started.
pub struct BackendProcess {
    pub child: Child,
    /// Its pidfd, opened before anything waits for it: a stable reference
    /// to this process, which after it ends gives `ESRCH` rather than
    /// reach a process given its pid again (pidfd_send_signal(2) and
    /// pidfd_open(2), man-pages 6.20).
    pub pidfd: OwnedFd,
}

/// Starts the backend, or checks that the given one answers. A program
/// listens at `socket`, which is removed first if a process that is gone
/// left it there.
pub fn start(backend: Backend, socket: &Path) -> anyhow::Result<RunningBackend> {
    match backend {
        Backend::Socket(path) => {
            // Catches a wrong path now rather than at the first request.
            connect(&path)?;
            Ok(RunningBackend {
                socket: path,
                process: None,
            })
        }
        Backend::Program(program) => {
            super::listening::claim_socket_path(socket, "a backend agent left running")?;
            let process = spawn(&program, socket)?;
            Ok(RunningBackend {
                socket: socket.to_owned(),
                process: Some(process),
            })
        }
    }
}

/// Runs `program -D -a socket` and returns once it listens: `ssh-agent -D`
/// binds its socket and then prints `SSH_AUTH_SOCK=<socket>; export
/// SSH_AUTH_SOCK;` (OpenSSH 10.6p2 `ssh-agent.c`, lines 2493 to 2537).
/// It ends with this process: the agent sends it SIGTERM when it ends
/// (`Leftovers::clear`), on which `ssh-agent` removes its socket
/// (`cleanup_handler`, line 2603). The kernel sends it SIGTERM too when
/// sshure dies without ending (killed, or a crash), unless the program is
/// set-user-ID or set-group-ID, whose start clears that setting.
/// `SHELL` is not passed on: one ending in `csh` makes `ssh-agent` print
/// `setenv SSH_AUTH_SOCK <socket>;` instead (lines 2404 to 2408).
fn spawn(program: &OsString, socket: &Path) -> anyhow::Result<BackendProcess> {
    let parent = rustix::process::getpid();
    let mut command = Command::new(program);
    command
        .arg("-D")
        .arg("-a")
        .arg(socket)
        .env_remove("SHELL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    // SAFETY: the closure makes only system calls, which are safe between
    // fork and exec.
    unsafe {
        command.pre_exec(move || {
            // Sent when the thread that started it ends (prctl(2),
            // man-pages 6.20, PR_SET_PDEATHSIG): `run` starts it on the
            // main thread, which ends only with the process. Cleared by
            // the exec of a set-user-ID or set-group-ID program (the same
            // page).
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
            // sshure ended before the signal was set: end too.
            if rustix::process::getppid() != Some(parent) {
                return Err(std::io::Error::other("sshure ended while starting it"));
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("starting the backend agent {program:?}"))?;
    match listening(&mut child) {
        Ok(pidfd) => Ok(BackendProcess { child, pidfd }),
        Err(e) => {
            // Killed and waited for on every failure: nothing else would
            // stop it before it is kept in `Leftovers`.
            let _ = child.kill();
            let status = child.wait();
            Err(e.context(format!(
                "the backend agent {program:?} did not start ({status:?})"
            )))
        }
    }
}

/// The started backend's pidfd, once the backend says it listens.
fn listening(child: &mut Child) -> anyhow::Result<OwnedFd> {
    let pidfd = rustix::process::pidfd_open(
        rustix::process::Pid::from_child(child),
        rustix::process::PidfdFlags::empty(),
    )
    .context("opening a pidfd for it")?;
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().expect("stdout is piped"))
        .read_line(&mut line)
        .context("reading what it printed")?;
    ready(&line).map_err(anyhow::Error::msg)?;
    Ok(pidfd)
}

/// Whether the first line a backend printed says it listens, as
/// `ssh-agent -D` says it.
fn ready(line: &str) -> Result<(), String> {
    if line.starts_with("SSH_AUTH_SOCK=") {
        Ok(())
    } else if line.is_empty() {
        Err("it printed nothing".to_owned())
    } else {
        Err(format!("its first line is {line:?}, not SSH_AUTH_SOCK=…"))
    }
}

/// A new connection to the backend agent at `backend`.
pub fn connect(backend: &Path) -> anyhow::Result<UnixStream> {
    UnixStream::connect(backend)
        .with_context(|| format!("connecting to the backend agent at {}", backend.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backend_is_ready_once_it_prints_its_socket() {
        assert_eq!(
            ready("SSH_AUTH_SOCK=/run/user/1000/sshure/backend.sock; export SSH_AUTH_SOCK;\n"),
            Ok(())
        );
        assert!(ready("").is_err());
        assert!(ready("unknown option -- D\n").is_err());
    }
}
