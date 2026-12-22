//! `sshure shell-init`: what a shell's startup file runs. It decides
//! whether the shell starts again inside `sshure wrap` (`wrap_command`),
//! which then only runs it, and otherwise sets `SSH_AUTH_SOCK`
//! (`session_socket`), so one command decides both, from one reading of
//! the environment.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::proc::{self, Ancestry, StartedBy};
use crate::session_socket::{
    NoAgent, SessionSocket, say_no_agent, say_to_a_person, session_socket_here,
};
use crate::shell_syntax::{Syntax, quoted};
use crate::wrapped_terminal::{
    NO_WRAP_VARIABLE, draws_prompts, running_wrapper_here, terminal_device_at,
};

/// The shell whose startup file runs `sshure shell-init`, by what it
/// reads: POSIX sh code (bash and zsh too), fish code, or, for nushell,
/// which cannot run code a command prints, a record its startup code acts
/// on (`nu_record`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Shell {
    #[value(alias = "bash", alias = "zsh")]
    Sh,
    Fish,
    Nu,
}

/// The shell whose startup file runs `sshure shell-init`, as `/proc` shows
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellProcess {
    /// Its terminal's device number (`wrapped_terminal::terminal_device`),
    /// when its standard input and output are the same terminal.
    pub terminal: Option<u64>,
    /// It and its parents, as `proc::ancestry` gives them.
    pub ancestry: Ancestry,
    /// Its `TERM`, as it passed it to `sshure shell-init`.
    pub term: Option<OsString>,
    /// Its name (`argv[0]`): a login program names a login shell with a
    /// leading `-` (`-zsh`).
    pub name: OsString,
    /// Its arguments, after its name.
    pub args: Vec<OsString>,
    /// Its program, when that is still an executable file at its path. A
    /// program replaced since the shell started (an upgrade) is linked as
    /// `<path> (deleted)`, which names no file.
    pub program: Option<PathBuf>,
}

/// What the startup file does.
#[derive(Debug, PartialEq)]
pub(crate) enum StartupLine {
    /// Start the shell (`shell`: its program, then its arguments) again
    /// inside `sshure wrap`, with sshure at `sshure`.
    Wrap {
        sshure: PathBuf,
        shell: Vec<OsString>,
    },
    /// Set `SSH_AUTH_SOCK`, or unset it when there is no agent (`None`).
    SetSocket(Option<PathBuf>),
}

/// What the session decides about wrapping its shells, before any shell
/// is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionWrapping {
    /// A person opted out (`NO_WRAP_VARIABLE`).
    OptedOut,
    /// Its requests go to a forwarded agent (`SessionSocket::Forwarded`):
    /// they never reach sshure, so no terminal of it asks.
    KeepsForwardedAgent,
    /// Its shells are wrapped where `wrap_command` says. `running_wrapper`
    /// is the process of the wrapper its environment names, while that
    /// still runs (`running_wrapper_here`).
    Allowed { running_wrapper: Option<u32> },
}

/// What `wrap_command` decides for a shell.
#[derive(Debug, PartialEq)]
pub(crate) enum WrapDecision {
    /// Leave the shell as it is.
    Leave,
    /// Start it again inside `sshure wrap`: its program, then its
    /// arguments.
    Restart(Vec<OsString>),
    /// Leave it, and say why: the wrapper `wrapper` runs and is not among
    /// the parents `/proc` shows, but some are left out, and it could be
    /// one of them.
    CannotTell { wrapper: u32 },
}

/// Whether to start `shell` again inside `sshure wrap`, and with what. It
/// is when:
/// - its session allows it (`SessionWrapping::Allowed`): no person opted
///   out and it does not keep a forwarded agent;
/// - its standard input and output are a terminal;
/// - the wrapper that still runs (`running_wrapper`) did not start it
///   (`proc::Ancestry::started_by`): one sshure wrapper runs in each line of
///   processes, so a program between it and the shell that gives the
///   shell a pty of its own (Lig, `script`) starts no wrapper again. That
///   holds for the program `sshure wrap` runs unwrapped too, which takes
///   its place. A tmux server leaves the process tree of the wrapper it
///   started in, so a pane's shell is wrapped. A shell that would be
///   wrapped but whose parents cannot all be read, so that the wrapper
///   could be among those left out, is `WrapDecision::CannotTell`;
/// - its arguments only make it interactive or a login shell (`-i`, `-l`,
///   `-il`, `--login`, `--interactive`): it starts again with the same
///   arguments, so one given a command or an rcfile (`bash -ic ...`,
///   `nix develop`) would run them twice, and is left as it is;
/// - its `TERM` names a terminal that can show a prompt
///   (`wrapped_terminal::draws_prompts`), as the wrapper requires;
/// - it is not a login shell on a text console (`on_text_console`): a
///   desktop is started from there, and inside the wrapper its programs
///   would ask on a console no longer shown;
/// - its program is still at its path, so the wrapper can start it.
///
/// A login shell starts again as one, so its login startup runs once,
/// inside the wrapper: one a login program named (`Login::ByName`) is
/// given `-l`, since its name is not kept.
pub(crate) fn wrap_command(shell: &ShellProcess, session: SessionWrapping) -> WrapDecision {
    let SessionWrapping::Allowed { running_wrapper } = session else {
        return WrapDecision::Leave;
    };
    let Some(command) = restart_command(shell) else {
        return WrapDecision::Leave;
    };
    let Some(wrapper) = running_wrapper else {
        return WrapDecision::Restart(command);
    };
    match shell.ancestry.started_by(wrapper) {
        StartedBy::Wrapper => WrapDecision::Leave,
        StartedBy::CannotTell => WrapDecision::CannotTell { wrapper },
        StartedBy::Other => WrapDecision::Restart(command),
    }
}

/// The command that starts `shell` again, with what `wrap_command` asks
/// of the shell itself, or `None` when it is not to be.
fn restart_command(shell: &ShellProcess) -> Option<Vec<OsString>> {
    let terminal = shell.terminal?;
    if !draws_prompts(shell.term.as_deref()) {
        return None;
    }
    let login = login(&shell.name, &shell.args)?;
    if login != Login::No && on_text_console(terminal) {
        return None;
    }
    let program = shell.program.as_ref()?;
    let as_login = (login == Login::ByName).then(|| OsString::from("-l"));
    Some(
        std::iter::once(program.clone().into_os_string())
            .chain(as_login)
            .chain(shell.args.iter().cloned())
            .collect(),
    )
}

/// What makes a shell a login shell, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Login {
    No,
    /// Its name begins with `-`, as login(1) and sshd name it (OpenSSH
    /// 10.6p2 `session.c`, `do_child`).
    ByName,
    /// An argument (`-l`, `-il`, `--login`).
    ByArgument,
}

/// How the shell named `name`, with `args`, is a login shell, or `None`
/// when an argument does more than make it interactive or a login shell
/// (anything but `-[il]+`, `--login` and `--interactive`).
fn login(name: &OsStr, args: &[OsString]) -> Option<Login> {
    let mut by_argument = false;
    for arg in args {
        match arg.as_bytes() {
            b"--login" => by_argument = true,
            b"--interactive" => {}
            [b'-', flags @ ..]
                if !flags.is_empty() && flags.iter().all(|f| matches!(f, b'i' | b'l')) =>
            {
                by_argument |= flags.contains(&b'l');
            }
            _ => return None,
        }
    }
    Some(if by_argument {
        Login::ByArgument
    } else if name.as_bytes().starts_with(b"-") {
        Login::ByName
    } else {
        Login::No
    })
}

/// Whether `terminal` (a device number, as `stat` gives `st_rdev`) is a
/// Linux virtual console, `/dev/tty1` to `/dev/tty63`: major 4, minors 1
/// to 63; serial ports share the major from minor 64 (Linux 6.18
/// `Documentation/admin-guide/devices.txt`).
fn on_text_console(terminal: u64) -> bool {
    rustix::fs::major(terminal) == 4 && (1..=63).contains(&rustix::fs::minor(terminal))
}

/// The command that runs `shell` (its program, then its arguments) inside
/// `sshure wrap`, with sshure at `sshure`.
fn wrap_argv<'a>(sshure: &'a Path, shell: &'a [OsString]) -> impl Iterator<Item = &'a OsStr> {
    [sshure.as_os_str(), OsStr::new("wrap"), OsStr::new("--")]
        .into_iter()
        .chain(shell.iter().map(OsString::as_os_str))
}

/// `line` as `shell` reads it.
pub(crate) fn rendered(line: &StartupLine, shell: Shell) -> anyhow::Result<Vec<u8>> {
    match shell {
        Shell::Sh => Ok(code(line, Syntax::Sh)),
        Shell::Fish => Ok(code(line, Syntax::Fish)),
        Shell::Nu => nu_record(line),
    }
}

/// `line` as `syntax` code.
fn code(line: &StartupLine, syntax: Syntax) -> Vec<u8> {
    let mut code = Vec::new();
    match line {
        StartupLine::Wrap { sshure, shell } => {
            code.extend_from_slice(b"exec");
            for word in wrap_argv(sshure, shell) {
                code.push(b' ');
                code.extend(quoted(word, syntax));
            }
        }
        StartupLine::SetSocket(Some(socket)) => {
            code.extend_from_slice(match syntax {
                Syntax::Sh => b"export SSH_AUTH_SOCK=",
                Syntax::Fish => b"set -gx SSH_AUTH_SOCK ",
            });
            code.extend(quoted(socket.as_os_str(), syntax));
        }
        StartupLine::SetSocket(None) => code.extend_from_slice(match syntax {
            Syntax::Sh => b"unset SSH_AUTH_SOCK",
            Syntax::Fish => b"set -e SSH_AUTH_SOCK",
        }),
    }
    code.push(b'\n');
    code
}

/// `line` for nushell's startup code (`nix/startup-lines.json`, `nu`): a
/// JSON record of `exec`, the command to run in the shell's place, and
/// `SSH_AUTH_SOCK`, the value to set; each `null` when there is none, and
/// a `null` socket unsets it. JSON text is UTF-8 (RFC 8259, section
/// 8.1), so a word that is not is an error.
fn nu_record(line: &StartupLine) -> anyhow::Result<Vec<u8>> {
    let utf8 = |word: &OsStr| {
        word.to_str().map(str::to_owned).with_context(|| {
            format!(
                "{} is not UTF-8, which nushell's startup needs",
                word.display()
            )
        })
    };
    let (exec, socket) = match line {
        StartupLine::Wrap { sshure, shell } => (
            Some(
                wrap_argv(sshure, shell)
                    .map(utf8)
                    .collect::<anyhow::Result<Vec<_>>>()?,
            ),
            None,
        ),
        StartupLine::SetSocket(Some(socket)) => (None, Some(utf8(socket.as_os_str())?)),
        StartupLine::SetSocket(None) => (None, None),
    };
    let mut record = serde_json::to_vec(&serde_json::json!({
        "exec": exec,
        "SSH_AUTH_SOCK": socket,
    }))?;
    record.push(b'\n');
    Ok(record)
}

/// `sshure shell-init`: prints, as `shell` reads it, the line for the
/// startup file of the shell with process `shell_pid`: with `shell_pid` given, the
/// shell is started again inside `sshure wrap` when `wrap_command` says;
/// otherwise `SSH_AUTH_SOCK` is set where the session's requests go
/// (`session_socket_here`, read once for both). When the shell cannot be read,
/// sshure cannot find itself or the line cannot be written for `shell`, it
/// says why and still sets `SSH_AUTH_SOCK`, so the shell does not keep one
/// it inherited.
pub fn print(shell: Shell, shell_pid: Option<u32>) -> anyhow::Result<()> {
    let session_socket = session_socket_here();
    let wrap = wrap_line(shell_pid, &session_socket)
        .and_then(|line| line.map(|line| rendered(&line, shell)).transpose());
    let text = match wrap {
        Ok(Some(text)) => text,
        Ok(None) => socket_text(&socket_line(session_socket), shell),
        Err(e) => {
            say_to_a_person(format_args!(
                "{e:#}; setting SSH_AUTH_SOCK without wrapping the shell"
            ));
            socket_text(&socket_line(session_socket), shell)
        }
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&text)?;
    stdout.flush()?;
    Ok(())
}

/// What this session decides about wrapping its shells, from its
/// environment and where its requests go (`session_socket`).
fn session_wrapping(session_socket: &Result<SessionSocket, NoAgent>) -> SessionWrapping {
    if std::env::var_os(NO_WRAP_VARIABLE).is_some_and(|value| !value.is_empty()) {
        SessionWrapping::OptedOut
    } else if let Ok(SessionSocket::Forwarded(_)) = session_socket {
        SessionWrapping::KeepsForwardedAgent
    } else {
        SessionWrapping::Allowed {
            running_wrapper: running_wrapper_here(),
        }
    }
}

/// The line that starts the shell with process `shell_pid` again inside
/// `sshure wrap`, if `wrap_command` says to in a session whose requests go
/// to `session_socket`.
fn wrap_line(
    shell_pid: Option<u32>,
    session_socket: &Result<SessionSocket, NoAgent>,
) -> anyhow::Result<Option<StartupLine>> {
    let Some(pid) = shell_pid else {
        return Ok(None);
    };
    let session = session_wrapping(session_socket);
    let shell = match wrap_command(&shell_process(pid)?, session) {
        WrapDecision::Leave => return Ok(None),
        WrapDecision::CannotTell { wrapper } => anyhow::bail!(
            "cannot tell whether sshure wrap (process {wrapper}) started this shell: \
             /proc does not show all its parents"
        ),
        WrapDecision::Restart(shell) => shell,
    };
    let sshure = std::env::current_exe().context("finding sshure's own program")?;
    Ok(Some(StartupLine::Wrap { sshure, shell }))
}

/// The line that sets `SSH_AUTH_SOCK` where the session's requests go, or
/// unsets it, saying why, when there is no agent.
fn socket_line(session_socket: Result<SessionSocket, NoAgent>) -> StartupLine {
    if let Err(no_agent) = &session_socket {
        say_no_agent(no_agent);
    }
    StartupLine::SetSocket(
        session_socket
            .ok()
            .map(|session_socket| session_socket.socket().to_owned()),
    )
}

/// `line`, a `SetSocket`, as `shell` reads it; when its socket cannot be
/// written for `shell`, it says why and unsets `SSH_AUTH_SOCK` instead.
fn socket_text(line: &StartupLine, shell: Shell) -> Vec<u8> {
    rendered(line, shell).unwrap_or_else(|e| {
        say_to_a_person(format_args!("{e:#}; unsetting SSH_AUTH_SOCK"));
        rendered(&StartupLine::SetSocket(None), shell)
            .expect("unsetting SSH_AUTH_SOCK is written for every shell")
    })
}

/// Process `pid` as `/proc` shows it (proc_pid_cmdline(5), proc_pid_exe(5),
/// proc_pid_fd(5), man-pages 6.20).
fn shell_process(pid: u32) -> anyhow::Result<ShellProcess> {
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let cmdline = std::fs::read(proc_dir.join("cmdline"))
        .with_context(|| format!("reading the command line of process {pid}"))?;
    let mut words = proc::arguments(&cmdline)
        .into_iter()
        .map(|arg| OsString::from_vec(arg.to_vec()));
    let name = words.next().unwrap_or_default();
    let args = words.collect();
    let ancestry =
        proc::ancestry(pid).with_context(|| format!("reading the parents of process {pid}"))?;
    let program = std::fs::read_link(proc_dir.join("exe"))
        .ok()
        .filter(|path| is_executable_file(path));
    let fd = |fd: u32| terminal_device_at(&proc_dir.join("fd").join(fd.to_string()));
    // The wrapper needs one terminal on both (`sshure wrap`).
    let terminal = match (fd(0), fd(1)) {
        (Some(input), Some(output)) if input == output => Some(input),
        _ => None,
    };
    Ok(ShellProcess {
        terminal,
        ancestry,
        term: std::env::var_os("TERM"),
        name,
        args,
        program,
    })
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{WalkEnd, tests::walk_that_stopped as ancestry};

    fn shell(terminal: Option<u64>, args: &[&str], program: Option<&str>) -> ShellProcess {
        ShellProcess {
            terminal,
            // The shell, a terminal emulator, a session manager, the first
            // process: a terminal no wrapper started.
            ancestry: ancestry(&[400, 300, 200, 1], WalkEnd::Top),
            term: Some("xterm-256color".into()),
            name: "bash".into(),
            args: args.iter().map(OsString::from).collect(),
            program: program.map(PathBuf::from),
        }
    }

    /// A session that allows wrapping, with no wrapper running.
    const ALLOWED: SessionWrapping = SessionWrapping::Allowed {
        running_wrapper: None,
    };

    /// The command `wrap_command` restarts `shell` with in `session`, or
    /// `None` when it leaves it.
    fn wrapped(shell: &ShellProcess, session: SessionWrapping) -> Option<Vec<OsString>> {
        match wrap_command(shell, session) {
            WrapDecision::Restart(command) => Some(command),
            WrapDecision::Leave => None,
            cannot_tell @ WrapDecision::CannotTell { .. } => panic!("{cannot_tell:?}"),
        }
    }

    fn words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn an_interactive_shell_on_a_terminal_is_wrapped() {
        let pts = Some(34823);
        for args in [
            &[][..],
            &["-i"],
            &["-l"],
            &["-il"],
            &["--login"],
            &["-i", "--interactive"],
        ] {
            let mut expected = vec!["/made/up/bash"];
            expected.extend_from_slice(args);
            assert_eq!(
                wrapped(&shell(pts, args, Some("/made/up/bash")), ALLOWED),
                Some(words(&expected))
            );
        }
    }

    #[test]
    fn a_shell_a_running_wrapper_started_is_left_as_it_is() {
        const WRAPPER: u32 = 100;
        let session = SessionWrapping::Allowed {
            running_wrapper: Some(WRAPPER),
        };
        let under = |parents: &[u32]| ShellProcess {
            ancestry: ancestry(parents, WalkEnd::Top),
            ..shell(Some(34823), &["-i"], Some("/b"))
        };
        // zsh ← sshure wrap ← terminal.
        assert_eq!(wrapped(&under(&[400, WRAPPER, 1]), session), None);
        // zsh ← Lig ← zsh ← sshure wrap ← terminal: Lig gives the inner
        // zsh a pty of its own.
        assert_eq!(wrapped(&under(&[402, 401, 400, WRAPPER, 1]), session), None);
        // The program `sshure wrap` runs unwrapped took its place.
        assert_eq!(wrapped(&under(&[WRAPPER, 1]), session), None);
        // A tmux pane: its server left the wrapper's process tree.
        assert_eq!(
            wrapped(&under(&[402, 401, 1]), session),
            Some(words(&["/b", "-i"]))
        );
    }

    #[test]
    fn a_shell_whose_parents_cannot_all_be_read_is_not_wrapped_while_a_wrapper_runs() {
        let session = SessionWrapping::Allowed {
            running_wrapper: Some(100),
        };
        // The walk ended below a process `/proc` hides (a `sudo`).
        let hidden_above = |args: &[&str]| ShellProcess {
            ancestry: ancestry(&[402, 401], WalkEnd::Unread),
            ..shell(Some(34823), args, Some("/b"))
        };
        assert_eq!(
            wrap_command(&hidden_above(&["-i"]), session),
            WrapDecision::CannotTell { wrapper: 100 }
        );
        // The wrapper found below the parents left out.
        let under_the_wrapper = ShellProcess {
            ancestry: ancestry(&[402, 100], WalkEnd::Unread),
            ..hidden_above(&["-i"])
        };
        assert_eq!(wrapped(&under_the_wrapper, session), None);
        // A shell left as it is for another reason needs no reason given.
        assert_eq!(wrapped(&hidden_above(&["-c", "true"]), session), None);
        // With no wrapper running, none can be hidden.
        assert_eq!(
            wrapped(&hidden_above(&["-i"]), ALLOWED),
            Some(words(&["/b", "-i"]))
        );
    }

    #[test]
    fn a_shell_is_left_alone_on_no_terminal_with_a_command_or_a_gone_program() {
        let pts = Some(34823);
        let left = |shell: ShellProcess, session| wrapped(&shell, session).is_none();
        assert!(left(shell(None, &["-i"], Some("/b")), ALLOWED));
        // A session a person opted out of, or that keeps a forwarded agent.
        for session in [
            SessionWrapping::OptedOut,
            SessionWrapping::KeepsForwardedAgent,
        ] {
            assert!(
                left(shell(pts, &["-i"], Some("/b")), session),
                "{session:?}"
            );
        }
        for args in [
            &["-c", "true"][..],
            &["-ic", "true"],
            &["--rcfile", "x"],
            &["script.sh"],
            &["-"],
            &["-x"],
            // An empty argument is an argument too: it is kept, not dropped.
            &["-l", ""],
        ] {
            assert!(left(shell(pts, args, Some("/b")), ALLOWED), "{args:?}");
        }
        assert!(left(shell(pts, &["-i"], None), ALLOWED));
        // A terminal that cannot show a prompt.
        for term in [None, Some(""), Some("dumb")] {
            let shell = ShellProcess {
                term: term.map(OsString::from),
                ..shell(pts, &["-i"], Some("/b"))
            };
            assert!(left(shell, ALLOWED), "{term:?}");
        }
    }

    #[test]
    fn a_login_shell_starts_again_as_one_except_on_a_text_console() {
        let pts = Some(rustix::fs::makedev(136, 7));
        let console = Some(rustix::fs::makedev(4, 1));
        let serial = Some(rustix::fs::makedev(4, 64));
        let named_login = |terminal, args: &[&str]| ShellProcess {
            name: "-zsh".into(),
            ..shell(terminal, args, Some("/made/up/zsh"))
        };
        // Named a login shell by sshd or login(1): `-l` keeps it one.
        assert_eq!(
            wrapped(&named_login(pts, &[]), ALLOWED),
            Some(words(&["/made/up/zsh", "-l"]))
        );
        assert_eq!(
            wrapped(&named_login(serial, &[]), ALLOWED),
            Some(words(&["/made/up/zsh", "-l"]))
        );
        // Made one by its arguments: they are kept, and no `-l` added.
        for args in [&["-l"][..], &["-il"], &["--login"]] {
            let mut expected = vec!["/made/up/zsh"];
            expected.extend_from_slice(args);
            assert_eq!(
                wrapped(&named_login(pts, args), ALLOWED),
                Some(words(&expected))
            );
        }
        // On a text console a login shell is left as it is, however it
        // is one; another shell there is wrapped.
        assert!(wrapped(&named_login(console, &[]), ALLOWED).is_none());
        assert!(wrapped(&shell(console, &["-l"], Some("/b")), ALLOWED).is_none());
        assert_eq!(
            wrapped(&shell(console, &["-i"], Some("/b")), ALLOWED),
            Some(words(&["/b", "-i"]))
        );
    }

    #[test]
    fn each_line_is_read_back_as_its_words_by_each_shell() {
        let wrap = StartupLine::Wrap {
            sshure: "/made up/sshure".into(),
            shell: vec!["/odd 'dir'\\/bash".into(), "-l".into()],
        };
        let shown =
            |line: &StartupLine, shell| String::from_utf8(rendered(line, shell).unwrap()).unwrap();
        assert_eq!(
            shown(&wrap, Shell::Sh),
            "exec '/made up/sshure' 'wrap' '--' '/odd '\\''dir'\\''\\/bash' '-l'\n"
        );
        assert_eq!(
            shown(&wrap, Shell::Fish),
            "exec '/made up/sshure' 'wrap' '--' '/odd \\'dir\\'\\\\/bash' '-l'\n"
        );
        assert_eq!(
            shown(&wrap, Shell::Nu),
            r#"{"SSH_AUTH_SOCK":null,"exec":["/made up/sshure","wrap","--","/odd 'dir'\\/bash","-l"]}"#.to_owned() + "\n"
        );
        let socket = StartupLine::SetSocket(Some("/run/made-up/agent.sock".into()));
        assert_eq!(
            shown(&socket, Shell::Sh),
            "export SSH_AUTH_SOCK='/run/made-up/agent.sock'\n"
        );
        assert_eq!(
            shown(&socket, Shell::Fish),
            "set -gx SSH_AUTH_SOCK '/run/made-up/agent.sock'\n"
        );
        assert_eq!(
            shown(&socket, Shell::Nu),
            "{\"SSH_AUTH_SOCK\":\"/run/made-up/agent.sock\",\"exec\":null}\n"
        );
        let no_agent = StartupLine::SetSocket(None);
        assert_eq!(shown(&no_agent, Shell::Sh), "unset SSH_AUTH_SOCK\n");
        assert_eq!(shown(&no_agent, Shell::Fish), "set -e SSH_AUTH_SOCK\n");
        assert_eq!(
            shown(&no_agent, Shell::Nu),
            "{\"SSH_AUTH_SOCK\":null,\"exec\":null}\n"
        );
    }

    #[test]
    fn nushell_is_told_when_a_word_is_not_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let wrap = StartupLine::Wrap {
            sshure: "/made-up/sshure".into(),
            shell: vec![OsString::from_vec(b"/made-up/n\xffu".to_vec())],
        };
        assert!(rendered(&wrap, Shell::Nu).is_err());
        assert!(rendered(&wrap, Shell::Sh).is_ok());
    }

    #[test]
    fn a_socket_nushell_cannot_read_is_unset() {
        use std::os::unix::ffi::OsStringExt;
        let socket = OsString::from_vec(b"/run/made-up/a\xffgent.sock".to_vec());
        let line = StartupLine::SetSocket(Some(socket.into()));
        assert_eq!(
            String::from_utf8(socket_text(&line, Shell::Nu)).unwrap(),
            "{\"SSH_AUTH_SOCK\":null,\"exec\":null}\n"
        );
    }
}
