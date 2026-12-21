# For fish: as sshure.sh, run this interactive shell inside `sshure wrap`
# unless sshure has started a program on its terminal already and that
# wrapper still runs, and only when its arguments just make it interactive
# or a login shell and its program is still at its path.
if isatty stdin; and isatty stdout
    and begin
        test "$SSHURE_WRAPPED_TTY" != (tty)
        or test -z "$SSHURE_WRAPPER_PID"
        or not test -d /proc/$SSHURE_WRAPPER_PID
    end
    set -l __sshure_args (string split0 < /proc/$fish_pid/cmdline)[2..]
    set -l __sshure_shell (status fish-path)
    if not string match -qrv -- '^(-[il]+|--login|--interactive)$' $__sshure_args
        and test -x "$__sshure_shell"
        exec @sshure@ wrap -- $__sshure_shell $__sshure_args
    end
end
