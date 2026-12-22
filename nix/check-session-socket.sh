#!/bin/sh
# Runs the SSH_AUTH_SOCK startup code Home Manager writes for sshure (bash
# file $1 and fish file $2, calling `sshure shell-init`; nushell file $3,
# calling `sshure session-socket`) over each case: check EXPECTED
# RUNTIME_DIR [VAR=VALUE...]; RUNTIME_DIR "-" leaves XDG_RUNTIME_DIR unset;
# EXPECTED "unset" is no SSH_AUTH_SOCK, which ssh takes as no agent. A
# terminal's socket is kept only while it is there: $r is a runtime
# directory whose sshure/terminal-1-2.sock is, and $e one where nothing
# is; $open is one other users may use, which is not used. Exits 1 on any wrong result.
bash_code=$1
fish_code=$2
nu_code=$3
fail=0
r=$(mktemp -d)
mkdir "$r/sshure"
ln -s "$r/sshure/agent.sock" "$r/sshure/terminal-1-2.sock"
e=$(mktemp -d)
open=$(mktemp -d)
chmod 777 "$open"
check() {
  expect=$1; runtime=$2; shift 2
  if [ "$runtime" != - ]; then set -- XDG_RUNTIME_DIR="$runtime" "$@"; fi
  got=$(env -i PATH="$PATH" code="$bash_code" "$@" bash -c '. "$code"; printf %s "${SSH_AUTH_SOCK-unset}"' 2>/dev/null)
  [ "$got" = "$expect" ] || { echo "FAIL bash $*: got '$got', want '$expect'"; fail=1; }
  got=$(env -i PATH="$PATH" HOME="${TMPDIR:-/tmp}" "$@" fish -c "source $fish_code; if set -q SSH_AUTH_SOCK; printf %s \"\$SSH_AUTH_SOCK\"; else; printf unset; end" 2>/dev/null)
  [ "$got" = "$expect" ] || { echo "FAIL fish $*: got '$got', want '$expect'"; fail=1; }
  got=$(env -i PATH="$PATH" HOME="${TMPDIR:-/tmp}" "$@" nu --no-config-file -c "source $nu_code; print --no-newline (\$env.SSH_AUTH_SOCK? | default unset)" 2>/dev/null)
  [ "$got" = "$expect" ] || { echo "FAIL nushell $*: got '$got', want '$expect'"; fail=1; }
}
check "$e/sshure/agent.sock" "$e"
check "$e/sshure/agent.sock" "$e" SSH_AUTH_SOCK=
check "$r/sshure/terminal-1-2.sock" "$r" SSH_AUTH_SOCK="$r/sshure/terminal-1-2.sock"
check "$r/sshure/terminal-1-2.sock" "$r/" SSH_AUTH_SOCK="$r/sshure/terminal-1-2.sock"
check "$e/sshure/agent.sock" "$e" SSH_AUTH_SOCK="$e/sshure/terminal-1-2.sock"
check "$e/sshure/agent.sock" "$e" SSH_AUTH_SOCK=/other
check /fwd "$e" SSH_AUTH_SOCK=/fwd SSH_CONNECTION="1 2 3 4"
check "$e/sshure/agent.sock" "$e" SSH_CONNECTION="1 2 3 4"
check "$r/sshure/terminal-1-2.sock" "$r" SSH_AUTH_SOCK="$r/sshure/terminal-1-2.sock" SSH_CONNECTION="1 2 3 4"
check "$e/sshure/agent.sock" "$e" SSH_AUTH_SOCK="$e/sshure/terminal-1-2.sock" SSH_CONNECTION="1 2 3 4"
check /fwd - SSH_AUTH_SOCK=/fwd SSH_CONNECTION="1 2 3 4"
check unset -
check unset relative
check unset "$open"
check unset relative SSH_AUTH_SOCK=/other
echo fail=$fail; exit $fail
