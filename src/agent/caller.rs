//! Who asks: the process that connected to the agent and its ancestors,
//! as the question names them.

use std::io;

/// The processes whose command lines the question names, outermost first,
/// ending with the caller. `ancestry` starts with the caller and goes up
/// through its parents; `wrapper` is the process of the wrapper that asks,
/// if a wrapper does.
///
/// With the wrapper among the ancestors, the chain runs from the caller up
/// to the wrapper's direct child, which is left out (it is the shell the
/// wrapper runs, the same in every prompt) unless it is the caller.
/// Otherwise (the askpass asks, or the caller left the wrapper's process
/// tree, as a detached `ssh` connection master does) it is the caller
/// alone.
pub fn shown_chain(ancestry: &[u32], wrapper: Option<u32>) -> Vec<u32> {
    let position =
        wrapper.and_then(|wrapper| (1..ancestry.len()).find(|&i| ancestry[i] == wrapper));
    let shown = position.map_or(1, |position| (position - 1).max(1));
    ancestry[..shown].iter().rev().copied().collect()
}

/// `pid` and its ancestors, up to the first process (whose parent is 0) or
/// the first ancestor this process cannot read. With `/proc` mounted
/// `hidepid=1` or `2`, other users' `/proc/<pid>` files are unreadable or
/// hidden (proc(5), man-pages 6.20). The chain the question shows then
/// ends below such a process (a `sudo` between the caller and its shell).
/// `pid` itself must be readable.
pub fn ancestry(pid: u32) -> io::Result<Vec<u32>> {
    ancestry_from(pid, |pid| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
    })
}

/// As [`ancestry`], with each process's `/proc/<pid>/stat` read by
/// `read_stat`.
fn ancestry_from(
    pid: u32,
    mut read_stat: impl FnMut(u32) -> io::Result<String>,
) -> io::Result<Vec<u32>> {
    let mut ancestry = vec![pid];
    let mut current = pid;
    loop {
        let stat = match read_stat(current) {
            Ok(stat) => stat,
            Err(e)
                if current != pid
                    && matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                    ) =>
            {
                ancestry.pop();
                return Ok(ancestry);
            }
            Err(e) => return Err(e),
        };
        let parent = parent_pid(&stat).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("/proc/{current}/stat has no parent pid: {stat:?}"),
            )
        })?;
        if parent == 0 {
            return Ok(ancestry);
        }
        ancestry.push(parent);
        current = parent;
    }
}

/// The parent pid in the contents of `/proc/<pid>/stat`: the fourth field.
/// The second, the command name in parentheses, may itself contain spaces
/// and parentheses, so the fields are counted from the last `)`
/// (proc_pid_stat(5), man-pages 6.20).
fn parent_pid(stat: &str) -> Option<u32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// The command line of process `pid`. Empty for one with none to show: a
/// zombie (see `argv`), or one gone since its pid was read, as
/// `ancestry_from` takes an ancestor gone.
pub fn command_line(pid: u32) -> io::Result<Vec<String>> {
    match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(cmdline) => Ok(argv(&cmdline)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The arguments in the contents of `/proc/<pid>/cmdline`: each one ends in
/// a null byte (proc_pid_cmdline(5), man-pages 6.20). Bytes that are not
/// UTF-8 are replaced, since the arguments are only shown.
/// A zombie's file is empty (same page).
fn argv(cmdline: &[u8]) -> Vec<String> {
    if cmdline.is_empty() {
        return Vec::new();
    }
    cmdline
        .strip_suffix(b"\0")
        .unwrap_or(cmdline)
        .split(|&byte| byte == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_is_gone_has_no_command_line() {
        // No process has this pid: pid_t is 32 bits and signed (glibc 2.44
        // `bits/typesizes.h`, `__PID_T_TYPE` is `__S32_TYPE`), so a pid
        // never exceeds `i32::MAX`.
        assert_eq!(command_line(u32::MAX).unwrap(), Vec::<String>::new());
        assert!(!command_line(std::process::id()).unwrap().is_empty());
    }

    const WRAPPER: u32 = 100;

    /// The ancestry of `pid` in a made-up process table of (pid, parent);
    /// a pid not in it reads as `error`.
    fn walked(pid: u32, table: &[(u32, u32)], error: io::ErrorKind) -> io::Result<Vec<u32>> {
        ancestry_from(pid, |pid| match table.iter().find(|(p, _)| *p == pid) {
            Some((_, parent)) => Ok(format!("{pid} (made up) S {parent} 1 1 0")),
            None => Err(io::Error::from(error)),
        })
    }

    #[test]
    fn the_walk_ends_at_the_first_process() {
        let table = [(30, 20), (20, 1), (1, 0)];
        let ancestry = walked(30, &table, io::ErrorKind::NotFound).unwrap();
        assert_eq!(ancestry, [30, 20, 1]);
    }

    #[test]
    fn an_unreadable_ancestor_ends_the_walk_and_is_left_out() {
        let table = [(30, 20), (20, 10)];
        for error in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            assert_eq!(walked(30, &table, error).unwrap(), [30, 20]);
        }
        // Other errors are not taken as a hidden process.
        assert!(walked(30, &table, io::ErrorKind::InvalidData).is_err());
    }

    #[test]
    fn an_unreadable_caller_is_an_error() {
        for error in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            assert!(walked(30, &[], error).is_err());
        }
    }

    #[test]
    fn a_stat_with_no_parent_is_an_error() {
        let ancestry = ancestry_from(30, |_| Ok("30 (made up)".to_owned()));
        assert_eq!(ancestry.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    fn shown(ancestry: &[u32]) -> Vec<u32> {
        shown_chain(ancestry, Some(WRAPPER))
    }

    #[test]
    fn the_chain_leaves_out_the_shell_the_wrapper_runs() {
        // ssh (caller) ← git ← zsh ← wrapper ← terminal
        assert_eq!(shown(&[4, 3, 2, WRAPPER, 1]), [3, 4]);
    }

    #[test]
    fn a_caller_run_by_the_wrapper_directly_is_shown() {
        assert_eq!(shown(&[4, WRAPPER, 1]), [4]);
        // ssh ← zsh ← wrapper: zsh is the shell, ssh the caller.
        assert_eq!(shown(&[4, 2, WRAPPER, 1]), [4]);
    }

    #[test]
    fn a_caller_outside_the_wrapper_or_asked_by_the_askpass_is_named_alone() {
        assert_eq!(shown(&[WRAPPER, 1]), [WRAPPER]);
        assert_eq!(shown(&[4, 3, 1]), [4]);
        assert_eq!(shown_chain(&[4, 3, 2, WRAPPER, 1], None), [4]);
    }

    #[test]
    fn the_parent_pid_is_read_after_the_command_name() {
        assert_eq!(parent_pid("42 (ssh) S 41 42 41 0 -1"), Some(41));
        assert_eq!(parent_pid("42 (a) b (c) S 7 42 41 0 -1"), Some(7));
        assert_eq!(parent_pid("42 (ssh"), None);
    }

    #[test]
    fn arguments_are_split_at_null_bytes() {
        assert_eq!(
            argv(b"ssh\0git@example.org\0git-receive-pack 'demo.git'\0"),
            ["ssh", "git@example.org", "git-receive-pack 'demo.git'"]
        );
        assert_eq!(argv(b"a\0\0b\0"), ["a", "", "b"]);
        assert_eq!(
            argv(b"title set by the process"),
            ["title set by the process"]
        );
        assert_eq!(argv(b"caf\xe9\0"), ["caf\u{fffd}"]);
        assert_eq!(argv(b""), Vec::<String>::new());
    }
}
