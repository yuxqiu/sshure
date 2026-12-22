//! A check against a real full-screen program, run by hand:
//!
//! ```text
//! SSHURE_CHECK_COMMAND='claude' nix develop -c \
//!     cargo test --test full_screen_program -- --ignored --nocapture
//! ```
//!
//! It runs `sshure wrap -- $SSHURE_CHECK_COMMAND` at 120x40 in this
//! directory, with the caller's environment, and checks: a prompt drawn over
//! the program holds back its output, `y` answers and leaves the screen as it
//! was, a resize with the prompt up redraws it, `n` answers and the program
//! redraws itself with no prompt left, and the agent's channel closes on exit. It
//! prints each screen for a person to look at too.

use std::io::{Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};

mod common;
use common::{Screen, StandInAgent, demo_request};
use sshure::terminal_protocol::Verdict;

/// How long the program may take to start, redraw or answer: a bound for a
/// slow start (Claude Code takes a few seconds), not a delay.
const DEADLINE: Duration = Duration::from_secs(60);
/// A program has finished drawing when it has written nothing for this long.
/// No terminal signal says a program is done drawing; a program that animates
/// while idle never settles and the check times out, naming the step.
const QUIET: Duration = Duration::from_secs(1);
/// How long to watch for output leaking past a prompt.
const HELD_FOR: Duration = Duration::from_secs(2);

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn wait_for(what: &str, screen: &Screen, mut holds: impl FnMut(&Screen) -> bool) {
    common::wait_within(
        DEADLINE,
        what,
        || {
            screen.catch_up();
            holds(screen)
        },
        || screen.contents(),
    );
}

fn settle(what: &str, screen: &Screen) {
    let mut last = (screen.bytes_read(), Instant::now());
    wait_for(what, screen, |s| {
        if s.bytes_read() != last.0 {
            last = (s.bytes_read(), Instant::now());
        }
        last.1.elapsed() >= QUIET
    });
}

#[test]
#[ignore = "runs a real program named by SSHURE_CHECK_COMMAND; see the module docs"]
fn a_prompt_over_a_full_screen_program() {
    let command = std::env::var("SSHURE_CHECK_COMMAND")
        .expect("set SSHURE_CHECK_COMMAND to the program to wrap");
    let command = shell_words::split(&command).expect("SSHURE_CHECK_COMMAND parses as words");
    let runtime_dir = tempfile::tempdir().unwrap();
    // The wrapper uses a runtime directory only this user can use.
    std::fs::set_permissions(
        runtime_dir.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let agent = StandInAgent::listen(runtime_dir.path());
    let pty = native_pty_system().openpty(pty_size(40, 120)).unwrap();
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_sshure"));
    cmd.args(["wrap", "--"]);
    cmd.args(&command);
    cmd.cwd(env!("CARGO_MANIFEST_DIR"));
    cmd.env("TERM", "xterm-256color");
    cmd.env("XDG_RUNTIME_DIR", runtime_dir.path());
    // Run from an SSH session, the wrapper would keep the session's agent
    // and not register with the stand-in agent.
    cmd.env_remove("SSH_CONNECTION");
    let mut child = pty.slave.spawn_command(cmd).unwrap();
    drop(pty.slave);
    let screen = Screen::reading(
        pty.master.try_clone_reader().unwrap(),
        pty.master.take_writer().unwrap(),
        40,
        120,
    );
    let type_key = |key: &[u8]| screen.type_keys(key);
    let ask = || {
        let mut stream = agent.open_request();
        stream
            .write_all(demo_request("demo@laptop").as_bytes())
            .unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        thread::spawn(move || {
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            reply
        })
    };

    settle("the program to start", &screen);
    let before = screen.state();
    println!(
        "== the program, idle (alternate screen: {}):\n{}",
        screen.alternate_screen(),
        screen.contents()
    );

    // A prompt over the idle program; `y` answers; the screen comes back.
    let reply = ask();
    wait_for("the prompt", &screen, Screen::prompt_is_up);
    settle("the prompt to be drawn", &screen);
    let held_from = screen.bytes_read();
    thread::sleep(HELD_FOR);
    screen.catch_up();
    assert_eq!(
        screen.bytes_read() - held_from,
        0,
        "output reached the terminal with the prompt up"
    );
    println!("== the prompt:\n{}", screen.contents());
    type_key(b"y");
    assert_eq!(reply.join().unwrap(), Verdict::Allow.encode());
    settle("the repaint", &screen);
    assert!(
        screen.state() == before,
        "after y the screen differs from before; now:\n{}",
        screen.contents()
    );
    println!("== after y: the screen is as it was");

    // A resize with the prompt up redraws it; `n` answers; the program
    // redraws itself for the new size.
    let reply = ask();
    wait_for("the prompt", &screen, Screen::prompt_is_up);
    pty.master.resize(pty_size(30, 90)).unwrap();
    screen.resize(30, 90);
    settle("the prompt at the new size", &screen);
    assert!(screen.prompt_is_up(), "{}", screen.contents());
    println!("== the prompt at 90x30:\n{}", screen.contents());
    type_key(b"n");
    assert_eq!(
        reply.join().unwrap(),
        Verdict::Refuse("refused at the prompt".into()).encode()
    );
    settle("the program to redraw", &screen);
    assert!(!screen.prompt_is_up(), "{}", screen.contents());
    println!("== after n at 90x30:\n{}", screen.contents());

    // SIGTERM to the wrapper hangs up the program with the pty.
    let pid = child.process_id().unwrap();
    let killed = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status()
        .unwrap();
    assert!(killed.success());
    common::wait_for_child(&mut *child, "the wrapper to exit");
    assert!(agent.channel_closed(), "the channel closes on exit");
    println!("== the wrapper exited and closed its channel");
}
