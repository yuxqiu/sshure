//! Waiting on file descriptors with poll(2).

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use rustix::event::{PollFd, PollFlags, Timespec};

/// A poll entry that reports only that the other end of `stream` has closed
/// its connection. Asked for no events, poll(2) reports only HUP, ERR and
/// NVAL; closing a Unix stream socket sets its peer's shutdown to
/// SHUTDOWN_MASK, for which poll reports HUP (Linux 6.18
/// `net/unix/af_unix.c`, `unix_release_sock` and `unix_poll`). Data sent,
/// or a peer that only shuts down its writing half, does not report.
pub fn hangup_watch(stream: &UnixStream) -> PollFd<'_> {
    PollFd::new(stream, PollFlags::empty())
}

/// How long a poll waits. Only these two: a poll started again after a
/// signal (EINTR) waits the full time again, which is right for both.
#[derive(Clone, Copy)]
pub enum Wait {
    Forever,
    /// Only reports what is ready already.
    Now,
}

/// poll(2), started again when a signal interrupts it (EINTR).
pub fn poll_retrying(fds: &mut [PollFd<'_>], wait: Wait) -> rustix::io::Result<usize> {
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let timeout = match wait {
        Wait::Forever => None,
        Wait::Now => Some(&now),
    };
    loop {
        match rustix::event::poll(fds, timeout) {
            Err(rustix::io::Errno::INTR) => {}
            result => return result,
        }
    }
}

/// What waiting for an answer came to: the answer (`T`), or the caller
/// closing its connection first.
#[derive(Debug, PartialEq)]
pub enum Awaited<T> {
    Answer(T),
    /// The caller closed its connection; this wins when both are ready.
    CallerGone,
}

impl<T> Awaited<T> {
    /// The answer made into another, the caller's hanging up kept.
    pub fn map<U>(self, answer: impl FnOnce(T) -> U) -> Awaited<U> {
        match self {
            Awaited::Answer(value) => Awaited::Answer(answer(value)),
            Awaited::CallerGone => Awaited::CallerGone,
        }
    }
}

/// Waits, with no time limit, until `answer` is readable (data or its end;
/// for a pidfd, the process has exited) or `caller` hangs up.
pub fn await_answer(answer: impl AsFd, caller: &UnixStream) -> rustix::io::Result<Awaited<()>> {
    let mut fds = [PollFd::new(&answer, PollFlags::IN), hangup_watch(caller)];
    poll_retrying(&mut fds, Wait::Forever)?;
    Ok(if fds[1].revents().is_empty() {
        Awaited::Answer(())
    } else {
        Awaited::CallerGone
    })
}
