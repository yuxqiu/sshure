//! Who asks: the process that connected to the agent and its ancestors,
//! as the question names them.

use std::io;

/// Whether `wrapper` started the caller whose `ancestry` this is (the
/// caller first, then its parents): it is in the ancestry. A
/// program that left the process tree on purpose (an editor that
/// detaches, a daemon) or was started by another process (a container's
/// runtime) has it no longer, and neither does a caller whose walk ended
/// at a process `/proc` would not show (`ancestry`).
pub fn started_by(ancestry: &[u32], wrapper: u32) -> bool {
    ancestry.contains(&wrapper)
}

/// The processes whose command lines the question names, outermost first,
/// ending with the caller. `ancestry` starts with the caller and goes up
/// through its parents; `wrapper` is the process of the wrapper that asks,
/// if a wrapper does (one that [`started_by`] the caller).
///
/// With the wrapper among the ancestors, the chain runs from the caller up
/// to the wrapper's direct child, which is left out (it is the shell the
/// wrapper runs, the same in every prompt) unless it is the caller.
/// Otherwise (the askpass asks) it is the caller alone.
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
    ancestry_from(pid, |pid| std::fs::read(format!("/proc/{pid}/stat")))
}

/// As [`ancestry`], with each process's `/proc/<pid>/stat` read by
/// `read_stat`.
fn ancestry_from(
    pid: u32,
    mut read_stat: impl FnMut(u32) -> io::Result<Vec<u8>>,
) -> io::Result<Vec<u32>> {
    let mut ancestry = vec![pid];
    let mut current = pid;
    loop {
        let stat = match read_stat(current) {
            Ok(stat) => stat,
            Err(e)
                if current != pid
                    && (is_gone(&e) || e.kind() == io::ErrorKind::PermissionDenied) =>
            {
                ancestry.pop();
                return Ok(ancestry);
            }
            Err(e) => return Err(e),
        };
        let parent = parent_pid(&stat).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "/proc/{current}/stat has no parent pid: {:?}",
                    String::from_utf8_lossy(&stat)
                ),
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
/// The second, the command name in parentheses, is written as the process
/// set it, unescaped (`do_task_stat` calls `proc_task_name(m, task,
/// false)`, Linux 6.18 fs/proc/array.c:589), so it may contain spaces,
/// parentheses and bytes that are not UTF-8. The fields are counted from
/// the last `)` (proc_pid_stat(5), man-pages 6.20), after which they are
/// ASCII.
fn parent_pid(stat: &[u8]) -> Option<u32> {
    let name_end = stat.iter().rposition(|&byte| byte == b')')?;
    let after_name = std::str::from_utf8(&stat[name_end + 1..]).ok()?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// Whether reading a `/proc/<pid>` file failed because the process is gone:
/// its directory is (`NotFound`), or it was reaped after the file was
/// opened, which the read reports as `ESRCH` (`proc_single_show` for
/// `stat`, `proc_pid_cmdline_read` for `cmdline`, Linux 6.18
/// fs/proc/base.c:800 and :393).
fn is_gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

/// The command line of process `pid`. Empty for one with none to show: a
/// zombie (see `argv`), or one gone since its pid was read, as
/// `ancestry_from` takes an ancestor gone.
pub fn command_line(pid: u32) -> io::Result<Vec<String>> {
    match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(cmdline) => Ok(argv(&cmdline)),
        Err(e) if is_gone(&e) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The arguments in the contents of `/proc/<pid>/cmdline`
/// (`proc::arguments`). Bytes that are not UTF-8 are replaced, since the
/// arguments are only shown.
fn argv(cmdline: &[u8]) -> Vec<String> {
    crate::proc::arguments(cmdline)
        .into_iter()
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
            Some((_, parent)) => Ok(format!("{pid} (made up) S {parent} 1 1 0").into_bytes()),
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
        // An ancestor reaped between opening its stat and reading it.
        let reaped = ancestry_from(30, |pid| match pid {
            30 => Ok(b"30 (made up) S 20 1 1 0".to_vec()),
            _ => Err(io::Error::from_raw_os_error(
                rustix::io::Errno::SRCH.raw_os_error(),
            )),
        });
        assert_eq!(reaped.unwrap(), [30]);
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
        let ancestry = ancestry_from(30, |_| Ok(b"30 (made up)".to_vec()));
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
    fn a_wrapper_started_only_the_callers_it_is_an_ancestor_of() {
        // ssh ← git ← zsh ← wrapper ← terminal.
        assert!(started_by(&[4, 3, 2, WRAPPER, 1], WRAPPER));
        // A caller in a session of its own is still its parent's child.
        assert!(started_by(&[4, WRAPPER, 1], WRAPPER));
        // Reparented to the first process, or under a container runtime.
        assert!(!started_by(&[4, 1], WRAPPER));
        assert!(!started_by(&[4, 3, 1], WRAPPER));
        // The wrapper itself counts as its own.
        assert!(started_by(&[WRAPPER, 1], WRAPPER));
    }

    #[test]
    fn the_parent_pid_is_read_after_the_command_name() {
        assert_eq!(parent_pid(b"42 (ssh) S 41 42 41 0 -1"), Some(41));
        assert_eq!(parent_pid(b"42 (a) b (c) S 7 42 41 0 -1"), Some(7));
        assert_eq!(parent_pid(b"42 (caf\xe9) S 41 42 41 0 -1"), Some(41));
        assert_eq!(parent_pid(b"42 (ssh"), None);
    }

    #[test]
    fn a_process_whose_name_is_not_utf8_has_an_ancestry() {
        use std::os::unix::ffi::OsStrExt;
        // The kernel names a process after the file it runs; this link's
        // name is not UTF-8.
        let sleep = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("sleep"))
            .find(|path| path.is_file())
            .expect("sleep is on PATH");
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        std::os::unix::fs::symlink(sleep, &link).unwrap();
        let mut child = std::process::Command::new(&link).arg("10").spawn().unwrap();
        let ancestry = ancestry(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(ancestry.unwrap()[..2], [child.id(), std::process::id()]);
    }

    #[test]
    fn arguments_that_are_not_utf8_are_shown_replaced() {
        assert_eq!(argv(b"caf\xe9\0\0"), ["caf\u{fffd}", ""]);
    }
}
