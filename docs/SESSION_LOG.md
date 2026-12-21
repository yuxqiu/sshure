# Session log

## 2026-12-20 07:30 UTC — Design and name

- Compared with SSHush (macOS menu-bar agent: a native `NSPanel` plus Touch
  ID, not a terminal prompt) and Lig (terminal completion popups drawn by a
  pty wrapper). Settled on a pty wrapper + agent proxy, with the desktop
  askpass only for callers without a terminal (`docs/DECISIONS.md`).
- Name `sshure` chosen. `cargo init` done; no code yet.
- Checked OpenSSH 10.6p2: `ssh-agent` runs askpass with
  `SSH_ASKPASS_PROMPT=confirm`, and its confirmation shows no host name.

## 2026-12-20 07:40 UTC — Step 1: `sshure wrap`

- Built `sshure wrap` (pty passthrough, screen model, socket, modal prompt)
  with the decisions in plain code and a thin I/O layer.
- Found that vt100 0.18.1 cannot repaint everything the terminal received
  (no alternate screen, scroll region, origin mode or unmodelled sequences
  in its formatted output), so the program now pauses while a prompt is up
  instead of feeding the model only (`docs/DECISIONS.md`).
- Added `WholeSequences` so the prompt never lands inside a sequence split
  across pty reads; checked in vte 0.15.0 that OSC/DCS dispatch happens at
  the ESC of `ESC \`.
- Integration tests with `less` under a test pty pass (5 runs in a row);
  breaking the repaint or leaking the answer key to the program makes them
  fail. Clippy clean.
- The documented build commands lacked a C linker; added `nixpkgs#gcc`
  (AGENTS.md, new `docs/RUNBOOK.md`).
- Found that portable-pty 0.9.0 starts the program in `$HOME` unless a cwd is
  set (`cmdbuilder.rs` `as_command`); the wrapper sets it.

## 2026-12-20 08:05 UTC — Structured prompt, client hangups

- Owner approved structured requests and accepted the pause during a
  prompt. Requests are now JSON (`ConfirmRequest`); the prompt is a boxed,
  coloured layout that wraps long fields and shortens on small screens.
- A client that disconnects takes its prompt down; a client that does not
  finish its request in 2 s is refused. The integration test found that
  the hangup watcher's socket clone kept the connection open after a reply;
  the wrapper now shuts the connection down after replying.
- Stated reasons for the pty and terminal read sizes.
- Checked the runbook's JSON request against a real wrapper under
  `script`: prompt drawn, refused when the program exited, socket removed.
- Origin mode: vt100 exposes neither origin mode nor the scroll region and
  cannot be cloned to probe; options put to the owner.

## 2026-12-20 08:05 UTC — Origin mode decided

- Owner chose not to handle origin mode (DECOM); recorded in
  `docs/DECISIONS.md` with its effect, and noted at `prompt::render`.

## 2026-12-20 08:16 UTC — Step 1 checked over Claude Code

- Ran `sshure wrap -- claude --strict-mcp-config` (Claude Code 2.1.347,
  `CLAUDE*` variables removed, no message sent) in a test pty read back
  through vt100: prompt drawn over the alternate screen, output paused while
  up, screen restored exactly after `y`, prompt redrawn on resize, Claude
  Code redraws after `n`. Results in `docs/HANDOFF.md`, step 1.
- Two bugs in the throwaway harness (a self-deadlock on the screen lock, a
  "prompt gone" check fooled by the checkout path on screen); none in sshure.
- Owner asked for research on handling origin mode; running.

## 2026-12-20 08:27 UTC — Origin-mode research; repaint fixed

- Research (agent) on how others handle origin mode: tmux, GNU screen,
  zellij and mosh keep it in their model and never send it out; ncurses
  never sets it (confirmed here with `infocmp`). The decision not to handle
  it stands; evidence added to `docs/DECISIONS.md`.
- The research also noted that vt100's `state_formatted` moves between rows
  with `\r\n`. Confirmed in vt100 0.18.1 `term.rs` and with a failing test:
  a program's scroll region (rows 2-5) lost rows 2-20 after one prompt.
  Replaced the repaint with `wrap::repaint` (erase, then absolute moves per
  run of cells, ECH for styled blanks); soft wraps become hard breaks.
- Reran the Claude Code check with the new repaint: screen identical after
  `y`, prompt gone after `n` at the new size. The scratchpad copy of the
  harness had been cleared by the session restart and was rebuilt.

## 2026-12-20 08:46 UTC

- Compared the ghostty-vt fork with upstream libghostty-rs (crates `libghostty-vt`/`-sys` 0.2.2): same API; the fork pins the 1.0.1 release tarball by sha256 and adds `vt_write_until_ground`.
- Trial of ghostty-vt as the screen model in a scratch copy: Nix build works with zig 0.17.1; restore scenarios pass on Ghostty and vt100 stand-ins (see HANDOFF). Nothing changed in the tree except docs. Awaiting decision to adopt.

## 2026-12-20 09:14 UTC

- Owner decided to switch to libghostty-vt, using libghostty-rs from git. Upstream at `2ebb50d` targets libghostty-vt 1.1.0 and needs Rust 1.100.0 (nixpkgs has 1.99.1).
- Added `flake.nix` (dev shell: rustup, Zig, gcc, pkg-config, less, socat) and `rust-toolchain.toml` (1.100.0, clippy, rustfmt, rust-analyzer, rust-src), as the owner asked. AGENTS.md and RUNBOOK use `nix develop -c ...`.
- Switched the screen model to libghostty-vt: `src/wrap/repaint.rs` (DRAWING_STATE + VT formatter); the prompt draws after DRAWING_STATE. Removed vt100 completely; the tests read back through libghostty-vt. 45 unit + 5 integration tests, clippy clean; three mutation checks failed as expected.
- Moved test-only helpers into test modules (owner feedback) and added that rule to AGENTS.md.
- The machine ran out of disk space during scratch builds; deleted my scratch target dirs. Scratch builds now go under the repo's `target/`.
- DECISIONS: "libghostty-vt is the screen model" (replaces the origin-mode and cell-by-cell repaint entries) and "Dev shell with rustup and a pinned toolchain".

## 2026-12-20 09:26 UTC

- Added `tests/full_screen_program.rs` (ignored; `SSHURE_CHECK_COMMAND` names the program) as the self-checking full-screen check, sharing `tests/common/mod.rs` with `tests/wrap.rs`; passed on `less`. Command in RUNBOOK.
- Reorganized `src/`: wrapper-only modules under `src/wrap/`; `repaint.rs` renamed `screen.rs`; socket and terminal I/O split out of `wrap/mod.rs`; `prompt/text.rs` and `keys.rs` split out of the prompt. Tests unchanged and passing.
- Owner confirmed the agent stays a proxy in front of `ssh-agent`; recorded in DECISIONS with the checked OpenSSH source.

## 2026-12-20 10:07 UTC

- Step 2 (key decoding) is done. While a prompt is up, bracketed paste
  is on, and a read answers only if, outside pastes, it is exactly one
  `y`/`n` (`src/wrap/keys.rs`). This adds `a_paste_never_answers_a_prompt`
  in `tests/wrap.rs`.
- Added the Nix package (`nix build`, `nix flake check`). It now
  installs only the binary: the default install doubled the build's
  space and ran out on this machine.
- Step 3 (`sshure agent`) was built by a subagent in a separate copy.
  Before merging I checked:
  - the askpass rule against OpenSSH 10.6p2 `readpass.c` (lines 99 and
    214);
  - the 0600 socket and the uid check;
  - that `#[cfg(test)]` appears only on test modules;
  - that there is no personal data.
  The HUP-on-close assumption is now cited from Linux 6.18
  `net/unix/af_unix.c`. Merged; 76 unit tests and 12 integration tests
  pass, and clippy and fmt are clean.
- Ran a headless Claude Code 2.1.347 session inside `sshure wrap`,
  signing through `sshure agent` with a throwaway key. It is now the
  ignored test `claude_code_signs_through_the_prompt`. Both paths pass:
  `y` signs and the signature verifies; `n` refuses and the refusal is
  logged.
- Observation: Claude Code's Bash tool runs each command inside a long
  `bash -c` setup script, which fills about 20 lines of "Asked by". Left
  for the owner to decide (HANDOFF next action 2).
- Started review rounds (thermos, fresh headless sessions).

## 2026-12-20 11:40 UTC

- Fixed review round 4 (9 findings), each checked in the code first; see
  `docs/DECISIONS.md`, "Fixes from review round 4". The main one: a
  constrained add of a P-521 key failed about half the time, because
  ssh-key decodes the ECDSA scalar only at full size while OpenSSH
  writes it minimally. Checked against OpenSSH 10.6p2 source and by
  adding eight new P-521 keys with `-c` through `sshure agent`.
- Request text is now made safe where it enters
  (`ConfirmRequest::shown`), not at each place it is drawn.
- 86 unit tests, 8 wrap and 7 agent integration tests pass; clippy and
  fmt are clean; the Claude Code signing check passes.

## 2026-12-20 12:10 UTC

- Fixed review round 5 (8 findings), each checked in the code first; see
  `docs/DECISIONS.md`, "Fixes from review round 5". The main ones: a
  paste begun before a prompt could answer it with its last `y`; ML-DSA
  keys (offered by the installed OpenSSH 10.6p2) could never sign; and an
  agent that ran out of descriptors left its socket behind. ML-DSA
  signing and the socket removal were also checked by hand.
- Two more items left for the owner (accept retry on EMFILE, ssh-key
  directly). 87 unit tests and all integration tests pass; `nix build`
  and the Claude Code check pass. Round 6 started.

## 2026-12-20 12:50 UTC

- Fixed review round 6 (10 findings, one left for the owner), each
  checked in the code first; see `docs/DECISIONS.md`, "Fixes from review
  round 6". The main ones: the wrapper now needs its input and output to
  be one terminal; it clears O_NONBLOCK on the terminal; the Esc key no
  longer swallows the next answer; shown text and key types each have one
  home (`ShownRequest`, `agent::key_type`).
- Checked by hand: a non-blocking terminal (with and without the fix),
  and socket removal when accept fails.
- 89 unit, 9 wrap and 7 agent tests pass; `nix build` and the Claude Code
  check pass. Round 7 started.

## 2026-12-20 13:20 UTC

- Fixed review round 7 (6 findings, one left for the owner); see
  `docs/DECISIONS.md`, "Fixes from review round 7". The main one: a
  wrapper stopped by a signal while a full-screen program ran left the
  shell on the alternate screen; it now hands the terminal back
  (`a_wrapper_stopped_by_a_signal_hands_back_the_main_screen`).
- Left for the owner: wrappers inside terminals an agent drives (tmux
  `send-keys y` would answer).

## 2026-12-20 13:55 UTC

- Fixed review round 8 (6 findings, plus one left for the owner); see
  `docs/DECISIONS.md`, "Fixes from review round 8": synchronized output
  could hide a prompt; a split keypad key could answer one; stop signals
  are now named as the reason; `find_asker` decides wrapper or askpass.
- 91 unit, 10 wrap and 7 agent tests pass.

## 2026-12-20 12:42 UTC

- Fixed review round 9 (8 findings); see `docs/DECISIONS.md`, "Fixes from
  review round 9". The program now gets the terminal's settings (IUTF8,
  erase, flow control); SIGWINCH is watched before the first size read;
  a stopped wrapper on the main screen leaves the cursor in place; the
  repaint erases with ED 0; `XDG_RUNTIME_DIR` must be absolute; how the
  wrapper ends is one `Event::Ended`.
- 93 unit, 11 wrap and 7 agent tests pass.
- The three entries above at 12:50, 13:20 and 13:55 UTC carry estimated
  times that are later than the real clock; this entry's time is from
  `date -u`.

## 2026-12-20 13:00 UTC

- Fixed review round 10 (7 findings, two left for the owner); see
  `docs/DECISIONS.md`, "Fixes from review round 10". Plain key adds now
  lose the confirm constraint too (checked against OpenSSH 10.6p2
  `ssh-agent.c`); a keypad key split over three reads cannot answer; a
  control character inside a CSI no longer lets a prompt in mid-sequence;
  both readers share `read_chunk`; `Ended::Failed` joins the endings.
- 95 unit, 11 wrap and 7 agent tests pass.

## 2026-12-20 13:17 UTC

- Fixed review round 11 (4 findings, one left for the owner as a limit);
  see `docs/DECISIONS.md`, "Fixes from review round 11": `ShownRequest`
  through the whole layout, `poll::Wait`, the pty reader's stop reasons
  through `?`. The frame glyphs are East Asian Ambiguous (checked with
  unicode-width `width_cjk`); DEC line drawing would fix it but changes
  the look, so that is the owner's call.
- 95 unit, 11 wrap and 7 agent tests pass.

## 2026-12-20 13:32 UTC

- Fixed review round 12 (5 findings, no bugs); see `docs/DECISIONS.md`,
  "Fixes from review round 12": the layout no longer uses `usize::MAX`
  as a width; the agent splits a message's type once; uids are typed;
  RUNBOOK and flake fixes. Prompt pictures unchanged.
- 95 unit, 11 wrap and 7 agent tests pass.

## 2026-12-20 13:48 UTC

- Fixed review round 13 (5 findings); see `docs/DECISIONS.md`, "Fixes
  from review round 13". The main one: portable-pty's pty writer typed
  Enter and Ctrl-D into a still-running program when the wrapper ended
  (reproduced by a new integration test, which failed before the fix).
  `prompt::draw` is now the only way to draw a prompt.
- 95 unit, 12 wrap and 7 agent tests pass.

## 2026-12-20 14:00 UTC

- Fixed review round 14 (2 findings); see `docs/DECISIONS.md`, "Fixes
  from review round 14". The main one: the rest of a paste could reach
  the shell as typed lines after a prompt went away unanswered; the
  session now drops such a paste to its end, and ends a paste for the
  program when a prompt cuts it.
- 97 unit, 12 wrap and 7 agent tests pass.

## 2026-12-20 14:18 UTC

- Fixed review round 15 (4 findings, no bugs above low); see
  `docs/DECISIONS.md`, "Fixes from review round 15": an open hyperlink
  no longer spans the prompt; the paste state has one home
  (`TerminalInput::take`); citations and a wrong EIO claim fixed;
  HANDOFF lists the open decisions one per line.
- 99 unit, 12 wrap and 7 agent tests pass.

## 2026-12-20 14:39 UTC

- Owner asked why the flake pins libghostty-vt itself (its build script
  downloads the C/Zig release, which no Cargo.lock entry covers), and for
  a README and CI like their other projects: `README.md`,
  `.github/workflows/ci.yml` (`nix flake check` on x86_64 and aarch64),
  and flake checks `clippy` and `fmt` (fmt seen to fail on a
  misformatted file).
- Fixed review round 16 (4 findings); see `docs/DECISIONS.md`, "Fixes
  from review round 16": a stopped wrapper left the program's kitty
  keyboard flags on the main screen; reads take one method per mode;
  citations; the desktop-app case is a recorded limit for the owner.
- 99 unit, 12 wrap and 7 agent tests pass.

## 2026-12-20 14:45 UTC

- Owner decided: a read holding a paste marker never answers; add a
  `src/lib.rs` (done, tests use the shared request type and socket
  path); MIT license (added); their own setup stays out of the repo
  (docs reworded, details kept outside the repo); the scratch copy with
  the OpenSSH source was deleted. See "Owner decisions: paste markers, a
  library, the license" in `docs/DECISIONS.md`.
- `nix flake check` ran out of space in this machine's `/tmp` when it
  built the package and the Clippy check side by side; each passes alone.
- 99 unit, 12 wrap and 7 agent tests pass.

## 2026-12-20 15:02 UTC

- Review round 17: four issues, fixed (the kitty reset during a prompt
  is now tested, seen to fail without it; one `pen_state!` for the
  resets after leaving the alternate screen; the README lists every start
  condition and tmux panes; doc fixes). Removing and locking keys
  without a prompt is left for the owner.
- `nix flake check --max-jobs 1` passes; the Claude Code check passes.
- 99 unit, 12 wrap and 7 agent tests pass; Clippy clean.

## 2026-12-20 15:34 UTC

- Review round 18: five issues, fixed (empty agent messages refused; the
  askpass message fits one argument; the backend socket in its own
  directory, systemd user units in the README; names).
- Owner's answers implemented: `ssh-agent-lib` dropped (and certificates
  fingerprinted from their plain key, which fixed certificates valid
  "forever" being refused); long command lines show their end; keys answer
  only after the terminal replies to `CSI c`; paste markers count only
  with the program's bracketed paste on; the flake split into `nix/` with
  a libghostty-vt version check; a release workflow.
- The caller-terminal rule (round 16) broke the Claude Code check and was
  reverted; back to the owner.
- 108 unit, 12 wrap, 7 agent tests pass (three runs); Clippy and rustfmt
  clean; the Claude Code check passes.

## 2026-12-20 15:44 UTC

- On the owner's "continue": removing keys and locking the agent are asked
  about (one prompt per `ssh-add -D`); a request too big for the screen
  shows a one-row notice and waits for a larger window (`n` refuses).
  The alternate-screen prompt is designed but not built: libghostty-vt's
  C API cannot format state without text.
- 111 unit, 12 wrap, 8 agent tests pass (two runs); Clippy clean.

## 2026-12-20 16:02 UTC

- Fixed review round 19's ten findings (DECISIONS, "Fixes from review
  round 19"): drawn replies counted per drawing, a ceiling on held-back
  output, one home for each action's wording, refusals that name the key,
  the release workflow without tests, the unit's stale-socket cleanup,
  and doc and test tidy-ups.
- Checks: unit, wrap and agent tests pass twice; Clippy and rustfmt clean;
  the Claude Code check passes.

## 2026-12-20 16:14 UTC

- Fixed review round 20's findings (DECISIONS, "Fixes from review round
  20"): paste markers after a drawn reply, a paste begun in a dropped late
  reply, the question wrapping, and doc fixes. One part not taken
  (replies inside a paste), with the reason.
- Checks: tests pass twice; Clippy clean; rustfmt applied.

## 2026-12-20 16:25 UTC

- Fixed review round 21's findings (DECISIONS, "Fixes from review round
  21"): the remove-all answer ends at the next message, one home for text
  width, `Effect` renamed, `must_use` on `prompt_shown`, the comment
  looked up first. The held-`y` finding is recorded as a limit and left
  for the owner; tmux's own `CSI c` reply checked in tmux 3.8 `input.c`.
- Found that round 19's cap on held output replaced a round 1 rejection
  without saying so; both entries now say it.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 16:37 UTC

- Fixed review round 22's four findings (DECISIONS, "Fixes from review
  round 22"): a remove-all answer covers one more remove-all only, the
  workflows pin actions by commit, undescribable keys are refused by
  name, and small leftovers.
- Checks: tests pass twice; Clippy clean; the remove-all test fails with
  the round 21 behaviour put back.

## 2026-12-20 16:52 UTC

- Fixed review round 23's four findings (DECISIONS, "Fixes from review
  round 23"): a release build with no write token, win32-input-mode off
  under a prompt, the key decision and the ancestry walk as tested plain
  functions.
- Checks: tests pass twice; Clippy clean; actionlint clean; mutation
  checks fail as expected (the 9001 reset, the caller guard).

## 2026-12-20 17:42 UTC

- Review round 24 was cut off by the usage limit and run again.
- Fixed four of its five findings (DECISIONS, "Fixes from review round
  24"); the colours that can hide the prompt are recorded as a limit and
  left for the owner.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 17:52 UTC

- Fixed three of review round 25's four findings (DECISIONS, "Fixes from
  review round 25"): one home for the answer keys, a renamed width in
  `frame`, and a wait in the RUNBOOK. The single `Action::Key` is left
  for the owner with round 20's proposal.

## 2026-12-20 18:07 UTC

- Fixed a rustfmt slip that failed `nix flake check` (a rename made after
  formatting); rustfmt now runs after every edit.
- Fixed review round 26's five findings (DECISIONS, "Fixes from review
  round 26"): single-width prompt rows, RSA alias fingerprints, one rule
  for a held ESC, a typed `Subject`, refusals named in one place.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 18:20 UTC

- Fixed review round 27's two findings (DECISIONS, "Fixes from review
  round 27"): webauthn names as aliases (checked in OpenSSH 10.6p2
  `ssh-ecdsa-sk.c` and `sshkey.c`), and split sequences held back while
  a drawn reply is due.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 18:34 UTC

- Fixed review round 28's five findings (DECISIONS, "Fixes from review
  round 28"): U+FE0F counted as one column, a remembered remove-all
  "yes" reused only while the backend lists no keys, held-back input as
  plain bytes, CI docs naming the libghostty-vt check, and the
  unfinished-request test's field.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 18:45 UTC

- Fixed review round 29's two findings (DECISIONS, "Fixes from review
  round 29"): S7C1T in the drawing state, and a flake check that the
  release workflow's Zig is the flake's.
- Checks: tests pass; Clippy clean; the Zig check seen to fail on a
  mismatched pin.

## 2026-12-20 18:58 UTC

- Review round 30: five findings (DECISIONS, "Fixes from review round
  30"). Fixed: CI path filters include release.yml, DRAWING_STATE's doc,
  the wrap module doc, the paste test's comment and evidence (a mutation
  showed the integration test does not cover paste tracking across
  reads; the keys tests do). Left for the owner: refusing unknown agent
  messages instead of passing them on.

## 2026-12-20 19:08 UTC

- Review round 31: one finding, fixed (DECISIONS, "Fixes from review
  round 31"): three entries that still said a prompt that does not fit
  is refused now name the entry that replaced them. No bug found in the
  code.

## 2026-12-20 19:20 UTC

- Review round 32: three findings (DECISIONS, "Fixes from review round
  32"). Fixed: a request thread that cannot start ends the wrapper (and
  the agent) loudly; `key_action` keeps one `Result`. Left for the
  owner: one record of open wrapper requests (`Session<C>`).
- Checks: tests pass; Clippy clean.

## 2026-12-20 19:32 UTC

- Review round 33: three findings, fixed (DECISIONS, "Fixes from review
  round 33"): a caller that hangs up takes the askpass window down (the
  agent kills it; integration test seen to fail with the hangup
  ignored), a wrapper refuses to replace a live socket, and an
  unreadable added key is logged by its cause. A leftover test askpass
  from the failing run was stopped by its pid.
- Checks: tests pass; Clippy clean.

## 2026-12-20 19:44 UTC

- Review round 34: four findings, fixed (DECISIONS, "Fixes from review
  round 34"): a remembered remove-all "yes" counts keys over an unbound
  connection (checked in OpenSSH 10.6p2 `ssh-agent.c`), the too-small
  notice leaves the last column free (its test found `fit` and
  `ending` overran a width of 0), and three DECISIONS entries name
  what replaced them.
- Checks: tests pass; Clippy clean.

## 2026-12-20 19:59 UTC

- Review round 35: five findings, fixed (DECISIONS, "Fixes from review
  round 35"): default-ignorable characters shown as `?` (from Unicode
  18.0.0 data), one `shown_text::cut` for all cutting, a doc comment
  moved, the drawn-reply count kept in `parse`, one CI path list via a
  YAML anchor (checked in GitHub's changelog).
- Checks: tests pass; Clippy clean; actionlint clean.

## 2026-12-20 20:09 UTC

- Review round 36: three findings, no bug (DECISIONS, "Fixes from review
  round 36"). Fixed: raw mode before the program starts; `Session::end`
  documents the dropped unfinished tail. Left for the owner: folding the
  review-round entries of DECISIONS before the first commit.
- Checks: tests pass; Clippy clean.

## 2026-12-20 20:18 UTC

- Review round 37: four findings, fixed (DECISIONS, "Fixes from review
  round 37"): a socket left by a gone process is removed by the agent
  (integration test, seen to fail without the removal; closes a HANDOFF
  open point), one way to refuse unanswered, one `poll::await_answer`,
  one "Asked by" label.
- Checks: tests pass; Clippy clean.

## 2026-12-20 20:32 UTC

- Review round 38: no code issue; three DECISIONS entries given
  "Replaced in" lines (DECISIONS, "Fixes from review round 38"). Checked
  the ML-DSA certificate's private fields in OpenSSH 10.6p2: correct.

## 2026-12-20 22:38 UTC

- Review round 39 (rerun after the usage limit cut the first run): two
  findings (DECISIONS, "Fixes from review round 39"). Fixed: one
  `wrapper_socket::connect` for left-over sockets. Recorded as a limit:
  a `CSI c` reply due at exit reaches the parent shell (waiting could
  hang exit forever).
- Checks: tests pass; Clippy clean.

## 2026-12-20 22:47 UTC

- Review round 40: one finding, fixed (DECISIONS, "Fixes from review
  round 40"): the agent watches the caller until the askpass exits, with
  a pidfd. The test was seen to fail without it; the failing run's
  leftover test askpass was stopped by its pid.
- Checks: tests pass; Clippy clean.

## 2026-12-20 22:57 UTC

- Review round 41: one bug, fixed (DECISIONS, "Fixes from review round
  41"): an Esc key held back before a late reply now reaches the
  program; the new keys test failed before the fix.
- Checks: tests pass; Clippy clean.

## 2026-12-20 23:06 UTC

- Review round 42: no bug; one finding left for the owner (DECISIONS,
  "Review round 42"): walking past a left-over wrapper socket instead of
  refusing once would change round 37's decision.

## 2026-12-20 23:20 UTC

- Review round 43: four findings, fixed (DECISIONS, "Fixes from review
  round 43"): the rest of a sequence whose start went to a prompt or was
  dropped no longer reaches the program as text (three new keys tests,
  each failed before the fix), one key-type lookup, one way to write
  agent messages in tests, `POLL` documented.
- Checks: tests pass twice; Clippy clean.

## 2026-12-20 23:29 UTC

- Review round 44: one finding (DECISIONS, "Fixes from review round
  44"). The bug it pointed to is fixed: a sequence whose start reached
  the program is no longer sent again after a prompt (the new keys test
  failed before the fix). Its refactor, routing whole keys instead of
  bytes, is left for the owner.
- Checks: tests pass; Clippy clean.

## 2026-12-20 23:46 UTC

- Review round 45: four findings (DECISIONS, "Fixes from review round
  45"). The prompt now also ends the older DCS form of synchronized
  output; one grammar for unfinished escape sequences. Two limits
  recorded: a program's `CSI c` reply arriving with a late prompt reply,
  and a prompt drawn while scrolled back (README).
- Checks: tests pass; Clippy clean.

## 2026-12-21 00:00 UTC

- Review round 45: four findings (DECISIONS, "Fixes from review round
  45"): the prompt also ends the older DCS form of synchronized output;
  one grammar for unfinished escape sequences; two limits recorded (a
  program's `CSI c` reply arriving with a late prompt reply; a prompt
  drawn while scrolled back, in the README).
- Checks: tests pass; Clippy clean.
- Owner answers (this session): per-terminal agent sockets in place of
  the ancestry walk; fixed 24-bit prompt colours; the agent starts its
  backend and prints `SSH_AUTH_SOCK` like ssh-agent; a user-facing README
  with developer notes moved out; Home Manager and NixOS modules; holding
  `y` is expected, not a limitation. Review rounds paused for this work.

## 2026-12-21 00:23 UTC

- Redesign the owner asked for, steps 1 to 5 (DECISIONS: "The prompt
  draws in its own 24-bit colours", "Holding `y` is expected", "The agent
  starts its backend and says where it listens", "Each wrapped terminal
  has its own agent socket", "NixOS and Home Manager modules", "The README
  is for users").
- Corrected a claim made to the owner: a user namespace does not hide the
  backend socket from the same user (Linux `security/commoncap.c`); the
  hardening is recorded as rejected.
- Checks: 143 unit, 14 agent (+1 ignored), 14 wrap tests pass twice;
  Clippy clean; module check evaluated and seen to fail without the
  `startAgent` assertion.

## 2026-12-21 01:01 UTC

- Review round 46: six findings fixed (DECISIONS, "Fixes from review
  round 46"): the session snippet `shell/sshure-env.sh` keeps a wrapped
  terminal's socket; the module's askpass reads the display from
  systemd's user environment; old wording; `claim_socket_path`;
  `terminal_registration`.
- Owner's decisions: a Home Manager switch restarts the agent; only a
  Home Manager module (the NixOS one removed, "Only a Home Manager
  module"); the scrollback prompt accepted as a limit.
- Fixed a flaky fish hook test: the test terminal now answers queries
  while a test waits for the exit.
- Checks: 143 unit, 13 agent (+1 ignored), 17 wrap tests pass twice;
  Clippy and fmt clean; `nix flake check` passes.

## 2026-12-21 01:17 UTC

- Review round 47: nine findings. Fixed: registration before the backend
  connection; a request lost at the open-file limit no longer ends the
  wrapper; CI runs on `shell/`; `KillMode=mixed`;
  `UnsetEnvironment=SSH_ASKPASS` without an askpass. Left for the owner:
  the shell hook on a terminal the wrapper refuses, and three refactors
  (one wire module, `SocketDir`, renaming `wrapper_socket`).

## 2026-12-21 01:59 UTC

- Owner's answers: a terminal sshure cannot wrap still runs its program
  (with a warning); the three refactors of round 47 (`agent_protocol`,
  `socket_dir`, `terminal_protocol` and `wrap::channel`).
- Review round 48: six findings fixed (other Home Manager agents via
  `sshAuthSock`, the hook keeping the shell's arguments, a registration
  time limit, the test fixture race, stale test text, `Asker`). Left for
  the owner: `ssh -A` into a host running sshure; ending the agent on an
  accept failure.
- Checks: 144 unit, 14 agent (+1 ignored), 19 wrap tests pass twice;
  Clippy clean.

## 2026-12-21 02:19 UTC

- Owner's answers: a forwarded agent (`ssh -A`) is kept, in the login
  snippet and in `sshure wrap` (with a notice); the agent keeps running
  when short of descriptors (a spare descriptor) or threads.
- `checks.session-snippet` runs `shell/sshure-env.sh` in sh and,
  through babelfish, in fish.
- Review round 49: seven findings; six fixed (spare reopened, poll before
  accept, notice for a kept forwarded agent, full-screen check from SSH,
  the replaced answer named, ECONNABORTED arm removed with its kernel
  source, the descriptor test lowers the running agent's limit). One not
  taken (a pure function for a one-arm match).
- Checks: 145 unit, 15 agent (+1 ignored), 20 wrap tests pass; Clippy
  clean. One unreproduced failure of a hook test in about thirty runs.

## 2026-12-21 02:48 UTC

- Review round 50: six findings; five fixed (`shellHook` warning for
  unmanaged shells, one rule for where requests go and registering after
  the start checks, stale docs, wire constants and `Verdict` in tests,
  the stand-in agent keeping its channel). Left for the owner: a request
  thread that cannot start ends the wrapper (round 32's rule).
- Owner: the spare descriptor stays; README shortened for users, smaller
  limits moved to `docs/DEVELOPMENT.md`.
- Checks: 146 unit, 15 agent (+1 ignored), 20 wrap tests pass twice;
  Clippy clean; `nix flake check` passes.

## 2026-12-21 02:57 UTC

- Owner: a request whose thread cannot start is refused and the wrapper
  goes on (replaces round 32's wrapper rule). The wrapper reads the
  request before refusing, or the agent's read fails with ECONNRESET.
  New test lowers the wrapper's `RLIMIT_NPROC`; it fails with the old
  rule.
- Checks: 146 unit, 15 agent (+1 ignored), 21 wrap tests pass twice;
  Clippy clean; `nix flake check` passes.

## 2026-12-21 03:16 UTC

- Review round 51: six findings fixed (askpass quoting, a trailing `/`
  in `XDG_RUNTIME_DIR` in the snippet, registration only on the agent's
  own socket, `Unprompted`/`ProgramAgent` types, logging a failed spare
  reopen, Home Manager 26.11 or later stated). Two abstractions left for
  the owner.
- Checks: 146 unit, 16 agent (+1 ignored), 21 wrap tests pass twice;
  Clippy clean; `nix flake check` passes.

## 2026-12-21 03:30 UTC

- Owner approved one listening loop: `agent::listening`
  (`ListeningSocket`, `SpareDescriptor`, `serve_clients`).
- Review round 52: three findings fixed (a program that cannot start no
  longer takes the unwrapped path, exits 127; the second remove-all's
  window stated and recorded; the `RLIMIT_NPROC` test skipped as
  root). The ML-DSA certificate finding was wrong (OpenSSH source), and
  a certificate add test for every key type now covers it.
- Checks: 146 unit, 17 agent (+1 ignored), 22 wrap tests pass twice;
  Clippy clean.

## 2026-12-21 03:49 UTC

- Review round 53: five findings fixed (backend started without
  `SHELL` for csh users; socket file guard built right after binding;
  `tests/agent.rs` split into `tests/common/agents.rs` and
  `tests/claude_code.rs`; `WrapperState` and `wrap::program_agent`;
  buffer sizes explained).
- Owner asked how Home Manager handles ssh-agent's socket; checked
  `modules/services/ssh-agent.nix` and `modules/misc/ssh-auth-sock.nix`.
- Checks: 146 unit, 17 agent, 22 wrap tests pass twice; Clippy clean.

## 2026-12-21 04:12 UTC

- Owner chose ("yes build it") Home Manager's `sshAuthSock` with a
  `sshure session-socket` subcommand: `src/session_socket.rs`, the
  module's bash, fish and nushell code, `checks.session-socket` (fails
  when the command drops a terminal's socket, tried);
  `shell/sshure-env.sh` and its babelfish path removed.
- Review round 54: four findings fixed (raw input before registering,
  so a Ctrl-C then no longer closes the new shell; only the agent's and
  terminals' sockets count as sshure's, not the backend's or `..`; one
  `ssh-add` test helper; HANDOFF next actions list open work only);
  the fifth, a `ClientSocket` value deciding both who asks and who may
  register, built once the owner approved it.
- Checks: 148 unit, 17 agent, 23 wrap tests pass twice; Clippy clean.

## 2026-12-21 04:24 UTC

- Owner approved `ClientSocket` ("can do this new layer"); built.
- Review round 55: three findings fixed (`session-socket` no longer
  says "no SSH agent" when it prints a forwarded one; `Unprompted`
  moved to `session_socket.rs` so the rule has one home; docs and CI
  header name the session-socket check and what CI runs). Owner chose:
  the reason there is no agent goes only to a terminal (checked against
  Home Manager's ssh-agent, which says nothing).
- Checks: 148 unit, 17 agent, 4 session-socket, 23 wrap tests pass
  twice; Clippy clean; `nix flake check` passes with round 55's fixes.

## 2026-12-21 04:37 UTC

- Owner asked how Home Manager's ssh-agent behaves without
  `XDG_RUNTIME_DIR` (it sets `$XDG_RUNTIME_DIR/ssh-agent` unchecked and
  says nothing); owner chose that `session-socket` says why there is no
  agent only on a terminal. Built, with a test each way.
- Review round 56: four findings fixed (docs say every zsh and fish runs
  `session-socket`; `Unprompted::Unset` carries its reason, so
  `print` has no `unreachable!`; `ShownRequest::callers` gives the
  prompt and the askpass the same stand-ins; RUNBOOK sends the agent's
  log to a file). The fifth, the listening loop's call cycle, built once
  the owner approved it (`serve_clients` takes the spare descriptor and
  a function serving one client).
- Checks: 150 unit, 17 agent, 4 session-socket, 23 wrap tests pass
  twice; Clippy clean; `nix flake check` passes with every change above.

## 2026-12-21 04:54 UTC

- Owner approved the listening loop taking a spare descriptor and a
  function serving one client; built.
- Review round 57: five findings fixed (a gone ancestor shows "(no
  command line)" instead of refusing; the listening loop is
  `serve_clients_forever` / `serve_clients_until_hangup`, no
  `unreachable!`; nushell runs in `checks.session-socket`; the manual
  setup gives systemd and D-Bus services the socket; "startup code"
  wording). Two left for the owner: showing forwarded requests, and a
  type removing the wrapper's dead `env_remove` arm.
- Checks: 151 unit, 17 agent, 4 session-socket, 23 wrap tests pass
  twice; Clippy clean; `nix flake check` passes.

## 2026-12-21 05:09 UTC

- Owner approved both round 57 items. Built the stricter `Unprompted`
  (always a socket; `with_or_without_dir` for no socket directory).
  Building next: showing requests that come through a forwarded agent.
- Review round 58: four findings fixed (the test harness reads a
  program's output to its end after the exit; the owner's setup removed
  from DECISIONS' first entry; DEVELOPMENT.md points to the one list of
  shells; `agent_protocol::key_count` used by the agent and the test).
- Checks: 152 unit, 17 agent, 4 session-socket, 23 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 05:15 UTC

- Built the owner-approved forwarded-request display: the agent keeps
  each forwarding `session-bind@openssh.com` the backend accepts, and
  "Asked by" ends with "a program on the host with key …". Checked end
  to end against a real `ssh-agent` with a made-up host key.
- Checks: 155 unit, 18 agent, 4 session-socket, 23 wrap tests pass
  twice; Clippy clean; `nix flake check` passes.

## 2026-12-21 05:29 UTC

- Review round 59: five findings. Fixed: the hook now also checks the
  wrapper is alive (`SSHURE_WRAPPER_PID`), so a tmux pane given an
  ended wrapper's pty number is wrapped; the forwarding-bind rule is a
  tested function; one list of test tools in the Nix files. Also fixed:
  the `MAX_ARG_STRLEN` citation's kernel version. Left for the owner:
  a `HostKey` type and a `SessionEnv` read.
- Checks: 155 unit, 18 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean; the new hook test fails with either old hook.

## 2026-12-21 05:35 UTC

- Owner approved round 59's two items; both built. `SessionEnv` reads
  the session's variables once, with the socket decisions as its methods
  and the "requests fail" wording in `NoAgent`. Forwarded host keys
  travel as `HostKey` (known or unreadable) and are worded in the
  prompt's "Asked by".
- Checks: 155 unit, 18 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean; `nix flake check` passed on round 59's tree.

## 2026-12-21 05:44 UTC

- Review round 60: three findings. Fixed: the agent stops a backend it
  started through a pidfd on every way it ends, since a set-group-ID
  `ssh-agent` does not get the parent-death signal; one reader of the
  backend's key list (`agent_protocol::identities`). Left for the
  owner: a shared `KeyName` type.
- Checks: 154 unit, 18 agent, 4 session-socket, 24 wrap tests pass;
  Clippy clean. One unexplained timeout in
  `removing_every_key_is_asked_once_and_refusing_keeps_them`, not
  reproduced in 18 reruns.

## 2026-12-21 05:56 UTC

- Review round 61: four low findings, all fixed. A backend that fails
  to start is always killed; a clean stop no longer races the backend
  watcher into exit 1; a combining mark after spilled spaces no longer
  makes a prompt row too wide; `agent::message` is private.
- Checks: 155 unit, 19 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean; new tests fail without their fixes (the stop race
  was not reproduced either way).

## 2026-12-21 06:07 UTC

- Review round 62: no bugs; two quality findings fixed (the registration
  error names the socket asked, not `SSH_AUTH_SOCK`; one
  lifetime-checked `master_fd` borrow of the pty master).
- Checks: 155 unit, 19 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 06:18 UTC

- Review round 63: one finding (a misplaced doc comment from round 62),
  fixed. Its unverified concern, markup in a Qt askpass, was checked in
  ksshaskpass, KMessageBox and Qt sources: the message's first line keeps
  it plain text; a test holds that.
- Checks: 156 unit, 19 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 06:28 UTC

- Owner approved round 60's item; built `KeyName { algorithm,
  fingerprint }`, shared by `KeyIdentity` and `HostKey::Known`, with
  one sanitizing function; `key::name` replaces `key::describe`.
- Checks: 156 unit, 19 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 06:33 UTC

- Built `KeyName` (owner: "you can build it").
- Review round 64: five findings. Fixed four (`run_unwrapped`'s comment;
  `ChainEntry` and the spare-row wording, with a layout test for a
  forwarded request; shared test builders for sign requests, key blobs,
  fingerprints and binds; `AGENT_SOCKET_NAME`). Waiting for the owner:
  the wrapper's model starts as an empty screen.
- Checks: 157 unit, 19 agent, 4 session-socket, 24 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 06:46 UTC

- Review round 65: four low findings, all fixed (the hook leaves a shell
  whose program was replaced; a socket's likely holder comes from its
  caller; a stale parameter name; `wrap::REPAINTED_EXTRAS` shared with
  the tests).
- Compared round 64's open item with Lig, which asks for the cursor at
  start and never draws over rows it does not know; the choice is with
  the owner.
- Checks: 157 unit, 19 agent, 4 session-socket, 25 wrap tests pass
  twice; Clippy clean.
