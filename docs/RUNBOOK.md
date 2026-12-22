# Runbook

## Build and test

```
nix develop -c cargo test
nix develop -c cargo clippy --all-targets -- -D warnings
nix develop -c cargo fmt
```

`nix develop` with no command gives an interactive shell. The first run
installs the pinned toolchain into `~/.rustup` (about 750 MB). The first
build with libghostty-vt downloads its release tarball and compiles it with
Zig (a minute or more).

## Check a prompt over a real full-screen program

`tests/full_screen_program.rs` wraps a real program at 120x40, puts a
prompt over it, answers `y`, checks the screen is restored, resizes to
90x30 with a prompt up, answers `n`, and checks the prompt is gone and the
wrapper closed its channel to the agent on exit. It stands in for the
agent itself. It fails on any of these and prints each screen.

```
SSHURE_CHECK_COMMAND='claude' nix develop -c \
    cargo test --test full_screen_program -- --ignored --nocapture
```

Run it from a normal terminal (not from inside the program being checked):
the program gets the caller's environment, without `SSH_CONNECTION`, so
it also runs from an SSH session. Any full-screen program works,
e.g. `SSHURE_CHECK_COMMAND='vim Cargo.toml'`. A program that keeps drawing
while idle never settles, and the check times out naming the step.

## Build the package

```
nix build            # result/bin/sshure; runs the test suite in the sandbox
nix flake check --max-jobs 1   # the checks CI runs, that build among them
                                # (nix/checks.nix, each described there)
```

`--max-jobs 1` keeps the package and Clippy builds from running side by
side, which can fill a small `/tmp`. CI runs `nix flake check --print-build-logs`
without it.

The package is in `nix/package.nix`, the Home Manager module in
`nix/modules/`, the
checks in `nix/checks.nix`. The module check evaluates a Home Manager home with sshure on and
checks the user service it makes. When
`Cargo.lock` moves the libghostty-rs commit, update
`cargoLock.outputHashes` in `nix/package.nix` (set it to `lib.fakeHash`,
build, copy the hash Nix reports). The `ghostty-version` check fails when
the bindings build another libghostty-vt release than `ghosttyVersion`
names; then update `ghosttyVersion` and both tarball hashes
(`nix store prefetch-file --unpack --json <url>`).

## Release

Set `version` in `Cargo.toml`, then publish a GitHub release tagged
`vX.Y.Z`. The Release workflow (`.github/workflows/release.yml`) checks the
tag against `Cargo.toml`, builds on Ubuntu 22.04 (x86_64 and aarch64, so the
binary needs glibc 2.35 or newer), runs `sshure --help` as a smoke test,
and attaches
`sshure-vX.Y.Z-<arch>-linux.tar.gz` and its `.sha256`. To rebuild a
release, run the workflow by hand with its tag:

```
gh workflow run release.yml --ref master -f tag=vX.Y.Z
```

A local `cargo build` while HEAD carries a release tag fails in
libghostty-vt's build (`docs/DECISIONS.md`, "Build, packaging, CI and
release"); set `CARGO_TARGET_DIR` to a directory outside the repository.

The workflows name each action by commit, with its tag in a comment. To
move one to a newer tag, look the commit up and replace both:

```
git ls-remote --tags https://github.com/actions/checkout v7.0.1
```

## Run the agent by hand

With a throwaway key (`ssh-keygen -t ed25519 -f demo-key`) or your own.
The agent uses `$XDG_RUNTIME_DIR/sshure/`, so stop a running sshure
service first (`systemctl --user stop sshure`), or the agent refuses to
start.

```
nix develop -c cargo build
SSH_ASKPASS=ssh-askpass ./target/debug/sshure agent > agent.env 2> agent.log &
# agent.log takes its messages, which would land on the wrapped screen.
# agent.env holds the SSH_AUTH_SOCK line once the agent listens.
until [ -s agent.env ]; do sleep 0.1; done
. ./agent.env
ssh-add -c demo-key          # sshure drops -c and asks itself
./target/debug/sshure wrap -- "$SHELL"
# inside: echo hi > note.txt; ssh-keygen -Y sign -U -f demo-key.pub -n file note.txt
```

`sshure agent` starts `ssh-agent` itself, at
`$XDG_RUNTIME_DIR/sshure/backend.sock`; `--backend-socket <path>` uses
one already running instead. Outside a wrapper the askpass window asks.
Refusals and their reasons go to the agent's standard error. `kill %1`
(SIGTERM) stops the agent and its `ssh-agent` and removes their sockets.

## Check signing from Claude Code

`claude_code_signs_through_the_prompt` in `tests/claude_code.rs` runs a real
`ssh-agent` and `sshure agent`, then `claude -p` inside `sshure wrap`,
asking it to sign a file with its Bash tool. It answers `y` and checks
that the signature verifies, then does the same with `n` and checks
that the request was refused and logged.

```
SSHURE_CHECK_CLAUDE="$(command -v claude) --strict-mcp-config" \
    nix develop -c cargo test --test claude_code -- --ignored
```

Claude Code gets only `PATH`, `TERM`, `HOME` (for its login),
`XDG_RUNTIME_DIR` (a test directory), and from the wrapper
`SSH_AUTH_SOCK` (the socket it got from the test's sshure for its
terminal), `SSHURE_WRAPPED_TTY` and `SSHURE_WRAPPER_PID`, so the calling
session's `CLAUDE*` variables do not reach it.

## Mutation checks

To see a test fail without the code it covers, change the code, run the
test, and restore the file. If you restore it with `mv`, the file keeps
its old mtime, which is earlier than the last build, so cargo reuses the
mutated binary. `touch` the file after restoring it.
