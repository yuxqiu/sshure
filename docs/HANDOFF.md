# Handoff

Last updated: 2026-12-21 06:46 UTC

## Current state

- Steps 1 to 3 are implemented and pass their checks, and the package
  half of step 4 is done. Nothing is committed yet.
  - `sshure wrap -- CMD` draws the prompt over the running program. See
    `src/wrap/` and the decisions on the screen model (libghostty-vt),
    whole sequences, pausing, the prompt layout and key input.
  - `sshure agent` starts `ssh-agent` (or uses `--backend-socket`),
    listens at `$XDG_RUNTIME_DIR/sshure/agent.sock` and prints the
    `SSH_AUTH_SOCK` line. It asks before every signature and before keys
    are removed or the agent locked, and drops `-c` from keys added
    through it (`src/agent/`; `docs/DECISIONS.md`, "How the agent passes
    messages and asks"). Each `sshure wrap` registers and gets a socket
    for its terminal ("Each wrapped terminal has its own agent socket").
  - `nix build` builds the package and runs the tests in the sandbox.
    `nix develop` is the dev shell (`docs/RUNBOOK.md`).
  - Tests:
    - unit tests beside the code;
    - `tests/wrap.rs` and `tests/agent.rs` drive the real
      binaries with a real `ssh-agent` and a throwaway key;
    - two ignored checks run by hand over real programs:
      `full_screen_program` (any full-screen program; passed over `less`
      and Claude Code 2.1.347) and `claude_code_signs_through_the_prompt`
      (passed with Claude Code 2.1.347).
  - Sixty-five review rounds (thermos, fresh sessions) found 321 issues;
    the fixes are in `docs/DECISIONS.md`, "Fixes from review round 1" to
    "65". Round 66 is next.
  - The redesign the owner asked for on 2026-12-21 is done: prompt
    colours, the agent starting its backend, a socket per wrapped
    terminal, the Home Manager module, and the README for users (each
    has its DECISIONS entry).
  - Shells get `SSH_AUTH_SOCK` from `sshure session-socket`,
    which the module runs through Home Manager's `sshAuthSock` (owner's
    choice, its DECISIONS entry).
  - A request that comes through a forwarded agent (`ssh -A`) names the
    host it came from by its key (owner's choice, its DECISIONS entry).
  - The README was shortened for users at the owner's request ("The
    README is shorter").
  - Owner's answers of 2026-12-21 are in: a forwarded agent is kept ("A
    forwarded agent is kept") and the agent keeps running when short of
    descriptors or threads (its own entry).
  - `the_shell_hook_leaves_a_shell_given_a_command_alone` failed once in
    about thirty full runs and was not reproduced; it now prints its
    status and screen on failure, and the harness now reads a program's
    output to its end after the exit (round 58), a likely cause.
  - `README.md` for people; CI (`.github/workflows/ci.yml`) runs
    `nix flake check`: the build with its tests, Clippy, rustfmt and the
    libghostty-vt and Zig version checks (`nix/checks.nix`).
- Nothing is set up on the owner's machines yet (step 4, outside this
  repo).

## Next actions

1. Review rounds go on (round 66 next), each in a fresh session, until
   one finds nothing.
2. Owner, deciding (DECISIONS, "Fixes from review round N" unless named):
   - the alternate-screen prompt, designed but blocked ("A request too
     big for the screen waits; ..."); round 16's limit stays (its rule
     broke Claude Code);
   - tmux answers `CSI c` itself, so "drawn" means tmux has the prompt
     (round 21; a held `y` answering queued prompts is expected, owner);
   - merging Sign and Remove into `Action::Key` or `Action<K>` (rounds
     20 and 25);
   - whether agent messages sshure does not know should be refused
     rather than passed on (round 30);
   - one record of the open wrapper requests, `Session<C>` (round 32);
   - folding the review-round entries of DECISIONS into one entry per
     subject before the first commit (round 36);
   - routing whole keys rather than bytes in `TerminalInput` (round 44);
   - confirm the cap on held output, which replaced a round 1 rejection
     (round 19);
   - how the wrapper learns the screen it starts on (round 64): push
     what is there into scrollback and start at the top, or ask the
     terminal for its cursor position, repaint only rows it knows, and
     scroll the rows above into scrollback only when a prompt needs them
     (as Lig asks for the cursor and never draws over rows it does not
     know).
3. Owner, by hand:
   - look at the prompt in a real terminal once (`docs/RUNBOOK.md`,
     "Run the agent by hand"): colours, box characters, and how long a
     Claude Code request is (its Bash tool's `bash -c` setup script
     fills about 20 lines of "Asked by"; shorten long ancestor command
     lines?). Also where the shell prompt lands after quitting `less`
     that had a prompt answered over it (round 12, `CSI ? 1049 h` in
     VTE), and, in GNOME Terminal, whether `printf '\e[2 k'` before a
     prompt shows its rows right to left (round 33);
   - step 4, outside this repo: turn on the Home Manager module
     (`services.sshure.enable`) and set each terminal's command to
     `sshure wrap -- <shell>` (README).

## Plan

Each step ends in something checked by a test or a run, before the next.

1. **Wrapper prompt over a running program.** Done. Checked over Claude
   Code 2.1.347 with `tests/full_screen_program.rs`: the prompt draws over
   its alternate screen, no output reaches the terminal while it is up,
   the screen is restored after `y`, and a resize with the prompt up
   redraws it at the new size.
2. **Key decoding.** Done: while a prompt is up the terminal sends plain
   keys and marked pastes; a read answers only when, outside pastes, it is
   exactly one `y`/`n` (`src/wrap/keys.rs`; `docs/DECISIONS.md`, "A prompt
   reads input in one known form").
3. **Agent proxy.** Done (`src/agent/`; `docs/DECISIONS.md`, "How the
   agent passes messages and asks"). Checked by `tests/agent.rs` and, by
   hand, by Claude Code signing through its Bash tool
   (`docs/RUNBOOK.md`, "Check signing from Claude Code").
4. **Packaging.** The package and its check are done (`nix build`,
   `nix flake check`), and so is the Home Manager module.
   What remains is setting it up on the owner's machines, outside this
   repo (next action 3).

## Open points

- A wrapper that holds program output during a prompt notices the program
  exiting only after the prompt is answered (the reader is waiting for its
  acknowledgement, not reading). Requests still get an answer.
- Nested wrappers (sshure inside sshure): the inner one registers its own
  terminal, so its program asks there. An outer
  prompt can take an inner prompt's late `CSI c` reply as its own, and
  the inner prompt then takes no keys until drawn again (round 41).

## Blockers

None.
