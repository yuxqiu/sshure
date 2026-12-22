//! `sshure shell-init` as a shell's startup file runs it, with the lines
//! the Home Manager module writes: which shells it starts again inside
//! `sshure wrap`, and which it leaves as they are.

use std::path::Path;

mod common;
use common::{StandInAgent, Wrapped, runtime_dir, with_marks};
use sshure::wrapped_terminal::{NO_WRAP_VARIABLE, WRAPPER_PID_VARIABLE};

/// A shell's startup file and its environment, for the startup tests: the
/// file prints `rc:<SSHURE_WRAPPED_TTY>.` and then runs the line `sshure
/// shell-init --wrap` prints, as the Home Manager module writes it.
struct ShellSetup {
    /// Where the shell reads the startup file, relative to the home.
    startup_file: &'static str,
    /// The line that prints the marker, in the shell's language, with the
    /// placeholders `with_marks` fills.
    marker: &'static str,
    /// Lines that set `SSHURE_WRAPPED_TTY` to this shell's terminal when
    /// `SSHURE_WRAPPER_PID` is `{pid}`, as a terminal inherits them from a
    /// wrapper that has since ended and whose pty number is reused; with
    /// the placeholders `with_marks` fills.
    left_by_an_ended_wrapper: &'static str,
    /// The shell `sshure shell-init` is told it is (`bash`, `zsh`, `fish`).
    shell: &'static str,
    /// Variables naming the home's configuration, for shells that need them.
    env: &'static [(&'static str, &'static str)],
}

const SH_LEFT_BY_AN_ENDED_WRAPPER: &str =
    "if [ \"${{wrapper}-}\" = {pid} ]; then export {tty}=\"$(tty)\"; fi";
const BASH: ShellSetup = ShellSetup {
    startup_file: ".bashrc",
    marker: "echo \"rc:${{tty}-}.\"",
    left_by_an_ended_wrapper: SH_LEFT_BY_AN_ENDED_WRAPPER,
    shell: "bash",
    env: &[],
};
// An .zshrc of its own also keeps zsh from offering its first-run setup.
const ZSH: ShellSetup = ShellSetup {
    startup_file: ".zshrc",
    marker: "echo \"rc:${{tty}-}.\"",
    left_by_an_ended_wrapper: SH_LEFT_BY_AN_ENDED_WRAPPER,
    shell: "zsh",
    env: &[("ZDOTDIR", "")],
};
const FISH: ShellSetup = ShellSetup {
    startup_file: ".config/fish/config.fish",
    marker: "echo \"rc:${tty}.\"",
    left_by_an_ended_wrapper: "if test \"${wrapper}\" = {pid}\n    set -gx {tty} (tty)\nend",
    shell: "fish",
    env: &[("XDG_CONFIG_HOME", ".config")],
};

/// The startup line with `--wrap` for `shell`, as the Home Manager module
/// writes it: from the same templates (`nix/startup-lines.json`), by the
/// rule of `nix/startup-line.nix`.
fn startup_line(shell: &str) -> String {
    let lines: std::collections::HashMap<String, String> =
        serde_json::from_str(include_str!("../nix/startup-lines.json")).unwrap();
    let (template, wrap) = match shell {
        "fish" => (&lines["fish"], &lines["fishWrap"]),
        _ => (&lines["sh"], &lines["shWrap"]),
    };
    template
        .replace("@sshure@", env!("CARGO_BIN_EXE_sshure"))
        .replace("@shell@", shell)
        .replace("@wrap@", wrap)
}

/// Starts `shell` in a plain test pty with a stand-in agent (returned), its startup
/// file running the startup line.
fn start_with_startup_line(
    dir: &Path,
    setup: &ShellSetup,
    shell: &[&str],
    extra_env: &[(&str, std::ffi::OsString)],
    before_startup_line: &str,
) -> (Wrapped, StandInAgent) {
    let runtime_dir = runtime_dir(dir);
    let agent = StandInAgent::listen(&runtime_dir);
    let startup_file = dir.join(setup.startup_file);
    std::fs::create_dir_all(startup_file.parent().unwrap()).unwrap();
    let init = startup_line(setup.shell);
    std::fs::write(
        &startup_file,
        format!(
            "{}\n{}\n{init}",
            with_marks(setup.marker),
            with_marks(before_startup_line)
        ),
    )
    .unwrap();
    let mut env = vec![("HOME", dir.as_os_str().to_owned())];
    for (name, relative) in setup.env {
        env.push((name, dir.join(relative).into()));
    }
    env.extend(extra_env.iter().cloned());
    (Wrapped::start_plain(dir, &runtime_dir, shell, &env), agent)
}

/// The startup line starts an interactive shell again inside `sshure wrap`, with
/// its arguments, and there leaves it as it is: the startup file runs
/// once outside the wrapper and once inside. `extra_env` and
/// `before_startup_line` set up the terminal before the startup line runs.
fn the_startup_line_wraps_once(
    setup: &ShellSetup,
    shell: &[&str],
    extra_env: &[(&str, std::ffi::OsString)],
    before_startup_line: &str,
) {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) =
        start_with_startup_line(dir.path(), setup, shell, extra_env, before_startup_line);
    wrapped.wait_for_screen("the startup file to run inside the wrapper", |s| {
        s.contents().contains("rc:/dev/pts/")
    });
    wrapped.type_keys(with_marks("echo \"in:${tty}:\"\r").as_bytes());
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
fn the_startup_line_wraps_bash_once() {
    the_startup_line_wraps_once(&BASH, &["bash", "-i"], &[], "");
}

#[test]
fn the_startup_line_wraps_a_zsh_login_shell_once() {
    the_startup_line_wraps_once(&ZSH, &["zsh", "-l"], &[], "");
}

#[test]
fn the_startup_line_wraps_fish_once() {
    the_startup_line_wraps_once(&FISH, &["fish", "-i"], &[], "");
}

/// A shell a login program started (named `-zsh`, with no arguments) is
/// started again inside the wrapper as a login shell, so its login startup
/// runs there. `is_login` prints `login:yes.` in a login shell.
fn a_shell_named_a_login_shell_is_wrapped_as_one(setup: &ShellSetup, name: &str, is_login: &str) {
    let dir = tempfile::tempdir().unwrap();
    let started_as_login = format!("exec -a -{name} {name}");
    let (mut wrapped, _agent) = start_with_startup_line(
        dir.path(),
        setup,
        &["bash", "-c", &started_as_login],
        &[],
        "",
    );
    wrapped.wait_for_screen("the startup file to run inside the wrapper", |s| {
        s.contents().contains("rc:/dev/pts/")
    });
    wrapped.type_keys(format!("{is_login}\r").as_bytes());
    wrapped.wait_for_screen("the wrapped shell to say it is a login shell", |s| {
        s.contents().contains("login:yes.")
    });
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

#[test]
fn a_zsh_named_a_login_shell_is_wrapped_as_one() {
    a_shell_named_a_login_shell_is_wrapped_as_one(&ZSH, "zsh", "[[ -o login ]] && echo login:yes.");
}

#[test]
fn a_fish_named_a_login_shell_is_wrapped_as_one() {
    a_shell_named_a_login_shell_is_wrapped_as_one(
        &FISH,
        "fish",
        "status is-login; and echo login:yes.",
    );
}

/// A shell in the wrapped terminal whose input was opened as `/dev/tty`
/// (`xargs -o bash`) is on the wrapped terminal too: the startup line leaves it,
/// and it keeps the terminal's socket.
#[test]
fn the_startup_line_leaves_a_shell_reading_the_wrapped_terminal_as_dev_tty() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) =
        start_with_startup_line(dir.path(), &BASH, &["bash", "-i"], &[], "");
    wrapped.wait_for_screen("the startup file to run inside the wrapper", |s| {
        s.contents().contains("rc:/dev/pts/")
    });
    wrapped.type_keys(b"export OUTER=$SSH_AUTH_SOCK; bash -i < /dev/tty\r");
    wrapped.wait_for_screen("the inner shell's startup file to run", |s| {
        s.contents().matches("rc:/dev/pts/").count() == 2
    });
    wrapped.type_keys(b"[ \"$SSH_AUTH_SOCK\" = \"$OUTER\" ] && echo \"socket:same.\"; exit\r");
    wrapped.wait_for_screen("the inner shell to answer", |s| {
        s.contents().contains("socket:same.\n")
    });
    let contents = wrapped.contents();
    assert!(!contents.contains("without prompts"), "{contents}");
    assert_eq!(contents.matches("rc:").count(), 3, "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

/// A terminal (a tmux pane, say) can inherit `SSHURE_WRAPPED_TTY` and
/// `SSHURE_WRAPPER_PID` from a wrapper that has ended, and be given that
/// wrapper's pty number again: the startup line still wraps it.
#[test]
fn the_startup_line_wraps_a_terminal_whose_wrapper_has_ended() {
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    let ended_pid = ended.id().to_string();
    for (setup, shell) in [(&BASH, ["bash", "-i"]), (&FISH, ["fish", "-i"])] {
        the_startup_line_wraps_once(
            setup,
            &shell,
            &[(WRAPPER_PID_VARIABLE, ended_pid.clone().into())],
            &setup.left_by_an_ended_wrapper.replace("{pid}", &ended_pid),
        );
    }
}

/// A terminal whose `TERM` is `dumb` cannot show a prompt: the wrapper
/// runs its program without prompts, and the startup line does not start the
/// shell again.
#[test]
fn a_dumb_terminal_is_not_wrapped() {
    let dir = tempfile::tempdir().unwrap();
    let runtime_dir = runtime_dir(dir.path());
    let mut wrapped = Wrapped::start(
        dir.path(),
        &runtime_dir,
        &["sh", "-c", "echo ran"],
        &[("TERM", "dumb".into())],
    );
    assert!(wrapped.wait_for_exit().success());
    let contents = wrapped.contents().replace('\n', "");
    assert!(
        contents.contains("not \"dumb\"")
            && contents.contains("without prompts")
            && contents.contains("ran"),
        "{contents}"
    );

    let startup = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) = start_with_startup_line(
        startup.path(),
        &BASH,
        &["bash", "-i"],
        &[("TERM", "dumb".into())],
        "",
    );
    wrapped.type_keys(b"echo \"sock=$SSH_AUTH_SOCK.\"\r");
    wrapped.wait_for_screen("the shell to answer", |s| s.contents().contains("sock=/"));
    let contents = wrapped.contents();
    assert_eq!(contents.matches("rc:").count(), 1, "{contents}");
    assert!(!contents.contains("without prompts"), "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

/// In an SSH session that keeps a forwarded agent no terminal asks, so the
/// shell is left as it is, without a notice, even where sshure could not
/// wrap it (here a relative `XDG_RUNTIME_DIR`).
#[test]
fn the_startup_line_leaves_a_shell_with_a_forwarded_agent_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) = start_with_startup_line(
        dir.path(),
        &BASH,
        &["bash", "-i"],
        &[
            ("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22".into()),
            ("SSH_AUTH_SOCK", "/made-up/forwarded.sock".into()),
            ("XDG_RUNTIME_DIR", "relative".into()),
        ],
        "",
    );
    wrapped.type_keys(b"echo \"sock=$SSH_AUTH_SOCK.\"\r");
    wrapped.wait_for_screen("the shell to answer", |s| {
        s.contents().contains("sock=/made-up/forwarded.sock.")
    });
    let contents = wrapped.contents();
    assert_eq!(contents.matches("rc:").count(), 1, "{contents}");
    assert!(!contents.contains("without prompts"), "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

/// A person who set `SSHURE_NO_WRAP` gets the shell as it is, with
/// `SSH_AUTH_SOCK` set.
#[test]
fn the_startup_line_leaves_a_shell_that_opted_out_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) = start_with_startup_line(
        dir.path(),
        &BASH,
        &["bash", "-i"],
        &[(NO_WRAP_VARIABLE, "1".into())],
        "",
    );
    wrapped.type_keys(b"echo \"sock=$SSH_AUTH_SOCK.\"\r");
    wrapped.wait_for_screen("the shell to answer", |s| s.contents().contains("sock=/"));
    let contents = wrapped.contents();
    assert_eq!(contents.matches("rc:").count(), 1, "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

#[test]
fn the_startup_line_on_a_terminal_sshure_cannot_wrap_runs_the_shell_once_more() {
    let dir = tempfile::tempdir().unwrap();
    // A relative XDG_RUNTIME_DIR, which the wrapper refuses to use.
    let (mut wrapped, _agent) = start_with_startup_line(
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
/// be started again from its path, so the startup line leaves it running as it is.
#[test]
fn the_startup_line_leaves_a_shell_whose_program_is_gone_alone() {
    for (setup, name) in [(&BASH, "bash"), (&FISH, "fish")] {
        let dir = tempfile::tempdir().unwrap();
        let installed = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
            .unwrap();
        let program = dir.path().join(format!("made-up-{name}"));
        std::fs::copy(installed, &program).unwrap();
        let (mut wrapped, _agent) = start_with_startup_line(
            dir.path(),
            setup,
            &[program.to_str().unwrap(), "-i"],
            &[],
            &format!("rm -f '{}'", program.display()),
        );
        wrapped.wait_for_screen("the startup file to run", |s| s.contents().contains("rc:."));
        // Typed before the shell shows its prompt, the command is echoed
        // above the prompt and its output follows the prompt on one row.
        wrapped.type_keys(b"echo al''ive\r");
        wrapped.wait_for_screen("the shell to run a command", |s| {
            s.contents()
                .lines()
                .any(|line| line.trim_end().ends_with("alive"))
        });
        let contents = wrapped.contents();
        assert_eq!(contents.matches("rc:").count(), 1, "{contents}");
        wrapped.type_keys(b"exit\r");
        wrapped.wait_for_exit();
    }
}

#[test]
fn the_startup_line_leaves_a_shell_given_a_command_alone() {
    for (setup, shell) in [
        (
            &BASH,
            ["bash", "-ic", &with_marks("echo \"ran:${{tty}-}.\"")],
        ),
        (&FISH, ["fish", "-ic", &with_marks("echo \"ran:${tty}.\"")]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut wrapped, _agent) = start_with_startup_line(dir.path(), setup, &shell, &[], "");
        let status = wrapped.wait_for_exit();
        let contents = wrapped.contents();
        assert!(
            status.success() && contents.contains("rc:.") && contents.contains("ran:."),
            "{status:?}\n{contents}"
        );
    }
}
