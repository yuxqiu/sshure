//! Who asks: the process that connected to the agent and its ancestors,
//! as the question names them.

use std::io;

/// The processes whose command lines the question names, outermost first,
/// ending with the caller. `ancestry` starts with the caller and goes up
/// through its parents; `wrapper` is the process of the wrapper that asks,
/// if a wrapper does (one that started the caller, `proc::Ancestry::started_by`).
/// The chain ends below a parent `/proc` would not show (a `sudo` between
/// the caller and its shell), where `proc::ancestry` stops.
///
/// With the wrapper among the ancestors, the chain runs from the caller up
/// to the wrapper's direct child, which is left out (it is the shell the
/// wrapper runs, the same in every prompt) unless it is the caller.
/// Otherwise (the askpass asks) it is the caller alone.
pub(crate) fn shown_chain(ancestry: &[u32], wrapper: Option<u32>) -> Vec<u32> {
    let position =
        wrapper.and_then(|wrapper| (1..ancestry.len()).find(|&i| ancestry[i] == wrapper));
    let shown = position.map_or(1, |position| (position - 1).max(1));
    ancestry[..shown].iter().rev().copied().collect()
}

/// The command line of process `pid`. Empty for one with none to show: a
/// zombie (see `argv`), or one gone since its pid was read, as
/// `proc::ancestry` takes an ancestor gone.
pub(crate) fn command_line(pid: u32) -> io::Result<Vec<String>> {
    match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(cmdline) => Ok(argv(&cmdline)),
        Err(e) if crate::proc::is_gone(&e) => Ok(Vec::new()),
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
        assert_ne!(
            command_line(std::process::id()).unwrap(),
            Vec::<String>::new()
        );
    }

    fn shown(ancestry: &[u32]) -> Vec<u32> {
        shown_chain(ancestry, Some(WRAPPER))
    }

    const WRAPPER: u32 = 100;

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
    fn arguments_that_are_not_utf8_are_shown_replaced() {
        assert_eq!(argv(b"caf\xe9\0\0"), ["caf\u{fffd}", ""]);
    }
}
