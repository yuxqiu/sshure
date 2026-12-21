//! The wrapper's channel to the agent: taking the requests it sends.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::{Ended, Event};
use crate::terminal_protocol::{self, ConfirmRequest, FromAgent, ShownRequest, Verdict};

/// How long the agent may take to send a whole request. It writes it in
/// one go right after sending the stream, and a local socket delivers that
/// at once; the bound only frees the thread of a request that never
/// finishes. The request's size has no bound of its own: only the agent
/// sends requests, and it runs as this user.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Takes the requests the agent sends over `channel` until it closes the
/// channel. An agent that ends takes its terminal sockets with it, so its
/// clients fail to connect (`ssh` says so), and the program goes on. A
/// request whose thread cannot start is refused with the reason, which the
/// agent logs, and the next request is taken as usual; the wrapper writes
/// nothing to the terminal, which shows the program. A channel that cannot
/// be read ends the wrapper (`Event::Ended`): no request could reach it
/// after.
pub(super) fn receive_requests(channel: UnixStream, events: mpsc::Sender<Event>) {
    for id in 0.. {
        let mut stream = match terminal_protocol::receive_request_stream(&channel) {
            Ok(FromAgent::Request(stream)) => stream,
            // The agent refuses it and logs why.
            Ok(FromAgent::Lost) => continue,
            Ok(FromAgent::Closed) => return,
            Err(e) => {
                let _ = events.send(Event::Ended(Ended::failed(
                    e,
                    "taking a request from the agent",
                )));
                return;
            }
        };
        // To refuse the request on if its thread cannot start, which drops
        // `stream` with the thread's closure. Without it the agent still
        // refuses, as for a wrapper that closed without an answer.
        let refuse_on = stream.try_clone().ok();
        let request_events = events.clone();
        // Reading the request waits on the agent; don't hold up others.
        let started = thread::Builder::new().spawn(move || {
            let events = request_events;
            let request = read_request(&mut stream);
            let request = match request {
                Ok(request) => request,
                Err(reason) => {
                    let _ = stream.write_all(Verdict::Refuse(reason).encode().as_bytes());
                    return;
                }
            };
            let watched = match stream.try_clone() {
                Ok(watched) => watched,
                Err(e) => {
                    let reason = format!("watching the request's stream: {e}");
                    let _ = stream.write_all(Verdict::Refuse(reason).encode().as_bytes());
                    return;
                }
            };
            if events.send(Event::Request(id, request, stream)).is_err() {
                return;
            }
            wait_for_hangup(&watched);
            let _ = events.send(Event::ClientGone(id));
        });
        if let (Err(e), Some(mut stream)) = (started, refuse_on) {
            // Read first: closing a Unix stream with data unread makes the
            // agent's read fail (ECONNRESET) before it reaches the reason
            // (Linux 6.18 `net/unix/af_unix.c`, `unix_release_sock`). The
            // agent writes the request as it sends the stream, so this
            // takes no longer than a request thread would.
            let _ = read_request(&mut stream);
            let reason = format!("starting a thread for the request: {e}");
            let _ = stream.write_all(Verdict::Refuse(reason).encode().as_bytes());
        }
    }
}

/// Reads one request; on failure, the reason to refuse it.
fn read_request(stream: &mut UnixStream) -> Result<ShownRequest, String> {
    let too_slow = || {
        format!(
            "the request was not finished within {} s",
            REQUEST_READ_TIMEOUT.as_secs()
        )
    };
    let deadline = Instant::now() + REQUEST_READ_TIMEOUT;
    let mut bytes = Vec::new();
    // Any size reads the same bytes; it only sets how many reads a request
    // takes.
    let mut chunk = [0; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(too_slow());
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(|e| format!("reading the request: {e}"))?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err(too_slow());
            }
            Err(e) => return Err(format!("reading the request: {e}")),
        }
    }
    serde_json::from_slice(&bytes)
        .map(ConfirmRequest::shown)
        .map_err(|e| format!("the request is not valid: {e}"))
}

/// Returns once the agent has closed its end of the request's stream, which
/// it does when the request's client goes away. The agent has already shut
/// down its writing half, so the stream stays readable (at end of file) the
/// whole time; only a hangup tells that it is gone.
fn wait_for_hangup(stream: &UnixStream) {
    let mut fds = [crate::poll::hangup_watch(stream)];
    // A failed poll counts as the request gone: its prompt is taken down
    // and its request dropped, never approved.
    let _ = crate::poll::poll_retrying(&mut fds, crate::poll::Wait::Forever);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_protocol::Action;
    use crate::terminal_protocol::tests::made_up_request;
    use std::io::Write;

    #[test]
    fn a_request_is_read_as_shown_text() {
        let sent = made_up_request(
            "demo@laptop\x1b[2J",
            vec![vec!["ssh".to_owned(), "\u{202E}example.org".to_owned()]],
        );
        let (mut agent, mut wrapper) = UnixStream::pair().unwrap();
        agent
            .write_all(&serde_json::to_vec(&sent).unwrap())
            .unwrap();
        agent.shutdown(std::net::Shutdown::Write).unwrap();
        let read = read_request(&mut wrapper).unwrap();
        let Action::Sign(key) = &read.action else {
            panic!("{read:?}")
        };
        assert_eq!(key.comment, "demo@laptop?[2J");
        assert_eq!(read.requested_by, [["ssh", "?example.org"]]);
    }
}
