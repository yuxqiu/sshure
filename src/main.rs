use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sshure::{agent, session_socket, wrap};

/// An SSH agent proxy that asks "are you sshure?" before every use of a key.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a program (usually a shell) in a terminal that can show prompts.
    Wrap {
        /// The program and its arguments.
        #[arg(required = true, last = true)]
        command: Vec<OsString>,
    },
    /// Serve as the SSH agent in front of a backend agent that holds the
    /// keys, asking before every signature and before keys are removed or
    /// the agent locked. It listens at $XDG_RUNTIME_DIR/sshure/agent.sock
    /// and prints the SSH_AUTH_SOCK setting for it, as `ssh-agent -D` does.
    Agent {
        /// The backend agent to start, run as `<program> -D -a <socket>`
        /// as OpenSSH's ssh-agent takes it.
        #[arg(long, default_value = "ssh-agent")]
        backend: OsString,
        /// The socket of a backend agent already running, instead of
        /// starting one.
        #[arg(long, conflicts_with = "backend")]
        backend_socket: Option<PathBuf>,
    },
    /// Print the socket this session's programs use as SSH_AUTH_SOCK, for
    /// a shell's startup file: a forwarded agent, a wrapped terminal's own
    /// socket, or else the agent's. With neither a forwarded agent nor a
    /// usable $XDG_RUNTIME_DIR, prints nothing, and says why when
    /// standard error is a terminal.
    SessionSocket,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Wrap { command } => wrap::run(command),
        Command::Agent {
            backend,
            backend_socket,
        } => agent::run(match backend_socket {
            Some(socket) => agent::Backend::Socket(socket),
            None => agent::Backend::Program(backend),
        }),
        Command::SessionSocket => session_socket::print().map(|()| ExitCode::SUCCESS),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("sshure: {e:#}");
            ExitCode::FAILURE
        }
    }
}
