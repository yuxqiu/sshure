//! Listening on a socket and serving each client on a thread of its own:
//! the agent's own socket and each terminal's, with one rule for running
//! out of file descriptors.

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, bail};
use rustix::event::{PollFd, PollFlags};

use crate::poll;
use crate::socket_dir::SocketDir;

/// The files the agent leaves in the socket directory: the sockets it
/// listens on, each removed when it stops listening on it, and the links
/// left in place of terminals' sockets (`ListeningSocket::replace_with_link`);
/// all of them are removed when the agent ends.
#[derive(Default)]
pub(super) struct SocketFiles(Mutex<HashSet<PathBuf>>);

impl SocketFiles {
    fn insert(&self, path: &Path) {
        self.0
            .lock()
            .expect("no thread panics holding it")
            .insert(path.to_owned());
    }

    fn remove(&self, path: &Path) {
        if self
            .0
            .lock()
            .expect("no thread panics holding it")
            .remove(path)
        {
            remove_socket_file(path);
        }
    }

    pub(super) fn remove_all(&self) {
        for path in self.0.lock().expect("no thread panics holding it").drain() {
            remove_socket_file(&path);
        }
    }
}

/// Locks `path` for as long as the returned file is open, or fails when
/// another process holds it: the agent that holds it is the one that
/// claims and binds the sockets, so two agents starting at once cannot
/// each remove the other's. The file is left in place; removing it would
/// let a third agent lock a new file while the first holds the old one.
/// `File::try_lock` is `flock(LOCK_EX | LOCK_NB)` on Linux (Rust 1.100.0
/// `library/std/src/sys/fs/unix.rs`, which opens files close-on-exec, so
/// a backend the agent starts does not hold it), released when the agent
/// exits.
pub(super) fn lock_as_the_only_agent(path: &Path) -> anyhow::Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => bail!(
            "{} is in use by another process (another sshure agent?)",
            path.display()
        ),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// Makes `path` free to listen on. A socket that answers there belongs to a
/// live process (`likely_holder` names what it most likely is), which keeps
/// it, and the caller fails. One that refuses connections was left by a
/// process that is gone (killed before it could remove it), and is removed.
/// So is a link: an agent leaves one only in place of a terminal's socket,
/// whose path that agent never listens on again, so a link at a path an
/// agent is about to listen on was left by an earlier one.
pub(super) fn claim_socket_path(path: &Path, likely_holder: &str) -> anyhow::Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()));
    }
    match socket_holder(path).with_context(|| format!("checking {}", path.display()))? {
        SocketHolder::Live => bail!(
            "{} is in use by another process ({likely_holder}?)",
            path.display()
        ),
        SocketHolder::NoSocket => Ok(()),
        SocketHolder::Gone => {
            std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
        }
    }
}

/// Who holds the socket at a path, as connecting to it tells.
enum SocketHolder {
    /// A live process: the connection was accepted.
    Live,
    /// A process that is gone: the connection was refused, as for a
    /// socket nothing listens on.
    Gone,
    /// Nothing is at the path.
    NoSocket,
}

fn socket_holder(path: &Path) -> std::io::Result<SocketHolder> {
    match UnixStream::connect(path) {
        Ok(_) => Ok(SocketHolder::Live),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SocketHolder::NoSocket),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => Ok(SocketHolder::Gone),
        Err(e) => Err(e),
    }
}

/// Removes the terminals' sockets in `socket_dir` that refuse
/// connections: an agent killed before it could replace them with links
/// left them, and a shell would otherwise keep such a path
/// (`SessionEnv::session_socket` keeps a terminal's socket that is there)
/// rather than take the agent's own. Called once this agent holds the
/// agent's socket, so no other agent serves them. Links are left: they
/// lead to the agent's socket. Links an agent killed while making one
/// left (`socket_dir::link_in_making`) are removed: no other agent makes
/// one while this one holds the agent's lock. Each failure is logged.
pub(super) fn remove_dead_terminal_sockets(socket_dir: &SocketDir) {
    use std::os::unix::fs::FileTypeExt;
    match socket_dir.links_in_making() {
        Ok(links) => links.iter().for_each(|link| remove_socket_file(link)),
        Err(e) => eprintln!("sshure: listing the links in the making: {e}"),
    }
    let sockets = match socket_dir.terminal_sockets() {
        Ok(sockets) => sockets,
        Err(e) => return eprintln!("sshure: listing the terminals' sockets: {e}"),
    };
    for path in sockets {
        let is_socket =
            std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_socket());
        if is_socket && matches!(socket_holder(&path), Ok(SocketHolder::Gone)) {
            remove_socket_file(&path);
        }
    }
}

fn remove_socket_file(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        eprintln!("sshure: removing {}: {e}", path.display());
    }
}

/// A socket the agent listens on; dropping it removes its file, unless the
/// file has become a link (`replace_with_link`).
pub(super) struct ListeningSocket {
    listener: UnixListener,
    path: PathBuf,
    /// The agent's files, from which dropping this removes its own; `None`
    /// once its path is a link, which stays until the agent ends.
    removed_from: Option<Arc<SocketFiles>>,
}

impl ListeningSocket {
    /// Listens at `path`, which only this user may connect to, its file
    /// kept in `files` until this is dropped. A socket that answers there
    /// belongs to a live process (`likely_holder`, as for
    /// `claim_socket_path`) and is kept; one left by a process that is gone
    /// is replaced.
    pub(super) fn bind(
        files: &Arc<SocketFiles>,
        path: &Path,
        likely_holder: &str,
    ) -> anyhow::Result<Self> {
        claim_socket_path(path, likely_holder)?;
        let listener =
            UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
        files.insert(path);
        // Made before anything else can fail, so dropping it removes the file.
        let socket = Self {
            listener,
            path: path.to_owned(),
            removed_from: Some(Arc::clone(files)),
        };
        // After `bind` has listened (`UnixListener::bind` calls `bind`, then
        // `listen`, Rust 1.100.0 std `os/unix/net/listener.rs`): a
        // wrapper waiting for an agent tries again on this change, and
        // connecting then succeeds (`wrap::channel`, `register_again`).
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("restricting {} to this user", path.display()))?;
        Ok(socket)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Stops listening and leaves at the socket's path a symbolic link to
    /// `target`, so a client that still has the path (a program that
    /// outlived its terminal) reaches `target`: `connect` follows a link
    /// to a socket (measured, Linux 6.18). The link is made under another
    /// name and renamed over the socket (rename(2), man-pages 6.20: the
    /// replacement is atomic), so the path leads somewhere throughout; one
    /// left under that name by an earlier agent with this pid, killed
    /// between the two steps, is removed first. The link stays until the
    /// agent ends. If it cannot be made, the socket file is removed as for
    /// a socket dropped, and the reason logged. It keeps listening until
    /// dropped, so the clients already waiting can still be taken
    /// (`Until::NoneWaiting`).
    pub(super) fn replace_with_link(&mut self, target: &Path) {
        let made = crate::socket_dir::link_in_making(&self.path);
        let _ = std::fs::remove_file(&made);
        let linked = std::os::unix::fs::symlink(target, &made)
            .and_then(|()| std::fs::rename(&made, &self.path));
        match linked {
            Ok(()) => self.removed_from = None,
            Err(e) => {
                let _ = std::fs::remove_file(&made);
                eprintln!(
                    "sshure: leaving a link to {} at {}: {e}",
                    target.display(),
                    self.path.display()
                );
            }
        }
    }
}

impl Drop for ListeningSocket {
    fn drop(&mut self) {
        if let Some(files) = &self.removed_from {
            files.remove(&self.path);
        }
    }
}

/// A descriptor kept open to give up when the agent runs out of them, so
/// it can still take a waiting connection and refuse it (libev 4.33
/// `ev.pod`, "The special problem of accept()ing when you can't"). libev
/// says this is for one thread: here another thread may take the freed
/// descriptor first, and then the spare is opened again after the next
/// client is accepted.
pub(super) struct SpareDescriptor(Mutex<Option<std::fs::File>>);

impl SpareDescriptor {
    pub(super) fn open() -> anyhow::Result<Self> {
        let spare = std::fs::File::open("/dev/null").context("opening a spare descriptor")?;
        Ok(Self(Mutex::new(Some(spare))))
    }

    /// Opens the spare again if it was given up and could not be opened
    /// then.
    fn refill(&self) {
        let mut spare = self.0.lock().expect("no thread panics holding it");
        if spare.is_none() {
            *spare = Self::reopen();
        }
    }

    /// Takes the connection waiting on `listener` and closes it, which the
    /// client sees as a refusal, by giving up the spare for a moment.
    /// `out_of_descriptors` is the accept error that showed the shortage;
    /// it is returned when there is no spare to give up.
    fn refuse_one(
        &self,
        listener: &UnixListener,
        out_of_descriptors: std::io::Error,
    ) -> Result<(), std::io::Error> {
        let mut spare = self.0.lock().expect("no thread panics holding it");
        if spare.take().is_none() {
            return Err(out_of_descriptors);
        }
        // Closed (dropped) before the spare is opened again, which needs its
        // descriptor.
        match listener.accept() {
            Ok(_) => eprintln!(
                "sshure: refused a client: {out_of_descriptors} (out of file descriptors)"
            ),
            Err(again) => eprintln!("sshure: accepting a connection: {again}"),
        }
        *spare = Self::reopen();
        Ok(())
    }

    /// `None`, logged, when the spare cannot be opened now: the next
    /// shortage then ends the listening, unless a client accepted before
    /// it lets the spare open again.
    fn reopen() -> Option<std::fs::File> {
        std::fs::File::open("/dev/null")
            .inspect_err(|e| eprintln!("sshure: opening the spare descriptor again: {e}"))
            .ok()
    }
}

/// When serving a socket's clients stops.
#[derive(Clone, Copy)]
pub(super) enum Until<'a> {
    /// Never: only a failure the agent cannot get past (`accept`) ends it.
    Never,
    /// Once this stream (a terminal's channel) hangs up.
    Hangup(&'a UnixStream),
    /// Once no client is waiting: for a socket whose path is a link
    /// (`replace_with_link`), which no other client reaches, so the ones
    /// queued are served before it is closed, which would reset them.
    NoneWaiting,
}

/// Serves each client of `socket` with `serve_client`, on a thread of its
/// own, until `until` says. `spare` is given up to refuse a client when
/// out of file descriptors.
pub(super) fn serve_clients<F>(
    socket: &ListeningSocket,
    spare: &SpareDescriptor,
    serve_client: F,
    until: Until<'_>,
) -> anyhow::Result<()>
where
    F: Fn(UnixStream) -> anyhow::Result<()> + Clone + Send + 'static,
{
    let wait = match until {
        Until::NoneWaiting => poll::Wait::Now,
        Until::Never | Until::Hangup(_) => poll::Wait::Forever,
    };
    loop {
        let mut fds = vec![PollFd::new(&socket.listener, PollFlags::IN)];
        if let Until::Hangup(hangup) = until {
            fds.push(poll::hangup_watch(hangup));
        }
        poll::poll_retrying(&mut fds, wait).context("waiting for a client")?;
        if fds.get(1).is_some_and(|watch| !watch.revents().is_empty()) {
            return Ok(());
        }
        if !fds[0].revents().contains(PollFlags::IN) {
            if matches!(until, Until::NoneWaiting) {
                return Ok(());
            }
            continue;
        }
        if let Some(client) = accept(spare, &socket.listener)? {
            start_client(client, serve_client.clone());
        }
    }
}

/// The next client of `listener`, called once poll says one is waiting;
/// `None` for a connection that was refused. Accept takes a descriptor
/// number before it waits for a connection (Linux 6.18 `net/socket.c`,
/// `__sys_accept4_file`), so out of descriptors it fails at once, and the
/// poll keeps that from refusing a client that comes after the shortage.
///
/// Ending the agent would end the backend it started, and the keys added
/// to it, so running out of file descriptors (EMFILE, ENFILE) refuses one
/// client instead (`SpareDescriptor`): the connection stays queued, and
/// accept would fail again at once.
///
/// ECONNABORTED does not come from a Unix socket: Linux 6.18 returns it
/// only when the new socket has no peer name (`net/socket.c`
/// `do_accept`), and an accepted Unix stream socket keeps its peer until
/// it is closed itself (`net/unix/af_unix.c`, `unix_getname`,
/// `unix_release_sock`).
///
/// Std retries EINTR (Rust 1.100.0
/// `library/std/src/sys/net/connection/socket/unix.rs`, `Socket::accept`
/// calls `cvt_r`). Any other failure, or no spare to give up, is an
/// error: retrying would spin on the queued connection. That includes
/// ENOBUFS and ENOMEM, which closing a descriptor does not cure.
fn accept(spare: &SpareDescriptor, listener: &UnixListener) -> anyhow::Result<Option<UnixStream>> {
    use rustix::io::Errno;
    let e = match listener.accept() {
        Ok((client, _)) => {
            spare.refill();
            return Ok(Some(client));
        }
        Err(e) => e,
    };
    let refused = match Errno::from_io_error(&e) {
        Some(Errno::MFILE | Errno::NFILE) => spare.refuse_one(listener, e),
        _ => Err(e),
    };
    refused.map(|()| None).context("accepting a connection")
}

/// Serves `client` with `serve_client` on a thread of its own; if none can
/// start (the process limit reached, say), the client is refused: dropping
/// it closes it.
fn start_client<F>(client: UnixStream, serve_client: F)
where
    F: FnOnce(UnixStream) -> anyhow::Result<()> + Send + 'static,
{
    let started = thread::Builder::new().spawn(move || {
        if let Err(e) = serve_client(client) {
            eprintln!("sshure: closing a client connection: {e:#}");
        }
    });
    if let Err(e) = started {
        eprintln!("sshure: refused a client: starting a thread for it: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_agent_at_a_time_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.lock");
        let first = lock_as_the_only_agent(&path).unwrap();
        let second = lock_as_the_only_agent(&path).unwrap_err().to_string();
        assert!(second.contains("in use by another process"), "{second}");
        drop(first);
        lock_as_the_only_agent(&path).unwrap();
    }

    #[test]
    fn a_link_left_at_a_socket_path_is_removed_even_where_it_leads_to_a_live_socket() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("agent.sock");
        let _listener = UnixListener::bind(&live).unwrap();
        let left = dir.path().join("terminal-1-0.sock");
        std::os::unix::fs::symlink(&live, &left).unwrap();
        claim_socket_path(&left, "a made-up holder").unwrap();
        assert!(std::fs::symlink_metadata(&left).is_err());
        // The live socket itself is kept, and its holder named.
        let in_use = claim_socket_path(&live, "a made-up holder").unwrap_err();
        assert!(format!("{in_use}").contains("a made-up holder"), "{in_use}");
    }
}
