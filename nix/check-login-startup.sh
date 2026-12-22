# Runs a login bash, zsh and fish in a pty (util-linux `script`), in a
# home made of the Home Manager files given as $1 (`home-files`), whose
# login startup prints `login:` and the wrapped terminal and then ends the
# shell inside the wrapper. Fails unless each shell ran its login startup
# exactly once, inside the wrapper: so the shell the wrapper started was a
# login shell too. Each shell is started as a login program starts it,
# named `-bash`, `-zsh` or `-fish` with no arguments. The pty `script`
# makes has no size, which `sshure wrap` needs, so it is given one first.
# The wrapped fish ends itself with a signal, so a shell's exit status
# counts only when it ran out of time.
set -eu
files=$1
HOME=$(mktemp -d)
export HOME
cp -rL "$files"/. "$HOME"
chmod -R u+w "$HOME"
XDG_RUNTIME_DIR=$(mktemp -d)
chmod 700 "$XDG_RUNTIME_DIR"
export XDG_RUNTIME_DIR
export TERM=xterm-256color
unset SSH_AUTH_SOCK SSH_CONNECTION SSHURE_WRAPPED_TTY SSHURE_WRAPPER_PID SSHURE_NO_WRAP

for shell in bash zsh fish; do
  status=0
  out=$(SHELL=$(command -v bash) timeout 60 \
    script -qec "stty rows 24 cols 80; exec -a -$shell $shell" /dev/null </dev/null 2>&1) ||
    status=$?
  if [ "$status" = 124 ]; then
    echo "$shell did not end within 60 s:" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
  logins=$(printf '%s\n' "$out" | grep -c 'login:' || true)
  inside=$(printf '%s\n' "$out" | grep -c 'login:/dev/pts/' || true)
  if [ "$logins" != 1 ] || [ "$inside" != 1 ]; then
    echo "$shell did not run its login startup once, inside the wrapper:" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
done
