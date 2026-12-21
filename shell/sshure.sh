# For bash and zsh: run this interactive shell inside `sshure wrap`, unless
# the terminal it runs in is one sshure has started a program on already
# (SSHURE_WRAPPED_TTY, which `sshure wrap` sets to its pty, or to the
# terminal when it cannot wrap it) and that wrapper still runs
# (SSHURE_WRAPPER_PID). A tmux pane is a terminal of its own, so its shell
# is wrapped too, also when it gets the pty number of a wrapped terminal
# since closed. `@sshure@` is the sshure binary.
#
# The shell starts again with the same arguments, so only a shell whose
# arguments just make it interactive or a login shell is wrapped: one
# given a command or an rcfile (`bash -ic ...`, `nix develop`) would run
# them twice, and is left as it is. So is a shell whose program is no
# longer at its path (replaced by an upgrade since it started: the link
# reads `<path> (deleted)`), which the wrapper could not start again.
if [ -t 0 ] && [ -t 1 ] \
  && { [ "${SSHURE_WRAPPED_TTY-}" != "$(tty)" ] \
    || [ -z "${SSHURE_WRAPPER_PID-}" ] \
    || [ ! -d "/proc/$SSHURE_WRAPPER_PID" ]; } \
  && ! tr '\0' '\n' < /proc/$$/cmdline | tail -n +2 \
    | grep -qvxE -- '-[il]+|--login|--interactive' \
  && __sshure_shell=$(readlink /proc/$$/exe) && [ -x "$__sshure_shell" ]; then
  # Unquoted, so each argument is a word of its own (zsh too splits a
  # command substitution); none holds a space, as the line above checked.
  exec @sshure@ wrap -- "$__sshure_shell" \
    $(tr '\0' '\n' < /proc/$$/cmdline | tail -n +2)
fi
unset __sshure_shell
