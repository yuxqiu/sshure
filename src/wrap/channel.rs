//! The wrapper's channel to the agent: taking the requests it sends, and
//! registering again with the next agent when one ends.

use std::mem::MaybeUninit;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use rustix::fs::inotify;

use super::session::RequestId;
use super::{Ended, Event};
use crate::terminal_protocol::{
    self, FromAgent, RegisteredTerminal, Registration, Verdict, answer, read_request,
};

/// Takes the requests the agent sends over the registered `terminal`'s
/// channel. When an agent ends (stopped, restarted, upgraded), it closes
/// the channel and removes the terminal's socket, so the program's clients
/// fail to connect (`ssh` says so) and the program goes on; once another
/// agent listens, the terminal registers with it for the same socket
/// (`register_again`) and its requests are asked here again. A channel
/// that cannot be read ends the wrapper (`Event::Ended`): no request could
/// reach it after.
pub(super) fn receive_requests(terminal: RegisteredTerminal, events: &mpsc::Sender<Event>) {
    let mut channel = terminal.channel;
    // Numbered across agents, so a request id is never used twice.
    for id in 0.. {
        let stream = match terminal_protocol::receive_request_stream(&channel) {
            Ok(FromAgent::Request(stream)) => stream,
            // The agent refuses it and logs why.
            Ok(FromAgent::Lost) => continue,
            Ok(FromAgent::Closed) => match register_again(&terminal.agent, &terminal.socket) {
                Some(next) => {
                    channel = next;
                    continue;
                }
                None => return,
            },
            Err(e) => {
                let _ = events.send(Event::Ended(Ended::failed(
                    e,
                    "taking a request from the agent",
                )));
                return;
            }
        };
        ask_in_thread(id, stream, events);
    }
}

/// Asks request `id`, whose stream the agent sent, in a thread of its own:
/// reading it waits on the agent, and its prompt waits on a person. A
/// request whose thread cannot start is refused with the reason, which the
/// agent logs; the wrapper writes nothing to the terminal, which shows the
/// program.
fn ask_in_thread(id: RequestId, mut stream: UnixStream, events: &mpsc::Sender<Event>) {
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
                answer(&mut stream, &Verdict::Refuse(reason));
                return;
            }
        };
        let watched = match stream.try_clone() {
            Ok(watched) => watched,
            Err(e) => {
                let reason = format!("watching the request's stream: {e}");
                answer(&mut stream, &Verdict::Refuse(reason));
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
        answer(&mut stream, &Verdict::Refuse(reason));
    }
}

/// Room for one inotify event with the longest name: `sizeof(struct
/// inotify_event) + NAME_MAX + 1` (inotify(7), man-pages 6.20; `NAME_MAX`
/// is 255, Linux 6.18 `include/uapi/linux/limits.h`), and for the bytes
/// rustix skips to align the buffer to an event (rustix 1.1.6
/// `fs/inotify.rs`, `Reader::new`).
const CHANGE_BUFFER: usize =
    size_of::<libc::inotify_event>() + 255 + 1 + align_of::<libc::inotify_event>() - 1;

/// Registers the terminal again, for `socket`, once an agent at `agent`
/// takes it, and returns the new channel. It is a best effort: when the
/// agent's directory cannot be watched or is removed, it gives up without
/// a word (`None`) and the terminal stays as an agent's end leaves it,
/// without prompts: a line on the terminal would land over the program's
/// screen. It tries at once and then after each change in the
/// directory (inotify(7)) rather than at intervals: an agent that starts
/// creates its socket, and sets the socket's mode once it listens
/// (`ListeningSocket::bind` in the agent), so the last change comes when
/// connecting can succeed. Other changes (terminals' sockets coming and
/// going) cost one connection each. An agent that refuses (another
/// terminal has the socket, logged by the agent) is tried again at the next
/// change.
fn register_again(agent: &Path, socket: &Path) -> Option<UnixStream> {
    let watch = inotify::init(inotify::CreateFlags::CLOEXEC).ok()?;
    inotify::add_watch(
        &watch,
        agent.parent()?,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB | inotify::WatchFlags::MOVED_TO,
    )
    .ok()?;
    let mut buffer = [MaybeUninit::uninit(); CHANGE_BUFFER];
    let mut changes = inotify::Reader::new(&watch, &mut buffer);
    let registration = Registration::SameSocket(socket.to_owned());
    loop {
        // No time limit: an agent still starting its backend answers late.
        if let Ok(registered) = terminal_protocol::register_terminal(agent, &registration, None) {
            return Some(registered.channel);
        }
        // The directory removed (`IN_IGNORED`) or a failed read ends the
        // wait. The changes read together give one more try.
        loop {
            let change = changes.next().ok()?;
            if change.events().contains(inotify::ReadFlags::IGNORED) {
                return None;
            }
            if changes.is_buffer_empty() {
                break;
            }
        }
    }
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
