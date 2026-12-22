//! `sshure wrap`: runs a program in a pty, passes its output and the typed
//! keys through, and shows the confirmation prompts the agent asks for. It
//! gets a socket for its terminal from the agent and gives it to the
//! program as `SSH_AUTH_SOCK`.
//! The decisions about the screen and typed keys live in `session`, and
//! the threads that move bytes in `threads`; this module sets the wrapper
//! up, runs its event loop and carries out what the session decides, and
//! decides how the wrapper ends: why open prompts are refused, and which
//! exit code it returns.

mod channel;
mod keys;
mod program_agent;
mod prompt;
mod replies;
mod screen;
mod session;
mod terminal;
mod threads;
mod whole_sequences;

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use portable_pty::{CommandBuilder, MasterPty, native_pty_system};
use rustix::termios;

use crate::session_socket::SessionEnv;
use crate::socket_dir::{NoSocketDir, SocketDir};
use crate::terminal_protocol::{self, ShownRequest, Verdict};
use crate::wrapped_terminal::{WRAPPED_TTY_VARIABLE, WRAPPER_PID_VARIABLE, terminal_device};
use channel::receive_requests;
use program_agent::{ProgramAgent, agent_for_program};
use replies::{Prompts, TerminalKind};
use session::{Effect, RequestId, Session};
use terminal::{RawMode, TerminalSize};
use threads::{
    read_program_output, read_terminal, wait_for_program, watch_signals, write_to_program,
};

enum Event {
    /// A chunk from the pty; the reader waits for an acknowledgement.
    ProgramOutput(Vec<u8>),
    Typed(Vec<u8>),
    /// The terminal's new size, read when the resize signal came.
    Resized(TerminalSize),
    Request(RequestId, ShownRequest, UnixStream),
    /// The agent withdrew this request: its client closed its connection.
    ClientGone(RequestId),
    /// The wrapper must end, and how.
    Ended(Ended),
}

/// The variables the program gets, set or (`None`) removed, wrapped or not:
/// `SSH_AUTH_SOCK` set to `auth_sock`, or removed when there is no agent;
/// and, with a terminal (`tty`), the two that mark it wrapped while this
/// wrapper (`wrapper_pid`) runs.
fn program_env(
    auth_sock: Option<&OsStr>,
    tty: Option<&OsStr>,
    wrapper_pid: u32,
) -> Vec<(&'static str, Option<OsString>)> {
    let mut env = vec![("SSH_AUTH_SOCK", auth_sock.map(OsStr::to_owned))];
    if let Some(tty) = tty {
        env.push((WRAPPED_TTY_VARIABLE, Some(tty.to_owned())));
        env.push((WRAPPER_PID_VARIABLE, Some(wrapper_pid.to_string().into())));
    }
    env
}

/// The exit code when the program cannot be started, as a shell gives a
/// command it cannot find (POSIX.1-2017 XCU 2.8.2, "Exit Status for
/// Commands"). Shells give 126 to one found but not executable; the
/// wrapper cannot tell the two apart, since portable-pty reports both in
/// words only (portable-pty 0.9.0 `src/cmdbuilder.rs`, `search_path`).
const PROGRAM_NOT_STARTED: u8 = 127;

pub fn run(command: Vec<OsString>) -> anyhow::Result<ExitCode> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    // Read once: without it the terminal cannot be wrapped, and the
    // unwrapped program's requests go where it says.
    let socket_dir = SocketDir::from_env();
    let wrapped = match &socket_dir {
        Ok(dir) => wrap_terminal(command.clone(), stdin.as_fd(), stdout.as_fd(), dir),
        Err(no_dir) => Err(anyhow::Error::new(no_dir.clone())),
    };
    match wrapped {
        Ok(wrapped) => serve_program(wrapped),
        Err(why) => Err(run_unwrapped(command, why, socket_dir.as_ref())),
    }
}

/// Runs `command` in place of the wrapper, after saying why it is not
/// wrapped: a terminal sshure cannot wrap still gets its program (a shell
/// started by `sshure shell-init` would otherwise end the session). Its SSH
/// key requests go where `SessionEnv::session_socket_or_no_agent` says: a
/// wrapped terminal's socket already set is kept, else a forwarded agent,
/// else the agent's own socket and the askpass window; with neither a usable runtime directory nor a forwarded agent,
/// `SSH_AUTH_SOCK` is removed, so they fail rather than reach an agent
/// that does not ask. `WRAPPED_TTY_VARIABLE`
/// and `WRAPPER_PID_VARIABLE` name the terminal and the program, so
/// `sshure shell-init` does not try again while it runs. Returns only if the program
/// cannot be run.
fn run_unwrapped(
    command: Vec<OsString>,
    why: anyhow::Error,
    socket_dir: Result<&SocketDir, &NoSocketDir>,
) -> anyhow::Error {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;
    let mut program = std::process::Command::new(&command[0]);
    program.args(&command[1..]);
    let session_socket = SessionEnv::here().session_socket_or_no_agent(socket_dir);
    let requests_go_to = match &session_socket {
        Ok(session_socket) => session_socket.to_string(),
        Err(no_agent) => no_agent.to_string(),
    };
    let tty = termios::ttyname(std::io::stdin(), Vec::new()).ok();
    // The program takes this process's place (`exec`), so it is the one
    // that runs while the terminal counts as tried.
    for (name, value) in program_env(
        session_socket.as_ref().ok().map(|u| u.socket().as_os_str()),
        tty.as_ref().map(|tty| OsStr::from_bytes(tty.as_bytes())),
        std::process::id(),
    ) {
        match value {
            Some(value) => program.env(name, value),
            None => program.env_remove(name),
        };
    }
    eprintln!(
        "{}",
        without_prompts(
            &why,
            format_args!("running {} without prompts", command[0].to_string_lossy()),
            requests_go_to,
        )
    );
    anyhow::Error::new(program.exec()).context(format!("running {}", command[0].to_string_lossy()))
}

/// The notice that a program runs without prompts: why (`why`), what runs
/// that way (`what`), and where its SSH key requests go (`requests_go_to`,
/// the end of the sentence).
fn without_prompts(
    why: &anyhow::Error,
    what: impl std::fmt::Display,
    requests_go_to: impl std::fmt::Display,
) -> String {
    format!("sshure: {why:#}\nsshure: {what}; its SSH key requests {requests_go_to}.")
}

/// A terminal ready for its program: the pty, the program's command, and
/// what the wrapper set up for itself, kept until it ends. Everything that
/// can fail is made here, before the program starts, so a failure runs the
/// program unwrapped rather than hanging up one just started.
struct Wrapped<'fd> {
    size: TerminalSize,
    /// The kind of terminal, which can show a prompt.
    terminal: TerminalKind,
    /// Keeps the terminal raw until the wrapper ends.
    raw: RawMode<'fd>,
    /// The terminal's channel to the agent, if it registered. The request
    /// thread owns it, so it stays open until the wrapper ends or reading
    /// it fails.
    registration: Option<UnixStream>,
    events: mpsc::Sender<Event>,
    event_rx: mpsc::Receiver<Event>,
    pty: portable_pty::PtyPair,
    /// Copies of the pty master for the threads that read the program's
    /// output and write its input. The reader polls the pty together with
    /// the program's exit, so it needs a descriptor, which
    /// `try_clone_reader` does not give (it returns a boxed `Read`,
    /// portable-pty 0.9.0 `src/lib.rs`). The writer `take_writer` gives
    /// writes a newline and the end-of-file character into the pty when
    /// dropped (portable-pty 0.9.0 `src/unix.rs`, `Drop for
    /// UnixMasterWriter`), keys the person never typed.
    program_output: std::fs::File,
    program_input: std::fs::File,
    /// The pipe whose writing end closes when the program exits
    /// (`threads::wait_for_program`).
    exit_pipe: (std::io::PipeReader, std::io::PipeWriter),
    program: CommandBuilder,
}

/// Checks that this terminal can be wrapped and readies a pty for
/// `command`. An error means the terminal cannot be wrapped, and the
/// program can still run without the wrapper.
fn wrap_terminal<'fd>(
    command: Vec<OsString>,
    stdin: BorrowedFd<'fd>,
    stdout: BorrowedFd<'_>,
    socket_dir: &SocketDir,
) -> anyhow::Result<Wrapped<'fd>> {
    // The prompt is drawn on standard output and answered on standard input,
    // so both must be the same terminal, the one the person sees.
    ensure!(
        termios::isatty(stdin) && termios::isatty(stdout),
        "sshure wrap needs a terminal on its standard input and output"
    );
    let term = std::env::var_os("TERM");
    let terminal = TerminalKind::from_term(term.as_deref()).with_context(|| {
        format!(
            "sshure wrap needs a TERM that can show a prompt, not {:?}",
            term.clone().unwrap_or_default()
        )
    })?;
    let device = |fd| terminal_device(fd).context("reading which terminal it is");
    ensure!(
        device(stdin)? == device(stdout)?,
        "sshure wrap needs the same terminal on its standard input and output"
    );
    // The wrapper reads and writes the terminal with blocking calls, and an
    // earlier program may have left it non-blocking: then a read with
    // nothing typed fails at once (EAGAIN). The flag is cleared on both;
    // when they are one open terminal, they share it.
    for fd in [stdin, stdout] {
        let flags = rustix::fs::fcntl_getfl(fd).context("reading the terminal's flags")?;
        rustix::fs::fcntl_setfl(fd, flags - rustix::fs::OFlags::NONBLOCK)
            .context("making the terminal blocking")?;
    }
    // Watched before the size is read, so a resize from here on is not lost.
    let (events, event_rx) = mpsc::channel();
    watch_signals(events.clone())?;
    let size = TerminalSize::read(stdin)?
        .context("the terminal reports a size of zero rows or columns")?;

    let pty = native_pty_system()
        .openpty(size.pty())
        .context("opening a pty")?;
    let master = master_fd(&*pty.master)?;
    // The program gets the terminal settings the person has (IUTF8, erase
    // character, flow control) rather than the kernel's defaults. Settings
    // made on a pty master apply to its other side (Linux 6.18
    // `drivers/tty/tty_ioctl.c`, `tty_mode_ioctl`).
    termios::tcsetattr(
        master,
        termios::OptionalActions::Now,
        &termios::tcgetattr(stdin).context("reading the terminal's settings")?,
    )
    .context("giving the pty the terminal's settings")?;
    let mut builder = CommandBuilder::from_argv(command);
    // portable-pty starts the program in $HOME unless told otherwise
    // (portable-pty 0.9.0 `src/cmdbuilder.rs`, `as_command`).
    builder.cwd(std::env::current_dir().context("reading the current directory")?);
    let tty = pty
        .master
        .tty_name()
        .context("the pty has no name to give the program")?;
    // Raw input before registering, which can wait for the agent, so no key
    // typed meanwhile is echoed past the screen model or acts as a signal
    // on the wrapper; the guard restores the terminal on every way out.
    let raw = RawMode::enter_input(stdin).context("putting the terminal in raw mode")?;
    let master_copy = || {
        rustix::io::fcntl_dupfd_cloexec(master, 0)
            .map(std::fs::File::from)
            .context("copying the pty master")
    };
    let program_output = master_copy()?;
    let program_input = master_copy()?;
    let exit_pipe = std::io::pipe().context("creating a pipe for the program's exit")?;
    // Registered after the other checks that can fail before the program
    // starts, since such a failure runs the program unwrapped, which says
    // where its requests go too.
    let (registration, auth_sock) = match agent_for_program(socket_dir) {
        ProgramAgent::Terminal { channel, socket } => (Some(channel), socket),
        ProgramAgent::SessionSocket(session_socket) => (None, session_socket.socket().to_owned()),
    };
    for (name, value) in program_env(
        Some(auth_sock.as_os_str()),
        Some(tty.as_os_str()),
        std::process::id(),
    ) {
        match value {
            Some(value) => builder.env(name, value),
            None => builder.env_remove(name),
        }
    }
    // Raw output once any notice is printed, before the program's output.
    raw.enter_output()
        .context("putting the terminal's output in raw mode")?;
    Ok(Wrapped {
        size,
        terminal,
        raw,
        registration,
        events,
        event_rx,
        pty,
        program_output,
        program_input,
        exit_pipe,
        program: builder,
    })
}

/// The pty master's descriptor, borrowed for as long as `master` is.
fn master_fd(master: &dyn MasterPty) -> anyhow::Result<BorrowedFd<'_>> {
    let fd = master
        .as_raw_fd()
        .context("the pty has no file descriptor")?;
    // SAFETY: `master` owns `fd` and outlives the returned borrow.
    Ok(unsafe { BorrowedFd::borrow_raw(fd) })
}

/// Starts the program and serves it until it or the terminal is gone. A
/// program that cannot be started is reported, after the terminal is
/// back to normal so the message ends its lines, with
/// `PROGRAM_NOT_STARTED`.
fn serve_program(wrapped: Wrapped) -> anyhow::Result<ExitCode> {
    let Wrapped {
        size,
        terminal,
        raw,
        registration,
        events,
        event_rx,
        pty,
        program_output,
        program_input,
        exit_pipe,
        program,
    } = wrapped;
    let child = match pty.slave.spawn_command(program) {
        Ok(child) => child,
        Err(e) => {
            drop(raw);
            eprintln!("sshure: {:#}", e.context("starting the program"));
            return Ok(ExitCode::from(PROGRAM_NOT_STARTED));
        }
    };
    // Only the program may hold the pty's other end, so that reading it
    // ends when the program exits.
    drop(pty.slave);
    let pty_master = pty.master;
    let program_exit = wait_for_program(child, exit_pipe);
    let output_ack = read_program_output(program_output, program_exit.exited, events.clone());
    let mut io = Io {
        stdout: std::io::stdout().lock(),
        to_program: write_to_program(program_input),
        output_ack,
    };
    read_terminal(events.clone());
    // Prompts go up only in a terminal registered with the agent.
    let prompts = match registration {
        Some(channel) => {
            thread::spawn(move || receive_requests(channel, events));
            Prompts::Shown(terminal)
        }
        None => Prompts::Never,
    };
    let (mut session, start) = Session::start(size.rows, size.cols, prompts);
    io.carry_out(start)?;
    let ended = serve(&mut session, &mut io, &event_rx, &*pty_master).unwrap_or_else(Ended::Failed);
    // Every way out refuses what is still open, with the reason, and leaves
    // the screen as the program drew it.
    let reason = ended.refusal_reason();
    io.carry_out_while_ending(session.end(&reason));
    if ended.program_still_runs() {
        io.carry_out_while_ending(vec![session.release_from_program()]);
    }
    if ended.terminal_still_there() {
        let ran_out = wait_for_due_replies(&mut session, &mut io, &event_rx, &reason);
        // Out of raw mode first, so the warning ends its line.
        drop(raw);
        if ran_out {
            eprintln!(
                "sshure: the terminal did not answer within {DUE_REPLY_WAIT:?}; \
                 its answer may show up as typed text"
            );
        }
    }
    match ended {
        Ended::ProgramExited => {
            let status = program_exit
                .status
                .recv()
                .context("the program's exit status never came")?
                .context("waiting for the program")?;
            // An exit code is 0 to 255 (wait(2)). portable-pty 0.9.0 reports
            // a program killed by a signal as code 1 and keeps only the
            // signal's name (`lib.rs` line 224), so the wrapper then exits 1,
            // not a shell's 128 + n.
            Ok(ExitCode::from(
                u8::try_from(status.exit_code()).expect("exit codes fit in a byte"),
            ))
        }
        // Closing the pty (on return) hangs up the program too.
        Ended::TerminalGone | Ended::Stopped(_) => Ok(ExitCode::FAILURE),
        Ended::Failed(e) => Err(e),
    }
}

/// How the wrapper ends.
enum Ended {
    ProgramExited,
    TerminalGone,
    /// By this signal, one of `STOP_SIGNALS`.
    Stopped(std::ffi::c_int),
    /// Something the wrapper needs failed; the error says what.
    Failed(anyhow::Error),
}

impl Ended {
    fn failed(error: std::io::Error, doing: &'static str) -> Self {
        Ended::Failed(anyhow::Error::from(error).context(doing))
    }

    /// Why the requests still open are refused.
    fn refusal_reason(&self) -> String {
        match self {
            Ended::ProgramExited => "the wrapped program exited".to_owned(),
            Ended::TerminalGone => "the terminal went away".to_owned(),
            Ended::Stopped(signal) => format!(
                "the wrapper was stopped ({})",
                signal_hook::low_level::signal_name(*signal).unwrap_or("a signal")
            ),
            Ended::Failed(e) => format!("the wrapper failed: {e:#}"),
        }
    }

    /// Whether the program may still be drawing on the terminal, so the
    /// wrapper must hand the terminal back where the program left it.
    fn program_still_runs(&self) -> bool {
        match self {
            Ended::ProgramExited => false,
            Ended::TerminalGone | Ended::Stopped(_) | Ended::Failed(_) => true,
        }
    }

    /// Whether the terminal may still be read, so replies it owes can be
    /// waited for (`wait_for_due_replies`) rather than left to the next
    /// program reading it. A failure in reading the terminal itself leaves
    /// nothing to read, and the wait ends at its bound.
    fn terminal_still_there(&self) -> bool {
        match self {
            Ended::TerminalGone => false,
            Ended::ProgramExited | Ended::Stopped(_) | Ended::Failed(_) => true,
        }
    }
}

/// How long an ending wrapper waits for replies the terminal still owes
/// (`Session::reply_due`). The wait comes only when the program ends
/// within one round trip of a query; the usual exit has every reply
/// already. No project measured a bound: fish 4.9.3 waits up to 10 s for
/// its DA1 reply (`src/input/decode.rs`, `LONG_READ_TIMEOUT`), after 2 s
/// proved too short over SSH (fish-shell issues 11841 and 12571).
const DUE_REPLY_WAIT: Duration = Duration::from_secs(10);

/// Reads the terminal on after the wrapper has ended, while it still owes
/// replies, so they are not left for the next program reading it (the
/// parent shell, which would show them as typed text). It stops at the
/// last reply, when the terminal goes or a stop signal comes, or after
/// `DUE_REPLY_WAIT`; true then, for the caller to warn once the terminal
/// is out of raw mode. Events are handled as `Phase::Ending` says.
#[must_use = "a wait that ran out is to be reported"]
fn wait_for_due_replies(
    session: &mut Session<UnixStream>,
    io: &mut Io,
    events: &mpsc::Receiver<Event>,
    reason: &str,
) -> bool {
    let deadline = Instant::now() + DUE_REPLY_WAIT;
    let phase = Phase::Ending { reason };
    while session.reply_due() {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(event) => match handle(session, phase, event) {
                ControlFlow::Continue(effects) => io.carry_out_while_ending(effects),
                ControlFlow::Break(_) => return false,
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
        }
    }
    false
}

/// Hands each event to the session and carries out what it returns, until
/// the program or the terminal is gone. A resize reaches the pty before
/// the session lays the screen out again.
fn serve(
    session: &mut Session<UnixStream>,
    io: &mut Io,
    events: &mpsc::Receiver<Event>,
    master: &dyn MasterPty,
) -> anyhow::Result<Ended> {
    for event in events {
        if let Event::Resized(size) = &event {
            master.resize(size.pty())?;
        }
        match handle(session, Phase::Serving, event) {
            ControlFlow::Continue(effects) => io.carry_out(effects)?,
            ControlFlow::Break(ended) => return Ok(ended),
        }
    }
    bail!("every event source stopped before the program exited")
}

/// What the wrapper is doing when an event comes.
#[derive(Clone, Copy)]
enum Phase<'a> {
    /// Serving the program: the session decides.
    Serving,
    /// The wrapper has ended, for `reason`, and reads the replies the
    /// terminal still owes: keys typed meanwhile are dropped, and requests
    /// that come are refused for `reason`.
    Ending { reason: &'a str },
}

/// Handles one event as `phase` says: every event is matched here once for
/// both phases. Returns what to carry out, or how the wrapper ends when the
/// event says so. It does no I/O.
fn handle(
    session: &mut Session<UnixStream>,
    phase: Phase,
    event: Event,
) -> ControlFlow<Ended, Vec<Effect<UnixStream>>> {
    ControlFlow::Continue(match (event, phase) {
        (Event::Ended(ended), _) => return ControlFlow::Break(ended),
        (Event::ProgramOutput(bytes), Phase::Serving) => session.program_output(bytes),
        (Event::Typed(keys), Phase::Serving) => session.typed(keys),
        (Event::Typed(keys), Phase::Ending { .. }) => {
            session.typed_after_end(&keys);
            Vec::new()
        }
        (Event::Request(id, request, stream), Phase::Serving) => {
            session.request(id, request, stream)
        }
        (Event::Request(_, _, stream), Phase::Ending { reason }) => {
            vec![Effect::Reply(stream, Verdict::Refuse(reason.to_owned()))]
        }
        (Event::ClientGone(id), Phase::Serving) => session.client_gone(id),
        (Event::Resized(size), Phase::Serving) => session.resize(size.rows, size.cols),
        // The program is gone: nothing else needs an answer.
        (
            Event::ProgramOutput(_) | Event::Resized(_) | Event::ClientGone(_),
            Phase::Ending { .. },
        ) => Vec::new(),
    })
}

/// Where the session's effects go.
struct Io {
    stdout: std::io::StdoutLock<'static>,
    to_program: mpsc::Sender<Vec<u8>>,
    output_ack: mpsc::Sender<()>,
}

impl Io {
    fn carry_out(&mut self, effects: Vec<Effect<UnixStream>>) -> anyhow::Result<()> {
        effects
            .into_iter()
            .try_for_each(|effect| self.carry_out_one(effect))
    }

    /// As `carry_out`, but going on past a failed effect: the wrapper is
    /// ending, and every client still gets its answer.
    fn carry_out_while_ending(&mut self, effects: Vec<Effect<UnixStream>>) {
        for effect in effects {
            let _ = self.carry_out_one(effect);
        }
    }

    fn carry_out_one(&mut self, effect: Effect<UnixStream>) -> anyhow::Result<()> {
        match effect {
            Effect::ToTerminal(bytes) => {
                self.stdout.write_all(&bytes)?;
                self.stdout.flush()?;
            }
            Effect::ToProgram(bytes) => {
                // The writer thread stops only when a write to the pty
                // fails; nothing is reading the program's side then, so the
                // keys sent after it are lost.
                let _ = self.to_program.send(bytes);
            }
            Effect::ResumeOutput => {
                let _ = self.output_ack.send(());
            }
            Effect::Reply(mut stream, verdict) => {
                terminal_protocol::answer(&mut stream, &verdict);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_protocol::tests::made_up_request;
    use std::num::NonZeroU16;

    #[test]
    fn the_program_gets_the_agent_and_with_a_terminal_the_wrapped_marks() {
        let some = |s: &str| Some(OsString::from(s));
        assert_eq!(
            program_env(
                Some(OsStr::new("/made-up/agent.sock")),
                Some(OsStr::new("/dev/pts/7")),
                42
            ),
            [
                ("SSH_AUTH_SOCK", some("/made-up/agent.sock")),
                (WRAPPED_TTY_VARIABLE, some("/dev/pts/7")),
                (WRAPPER_PID_VARIABLE, some("42")),
            ]
        );
        // No agent and no terminal: the variable is removed, and nothing
        // marks a terminal as wrapped.
        assert_eq!(program_env(None, None, 42), [("SSH_AUTH_SOCK", None)]);
    }

    const ENDING: Phase = Phase::Ending {
        reason: "the program exited",
    };

    fn session() -> Session<UnixStream> {
        let size = |n| NonZeroU16::new(n).unwrap();
        Session::start(size(24), size(80), Prompts::Never).0
    }

    #[test]
    fn an_ending_wrapper_refuses_a_request_for_its_reason() {
        let mut session = session();
        let (stream, _client) = UnixStream::pair().unwrap();
        let request = made_up_request("demo@laptop", Vec::new()).shown();
        let ControlFlow::Continue(effects) =
            handle(&mut session, ENDING, Event::Request(7, request, stream))
        else {
            panic!("an ending wrapper goes on reading replies");
        };
        assert!(
            matches!(effects.as_slice(), [Effect::Reply(_, Verdict::Refuse(reason))]
                if reason == "the program exited"),
            "{effects:?}"
        );
    }

    #[test]
    fn an_ending_wrapper_stops_waiting_when_the_terminal_is_gone() {
        let mut session = session();
        assert!(matches!(
            handle(&mut session, ENDING, Event::Ended(Ended::TerminalGone)),
            ControlFlow::Break(Ended::TerminalGone)
        ));
    }
}
