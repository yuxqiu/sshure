//! `sshure wrap` run under a test pty, its output read back through a
//! libghostty-vt terminal.

use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;

mod common;
use common::{Screen, StandInAgent, Wrapped, demo_request, wait_for};
use sshure::terminal_protocol::Verdict;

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

/// A runtime directory inside `dir`.
fn runtime_dir(dir: &Path) -> PathBuf {
    let runtime_dir = dir.join("runtime");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&runtime_dir)
        .unwrap();
    runtime_dir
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
            // `sshure session-socket`, which a shell's startup sets
            // SSH_AUTH_SOCK to, keeps the terminal's socket and points any
            // other socket at the agent's own.
            &format!(
                "export SSH_AUTH_SOCK=\"$({sshure} session-socket)\"; echo \"socket=$SSH_AUTH_SOCK\"; [ \"$SSHURE_WRAPPED_TTY\" = \"$(tty)\" ] && echo same-tty; \
                 SSH_AUTH_SOCK=/elsewhere; export SSH_AUTH_SOCK=\"$({sshure} session-socket)\"; echo \"other=$SSH_AUTH_SOCK\"",
                sshure = env!("CARGO_BIN_EXE_sshure")
            ),
        ],
        &[("SSH_AUTH_SOCK", gone.into())],
    );
    wrapped.wait_for_exit();
    let shown = wrapped.contents();
    assert!(
        shown.contains(&format!("socket={}", agent.terminal_socket.display()))
            && shown.contains("same-tty")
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
    // The notice is longer than the screen is wide.
    let shown = wrapped.contents().replace('\n', "");
    assert!(
        shown.contains("socket=/made-up/forwarded.sock.")
            && shown.contains("requests go to the forwarded agent at /made-up/forwarded.sock."),
        "{shown}"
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

/// A shell's startup file and its environment, for the hook tests: the
/// file prints `rc:<SSHURE_WRAPPED_TTY>.` and then sources the hook.
struct ShellSetup {
    /// Where the shell reads the startup file, relative to the home.
    startup_file: &'static str,
    /// The line that prints the marker, in the shell's language.
    marker: &'static str,
    /// Lines that set `SSHURE_WRAPPED_TTY` to this shell's terminal when
    /// `SSHURE_WRAPPER_PID` is `{pid}`, as a terminal inherits them from a
    /// wrapper that has since ended and whose pty number is reused.
    left_by_an_ended_wrapper: &'static str,
    hook: &'static str,
    /// Variables naming the home's configuration, for shells that need them.
    env: &'static [(&'static str, &'static str)],
}

const SH_LEFT_BY_AN_ENDED_WRAPPER: &str =
    "if [ \"${SSHURE_WRAPPER_PID-}\" = {pid} ]; then export SSHURE_WRAPPED_TTY=\"$(tty)\"; fi";
const BASH: ShellSetup = ShellSetup {
    startup_file: ".bashrc",
    marker: "echo \"rc:${SSHURE_WRAPPED_TTY-}.\"",
    left_by_an_ended_wrapper: SH_LEFT_BY_AN_ENDED_WRAPPER,
    hook: "sshure.sh",
    env: &[],
};
// An .zshrc of its own also keeps zsh from offering its first-run setup.
const ZSH: ShellSetup = ShellSetup {
    startup_file: ".zshrc",
    marker: "echo \"rc:${SSHURE_WRAPPED_TTY-}.\"",
    left_by_an_ended_wrapper: SH_LEFT_BY_AN_ENDED_WRAPPER,
    hook: "sshure.sh",
    env: &[("ZDOTDIR", "")],
};
const FISH: ShellSetup = ShellSetup {
    startup_file: ".config/fish/config.fish",
    marker: "echo \"rc:$SSHURE_WRAPPED_TTY.\"",
    left_by_an_ended_wrapper: "if test \"$SSHURE_WRAPPER_PID\" = {pid}\n    set -gx SSHURE_WRAPPED_TTY (tty)\nend",
    hook: "sshure.fish",
    env: &[("XDG_CONFIG_HOME", ".config")],
};

/// Starts `shell` in a plain test pty with a stand-in agent (returned), its startup
/// file sourcing the hook (with `@sshure@` replaced by this sshure).
fn start_with_hook(
    dir: &Path,
    setup: &ShellSetup,
    shell: &[&str],
    extra_env: &[(&str, std::ffi::OsString)],
    before_hook: &str,
) -> (Wrapped, StandInAgent) {
    let runtime_dir = runtime_dir(dir);
    let agent = StandInAgent::listen(&runtime_dir);
    let startup_file = dir.join(setup.startup_file);
    std::fs::create_dir_all(startup_file.parent().unwrap()).unwrap();
    let hook = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("shell")
            .join(setup.hook),
    )
    .unwrap()
    .replace("@sshure@", env!("CARGO_BIN_EXE_sshure"));
    std::fs::write(
        &startup_file,
        format!("{}\n{before_hook}\n{hook}", setup.marker),
    )
    .unwrap();
    let mut env = vec![("HOME", dir.as_os_str().to_owned())];
    for (name, relative) in setup.env {
        env.push((name, dir.join(relative).into()));
    }
    env.extend(extra_env.iter().cloned());
    (Wrapped::start_plain(dir, &runtime_dir, shell, &env), agent)
}

/// The hook starts an interactive shell again inside `sshure wrap`, with
/// its arguments, and there leaves it as it is: the startup file runs
/// once outside the wrapper and once inside. `extra_env` and
/// `before_hook` set up the terminal before the hook runs.
fn the_hook_wraps_once(
    setup: &ShellSetup,
    shell: &[&str],
    extra_env: &[(&str, std::ffi::OsString)],
    before_hook: &str,
) {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) = start_with_hook(dir.path(), setup, shell, extra_env, before_hook);
    wrapped.wait_for_screen("the startup file to run inside the wrapper", |s| {
        s.contents().contains("rc:/dev/pts/")
    });
    wrapped.type_keys(b"echo \"in:$SSHURE_WRAPPED_TTY:\"\r");
    wrapped.wait_for_screen("the wrapped shell to run a command", |s| {
        s.contents().contains("in:/dev/pts/")
    });
    let contents = wrapped.contents();
    let wrapped_tty = contents
        .split("rc:")
        .find_map(|rest| rest.strip_prefix("/dev/pts/"))
        .and_then(|rest| rest.split('.').next())
        .unwrap();
    assert!(
        contents.contains("rc:.") && contents.contains(&format!("in:/dev/pts/{wrapped_tty}:")),
        "{contents}"
    );
    assert_eq!(contents.matches("rc:").count(), 2, "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

#[test]
fn the_shell_hook_wraps_bash_once() {
    the_hook_wraps_once(&BASH, &["bash", "-i"], &[], "");
}

#[test]
fn the_shell_hook_wraps_a_zsh_login_shell_once() {
    the_hook_wraps_once(&ZSH, &["zsh", "-l"], &[], "");
}

#[test]
fn the_shell_hook_wraps_fish_once() {
    the_hook_wraps_once(&FISH, &["fish", "-i"], &[], "");
}

/// A terminal (a tmux pane, say) can inherit `SSHURE_WRAPPED_TTY` and
/// `SSHURE_WRAPPER_PID` from a wrapper that has ended, and be given that
/// wrapper's pty number again: the hook still wraps it.
#[test]
fn the_shell_hook_wraps_a_terminal_whose_wrapper_has_ended() {
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    let ended_pid = ended.id().to_string();
    for (setup, shell) in [(&BASH, ["bash", "-i"]), (&FISH, ["fish", "-i"])] {
        the_hook_wraps_once(
            setup,
            &shell,
            &[(sshure::wrap::WRAPPER_PID_VARIABLE, ended_pid.clone().into())],
            &setup.left_by_an_ended_wrapper.replace("{pid}", &ended_pid),
        );
    }
}

#[test]
fn the_shell_hook_on_a_terminal_sshure_cannot_wrap_runs_the_shell_once_more() {
    let dir = tempfile::tempdir().unwrap();
    // A relative XDG_RUNTIME_DIR, which the wrapper refuses to use.
    let (mut wrapped, _agent) = start_with_hook(
        dir.path(),
        &BASH,
        &["bash", "-i"],
        &[("XDG_RUNTIME_DIR", "relative".into())],
        "",
    );
    wrapped.wait_for_screen("the shell to run again unwrapped", |s| {
        s.contents().contains("without prompts") && s.contents().contains("rc:/dev/pts/")
    });
    wrapped.type_keys(b"echo \"sock=${SSH_AUTH_SOCK-unset}.\"\r");
    wrapped.wait_for_screen("the shell to answer", |s| {
        s.contents().contains("sock=unset.")
    });
    let contents = wrapped.contents();
    assert_eq!(contents.matches("rc:").count(), 2, "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

/// A shell whose program was replaced since it started (an upgrade) cannot
/// be started again from its path, so the hook leaves it running as it is.
#[test]
fn the_shell_hook_leaves_a_shell_whose_program_is_gone_alone() {
    for (setup, name) in [(&BASH, "bash"), (&FISH, "fish")] {
        let dir = tempfile::tempdir().unwrap();
        let installed = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
            .unwrap();
        let program = dir.path().join(format!("made-up-{name}"));
        std::fs::copy(installed, &program).unwrap();
        let (mut wrapped, _agent) = start_with_hook(
            dir.path(),
            setup,
            &[program.to_str().unwrap(), "-i"],
            &[],
            &format!("rm -f '{}'", program.display()),
        );
        wrapped.wait_for_screen("the startup file to run", |s| s.contents().contains("rc:."));
        wrapped.type_keys(b"echo al''ive\r");
        wrapped.wait_for_screen("the shell to run a command", |s| {
            s.contents().lines().any(|line| line.trim_end() == "alive")
        });
        let contents = wrapped.contents();
        assert_eq!(contents.matches("rc:").count(), 1, "{contents}");
        wrapped.type_keys(b"exit\r");
        wrapped.wait_for_exit();
    }
}

#[test]
fn the_shell_hook_leaves_a_shell_given_a_command_alone() {
    for (setup, shell) in [
        (
            &BASH,
            ["bash", "-ic", "echo \"ran:${SSHURE_WRAPPED_TTY-}.\""],
        ),
        (&FISH, ["fish", "-ic", "echo \"ran:$SSHURE_WRAPPED_TTY.\""]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut wrapped, _agent) = start_with_hook(dir.path(), setup, &shell, &[], "");
        let status = wrapped.wait_for_exit();
        let contents = wrapped.contents();
        assert!(
            status.success() && contents.contains("rc:.") && contents.contains("ran:."),
            "{status:?}\n{contents}"
        );
    }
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
    let mut wrapped = less_scrolled(dir.path());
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
    let lines: String = (1..=200).map(|n| format!("line {n}\n")).collect();
    std::fs::write(dir.join("numbers.txt"), lines).unwrap();
    let mut wrapped = start(dir, &["less", "numbers.txt"]);
    wrapped.wait_for_screen("less to show the file", |s| {
        s.alternate_screen() && s.contents().starts_with("line 1\n")
    });
    wrapped.type_keys(b"d");
    wrapped.wait_for_screen("less to scroll", |s| s.contents().starts_with("line 13\n"));
    wrapped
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
    // the program runs unwrapped, with the agent's own socket, and the
    // terminal named so the shell hook does not try again.
    let script = format!(
        "{} wrap -- sh -c 'echo \"sock=$SSH_AUTH_SOCK tty=$SSHURE_WRAPPED_TTY same=$([ \"$SSHURE_WRAPPED_TTY\" = \"$(tty)\" ] && echo yes)\"; exit 3' > out.txt; echo \"inner exit $?\"; cat out.txt",
        env!("CARGO_BIN_EXE_sshure")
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
