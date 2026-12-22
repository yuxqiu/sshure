//! sshure: an SSH agent proxy that asks "are you sshure?" before every use
//! of a key. The binary (`main.rs`) is only the command line; the
//! integration tests use what agent and wrapper share from here.

pub mod agent;
pub mod agent_protocol;
mod poll;
mod proc;
pub mod session_socket;
pub mod shell_init;
pub mod shell_syntax;
mod shown_text;
pub mod socket_dir;
pub mod terminal_protocol;
pub mod wrap;
pub mod wrapped_terminal;

use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

/// The signals that stop a program from a terminal or with `kill` and that
/// both subcommands catch, to clean up before they end: the agent removes
/// its sockets, the wrapper restores the terminal. The terminal sends
/// no SIGINT or SIGQUIT while the wrapper has it in raw mode, but `kill`
/// can.
const STOP_SIGNALS: [std::ffi::c_int; 4] = [SIGHUP, SIGINT, SIGQUIT, SIGTERM];
