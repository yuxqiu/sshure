//! A wrapped terminal: the socket the agent opens for it, and asking its
//! wrapper (protocol in [`crate::terminal_protocol`]).

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use super::listening::{ListeningSocket, Until, serve_clients};
use super::{Agent, ClientSocket};
use crate::agent_protocol;
use crate::poll::{self, Awaited};
use crate::terminal_protocol::{self, ConfirmRequest, Registration, Verdict};

/// A wrapper whose terminal has a socket.
pub struct Terminal {
    /// The wrapper's channel, over which each request gets its stream.
    channel: Mutex<UnixStream>,
    /// The wrapper's process, so the question can leave out the processes
    /// it shows anyway (`caller::shown_chain`).
    pub wrapper_pid: u32,
}

/// Opens a socket for the terminal of the wrapper (process `wrapper_pid`)
/// that sent `TERMINAL_EXTENSION` on `channel`, at a new path or at the
/// one `registration` names, replies with its path, and
/// serves the clients that come to it until the wrapper closes the
/// channel. Then the socket's path becomes a link to the agent's own
/// socket, so a program the terminal started that outlives it is asked
/// through the askpass. So is the next request of a client still
/// connected (`Terminal::open_request`), and of one that connected as the
/// channel closed, which is still served (`Until::NoneWaiting`).
pub fn serve(
    agent: &Arc<Agent>,
    mut channel: UnixStream,
    wrapper_pid: u32,
    registration: Registration,
) -> anyhow::Result<()> {
    let (path, likely_holder) = match registration {
        // Its name holds this agent's pid, so only an agent that had the
        // same pid before could have left it.
        Registration::NewSocket => (agent.terminal_socket(), "an earlier agent with this pid"),
        // An agent that ended removed it, or left it refusing connections
        // when it was killed; a wrapper may only have it back as a
        // terminal's socket in this agent's directory.
        Registration::SameSocket(path) => {
            anyhow::ensure!(
                agent.socket_dir.is_terminal_socket(&path),
                "the wrapper of process {wrapper_pid} asked for {}, which is not a terminal's socket in the agent's directory",
                path.display()
            );
            (path, "another terminal's wrapper")
        }
    };
    let mut socket = ListeningSocket::bind(&agent.sockets, &path, likely_holder)?;
    // Everything that can fail is done before the reply, which the wrapper
    // takes as the socket being ready.
    let terminal = Arc::new(Terminal {
        channel: Mutex::new(channel.try_clone()?),
        wrapper_pid,
    });
    agent_protocol::write(
        &mut channel,
        &terminal_protocol::terminal_registered(socket.path()),
    )?;
    let serve_client = super::serving(agent, ClientSocket::Terminal(terminal));
    let served = serve_clients(
        &socket,
        &agent.spare_descriptor,
        serve_client.clone(),
        Until::Hangup(&channel),
    );
    socket.replace_with_link(&agent.socket_dir.agent());
    let waiting = serve_clients(
        &socket,
        &agent.spare_descriptor,
        serve_client,
        Until::NoneWaiting,
    );
    served.and(waiting)
}

impl Terminal {
    /// Gives the wrapper a stream for a request, or fails when it cannot
    /// take one: its channel is closed (the wrapper is ending or gone), or
    /// no stream could be made. Such a request is asked as one from
    /// outside the terminal.
    pub fn open_request(&self) -> std::io::Result<RequestStream> {
        let (stream, wrapper_end) = UnixStream::pair()?;
        terminal_protocol::send_request_stream(
            &self.channel.lock().expect("no thread panics holding it"),
            &wrapper_end,
        )?;
        Ok(RequestStream(stream))
    }
}

/// A stream the wrapper has taken for one request.
pub struct RequestStream(UnixStream);

impl RequestStream {
    /// Sends `request`, as the agent read it, to the wrapper, which makes it
    /// shown text when it reads it, and waits, with no time limit, for
    /// its verdict or for `caller` to hang up. Returning drops the stream,
    /// which takes a prompt still up down. An error is the reason the
    /// request is refused unanswered.
    pub fn ask(
        self,
        request: &ConfirmRequest,
        caller: &UnixStream,
    ) -> Result<Awaited<Verdict>, String> {
        let mut stream = self.0;
        terminal_protocol::send_request(&mut stream, request)
            .map_err(|e| format!("sending the request to the wrapper: {e}"))?;

        if poll::await_answer(&stream, caller)
            .map_err(|e| format!("waiting for the wrapper: {e}"))?
            == Awaited::CallerGone
        {
            return Ok(Awaited::CallerGone);
        }
        Ok(Awaited::Answer(
            terminal_protocol::read_answer(&mut stream).unwrap_or_else(Verdict::Refuse),
        ))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A terminal of the wrapper with process id `wrapper_pid`, whose
    /// channel leads nowhere.
    pub(in crate::agent) fn made_up_terminal(wrapper_pid: u32) -> Terminal {
        Terminal {
            channel: Mutex::new(UnixStream::pair().unwrap().0),
            wrapper_pid,
        }
    }
}
