//! The mark `sshure wrap` gives its program, which tells `sshure
//! shell-init` which wrapper may have started the shell already, the one
//! a person sets to keep shells from being wrapped, and the terminal facts
//! both read: which terminal a descriptor is, and whether it can show a
//! prompt.

use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

/// The variable that names the wrapper's process to the program it runs,
/// so `sshure shell-init` can leave a shell that wrapper started
/// (`proc::Ancestry::started_by`). Its descendants inherit it, and so do
/// programs that leave its process tree (a tmux server, whose panes are
/// terminals of their own): a shell is left as it is only when the wrapper
/// is among its parents.
pub const WRAPPER_PID_VARIABLE: &str = "SSHURE_WRAPPER_PID";

/// The variable that, set and not empty, keeps `sshure shell-init` from
/// wrapping the shell: for one shell (`SSHURE_NO_WRAP=1 zsh`), or every
/// pane of a tmux server (`set-environment -g`, which new panes inherit:
/// tested with tmux 3.8). Such a shell's programs are asked in the askpass
/// window.
pub const NO_WRAP_VARIABLE: &str = "SSHURE_NO_WRAP";

/// The device number of the terminal open on `fd`, encoded as `stat`
/// gives `st_rdev`. A terminal opened through `/dev/tty` gives the
/// terminal it stands for, where `stat` and `ttyname` give `/dev/tty`
/// itself (`TIOCGDEV`: Linux 6.18 `include/uapi/asm-generic/ioctls.h`,
/// and `drivers/tty/tty_io.c`, `tty_ioctl`, which encodes `real_tty`'s
/// number with `new_encode_dev`; measured equal to `st_rdev` of the pts).
pub(crate) fn terminal_device(fd: impl AsFd) -> std::io::Result<u64> {
    use rustix::ioctl::{Getter, ioctl, opcode};
    const TIOCGDEV: rustix::ioctl::Opcode = opcode::read::<u32>(b'T', 0x32);
    // SAFETY: TIOCGDEV is `_IOR('T', 0x32, unsigned int)`: the kernel
    // writes one unsigned int, the `u32` the getter holds.
    let device = unsafe { ioctl(fd, Getter::<TIOCGDEV, u32>::new()) }?;
    Ok(u64::from(device))
}

/// Whether a terminal whose `TERM` is `term` can show a prompt: it names
/// a terminal, and not `dumb`, which takes no escape sequences (ncurses
/// terminfo `dumb`: no cursor addressing). A terminal that sets it (an
/// editor's shell buffer `[unverified]`) would show the prompt's
/// sequences as text and never answer the start query.
pub(crate) fn draws_prompts(term: Option<&std::ffi::OsStr>) -> bool {
    term.is_some_and(|term| !term.is_empty() && term != "dumb")
}

/// The process of the wrapper this process's environment names
/// (`WRAPPER_PID_VARIABLE`), while it still runs. A wrapper among a
/// shell's parents runs anyway; the check keeps one that has ended from
/// making a walk that left parents out `StartedBy::CannotTell`.
pub(crate) fn running_wrapper_here() -> Option<u32> {
    std::env::var(WRAPPER_PID_VARIABLE)
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|pid| Path::new(&format!("/proc/{pid}")).is_dir())
}

/// The device number of the terminal at `path` (a process's open file
/// in `/proc`, or a terminal's name), if it is one. Opened without
/// becoming a controlling terminal, and only when it is a character
/// device, so a pipe or file is never opened. Through the device number,
/// a terminal opened as `/dev/tty` is the one it stands for.
pub(crate) fn terminal_device_at(path: &Path) -> Option<u64> {
    use std::os::unix::fs::FileTypeExt;
    if !std::fs::metadata(path).is_ok_and(|m| m.file_type().is_char_device()) {
        return None;
    }
    let opened = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    terminal_device(&opened).ok()
}
