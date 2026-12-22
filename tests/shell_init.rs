//! `sshure shell-init` as a shell's startup file runs it, with the lines
//! the Home Manager module writes: which shells it starts again inside
//! `sshure wrap`, and which it leaves as they are.

use std::path::Path;

mod common;
use common::{StandInAgent, Wrapped, runtime_dir, with_marks};
use sshure::wrapped_terminal::{NO_WRAP_VARIABLE, WRAPPER_PID_VARIABLE};

/// A shell's startup file and its environment, for the startup tests: the
/// file prints `rc:<SSHURE_WRAPPER_PID>.` and then runs the line `sshure
/// shell-init --wrap` prints, as the Home Manager module writes it.
struct ShellSetup {
    /// Where the shell reads the startup file, relative to the home.
    startup_file: &'static str,
    /// The line that prints the marker, in the shell's language, with the
    /// placeholders `with_marks` fills.
    marker: &'static str,
    /// A command, in the shell's language with `with_marks`'s
    /// placeholders, that prints `in:<SSHURE_WRAPPER_PID>:`.
    in_marker: &'static str,
    /// The shell `sshure shell-init` is told it is (`bash`, `zsh`, `fish`,
    /// `nu`).
    shell: &'static str,
    /// Variables naming the home's configuration, for shells that need them.
    env: &'static [(&'static str, &'static str)],
}

const BASH: ShellSetup = ShellSetup {
    startup_file: ".bashrc",
    marker: "echo \"rc:${{wrapper}-}.\"",
    in_marker: "echo \"in:${wrapper}:\"",
    shell: "bash",
    env: &[],
};
// An .zshrc of its own also keeps zsh from offering its first-run setup.
const ZSH: ShellSetup = ShellSetup {
    startup_file: ".zshrc",
    marker: "echo \"rc:${{wrapper}-}.\"",
    in_marker: "echo \"in:${wrapper}:\"",
    shell: "zsh",
    env: &[("ZDOTDIR", "")],
};
const FISH: ShellSetup = ShellSetup {
    startup_file: ".config/fish/config.fish",
    marker: "echo \"rc:${wrapper}.\"",
    in_marker: "echo \"in:${wrapper}:\"",
    shell: "fish",
    env: &[("XDG_CONFIG_HOME", ".config")],
};
// nushell reads config.nu when it is interactive; the line `sshure
// shell-init nu` prints is acted on by the template's own code.
const NU: ShellSetup = ShellSetup {
    startup_file: ".config/nushell/config.nu",
    marker: "print $\"rc:($env.{wrapper}? | default '').\"",
    in_marker: "print $\"in:($env.{wrapper}):\"",
    shell: "nu",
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
        "nu" => (&lines["nu"], &lines["nuWrap"]),
        _ => (&lines["sh"], &lines["shWrap"]),
    };
    template
        .replace("@sshure@", env!("CARGO_BIN_EXE_sshure"))
        .replace("@shell@", shell)
        .replace("@wrap@", wrap)
}

/// The file `name` in the first directory of the test's `PATH` that has
/// it.
fn program_on_path(name: &str) -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} is not on PATH"))
}

/// Each time the startup file ran, in order, the wrapper its shell's
/// environment named: the pid of each `rc:<pid>.` marker, empty for none.
fn startup_markers(contents: &str) -> Vec<&str> {
    contents
        .split("rc:")
        .skip(1)
        .filter_map(|rest| rest.split_once('.').map(|(pid, _)| pid))
        .collect()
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
/// once outside the wrapper and once inside. `extra_env` sets up the
/// terminal.
fn the_startup_line_wraps_once(
    setup: &ShellSetup,
    shell: &[&str],
    extra_env: &[(&str, std::ffi::OsString)],
) {
    let dir = tempfile::tempdir().unwrap();
    let (mut wrapped, _agent) = start_with_startup_line(dir.path(), setup, shell, extra_env, "");
    wrapped.wait_for_screen("the startup file to run inside the wrapper", |s| {
        startup_markers(&s.contents()).len() == 2
    });
    let contents = wrapped.contents();
    let [outside, inside] = startup_markers(&contents)[..] else {
        panic!("{contents}")
    };
    assert!(!inside.is_empty() && inside != outside, "{contents}");
    let wrapper = inside.to_owned();
    wrapped.type_keys(format!("{}\r", with_marks(setup.in_marker)).as_bytes());
    wrapped.wait_for_screen("the wrapped shell to run a command", |s| {
        s.contents().contains(&format!("in:{wrapper}:"))
    });
    let contents = wrapped.contents();
    assert_eq!(startup_markers(&contents).len(), 2, "{contents}");
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
}

#[test]
fn the_startup_line_wraps_bash_once() {
    the_startup_line_wraps_once(&BASH, &["bash", "-i"], &[]);
}

#[test]
fn the_startup_line_wraps_a_zsh_login_shell_once() {
    the_startup_line_wraps_once(&ZSH, &["zsh", "-l"], &[]);
}

#[test]
fn the_startup_line_wraps_fish_once() {
    the_startup_line_wraps_once(&FISH, &["fish", "-i"], &[]);
}

#[test]
fn the_startup_line_wraps_nushell_once() {
    the_startup_line_wraps_once(&NU, &["nu"], &[]);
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
        startup_markers(&s.contents()).len() == 2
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
        startup_markers(&s.contents()).len() == 2
    });
    wrapped.type_keys(b"export OUTER=$SSH_AUTH_SOCK; bash -i < /dev/tty\r");
    wrapped.wait_for_screen("the inner shell's startup file to run", |s| {
        startup_markers(&s.contents()).len() == 3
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

/// A shell can inherit `SSHURE_WRAPPER_PID` from a wrapper that did not
/// start it: in a tmux pane, whose server left the wrapper's process
/// tree, while that wrapper runs or after it ended. The startup line
/// still wraps it.
#[test]
fn the_startup_line_wraps_a_shell_a_wrapper_named_did_not_start() {
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    // A running process that is not among the shell's parents, ended
    // when the test ends, passed or not.
    struct Running(std::process::Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let running = Running(
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap(),
    );
    for wrapper in [ended.id(), running.0.id()] {
        for (setup, shell) in [(&BASH, ["bash", "-i"]), (&FISH, ["fish", "-i"])] {
            the_startup_line_wraps_once(
                setup,
                &shell,
                &[(WRAPPER_PID_VARIABLE, wrapper.to_string().into())],
            );
        }
    }
}

/// A program that runs the shell on a pty of its own, started from the
/// shell's interactive startup when the shell is not on its pty yet (as
/// Lig does, from `.zshrc`), here util-linux `script`. sshure's line, run
/// before it from `.zshenv`, wraps the first shell, and the program
/// starts once inside the wrapper; the shell it starts is on another
/// terminal, but the wrapper started it, so it is left as it is. Each
/// would otherwise start the other again without end.
#[test]
fn the_startup_line_leaves_a_shell_a_pty_program_inside_the_wrapper_started() {
    const ZSHENV: ShellSetup = ShellSetup {
        startup_file: ".zshenv",
        ..ZSH
    };
    let dir = tempfile::tempdir().unwrap();
    // By its path: zsh may read a system startup file that sets PATH.
    let zsh = program_on_path("zsh");
    std::fs::write(
        dir.path().join(".zshrc"),
        format!(
            "if [[ -o interactive && \"$MADE_UP_PTY\" != \"$TTY\" ]]; then\n  \
               exec script -qfec 'export MADE_UP_PTY=\"$(tty)\"; exec {zsh} -i' /dev/null\n\
             fi\n",
            zsh = zsh.display()
        ),
    )
    .unwrap();
    // `script` runs its command with `$SHELL`, or else the user's login
    // shell (util-linux 2.42.4 `lib/default_shell.c`,
    // `ul_default_shell`); a zsh would read `.zshenv` once more.
    let sh = program_on_path("sh");
    let (mut wrapped, _agent) = start_with_startup_line(
        dir.path(),
        &ZSHENV,
        &["zsh", "-i"],
        &[("SHELL", sh.into_os_string())],
        "",
    );
    wrapped.type_keys(with_marks("echo \"in:${wrapper}:$MADE_UP_PTY.\"\r").as_bytes());
    // The command as typed names the variables; its output, a pty.
    wrapped.wait_for_screen("the shell inside the pty program to run a command", |s| {
        s.contents().contains(":/dev/pts/")
    });
    let contents = wrapped.contents();
    // Outside the wrapper, inside it, and inside the program.
    let [outside, inside, in_program] = startup_markers(&contents)[..] else {
        panic!("{contents}")
    };
    assert!(
        outside.is_empty() && !inside.is_empty() && in_program == inside,
        "{contents}"
    );
    assert!(
        contents.contains(&format!("in:{inside}:/dev/pts/")),
        "{contents}"
    );
    wrapped.type_keys(b"exit\r");
    wrapped.wait_for_exit();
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
        s.contents().contains("without prompts") && startup_markers(&s.contents()).len() == 2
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
        let installed = program_on_path(name);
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
            ["bash", "-ic", &with_marks("echo \"ran:${{wrapper}-}.\"")],
        ),
        (
            &FISH,
            ["fish", "-ic", &with_marks("echo \"ran:${wrapper}.\"")],
        ),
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
