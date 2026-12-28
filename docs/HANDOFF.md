# Handoff

Last updated: 2026-12-28 04:25 UTC

## Current state

- **Module package from the consumer's `pkgs` (v0.1.6).** The Home Manager module's `package` default is `sshure pkgs` (flake.nix) on the `pkgs` it receives, with rust-overlay layered on for the toolchain only, so the consumer's overlays and pins reach sshure's dependencies; `packages.<system>` is unchanged.
- Committed since 0.1.4 (4d0cbe7): `sshure session-socket` is removed;
  `sshure shell-init nu` prints a JSON record nushell's startup code
  acts on, so nushell is wrapped like bash, zsh and fish. DECISIONS,
  "Shell startup: `sshure shell-init`", records why the wrap rule stays
  in `shell-init` and `wrap` only checks that it can draw prompts.
- Not committed: after the agent stops and starts again, an open
  terminal's wrapper registers with the new agent for the same socket
  path (`Registration::SameSocket`), so the terminal keeps asking
  (DECISIONS, "One socket per wrapped terminal", item 6). Tests,
  clippy and docs pass; the flake check passes.
- v0.1.0 to v0.1.4 are released. 0.1.4 shows text that does not read
  as itself as its escape
  (`\n`, `\u{1b}`, a backslash as `\\`) instead of `?` (DECISIONS,
  "Text from requests"); cutting and wrapping never split an escape or
  a grapheme cluster; the prompt and its answer keys are centred
  exactly; the prompt's layout is `src/wrap/prompt/layout.rs`.
- Steps 1 to 3 are implemented and pass their checks, and the package
  half of step 4 is done.
  - `sshure wrap -- CMD` draws the prompt over the running program. See
    `src/wrap/` and the decisions on the screen model (libghostty-vt),
    whole sequences, pausing, the prompt layout and key input.
  - `sshure agent` starts `ssh-agent` (or uses `--backend-socket`),
    listens at `$XDG_RUNTIME_DIR/sshure/agent.sock` and prints the
    `SSH_AUTH_SOCK` line. It asks before every signature and before keys
    are removed or the agent locked, and drops `-c` from keys added
    through it (`src/agent/`; `docs/DECISIONS.md`, "How the agent passes
    messages"). Each `sshure wrap` registers and gets a socket for its
    terminal ("One socket per wrapped terminal").
  - `nix build` builds the package and runs the tests in the sandbox.
    `nix develop` is the dev shell (`docs/RUNBOOK.md`).
  - Tests:
    - unit tests beside the code;
    - `tests/wrap.rs`, `tests/agent.rs`, `tests/shell_init.rs` and
      `tests/session_socket.rs` drive the real binaries (the agent with a
      real `ssh-agent` and a throwaway key);
    - two ignored checks run by hand over real programs:
      `full_screen_program` (any full-screen program; on the current
      drawing passed over `less` and vim 9.2 on 2026-12-21, over Claude
      Code 2.1.347 only before the blank-screen redesign) and
      `claude_code_signs_through_the_prompt` (passed with Claude Code
      2.1.347 before that redesign).
  - 107 review rounds (thermos, fresh sessions) found 522
    issues; their fixes are folded into the subject entries of
    `docs/DECISIONS.md` ("Review rounds"). Rounds 87 to 96 found
    low-severity bugs (fixed); round 97 found only code-quality issues;
    round 98 found a login-startup bug in the Home Manager module
    (fixed); rounds 99 and 100 found only quality and docs issues; round 101
    found low-severity issues (fixed); round 102 found two docs issues
    (fixed); rounds 103 to 107 found quality and docs issues (fixed). The owner
    stopped the loop after round 107: rounds 102 to 107 found no
    bugs. Owner
    decided: tmux panes stay wrapped (the guide names the hidden-pane wait;
    `SSHURE_NO_WRAP` opts out),
    `ssh -A` sessions are not wrapped, `argv[0]` stays dropped, and one
    rule picks the socket for shells and for programs `sshure wrap` runs
    without prompts (an inherited terminal socket is kept). Login shells
    are wrapped from their first startup line and restarted with `-l`
    (login files once, inside the wrapper); text-console login shells are
    not wrapped (owner: option C).
  - The redesign the owner asked for on 2026-12-21 is done: prompt
    colours, the agent starting its backend, a socket per wrapped
    terminal, the Home Manager module, and the README for users (each
    has its DECISIONS entry).
  - bash, zsh, fish and nushell run `sshure shell-init` at startup,
    which either starts the wrapper or sets `SSH_AUTH_SOCK`; nushell acts
    on the JSON record it prints. sshure's Home Manager module writes
    these lines itself (DECISIONS, "Shell startup: `sshure
    shell-init`").
  - A request that comes through a forwarded agent (`ssh -A`) names the
    host it came from by its key (owner's choice, its DECISIONS entry).
  - The README is a short front page; the details users need are in
    `docs/guide.md` (owner's request, "Docs for users and
    developers").
  - A prompt over a program on the main screen (a shell) is drawn on
    the alternate screen, so text from before the wrapper stays where it
    is ("Where a prompt is drawn: a free alternate screen, or a blank
    screen"). At start the wrapper asks the terminal whether it has an
    alternate screen ("The start query and the replies the terminal
    owes"). Every prompt stands on a blank screen, and an ending wrapper
    waits for replies still due ("How the wrapper ends").
  - Built on 2026-12-21 at the owner's request: typed input routed as
    whole pieces; `Session<C>` holding each request's reply handle and
    the replies due; one `Action<K>` for agent and wrapper; the wrapper's
    threads in `wrap/threads.rs`; a terminal asking only callers its
    wrapper started, others going to the askpass; a closed terminal's
    socket becoming a link to the agent's own; `sshure shell-init`
    replacing the shell hooks; DECISIONS folded into one entry per
    subject (34 entries). The repaint no longer restores tab stops or
    modifyOtherKeys, which no prompt changes.
  - Owner's answers of 2026-12-21 are in: a forwarded agent is kept, silently
    ("Where a program's requests go without prompts") and the agent
    keeps running when short of descriptors or threads (its own entry).
  - `the_startup_line_leaves_a_shell_given_a_command_alone` failed once in
    about thirty full runs and was not reproduced; it now prints its
    status and screen on failure, and the harness now reads a program's
    output to its end after the exit, a likely cause (DECISIONS, "Shell
    startup: `sshure shell-init`", Open).
  - `README.md` for people; CI (`.github/workflows/ci.yml`) runs
    `nix flake check`: the build with its tests, Clippy, rustfmt and the
    libghostty-vt and Zig version checks (`nix/checks.nix`).
- Nothing is set up on the owner's machines yet (step 4, outside this
  repo).

## Next actions

1. Commit the re-registration with the thermos review fixes (version
   0.1.5), then
   release (owner). Release notes: terminals opened under 0.1.4 or
   earlier still lose prompts on the upgrade to this version; only those
   opened under it survive later restarts; with Home Manager, nushell
   now starts the wrapper before the person's own `config.nu` runs.
   `docs/RUNBOOK.md` has the release commands.
2. Owner, deciding: the items under **Open** in each DECISIONS subject.
   The state and API survey's proposals are all built ("Code
   structure").
3. Owner, by hand:
   - re-run the two Claude Code checks on the current drawing
     (`docs/RUNBOOK.md`: `SSHURE_CHECK_COMMAND='claude'` and "Check
     signing from Claude Code"); they use the owner's Claude account;
   - look at the prompt in theme colours in a real terminal;
   - step 4, outside this repo: turn on the Home Manager module
     (`services.sshure.enable`) and set each terminal's command to
     `sshure wrap -- <shell>` (`docs/guide.md`).

## Plan

Each step ends in something checked by a test or a run, before the next.

1. **Wrapper prompt over a running program.** Done. Checked with
   `tests/full_screen_program.rs` over `less` and vim 9.2 (2026-12-21)
   and, before the blank-screen redesign, Claude Code 2.1.347: the prompt
   draws over the program's alternate screen, no output reaches the
   terminal while it is up, the screen is restored after `y`, and a
   resize with the prompt up redraws it at the new size.
2. **Key decoding.** Done: while a prompt is up the terminal sends plain
   keys and marked pastes; a read answers only when, outside pastes, it is
   exactly one `y`/`n` (`src/wrap/keys.rs`; `docs/DECISIONS.md`, "Typed
   input: pastes, keys and whole pieces").
3. **Agent proxy.** Done (`src/agent/`; `docs/DECISIONS.md`, "How the
   agent passes messages"). Checked by `tests/agent.rs` and, by
   hand, by Claude Code signing through its Bash tool
   (`docs/RUNBOOK.md`, "Check signing from Claude Code").
4. **Packaging.** The package and its check are done (`nix build`,
   `nix flake check`), and so is the Home Manager module.
   What remains is setting it up on the owner's machines, outside this
   repo (next action 3).

## Open points

- `agent::listening::tests::one_agent_at_a_time_holds_the_lock` failed
  once (2026-12-22, its last lock attempt found the lock still held).
  Likely cause, not checked: another test thread forking while the lock
  file is open, so the child shares the `flock` until it `exec`s.
- A wrapper that holds program output during a prompt notices the program
  exiting only after the prompt is answered (the reader is waiting for its
  acknowledgement, not reading). Requests still get an answer Left as is (owner, 2026-12-22).
- Nested wrappers (sshure inside sshure): the inner one registers its own
  terminal, so its program asks there. An outer
  prompt can take an inner prompt's late `CSI c` reply as its own, and
  the inner prompt then takes no keys until drawn again (DECISIONS,
  "Keys answer only after the terminal has drawn the prompt", Open).

## Blockers

None.
