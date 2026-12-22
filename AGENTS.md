# sshure

An SSH agent proxy that asks "are you sshure?" before every use of a key. It
draws the prompt inside the terminal the request came from, so it works in
any terminal, local or remote, even over a full-screen program. Each
`sshure wrap` gets a socket of its own from the agent and gives it to its
program as `SSH_AUTH_SOCK`, and the terminal asks about the programs its
wrapper started. Every other client is asked in the desktop
`ssh-askpass` window: one of the agent's own socket (a desktop app
started outside a wrapped shell), one of a terminal's socket that left
the wrapper's process tree (`code .`, a daemon), and one still using a
closed terminal's socket, which becomes a link to the agent's own. See `docs/HANDOFF.md` for status and the plan, and
`docs/DECISIONS.md` for why it is built this way.

## Layout

One binary, three subcommands:

- `sshure agent`: the agent clients talk to (`SSH_AUTH_SOCK`). It forwards
  every request to a backend `ssh-agent` (which it can start itself) and
  asks for confirmation before each signature, and before keys are
  removed or the agent locked.
- `sshure shell-init <sh|bash|zsh|fish|nu>`: prints what a shell's
  startup file runs. It decides whether the shell starts again inside
  `sshure wrap` (with `--wrap`), and otherwise sets `SSH_AUTH_SOCK` (a
  forwarded agent, a wrapped terminal's socket, or the agent's own).
  For nushell, which cannot run printed code, it prints a JSON record
  that nushell's startup code acts on.
- `sshure wrap -- <program>`: runs the program in a pseudo-terminal it
  owns, keeps a model of the screen, and draws the prompt when the
  agent asks. It does not decide whether a shell should be wrapped
  (`shell-init` does); it checks only that it can draw prompts on its
  terminal, and otherwise runs the program without them.

The code lives in a library (`src/lib.rs`); `src/main.rs` is only the
command line. Integration tests use the library for what agent and wrapper
share rather than restating it: `agent_protocol` (the SSH agent wire
format and message numbers), `socket_dir` (where the sockets are),
`terminal_protocol` (registering a terminal, and the request and answer)
and `wrapped_terminal` (the variables that name a program's wrapper or
opt a shell out). The subcommands share `shell_syntax` (quoting for sh
and fish) the same way.

## Build and test

Use the flake's dev shell. It provides rustup, which installs the Rust
version pinned in `rust-toolchain.toml` (with clippy, rustfmt and
rust-analyzer), plus Zig, the `cc` linker and the tools the integration
tests run (`less`, `sh`, `bash`, `zsh`, `fish`, util-linux's `script`, and
OpenSSH's `ssh-agent`, `ssh-add` and `ssh-keygen`):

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
- Keep state small and APIs general:
  - Hold only state that cannot be derived. A value that follows from
    others is computed, and a choice is one enum, not several bools or
    an `Option<bool>`.
  - State lives with the code that decides with it. A type does not hold
    another's state only to pass calls through; the owner lends it
    (`&mut`) where it is needed.
  - Prefer one general function to one per case. Before adding a
    function, method or variant for a new case, see whether an existing
    one extends to cover it.
  - Name things by what they are in the domain, so a reader follows a
    call without opening it.
- Fail loudly. A request that cannot be shown to a person is refused with a
  logged reason, never approved. The one intended second path is the
  desktop askpass, for every client its terminal's wrapper did not start
  (`docs/DECISIONS.md`, "Which callers a terminal asks, and a closed
  terminal's socket"); don't add others. In an SSH session a forwarded
  agent is kept, without a notice ("Where a program's requests go
  without prompts"): its requests never reach sshure.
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
