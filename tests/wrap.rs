//! `sshure wrap` run under a test pty, its output read back through a
//! libghostty-vt terminal.

use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;

mod common;
use common::{Screen, StandInAgent, Wrapped, demo_request, runtime_dir, wait_for};
use sshure::terminal_protocol::Verdict;
use sshure::wrapped_terminal::WRAPPER_PID_VARIABLE;

/// A wrapper under test, and the stand-in agent it registered with.
struct WrapTest {
    wrapped: Wrapped,
    agent: StandInAgent,
}

impl Deref for WrapTest {
    type Target = Wrapped;
    fn deref(&self) -> &Wrapped {
        &self.wrapped
    }
}

impl DerefMut for WrapTest {
    fn deref_mut(&mut self) -> &mut Wrapped {
        &mut self.wrapped
    }
}

/// Runs `sshure wrap -- <command>` in `dir`, with its runtime directory
/// inside `dir`, and a stand-in agent there.
fn start(dir: &Path, command: &[&str]) -> WrapTest {
    let runtime_dir = runtime_dir(dir);
    let agent = StandInAgent::listen(&runtime_dir);
    let wrapped = Wrapped::start(dir, &runtime_dir, command, &[("LESSHISTFILE", "-".into())]);
    WrapTest { wrapped, agent }
}

fn connect(wrapped: &WrapTest) -> UnixStream {
    wrapped.agent.open_request()
}

/// Sends `body` as a whole request; the handle gives the reply.
fn request(wrapped: &WrapTest, body: String) -> thread::JoinHandle<String> {
    let mut stream = connect(wrapped);
    thread::spawn(move || {
        stream.write_all(body.as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        read_reply(&mut stream)
    })
}

fn read_reply(stream: &mut UnixStream) -> String {
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn prompt_over_a_full_screen_program_takes_the_answer_and_restores_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let before = wrapped.state();

    for (key, expected) in [
        (b"y", Verdict::Allow.encode()),
        (
            b"n",
            Verdict::Refuse("refused at the prompt".into()).encode(),
        ),
    ] {
        let reply = request(&wrapped, demo_request("demo-key"));
        wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
        let shown = wrapped.contents();
        assert!(shown.contains("demo-key  ED25519"), "{shown}");
        assert!(shown.contains("git push origin main"), "{shown}");
        assert!(
            shown.contains("└─ ssh git@example.org \"git-receive-pack 'demo/project.git'\""),
            "{shown}"
        );

        // The answer goes to the prompt only: `y` or `n` reaching less would
        // change its screen.
        wrapped.type_keys(key);
        assert_eq!(reply.join().unwrap(), expected);
        wrapped.wait_for_screen("the screen to be restored", |s| s.state() == before);
    }

    // Keys reach less again.
    wrapped.type_keys(b"y");
    wrapped.wait_for_screen("less to scroll back", |s| {
        s.contents().starts_with("line 12\n")
    });
    wrapped.type_keys(b"q");
    let status = wrapped.wait_for_exit();
    assert!(status.success(), "{status:?}");
    assert!(
        wrapped.agent.channel_closed(),
        "the channel closes on exit, which ends the terminal's socket"
    );
}

/// Starts `sshure wrap -- <program>` from a shell that first prints
/// `before`, with a stand-in agent.
fn start_after_text(dir: &Path, before: &str, program: &str) -> WrapTest {
    let runtime_dir = runtime_dir(dir);
    let agent = StandInAgent::listen(&runtime_dir);
    let script = format!(
        "printf '{before}'; exec {} wrap -- sh -c '{program}'",
        env!("CARGO_BIN_EXE_sshure")
    );
    let wrapped = Wrapped::start_plain(dir, &runtime_dir, &["sh", "-c", &script], &[]);
    WrapTest { wrapped, agent }
}

/// Asks with `demo_request`, answers `y`, and waits for the prompt to go.
fn ask_and_allow(wrapped: &WrapTest) {
    let reply = request(wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    wrapped.type_keys(b"y");
    assert_eq!(reply.join().unwrap(), Verdict::Allow.encode());
    wrapped.wait_for_screen("the prompt to go", |s| !s.prompt_is_up());
}

#[test]
fn text_on_screen_before_the_wrapper_starts_stays_through_a_prompt() {
    // The test terminal's contents include its scrollback, which stays
    // empty: the earlier lines stay where they are, and the program goes
    // on below them.
    for (earlier, contents) in [
        (
            "before 1\\nbefore 2\\nbefore 3\\n",
            "before 1\nbefore 2\nbefore 3\nprogram",
        ),
        ("", "program"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut wrapped = start_after_text(dir.path(), earlier, "printf program; read line");
        wrapped.wait_for_screen("the program's output", |s| s.contents().contains("program"));
        assert_eq!(wrapped.contents(), contents);
        let before = wrapped.state();

        ask_and_allow(&wrapped);
        wrapped.wait_for_screen("the screen to be restored", |s| s.state() == before);

        wrapped.type_keys(b"\r");
        assert!(wrapped.wait_for_exit().success());
    }
}

#[test]
fn the_program_gets_the_terminals_socket_and_not_the_inherited_one() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let agent = StandInAgent::listen(&runtime_dir);
    // An SSH_AUTH_SOCK inherited from a terminal that is gone, as a tmux
    // server started from one passes on: the wrapper registers through the
    // agent's own socket, not this one.
    let gone = dir.path().join("gone.sock");
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &[
            "sh",
            "-c",
            // `sshure session-socket` (nushell's startup sets
            // SSH_AUTH_SOCK to it; the other shells' `shell-init` follows
            // the same rule) keeps the terminal's socket and points any
            // other socket at the agent's own.
            &format!(
                "export SSH_AUTH_SOCK=\"$({sshure} session-socket)\"; echo \"socket=$SSH_AUTH_SOCK\"; [ \"${wrapper}\" = \"$PPID\" ] && echo started-by-wrapper; \
                 SSH_AUTH_SOCK=/elsewhere; export SSH_AUTH_SOCK=\"$({sshure} session-socket)\"; echo \"other=$SSH_AUTH_SOCK\"",
                sshure = env!("CARGO_BIN_EXE_sshure"),
                wrapper = WRAPPER_PID_VARIABLE,
            ),
        ],
        &[("SSH_AUTH_SOCK", gone.into())],
    );
    wrapped.wait_for_exit();
    let shown = wrapped.contents();
    assert!(
        shown.contains(&format!("socket={}", agent.terminal_socket.display()))
            && shown.contains("started-by-wrapper")
            && shown.contains(&format!(
                "other={}",
                sshure::socket_dir::SocketDir::in_runtime_dir(&runtime_dir)
                    .agent()
                    .display()
            )),
        "{shown}"
    );
}

#[test]
fn in_an_ssh_session_the_program_keeps_the_forwarded_agent() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let agent = StandInAgent::listen(&runtime_dir);
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &["sh", "-c", "echo \"socket=$SSH_AUTH_SOCK.\""],
        &[
            ("SSH_CONNECTION", "10.0.0.1 50000 10.0.0.2 22".into()),
            ("SSH_AUTH_SOCK", "/made-up/forwarded.sock".into()),
        ],
    );
    assert!(wrapped.wait_for_exit().success());
    // The program gets the forwarded agent, and the wrapper says nothing.
    assert_eq!(
        wrapped.contents().trim_end(),
        "socket=/made-up/forwarded.sock."
    );
    assert!(!agent.has_registrations());
}

#[test]
fn a_program_that_cannot_be_started_is_reported_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = start(dir.path(), &["made-up-program-that-does-not-exist"]);
    let status = wrapped.wait_for_exit();
    let shown = wrapped.contents();
    assert_eq!(status.exit_code(), 127, "{shown}");
    assert_eq!(shown.matches("sshure:").count(), 1, "{shown}");
    assert!(shown.contains("starting the program"), "{shown}");
}

#[test]
fn without_an_agent_the_program_runs_with_the_agents_own_socket_and_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &["sh", "-c", "echo \"socket=$SSH_AUTH_SOCK\""],
        &[],
    );
    assert!(wrapped.wait_for_exit().success());
    let shown = wrapped.contents();
    let agent_socket = sshure::socket_dir::SocketDir::in_runtime_dir(&runtime_dir).agent();
    assert!(
        shown.contains("sshure: no prompts in this terminal")
            && shown.contains(&format!("socket={}", agent_socket.display())),
        "{shown}"
    );
}

#[test]
fn a_wrapper_whose_program_exits_at_once_waits_for_the_terminals_replies() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let _agent = StandInAgent::listen(&runtime_dir);
    // The wrapped program exits at once; then the shell that started the
    // wrapper reads a line, as a parent shell reads the next command.
    let script = format!(
        "{} wrap -- touch program-ran; touch wrapper-ended; \
         IFS= read -r line; echo \"next:${{#line}}\"",
        env!("CARGO_BIN_EXE_sshure")
    );
    let mut wrapped = Wrapped::start_plain(dir.path(), &runtime_dir, &["sh", "-c", &script], &[]);
    // The test terminal answers only when its output is taken in, so until
    // then it is a terminal whose replies are slow.
    let (program_ran, wrapper_ended) = (
        dir.path().join("program-ran"),
        dir.path().join("wrapper-ended"),
    );
    wait_for("the program to run", || program_ran.exists(), String::new);
    assert!(!wrapper_ended.exists(), "ended before the replies came");
    wrapped.wait_for_screen("the wrapper to end", |_| wrapper_ended.exists());
    wrapped.type_keys(b"typed\r");
    wrapped.wait_for_screen("the shell's line", |s| s.contents().contains("next:"));
    // The length of the line read: replies left in it would print as
    // escape sequences, which the screen would not show.
    assert!(
        wrapped.contents().contains("next:5"),
        "{}",
        wrapped.contents()
    );
    wrapped.wait_for_exit();
}

#[test]
fn a_request_open_when_the_program_exits_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("program.pid");
    let mut wrapped = start(
        dir.path(),
        &["sh", "-c", "echo $$ > program.pid; echo started; read line"],
    );
    wrapped.wait_for_screen("the program to start", |s| s.contents().contains("started"));
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);

    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let killed = std::process::Command::new("kill")
        .arg(pid.trim())
        .status()
        .unwrap();
    assert!(killed.success());

    assert_eq!(
        reply.join().unwrap(),
        Verdict::Refuse("the wrapped program exited".into()).encode()
    );
    wrapped.wait_for_exit();
}

#[test]
fn a_request_whose_thread_cannot_start_is_refused_and_the_next_is_asked() {
    use rustix::process::{Pid, Resource, Rlimit, prlimit};
    // Root is not held to RLIMIT_NPROC (setrlimit(2), man-pages 6.20).
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped: run as root, the process limit does not hold");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let wrapped = less_scrolled(dir.path());
    let pid = Pid::from_raw(wrapped.child.process_id().unwrap().try_into().unwrap()).unwrap();
    // A limit of one process for the user, who has more already (this
    // test and the wrapper), so the wrapper cannot start a thread
    // (setrlimit(2), man-pages 6.20, RLIMIT_NPROC: threads count).
    let hard = rustix::process::getrlimit(Resource::Nproc).maximum;
    let one = Rlimit {
        current: Some(1),
        maximum: hard,
    };
    let before = prlimit(Some(pid), Resource::Nproc, one).unwrap();
    let refused = request(&wrapped, demo_request("demo-key")).join().unwrap();
    prlimit(Some(pid), Resource::Nproc, before).unwrap();
    assert!(
        matches!(Verdict::decode(&refused), Ok(Verdict::Refuse(reason))
            if reason.starts_with("starting a thread for the request: ")),
        "{refused}"
    );
    // The wrapper goes on, and asks about the next request.
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    wrapped.type_keys(b"y");
    assert_eq!(reply.join().unwrap(), Verdict::Allow.encode());
}

/// Runs `less` on a numbered file, scrolled so that a `y` reaching it (one
/// line back) would change the screen.
fn less_scrolled(dir: &Path) -> WrapTest {
    let lines: Vec<String> = (1..=200).map(|n| format!("line {n}\n")).collect();
    let lines = lines.concat();
    std::fs::write(dir.join("numbers.txt"), lines).unwrap();
    let wrapped = start(dir, &["less", "numbers.txt"]);
    wrapped.wait_for_screen("less to show the file", |s| {
        s.alternate_screen() && s.contents().starts_with("line 1\n")
    });
    wrapped.type_keys(b"d");
    wrapped.wait_for_screen("less to scroll", |s| s.contents().starts_with("line 13\n"));
    wrapped
}

#[test]
fn a_resize_with_a_prompt_up_lays_it_out_again_and_reaches_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    let frame_column = |s: &Screen| {
        s.contents()
            .lines()
            .find_map(|line| line.chars().position(|c| c == '╭'))
    };
    let before = frame_column(&wrapped.screen).expect("the prompt has a frame");

    wrapped.resize(30, 100);
    // The prompt is laid out again, centred on the wider screen.
    wrapped.wait_for_screen("the prompt at the new size", |s| {
        s.prompt_is_up() && frame_column(s) == Some(before + 10)
    });
    wrapped.type_keys(b"y");
    assert_eq!(reply.join().unwrap(), Verdict::Allow.encode());
    // less has the new size too: it fills 29 rows, from line 13.
    wrapped.wait_for_screen("less to fill the taller screen", |s| {
        !s.prompt_is_up() && s.contents().contains("line 41\n")
    });
    wrapped.type_keys(b"q");
    assert!(wrapped.wait_for_exit().success());
}

#[test]
fn a_withdrawn_request_takes_its_prompt_down() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let before = wrapped.state();

    let mut stream = connect(&wrapped);
    stream
        .write_all(demo_request("demo-key").as_bytes())
        .unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    drop(stream);
    wrapped.wait_for_screen("the screen to be restored", |s| s.state() == before);

    // The prompt is gone, not just hidden: keys reach less again.
    wrapped.type_keys(b"y");
    wrapped.wait_for_screen("less to scroll back", |s| {
        s.contents().starts_with("line 12\n")
    });
    wrapped.type_keys(b"q");
    wrapped.wait_for_exit();
}

#[test]
fn an_agent_that_never_finishes_a_request_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let mut stream = connect(&wrapped);
    stream.write_all(b"{\"action\":").unwrap();
    assert_eq!(
        read_reply(&mut stream),
        Verdict::Refuse("the request was not finished within 2 s".into()).encode()
    );
    wrapped.screen.catch_up();
    assert!(!wrapped.screen.prompt_is_up());
    wrapped.type_keys(b"q");
    wrapped.wait_for_exit();
}

#[test]
fn a_request_that_is_not_valid_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let reply = request(&wrapped, "Use key demo-key?".to_owned());
    let reply = reply.join().unwrap();
    assert!(
        matches!(Verdict::decode(&reply), Ok(Verdict::Refuse(reason))
            if reason.starts_with("the request is not valid: ")),
        "{reply}"
    );
    wrapped.screen.catch_up();
    assert!(!wrapped.screen.prompt_is_up());
    wrapped.type_keys(b"q");
    wrapped.wait_for_exit();
}

#[test]
fn a_paste_never_answers_a_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    // A paste holding `y`, its end marker in a later write. The wrapper
    // may read the writes together, and a read of more than one key never
    // answers, so this checks the whole wrapper refuses a paste, not the
    // paste tracking across reads: the `src/wrap/keys.rs` tests do that
    // (turning the tracking off fails them, not this test).
    wrapped.type_keys(b"\x1b[200~y");
    wrapped.type_keys(b"\x1b[201~");
    // Had the paste answered, the reply would be `allow`. The test pty may
    // join the end marker and the `n` into one read, which does not answer,
    // so `n` is typed until the reply comes.
    wait_for(
        "the prompt to take a typed n",
        || {
            wrapped.type_keys(b"n");
            reply.is_finished()
        },
        || "no reply yet".to_owned(),
    );
    assert_eq!(
        reply.join().unwrap(),
        Verdict::Refuse("refused at the prompt".into()).encode()
    );
    wrapped.type_keys(b"q");
    wrapped.wait_for_exit();
}

#[test]
fn a_background_job_left_running_does_not_keep_the_wrapper_open() {
    let dir = tempfile::tempdir().unwrap();
    // With job control on, the job is in its own process group, so the
    // shell's exit does not hang it up, and it keeps the pty open.
    let mut wrapped = start(
        dir.path(),
        &[
            "sh",
            "-c",
            "set -m; sleep 60 & echo $! > job.pid; echo last words",
        ],
    );
    wrapped.wait_for_exit();
    let job = std::fs::read_to_string(dir.path().join("job.pid")).unwrap();
    std::process::Command::new("kill")
        .arg(job.trim())
        .status()
        .unwrap();
    // Everything the program wrote before exiting was passed on.
    wrapped.wait_for_screen("the program's last output", |s| {
        s.contents().contains("last words")
    });
}

#[test]
fn a_program_that_closes_its_terminal_is_still_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    // Closes every descriptor on the pty, then runs until `done` exists.
    let mut wrapped = start(
        dir.path(),
        &[
            "sh",
            "-c",
            "echo started; exec </dev/null >/dev/null 2>&1; \
             while [ ! -e done ]; do sleep 0.1; done",
        ],
    );
    wrapped.wait_for_screen("the program to start", |s| s.contents().contains("started"));
    // The pty is closed, but the program runs: prompts still work.
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    wrapped.type_keys(b"y");
    assert_eq!(reply.join().unwrap(), Verdict::Allow.encode());
    assert!(wrapped.child.try_wait().unwrap().is_none());

    std::fs::write(dir.path().join("done"), "").unwrap();
    wrapped.wait_for_exit();
}

#[test]
fn a_wrapper_that_cannot_wrap_its_terminal_warns_and_runs_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    // A wrapper inside the wrapper, its standard output sent to a file:
    // the program runs unwrapped, with the agent's own socket, and named
    // as the wrapper, whose place it took, so `sshure shell-init` does
    // not try again.
    let script = format!(
        "{sshure} wrap -- sh -c 'echo \"sock=$SSH_AUTH_SOCK same=$([ \"${wrapper}\" = \"$$\" ] && echo yes)\"; exit 3' > out.txt; echo \"inner exit $?\"; cat out.txt",
        sshure = env!("CARGO_BIN_EXE_sshure"),
        wrapper = WRAPPER_PID_VARIABLE,
    );
    let wrapped = Wrapped::start(dir.path(), &runtime_dir, &["sh", "-c", &script], &[]);
    wrapped.wait_for_screen("the inner program's line to be shown", |screen| {
        screen.contents().replace('\n', "").contains("same=")
    });
    // Rows joined: the long lines wrap.
    let contents = wrapped.contents().replace('\n', "");
    let agent_socket = sshure::socket_dir::SocketDir::in_runtime_dir(&runtime_dir).agent();
    assert!(
        contents.contains("needs a terminal on its standard input and output")
            && contents.contains("without prompts")
            && contents.contains("inner exit 3")
            && contents.contains(&format!("sock={}", agent_socket.display()))
            && contents.contains("same=yes"),
        "{contents}"
    );
}

#[test]
fn a_wrapper_stopped_by_a_signal_hands_back_the_main_screen() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrapped = less_scrolled(dir.path());
    assert!(wrapped.screen.alternate_screen());
    let reply = request(&wrapped, demo_request("demo-key"));
    wrapped.wait_for_screen("the prompt", Screen::prompt_is_up);
    let pid = wrapped.child.process_id().unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    wrapped.wait_for_exit();
    wrapped.wait_for_screen("the main screen", |screen| !screen.alternate_screen());
    assert_eq!(
        reply.join().unwrap(),
        Verdict::Refuse("the wrapper was stopped (SIGTERM)".into()).encode()
    );
    assert!(
        !wrapped.state().contains("\x1b[?1000h"),
        "mouse reports left on"
    );
}

#[test]
fn the_program_gets_the_terminals_settings() {
    let dir = tempfile::tempdir().unwrap();
    // Settings that differ from a new pty's: UTF-8 erase on, flow control
    // off. The inner wrapper's program reports its own.
    let script = format!(
        "stty iutf8 -ixon; {} wrap -- stty -a; echo done",
        env!("CARGO_BIN_EXE_sshure")
    );
    let wrapped = start(dir.path(), &["sh", "-c", &script]);
    wrapped.wait_for_screen("stty to report", |screen| {
        screen.contents().contains("done")
    });
    let contents = wrapped.contents();
    let words: Vec<&str> = contents.split_whitespace().collect();
    assert!(
        words.contains(&"iutf8") && words.contains(&"-ixon"),
        "{contents}"
    );
}

#[test]
fn a_wrapper_that_ends_types_nothing_into_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let outcome = dir.path().join("outcome");
    // The program outlives the hangup and records what its read got: a
    // line, or the end of the terminal.
    let script = format!(
        "trap '' HUP; echo ready; if read line; then echo \"line:$line\" > {0}; \
         else echo end > {0}; fi",
        outcome.display()
    );
    let mut wrapped = start(dir.path(), &["sh", "-c", &script]);
    wrapped.wait_for_screen("the program", |screen| screen.contents().contains("ready"));
    let pid = wrapped.child.process_id().unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    wrapped.wait_for_exit();
    wait_for(
        "the program to record its read",
        || outcome.exists(),
        || wrapped.contents(),
    );
    wait_for(
        "the record to be written",
        || std::fs::read_to_string(&outcome).is_ok_and(|s| s.ends_with('\n')),
        || wrapped.contents(),
    );
    assert_eq!(std::fs::read_to_string(&outcome).unwrap(), "end\n");
}

#[test]
fn keys_typed_while_the_wrapper_registers_neither_echo_nor_signal() {
    use rustix::termios::{LocalModes, OutputModes};
    use sshure::{agent_protocol, socket_dir::SocketDir, terminal_protocol};
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let socket_dir = SocketDir::in_runtime_dir(&runtime_dir);
    socket_dir.create().unwrap();
    // An agent that answers the registration only when the test says.
    let listener = std::os::unix::net::UnixListener::bind(socket_dir.agent()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &["sh", "-c", "echo started; read line"],
        &[],
    );
    let mut channel = None;
    wait_for(
        "the wrapper to register",
        || {
            channel = listener.accept().ok().map(|(stream, _)| stream);
            channel.is_some()
        },
        || wrapped.contents(),
    );
    let mut channel = channel.unwrap();
    channel.set_nonblocking(false).unwrap();
    channel.set_read_timeout(Some(common::DEADLINE)).unwrap();
    assert_eq!(
        agent_protocol::read(&mut channel).unwrap(),
        Some(terminal_protocol::terminal_registration())
    );
    // The wrapper waits for the answer: a Ctrl-C typed now must not stop
    // it, nor a key be echoed, while a notice still ends its lines.
    let settings = wrapped.terminal_settings();
    assert!(
        !settings
            .local_modes
            .intersects(LocalModes::ISIG | LocalModes::ICANON | LocalModes::ECHO)
            && settings.output_modes.contains(OutputModes::OPOST),
        "{settings:?}"
    );
    agent_protocol::write(
        &mut channel,
        &terminal_protocol::terminal_registered(&socket_dir.terminal(0, 0)),
    )
    .unwrap();
    // Then the program's output passes as it is.
    wait_for(
        "raw output",
        || {
            !wrapped
                .terminal_settings()
                .output_modes
                .contains(OutputModes::OPOST)
        },
        || wrapped.contents(),
    );
    wrapped.wait_for_screen("the program to start", |s| s.contents().contains("started"));
    wrapped.type_keys(b"\r");
    assert!(wrapped.wait_for_exit().success());
}

/// A program the wrapper runs without prompts inside a wrapped terminal
/// keeps that terminal's socket, which asks there about the programs its
/// wrapper started, rather than being sent to the askpass window.
#[test]
fn a_program_run_without_prompts_keeps_the_wrapped_terminals_socket() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let socket_dir = sshure::socket_dir::SocketDir::in_runtime_dir(&runtime_dir);
    socket_dir.create().unwrap();
    let terminal_socket = socket_dir.terminal(4242, 0);
    let _terminal = std::os::unix::net::UnixListener::bind(&terminal_socket).unwrap();
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &["sh", "-c", "echo \"sock=$SSH_AUTH_SOCK.\""],
        &[
            ("TERM", "dumb".into()),
            ("SSH_AUTH_SOCK", terminal_socket.clone().into()),
        ],
    );
    assert!(wrapped.wait_for_exit().success());
    let contents = wrapped.contents().replace('\n', "");
    assert!(
        contents.contains(&format!("sock={}.", terminal_socket.display()))
            && contents.contains("keep going to"),
        "{contents}"
    );
}
