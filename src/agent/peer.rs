//! Who is at the other end of a Unix socket.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

#[derive(Debug, PartialEq, Eq)]
pub struct Peer {
    /// `None` when the peer's process is outside this process's pid
    /// namespace: the kernel then reports pid 0 (Linux 6.18
    /// `net/core/sock.c` `cred_to_ucred` calls `pid_vnr`, which returns 0
    /// for a pid not visible here, `kernel/pid.c` `pid_nr_ns`).
    pub pid: Option<u32>,
    pub uid: rustix::process::Uid,
}

/// SO_PEERCRED: the process that connected, or that listened (unix(7),
/// man-pages 6.20). It is read through libc because rustix 1.1.6
/// `socket_peercred` returns the pid as a non-zero `Pid` (`src/net/types.rs`,
/// `UCred`), which pid 0 would break.
pub fn peer(stream: &UnixStream) -> io::Result<Peer> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = libc::socklen_t::try_from(size_of::<libc::ucred>())
        .expect("a ucred's size fits a socklen_t");
    // SAFETY: the buffer is a `ucred` and `len` is its size, as SO_PEERCRED
    // expects; the fd is open for the duration of the call.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Peer {
        pid: u32::try_from(credentials.pid).ok().filter(|&pid| pid != 0),
        uid: rustix::process::Uid::from_raw(credentials.uid),
    })
}
