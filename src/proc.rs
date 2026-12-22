//! What the agent and `shell-init` both read from `/proc`, one way for
//! both: a process's ancestors (and whether a wrapper is among them), its
//! arguments, and whether a read failed because the process is gone. Each
//! caller reads `cmdline` itself, with its own rule for a process that is
//! gone: the agent shows a caller gone as an empty command line, and
//! `shell-init` takes its own shell gone as an error.

use std::io;

/// A process and its parents, as `/proc` shows them ([`ancestry`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ancestry {
    /// The process first, then its parents, as far as the walk went.
    pub(crate) pids: Vec<u32>,
    /// Where the walk stopped.
    pub(crate) end: WalkEnd,
}

/// Where a walk up a process's parents stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkEnd {
    /// At the first process of the pid namespace (`FIRST_PROCESS`), or at
    /// a process whose parent pid reads 0 because its parent is outside
    /// the namespace, as a process that entered it (`nsenter`) has
    /// (getppid(2), man-pages 6.20, says so of `getppid`; the same of
    /// `stat` `[unverified]`). No parent is left out.
    Top,
    /// Below a parent this process cannot read: with `/proc` mounted
    /// `hidepid=1` or `2`, other users' `/proc/<pid>` files are
    /// unreadable or hidden (proc(5), man-pages 6.20), or the parent
    /// exited during the walk. Any parent above is left out.
    Unread,
}

/// Whether a wrapper started a process, as its [`Ancestry`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartedBy {
    /// The wrapper is among the process's parents, or is the process.
    Wrapper,
    /// The wrapper is not, and no parent is left out.
    Other,
    /// The wrapper is not among the parents read, and some are left out.
    CannotTell,
}

impl Ancestry {
    /// Whether `wrapper` (a `sshure wrap` process) started this process.
    /// The agent asks a terminal about the callers its wrapper started, and
    /// `shell-init` leaves a shell its wrapper started as it is. A program
    /// that left the process tree on purpose (an editor that detaches, a
    /// daemon, a tmux server) or was started by another process (a
    /// container's runtime) has it no longer.
    pub(crate) fn started_by(&self, wrapper: u32) -> StartedBy {
        if self.pids.contains(&wrapper) {
            StartedBy::Wrapper
        } else if self.end == WalkEnd::Unread {
            StartedBy::CannotTell
        } else {
            StartedBy::Other
        }
    }
}

/// The pid of the first process of a pid namespace, its init: its parent
/// pid reads 0 there, as its parent is the kernel's or outside the
/// namespace (pid_namespaces(7), man-pages 6.20). Its own `stat` is not
/// read, since with `hidepid=1` or `2` other users cannot read it
/// (proc(5), man-pages 6.20).
const FIRST_PROCESS: u32 = 1;

/// `pid` and its parents, ending at the first process, at a process whose
/// parent pid reads 0, or below the first parent this process cannot read
/// ([`WalkEnd`]). `pid` itself must be readable.
pub(crate) fn ancestry(pid: u32) -> io::Result<Ancestry> {
    ancestry_from(pid, |pid| std::fs::read(format!("/proc/{pid}/stat")))
}

/// As [`ancestry`], with each process's `/proc/<pid>/stat` read by
/// `read_stat`.
fn ancestry_from(
    pid: u32,
    mut read_stat: impl FnMut(u32) -> io::Result<Vec<u8>>,
) -> io::Result<Ancestry> {
    let mut pids = vec![pid];
    let mut current = pid;
    loop {
        let stat = match read_stat(current) {
            Ok(stat) => stat,
            Err(e)
                if current != pid
                    && (is_gone(&e) || e.kind() == io::ErrorKind::PermissionDenied) =>
            {
                pids.pop();
                return Ok(Ancestry {
                    pids,
                    end: WalkEnd::Unread,
                });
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
        if parent != 0 {
            pids.push(parent);
        }
        if parent == 0 || parent == FIRST_PROCESS {
            return Ok(Ancestry {
                pids,
                end: WalkEnd::Top,
            });
        }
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
pub(crate) fn is_gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

/// The arguments in the contents of `/proc/<pid>/cmdline`: each one ends in
/// a null byte, and an empty argument is one too (proc_pid_cmdline(5),
/// man-pages 6.20). A process that rewrote its command line may leave the
/// last null byte out. A zombie's file is empty (same page).
pub(crate) fn arguments(cmdline: &[u8]) -> Vec<&[u8]> {
    if cmdline.is_empty() {
        return Vec::new();
    }
    cmdline
        .strip_suffix(b"\0")
        .unwrap_or(cmdline)
        .split(|&byte| byte == 0)
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A walk up `pids` that stopped at `end`.
    pub(crate) fn walk_that_stopped(pids: &[u32], end: WalkEnd) -> Ancestry {
        Ancestry {
            pids: pids.to_vec(),
            end,
        }
    }

    /// The ancestry of `pid` in a made-up process table of (pid, parent);
    /// a pid not in it reads as `error`.
    fn walked(pid: u32, table: &[(u32, u32)], error: io::ErrorKind) -> io::Result<Ancestry> {
        ancestry_from(pid, |pid| match table.iter().find(|(p, _)| *p == pid) {
            Some((_, parent)) => Ok(format!("{pid} (made up) S {parent} 1 1 0").into_bytes()),
            None => Err(io::Error::from(error)),
        })
    }

    #[test]
    fn the_walk_ends_at_the_first_process() {
        // The first process's own stat is not read: other users may not.
        let table = [(30, 20), (20, 1)];
        for error in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            let ancestry = walked(30, &table, error).unwrap();
            assert_eq!(ancestry.pids, [30, 20, 1]);
            assert_eq!(ancestry.end, WalkEnd::Top);
        }
        // Begun at the first process.
        let first = walked(1, &[(1, 0)], io::ErrorKind::NotFound).unwrap();
        assert_eq!((&first.pids[..], first.end), (&[1][..], WalkEnd::Top));
        // One whose parent is outside its pid namespace.
        let entered = walked(30, &[(30, 20), (20, 0)], io::ErrorKind::NotFound).unwrap();
        assert_eq!(
            (&entered.pids[..], entered.end),
            (&[30, 20][..], WalkEnd::Top)
        );
    }

    #[test]
    fn an_unreadable_ancestor_ends_the_walk_and_is_left_out() {
        let table = [(30, 20), (20, 10)];
        for error in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            let ancestry = walked(30, &table, error).unwrap();
            assert_eq!(ancestry.pids, [30, 20]);
            assert_eq!(ancestry.end, WalkEnd::Unread);
        }
        // An ancestor reaped between opening its stat and reading it.
        let reaped = ancestry_from(30, |pid| match pid {
            30 => Ok(b"30 (made up) S 20 1 1 0".to_vec()),
            _ => Err(io::Error::from_raw_os_error(
                rustix::io::Errno::SRCH.raw_os_error(),
            )),
        });
        let reaped = reaped.unwrap();
        assert_eq!((&reaped.pids[..], reaped.end), (&[30][..], WalkEnd::Unread));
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

    const WRAPPER: u32 = 100;

    fn started_by(pids: &[u32], end: WalkEnd) -> StartedBy {
        walk_that_stopped(pids, end).started_by(WRAPPER)
    }

    #[test]
    fn a_wrapper_started_only_the_processes_it_is_an_ancestor_of() {
        use StartedBy::*;
        use WalkEnd::*;
        // ssh ← git ← zsh ← wrapper ← terminal.
        assert_eq!(started_by(&[4, 3, 2, WRAPPER, 1], Top), Wrapper);
        // A caller in a session of its own is still its parent's child.
        assert_eq!(started_by(&[4, WRAPPER, 1], Top), Wrapper);
        // Reparented to the first process, or under a container runtime.
        assert_eq!(started_by(&[4, 1], Top), Other);
        assert_eq!(started_by(&[4, 3, 1], Top), Other);
        // The wrapper itself counts as its own.
        assert_eq!(started_by(&[WRAPPER, 1], Top), Wrapper);
        // Found below a parent left out, or not found with one left out.
        assert_eq!(started_by(&[4, WRAPPER], Unread), Wrapper);
        assert_eq!(started_by(&[4, 3], Unread), CannotTell);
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
        assert_eq!(
            ancestry.unwrap().pids[..2],
            [child.id(), std::process::id()]
        );
    }

    #[test]
    fn arguments_are_split_at_null_bytes_and_empty_ones_kept() {
        let arguments = |cmdline: &'static [u8]| arguments(cmdline);
        assert_eq!(
            arguments(b"ssh\0git@example.org\0git-receive-pack 'demo.git'\0"),
            [
                &b"ssh"[..],
                b"git@example.org",
                b"git-receive-pack 'demo.git'"
            ]
        );
        assert_eq!(arguments(b"bash\0-l\0\0"), [&b"bash"[..], b"-l", b""]);
        assert_eq!(arguments(b"a\0\0b\0"), [&b"a"[..], b"", b"b"]);
        assert_eq!(
            arguments(b"title set by the process"),
            [&b"title set by the process"[..]]
        );
        assert_eq!(arguments(b""), Vec::<&[u8]>::new());
    }
}
