//! Where the wrapped program's SSH key requests go: the terminal's own
//! socket, registered with the agent, or, without prompts, where
//! `Unprompted` says.

use std::os::unix::net::UnixStream;

use crate::session_socket::{SessionEnv, Unprompted};
use crate::socket_dir::SocketDir;
use crate::terminal_protocol;

/// Where the wrapped program's requests go.
pub(super) enum ProgramAgent {
    /// The terminal's own socket, registered over `channel`: prompts here.
    Terminal {
        channel: UnixStream,
        socket: std::path::PathBuf,
    },
    Unprompted(Unprompted),
}

/// Where the wrapped program's requests go. A forwarded agent is kept: its
/// requests are asked about on the machine the person sits at. Otherwise
/// the wrapper registers through the agent's own socket, not an inherited
/// SSH_AUTH_SOCK, which may be the socket of a terminal that is gone (in a
/// tmux server started from one). The channel stays open until the wrapper
/// ends, which tells the agent to remove the terminal's socket. Without
/// prompts, the wrapper says where the requests go.
pub(super) fn agent_for_program(socket_dir: &SocketDir) -> ProgramAgent {
    let unprompted = SessionEnv::here().unprompted(socket_dir);
    if !matches!(unprompted, Unprompted::Forwarded(_)) {
        match terminal_protocol::register_terminal(&socket_dir.agent()) {
            Ok((channel, socket)) => return ProgramAgent::Terminal { channel, socket },
            Err(e) => eprintln!("sshure: {e:#}"),
        }
    }
    eprintln!("sshure: no prompts in this terminal; its SSH key requests {unprompted}.");
    ProgramAgent::Unprompted(unprompted)
}
