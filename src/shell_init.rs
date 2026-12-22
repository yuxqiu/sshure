//! `sshure shell-init`: the line a shell's startup file runs. It either
//! starts the shell again inside `sshure wrap`, or sets `SSH_AUTH_SOCK`
//! (`session_socket`), so one command decides both, from one reading of
//! the environment.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::session_socket::{
    NoAgent, SessionSocket, say_no_agent, say_to_a_person, session_socket_here,
};
use crate::shell_syntax::{Syntax, quoted};
use crate::wrapped_terminal::{
    NO_WRAP_VARIABLE, draws_prompts, terminal_device_at, wrapped_terminal_here,
};

/// The shell whose startup file runs `sshure shell-init`, as `/proc` shows
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellProcess {
    /// Its terminal's device number (`wrapped_terminal::terminal_device`),
    /// when its standard input and output are the same terminal.
    pub terminal: Option<u64>,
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
    /// Set `SSH_AUTH_SOCK`, or unset it when there is no agent.
    SetSocket(Result<PathBuf, NoAgent>),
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
    /// Its shells are wrapped where `wrap_command` says. `wrapped_terminal`
    /// is the terminal of a wrapper that still runs, as
    /// `wrapped_terminal_here` gives it.
    Allowed { wrapped_terminal: Option<u64> },
}

/// Whether to start `shell` again inside `sshure wrap`, and with what. It
/// is when:
/// - its session allows it (`SessionWrapping::Allowed`): no person opted
///   out and it does not keep a forwarded agent;
/// - its standard input and output are a terminal, and that is not the
///   terminal of a wrapper that still runs (`wrapped_terminal`): `sshure wrap` names
///   its pty, or the terminal when it cannot wrap it, so a shell runs
///   there once more at most. A tmux pane is a terminal of its own, so its
///   shell is wrapped too;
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
pub(crate) fn wrap_command(shell: ShellProcess, session: SessionWrapping) -> Option<Vec<OsString>> {
    let SessionWrapping::Allowed { wrapped_terminal } = session else {
        return None;
    };
    let terminal = shell.terminal?;
    if wrapped_terminal == Some(terminal) || !draws_prompts(shell.term.as_deref()) {
        return None;
    }
    let login = login(&shell.name, &shell.args)?;
    if login != Login::No && on_text_console(terminal) {
        return None;
    }
    let program = shell.program?;
    let as_login = (login == Login::ByName).then(|| OsString::from("-l"));
    Some(
        std::iter::once(program.into_os_string())
            .chain(as_login)
            .chain(shell.args)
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

/// `line` as `syntax` code.
pub(crate) fn rendered(line: &StartupLine, syntax: Syntax) -> Vec<u8> {
    let mut code = Vec::new();
    match line {
        StartupLine::Wrap { sshure, shell } => {
            code.extend_from_slice(b"exec ");
            code.extend(quoted(sshure.as_os_str(), syntax));
            code.extend_from_slice(b" wrap --");
            for word in shell {
                code.push(b' ');
                code.extend(quoted(word, syntax));
            }
        }
        StartupLine::SetSocket(Ok(socket)) => {
            code.extend_from_slice(match syntax {
                Syntax::Sh => b"export SSH_AUTH_SOCK=",
                Syntax::Fish => b"set -gx SSH_AUTH_SOCK ",
            });
            code.extend(quoted(socket.as_os_str(), syntax));
        }
        StartupLine::SetSocket(Err(_)) => code.extend_from_slice(match syntax {
            Syntax::Sh => b"unset SSH_AUTH_SOCK",
            Syntax::Fish => b"set -e SSH_AUTH_SOCK",
        }),
    }
    code.push(b'\n');
    code
}

/// `sshure shell-init`: prints, as `syntax` code, the line for the startup
/// file of the shell with process `shell_pid`: with `shell_pid` given, the
/// shell is started again inside `sshure wrap` when `wrap_command` says;
/// otherwise `SSH_AUTH_SOCK` is set where the session's requests go
/// (`session_socket_here`, read once for both). When the shell cannot be read
/// or sshure cannot find itself, it says why and still sets
/// `SSH_AUTH_SOCK`, so the shell does not keep one it inherited.
pub fn print(syntax: Syntax, shell_pid: Option<u32>) -> anyhow::Result<()> {
    let session_socket = session_socket_here();
    let line = match wrap_line(shell_pid, &session_socket) {
        Ok(Some(line)) => line,
        Ok(None) => socket_line(session_socket),
        Err(e) => {
            say_to_a_person(format_args!(
                "{e:#}; setting SSH_AUTH_SOCK without wrapping the shell"
            ));
            socket_line(session_socket)
        }
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&rendered(&line, syntax))?;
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
            wrapped_terminal: wrapped_terminal_here(),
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
    let Some(shell) = wrap_command(shell_process(pid)?, session) else {
        return Ok(None);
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
    StartupLine::SetSocket(session_socket.map(|session_socket| session_socket.socket().to_owned()))
}

/// Process `pid` as `/proc` shows it (proc_pid_cmdline(5), proc_pid_exe(5),
/// proc_pid_fd(5), man-pages 6.20).
fn shell_process(pid: u32) -> anyhow::Result<ShellProcess> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let cmdline = std::fs::read(proc.join("cmdline"))
        .with_context(|| format!("reading the command line of process {pid}"))?;
    let mut words = crate::proc::arguments(&cmdline)
        .into_iter()
        .map(|arg| OsString::from_vec(arg.to_vec()));
    let name = words.next().unwrap_or_default();
    let args = words.collect();
    let program = std::fs::read_link(proc.join("exe"))
        .ok()
        .filter(|path| is_executable_file(path));
    let fd = |fd: u32| terminal_device_at(&proc.join("fd").join(fd.to_string()));
    // The wrapper needs one terminal on both (`sshure wrap`).
    let terminal = match (fd(0), fd(1)) {
        (Some(input), Some(output)) if input == output => Some(input),
        _ => None,
    };
    Ok(ShellProcess {
        terminal,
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

    fn shell(terminal: Option<u64>, args: &[&str], program: Option<&str>) -> ShellProcess {
        ShellProcess {
            terminal,
            term: Some("xterm-256color".into()),
            name: "bash".into(),
            args: args.iter().map(OsString::from).collect(),
            program: program.map(PathBuf::from),
        }
    }

    /// A session that allows wrapping, with no wrapper running.
    const ALLOWED: SessionWrapping = SessionWrapping::Allowed {
        wrapped_terminal: None,
    };

    fn words(words: &[&str]) -> Option<Vec<OsString>> {
        Some(words.iter().map(OsString::from).collect())
    }

    #[test]
    fn an_interactive_shell_on_a_terminal_no_running_wrapper_has_is_wrapped() {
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
                wrap_command(shell(pts, args, Some("/made/up/bash")), ALLOWED),
                words(&expected)
            );
        }
        // Another terminal's wrapper.
        assert!(
            wrap_command(
                shell(pts, &[], Some("/b")),
                SessionWrapping::Allowed {
                    wrapped_terminal: Some(34819)
                }
            )
            .is_some()
        );
    }

    #[test]
    fn a_shell_is_left_alone_on_a_wrapped_or_no_terminal_with_a_command_or_a_gone_program() {
        let pts = Some(34823);
        let left = |shell: ShellProcess, session| wrap_command(shell, session).is_none();
        let wrapped_here = SessionWrapping::Allowed {
            wrapped_terminal: pts,
        };
        assert!(left(shell(pts, &["-i"], Some("/b")), wrapped_here));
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
            wrap_command(named_login(pts, &[]), ALLOWED),
            words(&["/made/up/zsh", "-l"])
        );
        assert_eq!(
            wrap_command(named_login(serial, &[]), ALLOWED),
            words(&["/made/up/zsh", "-l"])
        );
        // Made one by its arguments: they are kept, and no `-l` added.
        for args in [&["-l"][..], &["-il"], &["--login"]] {
            let mut expected = vec!["/made/up/zsh"];
            expected.extend_from_slice(args);
            assert_eq!(
                wrap_command(named_login(pts, args), ALLOWED),
                words(&expected)
            );
        }
        // On a text console a login shell is left as it is, however it
        // is one; another shell there is wrapped.
        assert!(wrap_command(named_login(console, &[]), ALLOWED).is_none());
        assert!(wrap_command(shell(console, &["-l"], Some("/b")), ALLOWED).is_none());
        assert_eq!(
            wrap_command(shell(console, &["-i"], Some("/b")), ALLOWED),
            words(&["/b", "-i"])
        );
    }

    #[test]
    fn each_line_is_read_back_as_its_words_in_both_syntaxes() {
        let wrap = StartupLine::Wrap {
            sshure: "/made up/sshure".into(),
            shell: vec!["/odd 'dir'\\/bash".into(), "-l".into()],
        };
        assert_eq!(
            rendered(&wrap, Syntax::Sh),
            b"exec '/made up/sshure' wrap -- '/odd '\\''dir'\\''\\/bash' '-l'\n"
        );
        assert_eq!(
            rendered(&wrap, Syntax::Fish),
            b"exec '/made up/sshure' wrap -- '/odd \\'dir\\'\\\\/bash' '-l'\n"
        );
        let socket = StartupLine::SetSocket(Ok("/run/made-up/agent.sock".into()));
        assert_eq!(
            rendered(&socket, Syntax::Sh),
            b"export SSH_AUTH_SOCK='/run/made-up/agent.sock'\n"
        );
        assert_eq!(
            rendered(&socket, Syntax::Fish),
            b"set -gx SSH_AUTH_SOCK '/run/made-up/agent.sock'\n"
        );
    }
}
