# sshure

An SSH agent proxy that asks "are you sshure?" before every use of a key. It
draws the prompt inside the terminal the request came from, so it works in
any terminal, local or remote, even over a full-screen program. Each
`sshure wrap` gets a socket of its own from the agent and gives it to its
program as `SSH_AUTH_SOCK`; a client that uses the agent's own socket
(a desktop app started outside a wrapped shell) is asked in the desktop
`ssh-askpass` window. See `docs/HANDOFF.md` for status and the plan, and
`docs/DECISIONS.md` for why it is built this way.

## Layout

One binary, three subcommands:

- `sshure agent`: the agent clients talk to (`SSH_AUTH_SOCK`). It forwards
  every request to a backend `ssh-agent` (which it can start itself) and
  asks for confirmation before each signature, and before keys are
  removed or the agent locked.
- `sshure wrap -- <shell>`: runs the shell in a pseudo-terminal it owns,
  keeps a model of the screen, and draws the prompt when the agent asks.
- `sshure session-socket`: prints the `SSH_AUTH_SOCK` a shell's startup
  files set (a forwarded agent, a wrapped terminal's socket, or the
  agent's own).

The code lives in a library (`src/lib.rs`); `src/main.rs` is only the
command line. Integration tests use the library for what agent and wrapper
share rather than restating it: `agent_protocol` (the SSH agent wire
format and message numbers), `socket_dir` (where the sockets are) and
`terminal_protocol` (registering a terminal, and the request and answer).

## Build and test

Use the flake's dev shell. It provides rustup, which installs the Rust
version pinned in `rust-toolchain.toml` (with clippy, rustfmt and
rust-analyzer), plus Zig, the `cc` linker and the tools the integration
tests run (`less`, `sh`, `bash`, `zsh`, `fish`, and OpenSSH's `ssh-agent`,
`ssh-add` and `ssh-keygen`):

```
nix develop -c cargo test
nix develop -c cargo clippy --all-targets -- -D warnings
nix develop -c cargo fmt
```

## Rules

- Keep decisions in plain functions without I/O, and test them directly:
  choosing which processes a question names, decoding keys into an answer,
  laying out the prompt for a screen size, building the askpass call. The
  I/O layers (sockets, the pty, `/proc`, spawning askpass) stay thin.
- Fail loudly. A request that cannot be shown to a person is refused with a
  logged reason, never approved. The one intended second path is the
  desktop askpass for clients of the agent's own socket
  (`docs/DECISIONS.md`); don't add others. In an SSH session a forwarded
  agent is kept, with a notice ("A forwarded agent is kept"): its
  requests never reach sshure.
- Pasted text never answers a prompt: only typed keys do.
- Integration tests drive the real thing: `sshure wrap` under a test pty
  read back through a libghostty-vt terminal, and `sshure agent` in front of
  a real `ssh-agent` with a throwaway key made in the test (`ssh-keygen`),
  signing with `ssh-keygen -Y sign`. Use made-up names and paths in tests.
- Test-only code (helpers, constants, impls) lives inside a `#[cfg(test)]
  mod tests`. Never put `#[cfg(test)]` on an item in production code; if
  another module's tests need a helper, make it visible from the owning
  `tests` module (`pub(in crate::...)`) and import it from there.
- This repo is meant to be public: no personal data, host names, local paths
  or private project names in code, docs or tests.
- Any non-obvious claim about OpenSSH, the kernel or a crate cites where it
  was checked (file and version), or is marked `[unverified]`.
