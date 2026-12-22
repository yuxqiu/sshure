# Developing sshure

```sh
nix develop -c cargo test
nix develop -c cargo clippy --all-targets -- -D warnings
nix develop -c cargo fmt
nix flake check --max-jobs 1   # the checks CI runs (nix/checks.nix,
                                # each described there)
```

`nix develop` provides rustup with the Rust pinned in
`rust-toolchain.toml`, Zig for libghostty-vt, and the programs the tests
run (`less`, `sh`, `bash`, `zsh`, `fish`, OpenSSH).

## How it fits together

One binary with four subcommands, its code in a library (`src/lib.rs`):

- `sshure agent` (`src/agent/`) listens at
  `$XDG_RUNTIME_DIR/sshure/agent.sock`, starts or connects to the backend
  agent, and passes every message on to it, asking before signatures,
  removals and locking.
- `sshure wrap` (`src/wrap/`) runs a program in a pty, keeps a model of
  the screen, and draws prompts over it. At start it asks the agent for
  a socket for its terminal (an agent extension message) and gives it to
  the program as `SSH_AUTH_SOCK`; the agent then sends it each request
  from that socket over the connection.
- `sshure shell-init` (`src/shell_init.rs`) prints the line a shell's
  startup file runs: with `--wrap <shell pid>` it starts an interactive
  shell on a terminal not wrapped yet again inside `sshure wrap`;
  otherwise it sets `SSH_AUTH_SOCK` to the socket
  `src/session_socket.rs` chooses.
- `sshure session-socket` prints that socket alone, for nushell. The
  Home Manager module writes the startup lines into each shell's startup
  files where Home Manager's own `sshAuthSock` would (see
  `docs/DECISIONS.md`, "Shell startup: `sshure shell-init` and
  `sshure session-socket`").
- The modules the integration tests use, rather than restating them,
  are listed in `AGENTS.md` ("Layout"). The
  wrapper's side of its channel is `src/wrap/channel.rs`.

Who asks is decided by the socket a request came to and the process that
sent it: a terminal's socket asks its wrapper about the processes the
wrapper started, while it takes requests; every other request (the
agent's own socket, a process that left the wrapper's tree, a wrapper
that is gone) goes to the desktop askpass (`askpass::NoTerminal` says
which).

## Tests

The integration tests run the real thing: `sshure wrap` under a test pty
read back through a libghostty-vt terminal (`tests/wrap.rs`, with a
stand-in agent; the shells' startup through `sshure shell-init` in
`tests/shell_init.rs`), and `sshure agent` in front of a real `ssh-agent` with a
throwaway key, signing with `ssh-keygen -Y sign` (`tests/agent.rs`). Two
ignored checks run by hand over real programs (`docs/RUNBOOK.md`).

## Smaller limits

The [guide](guide.md#known-limitations) lists the limits users meet.
These are smaller:

- After a prompt drawn on the program's own screen (over a full-screen
  program, or in a terminal without a free alternate screen), shell
  integration marks (OSC 133) are gone until the program redraws them.
- Under tmux, a prompt counts as drawn once tmux has it, since tmux
  answers `CSI c` itself (tmux 3.8 `input.c`, `INPUT_CSI_DA`).
- A key added with `ssh-add -c` through sshure is added without the
  confirm flag, so the backend does not ask a second time.

## More

- [docs/RUNBOOK.md](RUNBOOK.md): commands for checks by hand, the package,
  releases.
- [docs/DECISIONS.md](DECISIONS.md): why it is built this way.
- [docs/HANDOFF.md](HANDOFF.md): status and next steps.

The terminal screen is modelled with
[libghostty-vt](https://github.com/ghostty-org/ghostty) through its Rust
bindings, [libghostty-rs](https://github.com/uzaaft/libghostty-rs).
