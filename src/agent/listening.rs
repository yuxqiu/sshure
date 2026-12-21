//! Listening on a socket and serving each client on a thread of its own:
//! the agent's own socket and each terminal's, with one rule for running
//! out of file descriptors.

use std::collections::HashSet;
use std::convert::Infallible;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, bail};
use rustix::event::{PollFd, PollFlags};

use crate::poll;

/// The files of the sockets the agent listens on, each removed when the
/// agent stops listening on it and all of them when it ends.
#[derive(Default)]
pub(super) struct SocketFiles(Mutex<HashSet<PathBuf>>);

impl SocketFiles {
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

/// Makes `path` free to listen on. A socket that answers there belongs to a
/// live process (`likely_holder` names what it most likely is), which keeps
/// it, and the caller fails. One that refuses connections was left by a
/// process that is gone (killed before it could remove it), and is removed.
pub(super) fn claim_socket_path(path: &Path, likely_holder: &str) -> anyhow::Result<()> {
    match UnixStream::connect(path) {
        Ok(_) => bail!(
            "{} is in use by another process ({likely_holder}?)",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
        }
        Err(e) => Err(e).with_context(|| format!("checking {}", path.display())),
    }
}

fn remove_socket_file(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        eprintln!("sshure: removing {}: {e}", path.display());
    }
}

/// A socket the agent listens on; dropping it removes its file.
pub(super) struct ListeningSocket {
    listener: UnixListener,
    path: PathBuf,
    files: Arc<SocketFiles>,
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
        files
            .0
            .lock()
            .expect("no thread panics holding it")
            .insert(path.to_owned());
        // Made before anything else can fail, so dropping it removes the file.
        let socket = Self {
            listener,
            path: path.to_owned(),
            files: Arc::clone(files),
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("restricting {} to this user", path.display()))?;
        Ok(socket)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ListeningSocket {
    fn drop(&mut self) {
        self.files.remove(&self.path);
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

/// Serves each client of `socket` with `serve_client`, on a thread of its
/// own. `spare` is given up to refuse a client when out of file
/// descriptors. It returns only with a failure the agent cannot get past
/// (`accept`).
pub(super) fn serve_clients_forever<F>(
    socket: &ListeningSocket,
    spare: &SpareDescriptor,
    serve_client: F,
) -> anyhow::Result<Infallible>
where
    F: Fn(UnixStream) -> anyhow::Result<()> + Clone + Send + 'static,
{
    loop {
        serve_next(socket, spare, &serve_client, None)?;
    }
}

/// As [`serve_clients_forever`], until `hangup` hangs up: then `Ok`.
pub(super) fn serve_clients_until_hangup<F>(
    socket: &ListeningSocket,
    spare: &SpareDescriptor,
    serve_client: F,
    hangup: &UnixStream,
) -> anyhow::Result<()>
where
    F: Fn(UnixStream) -> anyhow::Result<()> + Clone + Send + 'static,
{
    while !serve_next(socket, spare, &serve_client, Some(hangup))? {}
    Ok(())
}

/// Waits for a client of `socket`, or for `hangup` (when given) to hang
/// up, and starts serving the client: `true` once `hangup` has hung up.
fn serve_next<F>(
    socket: &ListeningSocket,
    spare: &SpareDescriptor,
    serve_client: &F,
    hangup: Option<&UnixStream>,
) -> anyhow::Result<bool>
where
    F: Fn(UnixStream) -> anyhow::Result<()> + Clone + Send + 'static,
{
    let mut fds = vec![PollFd::new(&socket.listener, PollFlags::IN)];
    fds.extend(hangup.map(poll::hangup_watch));
    poll::poll_retrying(&mut fds, poll::Wait::Forever).context("waiting for a client")?;
    if fds.get(1).is_some_and(|watch| !watch.revents().is_empty()) {
        return Ok(true);
    }
    if fds[0].revents().contains(PollFlags::IN)
        && let Some(client) = accept(spare, &socket.listener)?
    {
        start_client(client, serve_client.clone());
    }
    Ok(false)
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
