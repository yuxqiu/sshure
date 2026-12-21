//! `sshure wrap`: runs a program in a pty, passes its output and the typed
//! keys through, and shows the confirmation prompts the agent asks for. It
//! gets a socket for its terminal from the agent and gives it to the
//! program as `SSH_AUTH_SOCK`.
//! The decisions about the screen and typed keys live in [`session`]; this
//! module runs the threads that move bytes, and decides how the wrapper
//! ends: why open prompts are refused, and which exit code it returns.

mod channel;
mod keys;
mod program_agent;
mod prompt;
mod screen;
mod session;
mod terminal;
mod whole_sequences;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, bail, ensure};
use portable_pty::{Child, CommandBuilder, MasterPty, native_pty_system};
use rustix::event::{PollFd, PollFlags};
use rustix::termios;
use signal_hook::consts::SIGWINCH;
use signal_hook::iterator::Signals;

use crate::session_socket::SessionEnv;
use crate::socket_dir::SocketDir;
use crate::terminal_protocol::ShownRequest;
use channel::receive_requests;
use program_agent::{ProgramAgent, agent_for_program};
use session::{Effect, RequestId, Session};
use terminal::{RawMode, TerminalSize};

enum Event {
    /// A chunk from the pty; the reader waits for an acknowledgement.
    ProgramOutput(Vec<u8>),
    Typed(Vec<u8>),
    Resized,
    Request(RequestId, ShownRequest, UnixStream),
    /// The agent withdrew this request: its client closed its connection.
    ClientGone(RequestId),
    /// The wrapper must end, and how.
    Ended(Ended),
}

/// The terminal state the repaint after a prompt restores besides the
/// screen's contents (`screen::repaint`).
pub use screen::EXTRAS as REPAINTED_EXTRAS;

/// The variable that tells the program which terminal the wrapper runs it
/// on (the pty's path, as `tty` prints it), so a shell can tell whether its
/// own terminal is wrapped already (`shell/`): inside tmux, a pane is a
/// terminal of its own, though it inherits the variable.
pub const WRAPPED_TTY_VARIABLE: &str = "SSHURE_WRAPPED_TTY";

/// The variable that names the wrapper's process alongside
/// `WRAPPED_TTY_VARIABLE`: the terminal counts as wrapped only while that
/// process runs. A pty's number is given out again once it is free, so a
/// tmux pane that inherited the variables from a terminal since closed can
/// get the same path.
pub const WRAPPER_PID_VARIABLE: &str = "SSHURE_WRAPPER_PID";

/// Bytes read from the pty at a time. Any size reads the same bytes; it
/// only sets how many reads a burst of output takes, and how much output
/// is held while a prompt is up (one read). No measured optimum: 64 KiB
/// keeps the reads few for a burst and the held output small.
const PTY_READ_SIZE: usize = 64 * 1024;

/// Bytes read from the terminal at a time. Typed keys arrive a few bytes per
/// read, so only a paste ever fills it; a longer paste arrives over several
/// reads, which `keys::TerminalInput` tracks across reads.
const TERMINAL_READ_SIZE: usize = 4096;

/// The exit code when the program cannot be started, as a shell gives a
/// command it cannot find (POSIX.1-2017 XCU 2.8.2, "Exit Status for
/// Commands"). Shells give 126 to one found but not executable; the
/// wrapper cannot tell the two apart, since portable-pty reports both in
/// words only (portable-pty 0.9.0 `src/cmdbuilder.rs`, `search_path`).
const PROGRAM_NOT_STARTED: u8 = 127;

pub fn run(command: Vec<OsString>) -> anyhow::Result<ExitCode> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let wrapped = match wrap_terminal(command.clone(), stdin.as_fd(), stdout.as_fd()) {
        Ok(wrapped) => wrapped,
        Err(e) => return Err(run_unwrapped(command, e)),
    };
    match wrapped.start_program() {
        Ok(started) => serve_program(started),
        Err(e) => {
            eprintln!("sshure: {e:#}");
            Ok(ExitCode::from(PROGRAM_NOT_STARTED))
        }
    }
}

/// Runs `command` in place of the wrapper, after saying why it is not
/// wrapped: a terminal sshure cannot wrap still gets its program (a shell
/// started by `shell/sshure.sh` would otherwise end the session). Its SSH
/// key requests go where `SessionEnv::unprompted_or_no_agent` says: a
/// forwarded agent is kept, else the agent's own socket and the askpass
/// window; with neither a usable runtime directory nor a forwarded agent,
/// `SSH_AUTH_SOCK` is removed, so they fail rather than reach an agent
/// that does not ask. `WRAPPED_TTY_VARIABLE`
/// and `WRAPPER_PID_VARIABLE` name the terminal and the program, so the
/// hook does not try again while it runs. Returns only if the program
/// cannot be run.
fn run_unwrapped(command: Vec<OsString>, why: anyhow::Error) -> anyhow::Error {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;
    let mut program = std::process::Command::new(&command[0]);
    program.args(&command[1..]);
    let socket_dir = SocketDir::from_env();
    let requests_go_to = match SessionEnv::here().unprompted_or_no_agent(socket_dir.as_ref()) {
        Ok(unprompted) => {
            program.env("SSH_AUTH_SOCK", unprompted.socket());
            unprompted.to_string()
        }
        Err(no_agent) => {
            program.env_remove("SSH_AUTH_SOCK");
            no_agent.to_string()
        }
    };
    if let Ok(tty) = termios::ttyname(std::io::stdin(), Vec::new()) {
        program.env(
            WRAPPED_TTY_VARIABLE,
            std::ffi::OsStr::from_bytes(tty.as_bytes()),
        );
        // The program takes this process's place (`exec`), so it is the
        // one that runs while the terminal counts as tried.
        program.env(WRAPPER_PID_VARIABLE, std::process::id().to_string());
    }
    eprintln!(
        "sshure: {why:#}\nsshure: running {} without prompts; its SSH key requests {requests_go_to}.",
        command[0].to_string_lossy()
    );
    anyhow::Error::new(program.exec()).context(format!("running {}", command[0].to_string_lossy()))
}

/// The wrapper with its program started on a pty of its own.
struct Started<'fd> {
    wrapper: WrapperState<'fd>,
    pty_master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

/// A terminal ready for its program: the pty, the program's command, and
/// the wrapper's own state.
struct Wrapped<'fd> {
    wrapper: WrapperState<'fd>,
    pty: portable_pty::PtyPair,
    program: CommandBuilder,
}

/// What the wrapper set up for itself, kept from wrapping the terminal
/// until it ends.
struct WrapperState<'fd> {
    size: TerminalSize,
    /// Keeps the terminal raw until the wrapper ends.
    _raw: RawMode<'fd>,
    /// The terminal's registration with the agent, if any.
    channel: Option<UnixStream>,
    events: mpsc::Sender<Event>,
    event_rx: mpsc::Receiver<Event>,
}

impl<'fd> Wrapped<'fd> {
    /// Starts the program on the pty; an error means it has not started.
    fn start_program(self) -> anyhow::Result<Started<'fd>> {
        let child = self
            .pty
            .slave
            .spawn_command(self.program)
            .context("starting the program")?;
        // Only the program may hold the pty's other end, so that reading it
        // ends when the program exits.
        drop(self.pty.slave);
        Ok(Started {
            wrapper: self.wrapper,
            pty_master: self.pty.master,
            child,
        })
    }
}

/// Checks that this terminal can be wrapped and readies a pty for
/// `command`. An error means the terminal cannot be wrapped, and the
/// program can still run without the wrapper.
fn wrap_terminal<'fd>(
    command: Vec<OsString>,
    stdin: BorrowedFd<'fd>,
    stdout: BorrowedFd<'_>,
) -> anyhow::Result<Wrapped<'fd>> {
    // The prompt is drawn on standard output and answered on standard input,
    // so both must be the same terminal, the one the person sees.
    ensure!(
        termios::isatty(stdin) && termios::isatty(stdout),
        "sshure wrap needs a terminal on its standard input and output"
    );
    ensure!(
        rustix::fs::fstat(stdin)?.st_rdev == rustix::fs::fstat(stdout)?.st_rdev,
        "sshure wrap needs the same terminal on its standard input and output"
    );
    // The wrapper reads and writes the terminal with blocking calls, and an
    // earlier program may have left it non-blocking: then a read with
    // nothing typed fails at once (EAGAIN). The flag is cleared on both;
    // when they are one open terminal, they share it.
    for fd in [stdin, stdout] {
        let flags = rustix::fs::fcntl_getfl(fd)?;
        rustix::fs::fcntl_setfl(fd, flags - rustix::fs::OFlags::NONBLOCK)?;
    }
    // Watched before the size is read, so a resize from here on is not lost.
    let (events, event_rx) = mpsc::channel();
    watch_signals(events.clone())?;
    let size = TerminalSize::read(stdin)?
        .context("the terminal reports a size of zero rows or columns")?;
    let socket_dir = SocketDir::from_env()?;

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
        &termios::tcgetattr(stdin)?,
    )
    .context("giving the pty the terminal's settings")?;
    let mut builder = CommandBuilder::from_argv(command);
    // portable-pty starts the program in $HOME unless told otherwise
    // (portable-pty 0.9.0 `src/cmdbuilder.rs`, `as_command`).
    builder.cwd(std::env::current_dir().context("reading the current directory")?);
    builder.env(
        WRAPPED_TTY_VARIABLE,
        pty.master
            .tty_name()
            .context("the pty has no name to give the program")?,
    );
    builder.env(WRAPPER_PID_VARIABLE, std::process::id().to_string());
    // Raw input before registering, which can wait for the agent, so no key
    // typed meanwhile is echoed past the screen model or acts as a signal
    // on the wrapper; the guard restores the terminal on every way out.
    let raw = RawMode::enter_input(stdin)?;
    // Registered after the checks that can fail before the program starts,
    // since such a failure runs the program unwrapped, which says where its
    // requests go too.
    let channel = match agent_for_program(&socket_dir) {
        ProgramAgent::Terminal { channel, socket } => {
            builder.env("SSH_AUTH_SOCK", socket);
            Some(channel)
        }
        ProgramAgent::Unprompted(unprompted) => {
            builder.env("SSH_AUTH_SOCK", unprompted.socket());
            None
        }
    };
    // Raw output once any notice is printed, before the program's output.
    raw.enter_output()?;
    Ok(Wrapped {
        wrapper: WrapperState {
            size,
            _raw: raw,
            channel,
            events,
            event_rx,
        },
        pty,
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

/// Serves the started program until it or the terminal is gone.
fn serve_program(started: Started) -> anyhow::Result<ExitCode> {
    let Started {
        wrapper:
            WrapperState {
                size,
                _raw,
                channel,
                events,
                event_rx,
            },
        pty_master,
        child,
    } = started;
    let master = master_fd(&*pty_master)?;
    let program_exit = wait_for_program(child)?;
    // The reader polls the pty together with the program's exit, so it
    // needs a descriptor, which `try_clone_reader` does not give (it
    // returns a boxed `Read`, portable-pty 0.9.0 `src/lib.rs`); it gets
    // its own copy. So does the writer: the one `take_writer` gives writes
    // a newline and the end-of-file character into the pty when dropped
    // (portable-pty 0.9.0 `src/unix.rs`, `Drop for UnixMasterWriter`),
    // keys the person never typed.
    let output_ack = read_program_output(
        std::fs::File::from(rustix::io::fcntl_dupfd_cloexec(master, 0)?),
        program_exit.exited,
        events.clone(),
    );
    let mut io = Io {
        stdout: std::io::stdout().lock(),
        to_program: write_to_program(std::fs::File::from(rustix::io::fcntl_dupfd_cloexec(
            master, 0,
        )?)),
        output_ack,
        open_requests: HashMap::new(),
    };
    read_terminal(events.clone());
    if let Some(channel) = &channel {
        let channel = channel.try_clone()?;
        thread::spawn(move || receive_requests(channel, events));
    }

    let mut session = Session::new(size.rows, size.cols);
    let ended = serve(&mut session, &mut io, event_rx, &*pty_master).unwrap_or_else(Ended::Failed);
    // Every way out refuses what is still open, with the reason, and leaves
    // the screen as the program drew it.
    io.carry_out_while_ending(session.end(&ended.refusal_reason()));
    if ended.program_still_runs() {
        io.carry_out_while_ending(vec![session.release_from_program()]);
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
}

/// Hands each event to the session and carries out what it returns, until
/// the program or the terminal is gone.
fn serve(
    session: &mut Session,
    io: &mut Io,
    events: mpsc::Receiver<Event>,
    master: &dyn MasterPty,
) -> anyhow::Result<Ended> {
    let stdin = std::io::stdin();
    for event in events {
        let effects = match event {
            Event::ProgramOutput(bytes) => session.program_output(bytes),
            Event::Typed(keys) => session.typed(keys),
            Event::Request(id, request, stream) => {
                io.open_requests.insert(id, stream);
                session.request(id, request)
            }
            Event::ClientGone(id) => {
                io.open_requests.remove(&id);
                session.client_gone(id)
            }
            Event::Resized => match TerminalSize::read(stdin.as_fd())? {
                Some(size) => {
                    master.resize(size.pty())?;
                    session.resize(size.rows, size.cols)
                }
                // Nothing can be drawn on a terminal with no rows or columns;
                // keep the last real size until it has one again.
                None => Vec::new(),
            },
            Event::Ended(ended) => return Ok(ended),
        };
        io.carry_out(effects)?;
    }
    bail!("every event source stopped before the program exited")
}

/// Where the session's effects go.
struct Io {
    stdout: std::io::StdoutLock<'static>,
    to_program: mpsc::Sender<Vec<u8>>,
    output_ack: mpsc::Sender<()>,
    open_requests: HashMap<RequestId, UnixStream>,
}

impl Io {
    fn carry_out(&mut self, effects: Vec<Effect>) -> anyhow::Result<()> {
        effects
            .into_iter()
            .try_for_each(|effect| self.carry_out_one(effect))
    }

    /// As `carry_out`, but going on past a failed effect: the wrapper is
    /// ending, and every client still gets its answer.
    fn carry_out_while_ending(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let _ = self.carry_out_one(effect);
        }
    }

    fn carry_out_one(&mut self, effect: Effect) -> anyhow::Result<()> {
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
            Effect::Reply(id, verdict) => {
                let mut stream = self
                    .open_requests
                    .remove(&id)
                    .expect("every request id comes from an open request");
                // A client that gave up gets no answer; nothing to do.
                let _ = stream.write_all(verdict.encode().as_bytes());
                // Shut down rather than drop: the hangup watcher holds a
                // clone, which would keep the client from seeing the end.
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        }
        Ok(())
    }
}

/// The program's exit: `exited` becomes readable (its writing end closes)
/// when the program exits, and `status` then gives how.
struct ProgramExit {
    exited: std::io::PipeReader,
    status: mpsc::Receiver<std::io::Result<portable_pty::ExitStatus>>,
}

fn wait_for_program(mut child: Box<dyn Child + Send + Sync>) -> anyhow::Result<ProgramExit> {
    let (exited, exited_writer) = std::io::pipe().context("creating a pipe")?;
    let (status_tx, status) = mpsc::channel();
    thread::spawn(move || {
        let result = child.wait();
        drop(exited_writer);
        let _ = status_tx.send(result);
    });
    Ok(ProgramExit { exited, status })
}

/// What one read from the terminal or the pty gave.
enum Chunk {
    /// This many bytes.
    Data(usize),
    /// The other side is closed.
    Closed,
    Failed(std::io::Error),
}

/// Reads once, retrying EINTR. Both end of file and EIO mean the other side
/// hung up: a pty master reads EIO once every holder of the program's side
/// has closed it, and a terminal that was hung up reads end of file (Linux
/// 6.18 `drivers/tty/n_tty.c`, `n_tty_read`: `TTY_OTHER_CLOSED` and
/// `tty_hung_up_p`).
fn read_chunk(reader: &mut impl Read, buf: &mut [u8]) -> Chunk {
    loop {
        match reader.read(buf) {
            Ok(0) => return Chunk::Closed,
            Ok(n) => return Chunk::Data(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                return Chunk::Closed;
            }
            Err(e) => return Chunk::Failed(e),
        }
    }
}

/// Reads the program's output, one chunk at a time: the next read waits
/// for an acknowledgement on the returned sender (`Effect::ResumeOutput`).
/// Sends `Ended::ProgramExited` once the program has exited and what it
/// wrote has been read, even if a process it left behind (a background
/// job) still holds the pty, once that process stops writing (a job that
/// keeps writing keeps the wrapper running: DECISIONS, "Fixes from review
/// round 4"), or the error if reading fails.
fn read_program_output(
    master: std::fs::File,
    program_exited: std::io::PipeReader,
    events: mpsc::Sender<Event>,
) -> mpsc::Sender<()> {
    let (output_ack, output_ack_rx) = mpsc::channel::<()>();
    thread::spawn(move || {
        let mut reader = PtyReader {
            master,
            buf: vec![0; PTY_READ_SIZE],
            events,
            output_ack: output_ack_rx,
        };
        let ended = match reader.read_until_exit(&program_exited) {
            Ok(()) => Ended::ProgramExited,
            Err(ReaderStop::WrapperGone) => return,
            Err(ReaderStop::Failed(e)) => Ended::failed(e, "reading the program's output"),
        };
        let _ = reader.events.send(Event::Ended(ended));
    });
    output_ack
}

/// The pty reader's side of passing on the program's output.
struct PtyReader {
    master: std::fs::File,
    buf: Vec<u8>,
    events: mpsc::Sender<Event>,
    output_ack: mpsc::Receiver<()>,
}

/// What one read from the pty did.
enum PtyRead {
    Passed,
    /// The pty's other side is closed.
    Closed,
}

/// Why the pty reader stops before the program's exit.
enum ReaderStop {
    /// The wrapper is no longer listening.
    WrapperGone,
    Failed(std::io::Error),
}

impl From<std::io::Error> for ReaderStop {
    fn from(error: std::io::Error) -> Self {
        ReaderStop::Failed(error)
    }
}

impl PtyReader {
    /// Reads once and passes the chunk on, waiting for its acknowledgement.
    fn pass_on(&mut self) -> Result<PtyRead, ReaderStop> {
        match read_chunk(&mut self.master, &mut self.buf) {
            Chunk::Data(n) => {
                let output = Event::ProgramOutput(self.buf[..n].to_vec());
                if self.events.send(output).is_ok() && self.output_ack.recv().is_ok() {
                    Ok(PtyRead::Passed)
                } else {
                    Err(ReaderStop::WrapperGone)
                }
            }
            Chunk::Closed => Ok(PtyRead::Closed),
            Chunk::Failed(e) => Err(ReaderStop::Failed(e)),
        }
    }

    /// Passes on the program's output until the program has exited and
    /// what it wrote is read.
    fn read_until_exit(&mut self, program_exited: &std::io::PipeReader) -> Result<(), ReaderStop> {
        let mut pty_open = true;
        loop {
            let mut fds = [
                PollFd::new(program_exited, PollFlags::IN),
                PollFd::new(&self.master, PollFlags::IN),
            ];
            // Once the pty is closed only the program's exit is waited for.
            let watched = if pty_open {
                &mut fds[..]
            } else {
                &mut fds[..1]
            };
            crate::poll::poll_retrying(watched, crate::poll::Wait::Forever)
                .map_err(std::io::Error::from)?;
            let exited = !fds[0].revents().is_empty();
            let pty_readable = pty_open && !fds[1].revents().is_empty();
            if pty_readable {
                match self.pass_on()? {
                    PtyRead::Passed => continue,
                    PtyRead::Closed => pty_open = false,
                }
            }
            if !exited {
                continue;
            }
            // The program has exited. What it wrote before is readable now:
            // polling the pty first moves any input still on its way into
            // the buffer (Linux 6.18 `drivers/tty/n_tty.c`, `n_tty_poll`
            // calls `tty_buffer_flush_work`).
            while pty_open {
                let mut fds = [PollFd::new(&self.master, PollFlags::IN)];
                let ready = crate::poll::poll_retrying(&mut fds, crate::poll::Wait::Now)
                    .map_err(std::io::Error::from)?;
                pty_open = ready > 0 && matches!(self.pass_on()?, PtyRead::Passed);
            }
            return Ok(());
        }
    }
}

/// Writes to the program's input on its own thread, so that a program not
/// reading its input cannot stop the wrapper from answering requests.
fn write_to_program(mut writer: std::fs::File) -> mpsc::Sender<Vec<u8>> {
    let (to_program, to_program_rx) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || {
        for bytes in to_program_rx {
            if writer.write_all(&bytes).is_err() {
                return;
            }
        }
    });
    to_program
}

/// Reads what is typed or pasted at the terminal.
fn read_terminal(events: mpsc::Sender<Event>) {
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0; TERMINAL_READ_SIZE];
        loop {
            let event = match read_chunk(&mut stdin, &mut buf) {
                Chunk::Data(n) => Event::Typed(buf[..n].to_vec()),
                Chunk::Closed => Event::Ended(Ended::TerminalGone),
                Chunk::Failed(e) => Event::Ended(Ended::failed(e, "reading the terminal")),
            };
            let last = matches!(event, Event::Ended(_));
            if events.send(event).is_err() || last {
                return;
            }
        }
    });
}

/// Turns SIGWINCH into `Event::Resized`, and `STOP_SIGNALS` into
/// `Ended::Stopped`, so the wrapper restores the terminal before it ends.
fn watch_signals(events: mpsc::Sender<Event>) -> anyhow::Result<()> {
    let mut signals = Signals::new(crate::STOP_SIGNALS.into_iter().chain([SIGWINCH]))?;
    thread::spawn(move || {
        for signal in signals.forever() {
            let event = if signal == SIGWINCH {
                Event::Resized
            } else {
                Event::Ended(Ended::Stopped(signal))
            };
            if events.send(event).is_err() {
                return;
            }
        }
    });
    Ok(())
}
