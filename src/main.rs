use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sshure::{agent, session_socket, shell_init, wrap};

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
    /// Print the line a shell's startup file evaluates: with --wrap, one
    /// that starts the shell again inside `sshure wrap` when its terminal
    /// is not wrapped yet; otherwise one that sets SSH_AUTH_SOCK to the
    /// socket this session's programs use (a forwarded agent, a wrapped
    /// terminal's own socket, or else the agent's), or unsets it when
    /// there is no agent. Bash and zsh: `eval "$(sshure shell-init bash
    /// --wrap $$)"`; fish: `eval (sshure shell-init fish --wrap
    /// $fish_pid | string collect)`.
    ShellInit {
        /// The language of the line.
        syntax: sshure::shell_syntax::Syntax,
        /// Start the shell with this process id again inside `sshure
        /// wrap` when it is interactive on a terminal not wrapped yet.
        #[arg(long, value_name = "SHELL_PID")]
        wrap: Option<u32>,
    },
    /// Print the socket this session's programs use as SSH_AUTH_SOCK, as
    /// `shell-init` sets it, for nushell's startup file; nothing when
    /// there is no agent.
    SessionSocket,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Wrap { command } => wrap::run(&command),
        Command::Agent {
            backend,
            backend_socket,
        } => agent::run(match backend_socket {
            Some(socket) => agent::Backend::Socket(socket),
            None => agent::Backend::Program(backend),
        }),
        Command::ShellInit { syntax, wrap } => {
            shell_init::print(syntax, wrap).map(|()| ExitCode::SUCCESS)
        }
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
