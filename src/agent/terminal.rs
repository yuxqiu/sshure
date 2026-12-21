//! A wrapped terminal: the socket the agent opens for it, and asking its
//! wrapper (protocol in [`crate::terminal_protocol`]).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use super::listening::{ListeningSocket, serve_clients_until_hangup};
use super::{Agent, ClientSocket, Outcome};
use crate::agent_protocol;
use crate::poll::{self, Awaited};
use crate::terminal_protocol::{self, ShownRequest, Verdict};

/// A wrapper whose terminal has a socket.
pub struct Terminal {
    /// The wrapper's channel, over which each request gets its stream.
    channel: Mutex<UnixStream>,
    /// The wrapper's process, so the question can leave out the processes
    /// it shows anyway (`caller::shown_chain`).
    pub wrapper_pid: u32,
}

/// Opens a socket for the terminal of the wrapper (process `wrapper_pid`)
/// that sent `TERMINAL_EXTENSION` on `channel`, replies with its path, and
/// serves the clients that come to it until the wrapper closes the
/// channel; then the socket is removed. Clients still connected are
/// refused at their next request that asks.
pub fn serve(agent: &Arc<Agent>, mut channel: UnixStream, wrapper_pid: u32) -> anyhow::Result<()> {
    // Its name holds this agent's pid, so only an agent that had the same
    // pid before could have left it.
    let socket = ListeningSocket::bind(
        &agent.sockets,
        &agent.terminal_socket(),
        "an earlier agent with this pid",
    )?;
    agent_protocol::write(
        &mut channel,
        &terminal_protocol::terminal_registered(socket.path()),
    )?;
    let terminal = Arc::new(Terminal {
        channel: Mutex::new(channel.try_clone()?),
        wrapper_pid,
    });
    serve_clients_until_hangup(
        &socket,
        &agent.spare_descriptor,
        super::serving(agent, ClientSocket::Terminal(terminal)),
        &channel,
    )
}

impl Terminal {
    /// Sends `request` to the wrapper and waits, with no time limit, for
    /// its verdict or for `caller` to hang up. Returning drops the request's
    /// stream, which takes a prompt still up down. An error is the reason
    /// the request is refused unanswered.
    pub fn ask(&self, request: &ShownRequest, caller: &UnixStream) -> Result<Outcome, String> {
        let (mut stream, wrapper_end) =
            UnixStream::pair().map_err(|e| format!("making a stream for the request: {e}"))?;
        terminal_protocol::send_request_stream(
            &self.channel.lock().expect("no thread panics holding it"),
            &wrapper_end,
        )
        .map_err(|e| format!("the wrapper of this terminal is gone: {e}"))?;
        drop(wrapper_end);
        let body = serde_json::to_vec(request).expect("a ConfirmRequest always serializes");
        stream
            .write_all(&body)
            .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
            .map_err(|e| format!("sending the request to the wrapper: {e}"))?;

        if poll::await_answer(&stream, caller)
            .map_err(|e| format!("waiting for the wrapper: {e}"))?
            == Awaited::CallerGone
        {
            return Ok(Outcome::CallerGone);
        }
        // The wrapper shuts the stream down after its one line.
        let mut reply = String::new();
        stream
            .read_to_string(&mut reply)
            .map_err(|e| format!("reading the wrapper's answer: {e}"))?;
        Ok(Outcome::Answered(
            Verdict::decode(&reply).unwrap_or_else(Verdict::Refuse),
        ))
    }
}
