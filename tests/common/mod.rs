//! `sshure wrap` under a test pty, the terminal a test reads its output
//! back through, and a stand-in for `sshure agent` that sends it requests.

// Each test file compiles this module on its own and uses only part of it.
#![allow(dead_code)]

pub mod agents;

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use libghostty_vt::fmt::{Extras, Format, Formatter};
use libghostty_vt::mode::Mode;
use libghostty_vt::{Terminal, effect};
use sshure::agent_protocol;
use sshure::socket_dir::SocketDir;
use sshure::terminal_protocol::{self, Action, ConfirmRequest, KeyIdentity, KeyName};

/// Where the tests' runtime directory inside `dir` is (`runtime_dir`
/// makes it).
pub fn runtime_dir_path(dir: &Path) -> PathBuf {
    dir.join("runtime")
}

/// A runtime directory inside `dir`, only this user can use, as sshure
/// requires.
pub fn runtime_dir(dir: &Path) -> PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let runtime_dir = runtime_dir_path(dir);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&runtime_dir)
        .unwrap();
    runtime_dir
}

/// `snippet` with `{tty}` and `{wrapper}` replaced by the names of the
/// variables that mark a wrapped terminal (`sshure::wrapped_terminal`).
pub fn with_marks(snippet: &str) -> String {
    use sshure::wrapped_terminal::{WRAPPED_TTY_VARIABLE, WRAPPER_PID_VARIABLE};
    snippet
        .replace("{tty}", WRAPPED_TTY_VARIABLE)
        .replace("{wrapper}", WRAPPER_PID_VARIABLE)
}

/// The terminal's side of the pty: keys typed, and the terminal's replies
/// to queries, which libghostty-vt hands to this as it takes in output
/// (default replies, such as `CSI ? 62 ; 22 c` to `CSI c`).
struct Keyboard(Box<dyn Write + Send>);

impl Keyboard {
    fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).unwrap();
        self.0.flush().unwrap();
    }
}

impl effect::OnPtyWrite for Keyboard {
    fn on_pty_write<'t>(&mut self, _terminal: &'t Terminal<'_>, data: &'t [u8]) {
        self.send(data);
    }
}

/// A libghostty-vt terminal fed from a pty, answering queries as a real
/// terminal does. libghostty-vt terminals stay on one thread, so a reader
/// thread sends what it reads and the test thread feeds it in on
/// `catch_up`.
pub struct Screen {
    terminal: RefCell<Terminal<'static>>,
    output: Receiver<Vec<u8>>,
    bytes_read: Cell<usize>,
}

impl Screen {
    /// A `rows` x `cols` terminal fed from `pty_output`, typing into
    /// `pty_input`.
    pub fn reading(
        mut pty_output: Box<dyn Read + Send>,
        pty_input: Box<dyn Write + Send>,
        rows: u16,
        cols: u16,
    ) -> Self {
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = pty_output.read(&mut buf) {
                if sender.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut terminal = Terminal::new(cols, rows).unwrap();
        terminal
            .register_effects(Keyboard(pty_input))
            .unwrap()
            .with_on_pty_write()
            .unwrap();
        Self {
            terminal: RefCell::new(terminal),
            output,
            bytes_read: Cell::new(0),
        }
    }

    /// Feeds in everything read so far.
    pub fn catch_up(&self) {
        let mut terminal = self.terminal.borrow_mut();
        for bytes in self.output.try_iter() {
            terminal.vt_write(&bytes);
            self.bytes_read.set(self.bytes_read.get() + bytes.len());
        }
    }

    /// Feeds in everything until the reader thread sees the end of the
    /// pty's output, which comes once no process holds its other side:
    /// output a program wrote just before it exited may still be on its way
    /// when the exit is seen. Panics if the end does not come within
    /// `DEADLINE`.
    pub fn read_to_end(&self) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            match self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(bytes) => {
                    self.terminal.borrow_mut().vt_write(&bytes);
                    self.bytes_read.set(self.bytes_read.get() + bytes.len());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("the test terminal's output did not end within {DEADLINE:?}")
                }
            }
        }
    }

    /// Types `keys`, after taking in the output so far (and answering it).
    pub fn type_keys(&self, keys: &[u8]) {
        self.catch_up();
        let mut terminal = self.terminal.borrow_mut();
        terminal
            .effect_handler_mut::<Keyboard>()
            .unwrap()
            .send(keys);
    }

    /// How many bytes have been fed in.
    pub fn bytes_read(&self) -> usize {
        self.bytes_read.get()
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        self.terminal.borrow_mut().resize(cols, rows, 0, 0).unwrap();
    }

    /// The text in the scrollback and on screen (libghostty-vt formats the
    /// whole page list): rows joined by newlines, trailing blanks trimmed.
    pub fn contents(&self) -> String {
        self.formatted(Format::Plain, Extras::NONE)
    }

    /// The screen and the terminal state a prompt must leave as it found
    /// it, as escape sequences: everything a program could notice (modes,
    /// scroll region, tab stops, keyboard modes, cursor and pen, the open
    /// hyperlink, protection, kitty keyboard flags). The palette is the
    /// user's and no prompt changes the working directory. Character sets
    /// are left out: libghostty-vt records G0 after `ESC ( B` apart from
    /// its default although both print alike.
    pub fn state(&self) -> String {
        const STATE: Extras = Extras::MODES
            .union(Extras::SCROLLING_REGION)
            .union(Extras::TABSTOPS)
            .union(Extras::KEYBOARD)
            .union(Extras::CURSOR)
            .union(Extras::STYLE)
            .union(Extras::HYPERLINK)
            .union(Extras::PROTECTION)
            .union(Extras::KITTY_KEYBOARD);
        self.formatted(Format::Vt, STATE)
    }

    pub fn alternate_screen(&self) -> bool {
        self.terminal.borrow().mode(Mode::ALT_SCREEN_SAVE).unwrap()
    }

    pub fn prompt_is_up(&self) -> bool {
        self.contents().contains("[y] Allow")
    }

    fn formatted(&self, format: Format, extras: Extras) -> String {
        let terminal = self.terminal.borrow();
        let mut formatter = Formatter::new(&terminal).unwrap();
        formatter
            .set_format(format)
            .and_then(|f| f.set_extras(extras))
            .unwrap();
        String::from_utf8(formatter.format_alloc(None).unwrap().to_vec()).unwrap()
    }
}

/// A request for a key whose comment is `comment`, asked by `git push`.
pub fn demo_request(comment: &str) -> String {
    let argv = |args: &[&str]| args.iter().map(|&a| a.to_owned()).collect();
    serde_json::to_string(&ConfirmRequest {
        action: Action::Sign(KeyIdentity {
            comment: comment.to_owned(),
            name: KeyName {
                algorithm: "ED25519".to_owned(),
                fingerprint: "SHA256:made-up".to_owned(),
            },
        }),
        requested_by: vec![
            argv(&["git", "push", "origin", "main"]),
            argv(&[
                "ssh",
                "git@example.org",
                "git-receive-pack 'demo/project.git'",
            ]),
        ],
        forwarded_from: Vec::new(),
    })
    .unwrap()
}

/// How long any expected state may take to appear: a bound for a loaded
/// machine, not a delay; the waits end as soon as it holds.
pub const DEADLINE: Duration = Duration::from_secs(10);
/// How often a wait checks again: short, so a wait ends soon after its
/// state holds; no result depends on it, only how long a test takes.
pub const POLL: Duration = Duration::from_millis(10);

pub fn wait_for(what: &str, holds: impl FnMut() -> bool, shown: impl Fn() -> String) {
    wait_within(DEADLINE, what, holds, shown);
}

pub fn wait_within(
    deadline: Duration,
    what: &str,
    mut holds: impl FnMut() -> bool,
    shown: impl Fn() -> String,
) {
    let start = Instant::now();
    while !holds() {
        assert!(
            start.elapsed() < deadline,
            "timed out waiting for {what}; state:\n{}",
            shown()
        );
        thread::sleep(POLL);
    }
}

/// `sshure wrap -- <command>` running in a 24x80 test pty.
pub struct Wrapped {
    pub screen: Screen,
    pub child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
}

impl Wrapped {
    /// Starts it in `dir` with only `PATH`, `TERM`, `XDG_RUNTIME_DIR` (set
    /// to `runtime_dir`) and `env` in its environment.
    pub fn start(
        dir: &Path,
        runtime_dir: &Path,
        command: &[&str],
        env: &[(&str, OsString)],
    ) -> Self {
        let sshure = env!("CARGO_BIN_EXE_sshure");
        let wrapped: Vec<&str> = [sshure, "wrap", "--"]
            .into_iter()
            .chain(command.iter().copied())
            .collect();
        Self::start_plain(dir, runtime_dir, &wrapped, env)
    }

    /// As [`Self::start`], running `command` itself in the test pty, for a
    /// program that starts the wrapper on its own.
    pub fn start_plain(
        dir: &Path,
        runtime_dir: &Path,
        command: &[&str],
        env: &[(&str, OsString)],
    ) -> Self {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::from_argv(command.iter().map(OsString::from).collect());
        cmd.cwd(dir);
        cmd.env_clear();
        cmd.env("PATH", std::env::var_os("PATH").unwrap());
        cmd.env("TERM", "xterm-256color");
        cmd.env("XDG_RUNTIME_DIR", runtime_dir);
        for (name, value) in env {
            cmd.env(name, value);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        Self {
            screen: Screen::reading(
                pty.master.try_clone_reader().unwrap(),
                pty.master.take_writer().unwrap(),
                24,
                80,
            ),
            child,
            master: pty.master,
        }
    }

    pub fn type_keys(&mut self, keys: &[u8]) {
        self.screen.type_keys(keys);
    }

    /// Resizes the test terminal as a person resizing its window would:
    /// the screen read back takes the size, and the kernel signals the
    /// wrapper (SIGWINCH). The screen goes first, so output drawn for the
    /// new size is read at that size.
    pub fn resize(&self, rows: u16, cols: u16) {
        self.screen.resize(rows, cols);
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
    }

    /// The test pty's terminal settings, which the wrapper sets for the
    /// terminal it runs in. On Linux the master reports its other side's
    /// (Linux 6.18 `drivers/tty/tty_ioctl.c`, `tty_mode_ioctl`).
    pub fn terminal_settings(&self) -> rustix::termios::Termios {
        use std::os::fd::BorrowedFd;
        let master = self.master.as_raw_fd().unwrap();
        // SAFETY: the master stays open for as long as `self` lives.
        rustix::termios::tcgetattr(unsafe { BorrowedFd::borrow_raw(master) }).unwrap()
    }

    pub fn contents(&self) -> String {
        self.screen.catch_up();
        self.screen.contents()
    }

    /// The screen and its state as it is now.
    pub fn state(&self) -> String {
        self.screen.catch_up();
        self.screen.state()
    }

    /// Waits up to `DEADLINE` for the wrapper to exit, taking in its output
    /// (and answering it) meanwhile as a real terminal does: a program can
    /// wait for a reply before it reads the keys that make it exit (fish
    /// 4.9.3 asks at each prompt and holds keys back until the reply,
    /// `reader.rs` and `input/decode.rs` `enqueue_event`). Then takes in
    /// the rest of its output (`Screen::read_to_end`).
    pub fn wait_for_exit(&mut self) -> portable_pty::ExitStatus {
        let (child, screen) = (&mut self.child, &self.screen);
        let status = wait_for_exit(
            "the wrapper to exit",
            || {
                screen.catch_up();
                child.try_wait().unwrap()
            },
            || screen.contents(),
        );
        screen.read_to_end();
        status
    }

    pub fn wait_for_screen(&self, what: &str, holds: impl Fn(&Screen) -> bool) {
        wait_for(
            what,
            || {
                self.screen.catch_up();
                holds(&self.screen)
            },
            || self.contents(),
        );
    }
}

/// Waits up to `DEADLINE` for a process to exit; how it exited. `try_wait`
/// is its `try_wait`, giving the exit status once there is one; `shown` is
/// what a timeout shows (`wait_for`).
pub fn wait_for_exit<S>(
    what: &str,
    mut try_wait: impl FnMut() -> Option<S>,
    shown: impl Fn() -> String,
) -> S {
    let mut status = None;
    wait_for(
        what,
        || {
            status = try_wait();
            status.is_some()
        },
        shown,
    );
    status.expect("wait_for returns once the process has exited")
}

/// `wait_for_exit` for a process in a test pty.
pub fn wait_for_child(child: &mut dyn Child, what: &str) -> portable_pty::ExitStatus {
    wait_for_exit(what, || child.try_wait().unwrap(), String::new)
}

/// Stands in for `sshure agent` towards a wrapper: listens at the agent's
/// socket in a runtime directory, answers each wrapper's registration with
/// a made-up terminal socket, and sends the first wrapper requests as the
/// agent does. Wrappers inside it register too, and are sent nothing.
pub struct StandInAgent {
    registered: Receiver<UnixStream>,
    channel: std::sync::OnceLock<UnixStream>,
    /// The terminal socket the wrapper is told about: its file is there, as
    /// the agent's is, but nothing listens on it.
    pub terminal_socket: PathBuf,
}

impl StandInAgent {
    pub fn listen(runtime_dir: &Path) -> Self {
        let socket_dir = SocketDir::in_runtime_dir(runtime_dir);
        socket_dir.create().unwrap();
        let listener = UnixListener::bind(socket_dir.agent()).unwrap();
        // A made-up agent pid and number.
        let terminal_socket = socket_dir.terminal(0, 0);
        drop(UnixListener::bind(&terminal_socket).unwrap());
        let reply = terminal_protocol::terminal_registered(&terminal_socket);
        let (sender, registered) = mpsc::channel();
        thread::spawn(move || {
            let request = terminal_protocol::terminal_registration();
            // Each channel stays open in the queue until the test ends.
            for channel in listener.incoming() {
                let mut channel = channel.unwrap();
                assert_eq!(
                    agent_protocol::read(&mut channel).unwrap(),
                    Some(request.clone())
                );
                agent_protocol::write(&mut channel, &reply).unwrap();
                if sender.send(channel).is_err() {
                    return;
                }
            }
        });
        Self {
            registered,
            channel: std::sync::OnceLock::new(),
            terminal_socket,
        }
    }

    /// The wrapper's channel, once it has registered.
    fn channel(&self) -> &UnixStream {
        self.channel.get_or_init(|| {
            self.registered
                .recv_timeout(DEADLINE)
                .expect("the wrapper registers")
        })
    }

    /// A new request's stream, sent to the wrapper; the test writes the
    /// request on it and reads the reply.
    pub fn open_request(&self) -> UnixStream {
        let (ours, theirs) = UnixStream::pair().unwrap();
        terminal_protocol::send_request_stream(self.channel(), &theirs).unwrap();
        ours.set_read_timeout(Some(DEADLINE)).unwrap();
        ours
    }

    /// Whether a wrapper has registered by now. A wrapper registers before
    /// it starts its program, so after the program has run this is final.
    pub fn has_registrations(&self) -> bool {
        // A registration taken here is kept as the wrapper's channel.
        if let Ok(channel) = self.registered.try_recv() {
            let _ = self.channel.set(channel);
        }
        self.channel.get().is_some()
    }

    /// Whether the wrapper has closed its channel.
    pub fn channel_closed(&self) -> bool {
        let mut channel = self.channel();
        channel.set_read_timeout(Some(DEADLINE)).unwrap();
        channel.read(&mut [0]).unwrap() == 0
    }
}

/// Sends one agent message and reads the reply.
pub fn agent_exchange(stream: &mut UnixStream, message: &[u8]) -> Vec<u8> {
    agent_protocol::exchange(stream, message).unwrap()
}
