# Developing sshure

```sh
nix develop -c cargo test
nix develop -c cargo clippy --all-targets -- -D warnings
nix develop -c cargo fmt
nix flake check --max-jobs 1   # the checks CI runs: build, tests, Clippy,
                                # rustfmt, version checks, the Home Manager
                                # module and its startup code (session-socket)
```

`nix develop` provides rustup with the Rust pinned in
`rust-toolchain.toml`, Zig for libghostty-vt, and the programs the tests
run (`less`, `sh`, `bash`, `zsh`, `fish`, OpenSSH).

## How it fits together

One binary with three subcommands, its code in a library (`src/lib.rs`):

- `sshure agent` (`src/agent/`) listens at
  `$XDG_RUNTIME_DIR/sshure/agent.sock`, starts or connects to the backend
  agent, and passes every message on to it, asking before signatures,
  removals and locking.
- `sshure wrap` (`src/wrap/`) runs a program in a pty, keeps a model of
  the screen, and draws prompts over it. At start it asks the agent for
  a socket for its terminal (an agent extension message) and gives it to
  the program as `SSH_AUTH_SOCK`; the agent then sends it each request
  from that socket over the connection.
- `sshure session-socket` (`src/session_socket.rs`) prints the socket a
  shell's startup files set as `SSH_AUTH_SOCK`; the Home Manager module
  runs it through Home Manager's `sshAuthSock`, which places it in each
  shell's startup files (see `docs/DECISIONS.md`, "Sessions get
  `SSH_AUTH_SOCK` from `sshure session-socket` ...").
- What both share: `src/agent_protocol.rs` (the SSH agent wire format
  and message numbers), `src/socket_dir.rs` (where the sockets are) and
  `src/terminal_protocol.rs` (registering a terminal, and the request and
  answer). The wrapper's side of its channel is `src/wrap/channel.rs`.

Who asks is decided by the socket a request came to: a terminal's socket
asks its wrapper, the agent's own socket asks the desktop askpass.

## Tests

The integration tests run the real thing: `sshure wrap` under a test pty
read back through a libghostty-vt terminal (`tests/wrap.rs`, with a
stand-in agent), and `sshure agent` in front of a real `ssh-agent` with a
throwaway key, signing with `ssh-keygen -Y sign` (`tests/agent.rs`). Two
ignored checks run by hand over real programs (`docs/RUNBOOK.md`).

## Smaller limits

The README lists the limits users meet. These are smaller:

- Shell integration marks (OSC 133) in the rows a prompt covered are gone
  until the program redraws them.
- If a wrapper exits just as a prompt is drawn, the shell it was started
  from may show a few stray characters (such as `^[[?62;22c`), the
  terminal's late answer to the wrapper's `CSI c`.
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
