//! The wrapper's threads: each moves bytes or signals between one source
//! and the event channel the session is served from (`super::serve`).

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::sync::mpsc;
use std::thread;

use anyhow::Context;
use portable_pty::Child;
use rustix::event::{PollFd, PollFlags};
use signal_hook::consts::SIGWINCH;
use signal_hook::iterator::Signals;

use super::terminal::TerminalSize;
use super::{Ended, Event};

/// Bytes read from the pty at a time. Any size reads the same bytes; it
/// only sets how many reads a burst of output takes, and how much output
/// is held while a prompt is up (one read). No measured optimum: 64 KiB
/// keeps the reads few for a burst and the held output small.
const PTY_READ_SIZE: usize = 64 * 1024;

/// Bytes read from the terminal at a time. Typed keys arrive a few bytes per
/// read, so only a paste ever fills it; a longer paste arrives over several
/// reads, which `keys::TerminalInput` tracks across reads.
const TERMINAL_READ_SIZE: usize = 4096;

/// The program's exit: `exited` becomes readable (its writing end closes)
/// when the program exits, and `status` then gives how.
pub(super) struct ProgramExit {
    pub(super) exited: std::io::PipeReader,
    pub(super) status: mpsc::Receiver<std::io::Result<portable_pty::ExitStatus>>,
}

/// Waits for `child` on a thread of its own, closing `exit_pipe`'s writing
/// end when it exits. The pipe is made before the program starts, so
/// nothing here can fail once it runs.
pub(super) fn wait_for_program(
    mut child: Box<dyn Child + Send + Sync>,
    exit_pipe: (std::io::PipeReader, std::io::PipeWriter),
) -> ProgramExit {
    let (exited, exited_writer) = exit_pipe;
    let (status_tx, status) = mpsc::channel();
    thread::spawn(move || {
        let result = child.wait();
        drop(exited_writer);
        let _ = status_tx.send(result);
    });
    ProgramExit { exited, status }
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
/// keeps writing keeps the wrapper running: DECISIONS, "How the wrapper
/// ends"), or the error if reading fails.
pub(super) fn read_program_output(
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
pub(super) fn write_to_program(mut writer: std::fs::File) -> mpsc::Sender<Vec<u8>> {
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
pub(super) fn read_terminal(events: mpsc::Sender<Event>) {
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

/// Turns SIGWINCH into `Event::Resized` with the terminal's new size, and
/// `STOP_SIGNALS` into `Ended::Stopped`, so the wrapper restores the
/// terminal before it ends. A size of no rows or columns sends nothing:
/// nothing can be drawn on it, so the last real size stays until the
/// terminal has one again. A size that cannot be read ends the wrapper.
pub(super) fn watch_signals(events: mpsc::Sender<Event>) -> anyhow::Result<()> {
    let mut signals = Signals::new(crate::STOP_SIGNALS.into_iter().chain([SIGWINCH]))
        .context("watching for signals")?;
    thread::spawn(move || {
        for signal in signals.forever() {
            let event = if signal == SIGWINCH {
                match TerminalSize::read(std::io::stdin().as_fd()) {
                    Ok(Some(size)) => Event::Resized(size),
                    Ok(None) => continue,
                    Err(e) => Event::Ended(Ended::Failed(e)),
                }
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
