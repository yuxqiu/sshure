//! The marks `sshure wrap` gives its program, which tell `sshure
//! shell-init` that the shell's terminal is wrapped already, the one a
//! person sets to keep shells from being wrapped, and the terminal facts
//! both read: which terminal a descriptor is, and whether it can show a
//! prompt.

use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

/// The variable that tells the program which terminal the wrapper runs it
/// on (the pty's path, as `tty` prints it), so a shell can tell whether its
/// own terminal is wrapped already (`sshure shell-init`): inside tmux, a pane is a
/// terminal of its own, though it inherits the variable.
pub const WRAPPED_TTY_VARIABLE: &str = "SSHURE_WRAPPED_TTY";

/// The variable that names the wrapper's process alongside
/// `WRAPPED_TTY_VARIABLE`: the terminal counts as wrapped only while that
/// process runs. A pty's number is given out again once it is free, so a
/// tmux pane that inherited the variables from a terminal since closed can
/// get the same path.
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

/// The device number of the terminal this process's environment names
/// as wrapped (`WRAPPED_TTY_VARIABLE`), while the wrapper it names
/// (`WRAPPER_PID_VARIABLE`) still runs.
pub(crate) fn wrapped_terminal_here() -> Option<u64> {
    let running = std::env::var(WRAPPER_PID_VARIABLE)
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok())
        .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).is_dir());
    if !running {
        return None;
    }
    std::env::var_os(WRAPPED_TTY_VARIABLE).and_then(|tty| terminal_device_at(Path::new(&tty)))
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
