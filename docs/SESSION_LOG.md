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

## 2026-12-21 08:50 UTC

- Built the owner's choice for round 64 ("lig style mix"): the wrapper
  asks for the cursor and device attributes at start, holds the program
  until the reply, tracks the first known row with a libghostty-vt
  tracked grid reference, puts a prompt below the earlier text (covering
  the lowest rows only when it does not fit), and repaints from the
  first known row down. Scrolling the covered rows into scrollback was
  dropped: libghostty-vt cannot scroll the model without disturbing the
  program's cursor and scroll region (DECISIONS).
- Two wrap tests and three session tests; the wrap tests fail on the old
  code, and two mutations (repaint erasing every row; covered rows not
  becoming known) make the new tests fail.
- `the_shell_hook_leaves_a_shell_whose_program_is_gone_alone` failed on
  the old tree too: keys typed before the prompt of a bash without
  readline put the output after the prompt. It now matches a row ending
  in the output; passed five runs in a row.
- Checks: 162 unit, 19 agent, 4 session-socket, 27 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 09:00 UTC

- Owner: blanking the earlier text is wrong. Checked tmux (`tty.c`,
  `tty_start_tty`): it uses the alternate screen with `clear-on-attach`
  (on by default, `options-table.c`; first reported here as the
  exception), or scrolls the screen into scrollback with line feeds at
  the bottom with it off; it never blanks. Proposed A (scroll only what a
  prompt needs, same bytes to terminal and model) or B (scroll all at
  start); waiting for the owner.
- Review round 66: five findings on the start query. Fixed three (one
  test table for both readers of a DA1 reply; a citation for
  libghostty-vt's scroll call; the late-reply limit restated, since it
  can now freeze a nested wrapper). Two wait on the owner's choice.
- Flake check passed (flake=0) on the start-query tree.

## 2026-12-21 09:02 UTC

- Owner chose B: scroll the screen into scrollback at start. Reverted
  the start-query design (kept as a patch outside the repo), added
  `screen::scroll_into_scrollback`, sent with `Session::new`. One wrap
  test and one session test; both fail with the scroll left out. README
  says what users see. DECISIONS: the start-query entry is replaced by
  "The wrapper scrolls the screen into scrollback at start"; round 66's
  five findings were all in the removed code.
- Checks: 158 unit, 19 agent, 4 session-socket, 26 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 09:06 UTC

- Owner asked whether every new terminal gets a screen of blank
  scrollback (it did, as with tmux). The start scroll now line-feeds
  from the cursor's row (DECSC, DECSTBM, DECRC first), so only the rows
  down to the cursor's go into the scrollback: one blank row on a fresh
  terminal. The wrap test covers both cases and fails with the old
  bytes.

## 2026-12-21 09:22 UTC

- Owner: tmux shows no blank scrollback; checked `options-table.c`:
  `clear-on-attach` is on by default, so tmux uses the alternate screen.
  Corrected the tmux claims in README, code, HANDOFF, DECISIONS and log.
- Researched the alternate-screen prompt for the owner (DECRQM support
  in tmux, VTE, libghostty-vt; no alternate screen on the Linux console;
  1049 and the DECSC slot; kitty's `CSI 22 J`). Recommended it; waiting.
- Review round 67: six findings; fixed one, five wait on that choice.
- Fixed a sandbox-only race in
  `removing_every_key_is_asked_once_and_refusing_keeps_them` (test waited
  for output a prompt held).

## 2026-12-21 09:32 UTC

- Owner chose the alternate-screen prompt ("Option 1"). Built
  `screen::PromptScreen`: over a program on the main screen the prompt
  goes on the alternate screen and is taken down by setting the drawing
  modes back from the model and leaving it; over a full-screen program
  it is drawn over and repainted as before. Removed the start scroll.
  The repaint no longer sends the formatter's `CSI ? 1049 h`, which
  overwrote a full-screen program's saved cursor.
- New tests in `screen.rs`, `session.rs` and `tests/wrap.rs`; forcing
  the old path fails 3 unit tests and the wrap test, leaving modes set
  fails 22.
- `removing_every_key_is_asked_once_and_refusing_keeps_them` waited for
  output the second prompt now hides; it waits for the logged refusal
  and checks the output once both answers are in.
- Checks: 162 unit, 19 agent, 4 session-socket, 26 wrap tests pass
  twice; Clippy clean.

## 2026-12-21 09:52 UTC

- Owner approved asking the terminal for an alternate screen. Built
  `keys::START_QUERY` (DECRQM 1049 + DA1) sent by `Session::start`; the
  replies are taken out of their read, keys around them kept; without
  one a prompt over the main screen is drawn over it and repainted.
  First version dropped the replies' read whole and lost a typed
  command in the zsh hook test; fixed.
- Owner asked whether the alternate screen keeps everything: it keeps
  the main screen's contents; the limits are shared terminal settings.
  Probe confirmed an open link is closed in libghostty-vt.
- Review round 68: four findings (mouse modes reset after set, repaint
  coverage, duplicated mode list, stale docs); all fixed.
- Checks: 170 unit, 19 agent, 4 session-socket, 26 wrap tests pass
  twice; Clippy clean; mutations of the new code fail tests.

## 2026-12-21 10:07 UTC

- Review round 69: nine findings. Fixed: Ps 1 means already on the
  alternate screen; one count for replies due; agent test waits for the
  shell between prompts; docs. Recorded: mouse mode in effect, start
  replies reaching the parent shell (README). Waiting for the owner:
  terminals without DECRQM taken to have no alternate screen.

## 2026-12-21 10:20 UTC

- Review round 70: three findings, fixed (S7C1T before the start query;
  a count renamed; two docs). Suite twice, Clippy clean.

## 2026-12-21 10:32 UTC

- Review round 71: four findings, fixed (one list of drawing modes,
  built at run time; repaint private; docs; the DA1 limit's wording).
  Suite twice, Clippy clean.

## 2026-12-21 10:47 UTC

- Review round 72: five quality findings, fixed (remove-all rule as a
  tested plain function; PEN_STATE const; one drawing_state name; doc
  links; rewraps). Suite twice, Clippy clean.

## 2026-12-21 11:00 UTC

- Review round 73: three findings. Fixed a misplaced doc and two
  comments. Checked the console claim in vt.c: S7C1T prints `F` there;
  waiting for the owner (README notes it).

## 2026-12-21 11:13 UTC

- Review round 74: one finding (a test doc), fixed. Probed fish 4.9.3:
  no terminal query before config.fish, so the hook's exec is safe.

## 2026-12-21 11:24 UTC

- Review round 75: three findings. No start query where prompts never
  go up (Prompts::Never); start query built from constants; a type for
  the remove-all verdict proposed to the owner. Suite twice, Clippy
  clean.

## 2026-12-21 11:37 UTC

- Review round 76: three findings. vte reads only plain parameters as
  start replies; `Unfinished` enum replaces two fields; tying the
  prompt query to its count proposed to the owner. Suite twice, Clippy
  clean.

## 2026-12-21 11:50 UTC

- Review round 77: four findings. Fixed: a program's report after the
  start DA1 overwriting the terminal's; the rest of a program's key
  sequence dropped with a late reply; a byte-level test now checks the
  screen. Recorded: nested wrapper losing its start replies (fails
  closed). Suite twice, Clippy clean.

## 2026-12-21 12:04 UTC

- Explained the five open owner questions on request.
- Review round 78: two quality findings, fixed (one `channel::answer`
  for every verdict; HANDOFF's commit state). Suite twice, Clippy clean.

## 2026-12-21 12:17 UTC

- Owner's answers built: silence means no free alternate screen (kept);
  no S7C1T for `TERM=linux`; `prompt::draw` takes a `PromptScreen`
  and a `DrawnQuery` only `prompt_shown` makes; one queue of due
  replies; the main screen is cleared before a prompt is drawn over it,
  so every prompt over a shell has a blank background. Mutation checks
  fail as expected. Re-checked `ssh-add -D` in OpenSSH: message 19 then
  9; the choice on the remove-all verdict is back with the owner.

## 2026-12-21 12:22 UTC

- Owner chose to refuse message 9 (protocol 1 remove-all) unasked: the
  remembered remove-all answer and `earlier_remove_all_verdict` are
  gone; the agent test checks the refusal in the log.

## 2026-12-21 12:55 UTC

- Researched (two agents, citations spot-checked) how other programs
  show what is behind a modal and handle late terminal replies at exit.
- Owner's choices built: every prompt on a blank screen
  (`ProgramScreenCleared`); an ending wrapper reads on while replies
  are due, up to 10 s (fish's bound). New tests fail without each
  change.

## 2026-12-21 13:07 UTC

- Owner's choice: no notice when the wrapper keeps a forwarded agent.

## 2026-12-21 13:23 UTC

- Review round 79: five findings. Fixed: wait for due replies on every
  way out but a gone terminal; reply bookkeeping moved to
  `wrap/replies.rs`; `Started`/`WrapperState` folded into
  `serve_program`; a layout test through the drawn prompt. Proposed:
  the hook wrap rule in Rust. README limits rewritten for users;
  forwarded-agent notice dropped. Suite twice, Clippy, flake check.

## 2026-12-21 13:52 UTC

- Review round 80: six findings. Fixed: SPA-protected text surviving the
  erase; S7C1T only with queries (no stray F on release); stale
  DEVELOPMENT.md limit; prompts decided once (`replies::Prompts`,
  `DueReplies` enum); AGENTS.md citation. For the owner: a key meant
  for a withdrawn prompt approving the next. Suite twice, Clippy, flake.

## 2026-12-21 14:07 UTC

- Review round 81: three findings, fixed (left/right margins kept by
  repainting; timeout warning after raw mode; stale `start_query`
  docs), plus a test helper for the backend socket. Suite twice, Clippy,
  flake check.

## 2026-12-21 14:22 UTC

- Review round 82: five findings. Fixed: the request stream's four
  halves in `terminal_protocol`; a libghostty-vt citation; HANDOFF and
  README wording. For the owner: dropping the `REPAINTED_EXTRAS` test
  export (would revise round 65). Suite twice, Clippy, flake check.

## 2026-12-21 14:36 UTC

- Review round 83: two doc findings, no code bug. Re-ran
  `full_screen_program` over `less` and vim 9.2 on the current drawing
  (both pass); the Claude Code checks are left for the owner (their
  account). Fixed the OSC 133 limit's wording.

## 2026-12-21 16:06 UTC

- Owner's answers: keys count only after the prompt is drawn (already
  so; test added); a terminal asks only callers its wrapper started,
  others go to the askpass; a closed terminal's socket becomes a link
  to the agent's own, and a wrapper that cannot take a request sends it
  to the askpass; tmux's "drawn" is a limit; one startup call
  (`shell-init`); the API principle added to AGENTS.md.
- Built: whole-piece input routing, `Session<C>` with the replies due,
  `AlternateScreen`, `Action<K>`, `wrap/threads.rs` with one event
  match, the caller rule and links, `sshure shell-init` (shell hooks
  removed), DECISIONS folded (142 entries to 34). Review rounds 83 and
  84: doc fixes; `full_screen_program` re-run over less and vim.
- A state and API survey found a wrong fish line in `--help` (fixed)
  and the repaint resetting tab stops set before the wrapper (tab stops
  and modifyOtherKeys no longer restored); its other proposals wait for
  the owner.

## 2026-12-21 17:05 UTC

- Applied every proposal of the state and API survey (pure event
  `handle`, enums in key routing, `View` derived, `Paused`, `keys.rs`
  and `terminal_protocol.rs` split, `KeyForm`), plus tests for the
  coverage gaps it showed (a resize with a prompt up; the ending phase).
- Review round 85: eight findings, no bug. Fixed: refusal reasons say
  why no terminal asked (`NoTerminal`), a wrapper's failure logged on
  the fallback, the program's variables in one function
  (`program_env`), a stale comment and four doc passages. Suite twice,
  Clippy, doc, flake check.

## 2026-12-21 17:19 UTC

- Review round 86: five findings, no bug. Fixed: one `/proc/<pid>/cmdline`
  parser (`proc::arguments`, empty arguments kept); `send_request`
  takes a `ShownRequest`; the module check covers zsh's `profileExtra`;
  stale names in DECISIONS; the prompt tests get the drawn query from
  `DueReplies`. Suite twice, Clippy, doc, flake check.

## 2026-12-21 17:43 UTC

- Review round 87: nine findings, two low-severity bugs, both fixed.
  - A shell whose input is `/dev/tty` (`xargs -o bash`) in a wrapped
    terminal was wrapped again and lost its prompts. Terminals are now
    compared by device number (`TIOCGDEV`); new integration test.
  - `shell-init` kept a terminal socket that no longer exists (after an
    agent restart); it is now kept only while it is there.
  - Quality: `keys.rs` classifies each piece once; `described` returns
    the log name with the result; `ClientSocket::asking_terminal` is a
    pure, unit-tested choice and `SSH_ASKPASS` is lent, not copied; the
    agent quotes its socket with `shell_init::quoted`; `NoAgent` shows its
    reason; stale names fixed. Declined: keeping `ProgramAgent` in
    `Wrapped` (recorded under Rejected).

## 2026-12-21 18:03 UTC

- Review round 88: eight findings, all fixed.
  - `ConfirmRequest::shown` lists every action, so a new one carrying
    text cannot skip sanitizing.
  - The Home Manager module stops with an error on Home Manager older than
    26.11, where its check for a second agent passed silently.
  - An agent that starts removes the terminal sockets a killed agent left
    (they refuse connections); links stay. Agent test extended.
  - `keys.rs`: one `TerminalInput::prompt_drawn` for session and tests,
    one `Routes::sequence_route`. `described` no longer passes its reason
    through a captured variable. Doc fixes (socket directory check,
    `unsafe` blocks, `/proc` readers, non-interactive bash).

## 2026-12-21 18:22 UTC

- Review round 89: six findings, all fixed.
  - A client connecting to a terminal's socket in the same wake-up as the
    terminal's channel closing was reset; the agent now serves the queued
    clients after the path becomes a link (they reach the askpass). New
    agent test, made deterministic with SIGSTOP/SIGCONT; it fails without
    the fix.
  - A temporary `.link` left by an agent killed while making a link is
    removed before the next is made.
  - `Action::map_key` removed (no caller); `session_socket` and
    `shell_init` narrowed to `pub(crate)` except what `main.rs` uses.
  - `NamedWrapper` replaced by one `Option` (the running wrapper's
    terminal).
  - DECISIONS: the ending-wait sentence corrected, `asking_terminal` name.

## 2026-12-21 18:43 UTC

- Review round 90: six findings, all fixed.
  - Security (low): `XDG_RUNTIME_DIR` is used only if it is a directory
    owned by this user with mode 0700 (XDG spec), for every subcommand,
    so another user cannot plant the agent's socket. New session-socket
    test and check-script case.
  - A `TERM` of `dumb` (or unset) is not wrapped: the wrapper runs the
    program without prompts, and `shell-init` leaves the shell. New
    wrap test.
  - New shared modules `wrapped_terminal` and `shell_syntax`;
    `SocketFiles::insert`; keys test helpers private with `draw_prompt`;
    the modules check covers `services.ssh-agent`; stale comments fixed.

## 2026-12-21 18:59 UTC

- Review round 91: five findings, all fixed.
  - The startup lines live in `nix/startup-lines.json`; the Home Manager
    module fills them in and the wrap tests run them, so the lines written
    are the lines tested.
  - `shell-init --wrap` that cannot read the shell still prints the
    `SSH_AUTH_SOCK` line (and says why). New test.
  - One `private_to_this_user` directory check; the shared-module list
    lives only in AGENTS.md; stale names in DECISIONS.

## 2026-12-21 19:14 UTC

- Review round 92: seven findings, all fixed.
  - `shell-init` wraps only a shell whose input and output are one
    terminal, as the wrapper requires.
  - The agent builds the request (reading `/proc`) before it gives the
    wrapper a stream, so the wrapper's 2 s read bound covers only the write.
  - One `listening::serve_clients` with `Until { Never, Hangup,
    NoneWaiting }` replaces three loops.
  - Shell-init tests moved to `tests/shell_init.rs`; tests name the
    marking variables through the library's constants.
  - `checks.modules` checks the startup lines in `docs/manual-setup.md`
    against `nix/startup-lines.json` (unquoted sshure, as before).

## 2026-12-21 19:31 UTC

- Review round 93: seven findings, all fixed.
  - Security (low): in an SSH session, an `SSH_AUTH_SOCK` inside sshure's
    socket directory (the backend's) is no longer kept as a forwarded
    agent (`SocketDir::contains`). Unit test extended; mutation-checked.
  - One Nix function fills in the startup lines (`nix/startup-line.nix`)
    for the module and the manual check; CI runs when
    `docs/manual-setup.md` changes.
  - keys: `reply: Option<OwnReply>` per piece, the prompt-drawn flag
    derived; one flat `PromptDrawn`.
  - `proc.rs` doc says what it does; shell-init test names no longer say
    "hook".

## 2026-12-21 19:50 UTC

- Review round 94: nine findings, all fixed.
  - The agent replies to a registration only after cloning the channel, so
    a failure there never leaves a wrapper with a dropped socket.
  - Request streams are sent with `MSG_DONTWAIT`: a stopped wrapper's full
    channel sends its requests to the askpass instead of blocking them.
    New unit test.
  - The wrapper makes everything fallible before the program starts, and
    each check says what it was doing; the runtime-directory reason is
    printed once (`NoAgent` displays without it again).
  - `described` flattened, `confirm` takes the action by value; the
    log-format doc corrected; the nushell lines are a shared template the
    module writes and the manual shows (checked).
  - Not counted, for the owner: with `shellHook`, panes of tmux or
    screen (and ptys an agent drives) are wrapped by the startup file, so
    a prompt can go to a pane nobody watches. DECISIONS (top Open item)
    already covers terminals a program drives; options are skipping
    wrapping when `TMUX`/`STY` is set, or naming the cost in the README.

## 2026-12-21 20:07 UTC

- Review round 95: six findings; five fixed, one declined.
  - Bug (low): sending a request to a wrapper stopped after taking its
    stream could block the agent's thread for as long as the wrapper
    stayed stopped, when the request was larger than the socket buffer.
    The send now runs against the same 2 s deadline the wrapper reads
    with (a per-write timeout alone took two timeouts). New unit test.
  - The release tarball ships `docs/manual-setup.md`, which the README
    links to.
  - The wrapper reads `TERM` once (`TerminalKind::from_term` returns
    `None` for a terminal that cannot show a prompt); a missing socket
    directory is one cloneable `NoSocketDir` error; `serve_program`
    starts the request thread and picks `Prompts` in one match.
  - Declined: carrying `SSH_ASKPASS` in `Caller` or lending `&Agent`
    (DECISIONS: it stays with the agent and is lent to `confirm`;
    recorded as rejected). The duplicated `program_env` loop stays: the
    two command types share no trait, and a helper is no shorter.

## 2026-12-21 20:50 UTC

- Review round 96: six findings; five fixed, one declined.
  - Bug (low): a process name in `/proc/<pid>/stat` that is not UTF-8,
    anywhere above a caller, refused every request from that tree. The
    file is read as bytes; a process reaped mid-read (`ESRCH`) counts as
    gone. Unit tests; the `ESRCH` rule mutation-checked.
  - Bug (low, rare): two agents starting at once over a stale
    `agent.sock` could leave the running one without its socket. An agent
    now holds an `flock` on `agent.lock` from before claiming any socket
    until it has removed them. Unit test, mutation-checked.
  - Tests take socket names from `SocketDir`; the prompt's three cut
    helpers are one `fit(text, width, Kept)`; `session-socket` has its own
    bullet in AGENTS.md and DEVELOPMENT.md.
  - Declined: the "placeholder" action in `described` is the key
    described without a comment, which the log is documented to show.
  - Not changed (optional finding): the registration test keeps its
    termios check; a behaviour check would race the program's start.

## 2026-12-21 20:52 UTC

- Review round 97: no bug or security finding counted; four quality
  findings, three fixed and one declined.
  - `OwnReply` has the two variants the code tells apart (`StartQuery`,
    `PromptDrawn`).
  - The wrapper registers its terminal after copying the pty master and
    making the exit pipe, as its comment says.
  - The Linux console citation names 6.18 (checked: `handle_esc` has no
    case for a space and returns to `ESnormal`).
  - Declined: deciding "is it about a key" once in `confirm`. Both it
    and `described` ask `Action::key`, the one rule, so no variant can
    reach one check and not the other.
  - For the owner (not counted): `ssh -A` to a host without a usable
    `XDG_RUNTIME_DIR` wraps and then prints the unwrapped notice at each
    login (fix if wanted: `shell-init` does not wrap when a forwarded
    agent is kept); restarting a shell drops `argv[0]`, so `rbash`
    restarts unrestricted (added to the "Shell startup" Open item).

## 2026-12-21 21:50 UTC

- Review round 98 (the first run's bug pass was stopped at the print
  mode's 10-minute background ceiling; rerun with
  `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0`): five findings, all fixed.
  - Bug: with `shellHook`, a login zsh or fish was restarted inside the
    wrapper from `.zprofile`/`shellInit`, so `.zlogin` and
    `loginShellInit` (a desktop started there) never ran. The wrapping
    line now runs after login startup; new check `login-startup`, which
    fails with the old placement. README: a desktop started by hand from
    a wrapped console sends its prompts to a console that is not shown.
  - The wrapper's request thread owns the channel; the second handle and
    its failure path are gone.
  - `described` lists the backend's keys only for an action about a key,
    deciding that once (`list_keys` closure). New unit test.
  - `repaint`'s doc names the state `EXTRAS` restores; a stale Open item
    on tab stops and the `OwnReply` names in DECISIONS were corrected.

## 2026-12-21 22:08 UTC

- Review round 99: no bug or security finding; six quality and docs
  findings, five fixed and one declined.
  - The manual's step 3 says bash's line goes in `~/.bash_profile` when
    it exists (a login bash reads only the first of its login files).
  - `program_agent` decides in a pure function (`program_agent`, the
    registration passed as a closure) with three unit tests;
    mutation-checked.
  - One `socket_holder` says what a refused connection means for both
    `claim_socket_path` and the dead-socket cleanup (mutation caught by
    `a_second_agent_does_not_start_and_a_left_over_socket_is_replaced`).
  - One `within_transfer_time` loop for sending and reading a request;
    the constant is `REQUEST_TRANSFER_TIMEOUT`.
  - Two stale DECISIONS references fixed; test imports moved up.
  - Declined: a `Result<Infallible>` for `serve_clients`; only the
    never-ending mode cannot return `Ok`, and splitting it out would
    repeat the loop. The `unreachable!` stays as the loud check.

## 2026-12-21 22:27 UTC

- Review round 100: no bug or security finding; three quality findings,
  all fixed.
  - The list of checks lives in `nix/checks.nix` alone (each check
    described there, the session-socket comment moved to its check);
    ci.yml, DEVELOPMENT, RUNBOOK and DECISIONS point there.
  - The release tarball carries `docs/` whole, so the README's links
    and theirs resolve.
  - Test helpers name the runtime directory and the agent's log once;
    `Wrapped::master` renamed.
  - DECISIONS "Shell startup" Open: a shell `-l` made a login shell runs
    its login startup again when restarted.

## 2026-12-21 22:54 UTC

- Review round 101: six findings, all fixed.
  - `shell-init` does not wrap a shell in a session that keeps a
    forwarded agent (no prompt possible there; no notice at every login
    on hosts without a runtime directory). New test; mutation-checked.
    Told the owner, who is asked to confirm.
  - Home Manager checks: release check off, fixed `stateVersion`, and
    sshure's own warning matched by text (mutation-checked).
  - One rule for saying why (`say_to_a_person`, only to a terminal) in
    `shell-init` and `session-socket`.
  - A link left in the making by a killed agent is removed by the next
    agent's cleanup (`socket_dir::link_in_making`); test extended,
    mutation-checked.
  - `Taken` removed from `keys.rs`: each take returns only its result.
  - Stale docs: the four `unsafe` blocks, `fit`, the `wrap_command`
    tests, HANDOFF's test list, RUNBOOK's Claude Code variables.
- Owner discussion: the tmux flow (panes are wrapped; a hidden pane's
  prompt waits unseen; skipping would send every pane to the askpass), so
  the recommendation changed to keeping it and documenting the cost.
  `argv[0]` stays dropped (owner agreed with B). Recommended: the
  wrapper's no-prompt path keeps an inherited sshure socket, the same
  rule as `shell-init`.

## 2026-12-21 23:09 UTC

- Owner decisions: `ssh -A` sessions stay unwrapped ("this is good");
  tmux panes stay wrapped, and the README names the wait for a pane not
  on screen; `argv[0]` stays dropped. Compared with Lig (commit
  fca2eb7): it also starts the shell from `/proc/<pid>/exe` (dropping
  `argv[0]`), keeps login status with `-l` (its login files run twice),
  and has an opt-out variable, `LIG_DISABLE`. Proposed to the owner: a
  `SSHURE_NO_WRAP` opt-out. Still open: the wrapper's no-prompt path
  keeping an inherited sshure socket.
- Review round 102: two findings, fixed: HANDOFF no longer lists the
  settled tmux question; both 2 s timeouts say the value is chosen, not
  measured, and why it is safe. Optional, done: `shell_init::print`
  reads as one match.

## 2026-12-21 23:11 UTC

- Owner: "opt out is good". `SSHURE_NO_WRAP` (set and not empty) keeps
  `shell-init` from wrapping; tmux's `set-environment -g` reaches new
  panes (tested, tmux 3.8). README, DECISIONS and AGENTS.md updated. New
  test, mutation-checked.

## 2026-12-21 23:23 UTC

- Owner: one rule for the socket. `SessionEnv::unprompted` keeps an
  inherited wrapped-terminal socket that exists (`Unprompted::Inherited`),
  then a forwarded agent, then the agent's own; `session_socket` and the
  wrapper's no-prompt paths both use it. New unit and integration tests;
  mutation-checked.
- README: plain wording for the Home Manager version and the
  desktop-from-a-console note.
- Owner asked why login shells are wrapped and for better options for SSH
  logins without a forwarded agent. Checked OpenSSH 10.6p2 `session.c`
  (login shell `argv[0]` `-shell`, `SSH_TTY`), `ssh.c` (`RemoteCommand`
  refuses a command line), Lig fca2eb7 (restarts login shells with
  `--login`, login files twice) and Linux 6.18 devices.txt (consoles are
  major 4, minors 1-63). Proposed: wrap a login shell at the start of its
  login startup with `-l`, so its login files run once inside the
  wrapper, and leave text-console login shells alone. Awaiting the owner.

## 2026-12-21 23:46 UTC

- Owner: tmux panes and the askpass are how sshure works, not limits.
  README has a "Where prompts appear" section for them; the scrolled-back
  limit reads as the owner worded it.
- Owner asked about a side panel (as Codex or opencode draw). Explained:
  those own every cell; sshure passes the program's output through, so a
  panel needs the program's pty narrowed and redrawn twice per prompt,
  loses text and images it does not redraw, and keeps the program beside
  the prompt, which the blank-screen decision rejected. No change.

## 2026-12-21 23:51 UTC

- Option C (owner: "C sounds good"): every interactive shell is wrapped
  from the first startup line it runs (bash `.profile` and `.bashrc`,
  zsh `.zshenv`, fish `config.fish`); a shell made a login shell by its
  name is restarted with `-l`, so its login files run once, inside the
  wrapper, and it stays a login shell. Text-console login shells
  (major 4, minors 1-63) are not wrapped. Unit and integration tests,
  the `login-startup` check (bash, zsh, fish started as `-shell`);
  both rules mutation-checked. dash, mksh, ksh, yash and busybox sh
  accept `-l` (checked).

## 2026-12-21 23:56 UTC

- Owner asked why `.zshenv` rather than `.zshrc`; explained (only the
  earliest file lets login files run once) with the cost (every zsh runs
  `shell-init`, about 3 ms). Owner: "current design sounds good";
  recorded in DECISIONS.

## 2026-12-22 00:13 UTC

- Review round 103 (after option C and the one socket rule): five
  quality and docs findings, all fixed.
  - `shell-init` reads the session once (`unprompted_here`) and decides
    both whether to wrap and which socket to set from that value; the
    pass-through entry points are gone.
  - `SSH_AUTH_SOCK` is one `AuthSock` (unset, gone, present).
  - One parser for a shell's arguments (`login`).
  - `TerminalInput::take` states the read mode once.
  - "Login files run once" narrowed: files read before the line
    (`/etc/profile`, `/etc/zshenv`, fish `conf.d`, where Home Manager puts
    fish plugins) run in both shells; fish 4.9.3 reads `conf.d` before
    `config.fish` (measured). DECISIONS, module comment and manual setup.
  - A no-op `set --` removed from the session-socket check.

## 2026-12-22 00:33 UTC

- Review round 104: three quality findings, no bugs; all fixed.
  - `wrap_command` is the one pure wrap rule: the opt-out and the
    forwarded agent reach it as one `SessionWrapping` value, read once
    from the same `unprompted_here` value that sets the socket, and
    unit-tested.
  - `SocketDir::is_terminal_socket` replaces `is_asking_socket` and the
    extra "not the agent's own socket" check in `unprompted`.
  - The Home Manager module builds every shell's line with one `init`.
- Owner found the name `Unprompted` confusing (it read as "approved
  without a prompt"). Renamed to `SessionSocket` (the socket
  `sshure session-socket` prints), with `SessionEnv::session_socket`,
  `session_socket_or_no_agent`, `session_socket_here` and
  `SessionSocket::Agent`.

## 2026-12-22 00:56 UTC

- Review round 105: three quality and docs findings, no bugs; all fixed.
  - The `set-SSH_AUTH_SOCK` unit's line comes from `startup-line.nix`
    (`init "sh" false`) like every shell's.
  - One wait-for-exit loop in the test helpers, with what a timeout shows
    as a parameter.
  - DECISIONS "Which callers a terminal asks" Open: a terminal window
    started from wrapped terminal A, whose shell is not wrapped, is asked
    about in A.

## 2026-12-22 01:11 UTC

- Review round 106: five quality findings, no bugs; all fixed.
  - `described` (agent) names its three cases in one match: not
    described, not listed, listed.
  - `Taking::UnderPrompt` and `AfterEnd` were one case; now `Withheld`.
  - `shell-init` without `--wrap` no longer reads whether it is in a
    wrapped terminal.
  - `socket_dir` and `terminal_protocol` make public only what the
    integration tests use (found by narrowing all and letting the
    compiler name what the tests need); the rest is `pub(crate)`.
  - SUB has a named constant beside CAN, cited to vte 0.15.0 and
    libghostty-vt 1.1.0 (checked in their sources).

## 2026-12-22 01:28 UTC

- Review round 107: four quality and docs findings, no bugs.
  - The two "no prompts" notices are built by one function
    (`wrap::without_prompts`).
  - `shell_syntax::quoted` is `pub(crate)`, as DECISIONS says.
  - A Rejected bullet in "Code structure" that contradicted the current
    `Session<C>` design is gone.
  - Not changed: setting the environment in two places is decided
    ("Where a program's requests go without prompts"); the entry now
    says why a shared helper was not made.
- Owner: the reviews have converged; the loop stops after round 107
  (rounds 102 to 107 found no bugs, only quality and docs issues).

## 2026-12-22 01:46 UTC

- Owner decisions on the open items:
  - The prompt uses the terminal's theme colours: the fixed dark
    background looked out of place, and its reason (an invisible prompt
    beside a lure) is gone with the blank screen. What is asked stays in
    the default text colour so a palette change cannot hide part of it;
    palette colours mark only the frame, title and answer keys. A program
    hiding the prompt on purpose is not listed as a limit (owner: not
    sshure's concern).
  - One `poll::Awaited<T>` replaces `Awaited`, `AskpassEnd` and
    `Outcome`.
  - The package's source is narrowed with `lib.fileset`.
  - Not done, by choice: the NixOS VM test, the VTE right-to-left check
    (no VTE terminal in use), noticing a program's exit during a prompt.

## 2026-12-22 01:54 UTC

- README rewritten as a front page at the owner's request (it read as
  reference docs): what and why, the prompt, four features, install,
  usage, what it does not protect against, links. The options, other
  agents, which terminals show prompts, where other requests are asked
  and the known limitations moved to a new `docs/guide.md`. The
  `ssh-add -c` sentence is gone; removals and locking are listed with
  signing. References in DECISIONS, HANDOFF, DEVELOPMENT, the manual
  setup and the module point to the guide.

## 2026-12-22 04:15 UTC

- Releases: v0.1.0 failed to build at first, because libghostty-vt's
  Zig build read the repo's own tag through git and rejected it; the
  release now builds outside the checkout (`CARGO_TARGET_DIR`), and the
  tag was moved to the fixed commit once CI passed. The Nix package no
  longer keeps the Rust toolchain in its closure (52 MiB instead of
  1.3 GiB); master is 0.1.1, not yet released.
- A shell never reached its prompt with sshure's startup line in
  `.zshenv` and Lig's in `.zshrc`: each saw a pty that was
  not their own and started the other again (123 wrappers in 6 s in a
  reproduction with `script` standing in for Lig). Researched how tmux,
  screen, zellij, byobu, Lig and others avoid nesting; none walks the
  process tree. The owner approved the rule: leave a shell whose parents
  include the running wrapper its environment names.
  - `proc::ancestry` and `proc::started_by` moved from the agent, so
    the agent and `shell-init` share one rule.
  - `SSHURE_WRAPPED_TTY` is removed, as nothing reads it now; tests and
    the login-startup check mark a wrapper's programs by
    `SSHURE_WRAPPER_PID`.
  - New test `the_startup_line_leaves_a_shell_a_pty_program_inside_the_wrapper_started`
    fails on the previous commit with the same loop, and passes now.
  - Cost, named in the guide: a terminal window started from a wrapped
    shell asks in the terminal it was started from (`setsid -f` avoids
    it).

## 2026-12-22 04:40 UTC

- Thermos reviewed the shell-hang fix: no blocking bugs. Fixed: stale
  text from the removed tty rule (the Home Manager option, DECISIONS,
  comments), the hidepid wording, a shared `PATH` lookup in the tests.
- Owner decisions:
  - GNU screen windows are no longer wrapped (screen 5.0.3 runs
    `SCREEN` as a child of the client); the guide lists it with tmux's
    hidden-pane wait, with `screen -dmS` as the way to get prompts per
    window (measured: the backend's parent is then pid 1).
  - The parent walk returns a typed `proc::Ancestry` (pids and where it
    stopped), `Ancestry::started_by` a `StartedBy`, and `wrap_command`
    a `WrapDecision`. A shell entered into a pid namespace no longer
    reads as having hidden parents.
- Version bumped to 0.1.2 for this fix; 0.1.1 is to be released as it
  is.

## 2026-12-22 05:40 UTC

- Second thermos round on the whole change: no correctness bugs; the
  agent's behaviour is unchanged from HEAD. Applied:
  - A parent pid of 1 ends the walk at the top without reading pid 1,
    which `hidepid` hides, so tmux panes stay wrapped there.
  - `asking_terminal` matches every `ClientSocket` variant again;
    `wrap_command` no longer carries a tuple; one shared test builder
    for `Ancestry`; stale and misplaced docs fixed.
  - The pty-program test now sets `SHELL`: util-linux `script` falls
    back to the login shell (`lib/default_shell.c`), and with zsh there
    the test failed (shown by running it so).
- A pre-existing test, `one_agent_at_a_time_holds_the_lock`, failed once
  in four full runs; noted under Open points in HANDOFF.

## 2026-12-22 05:57 UTC

- A prompt from a terminal inside Lig showed about 50 rows of `''` in
  "Asked by": Lig rewrites its command line to mirror the program it
  runs and pads it with null bytes, which read as empty arguments. The
  empty arguments a command line ends in are now shown as a count
  (`(4087 empty arguments)`), in the prompt and the askpass window.
- The layout already gave the caller first claim on rows; a new test
  pins it with a padded and a 20 000-character entry above the caller.
- Not done (owner's choice): naming each process's program from
  `/proc/<pid>/exe`; a name-mismatch rule fires for multi-call
  programs, Nix wrappers and interpreters.

## 2026-12-22 06:08 UTC

- Third thermos round, on the empty-argument count: no correctness
  bugs. Fixed: the prompt test now checks the caller is shown whole and
  uncut (a mutation that cut it passed before); citations for the null
  padding (proc_pid_cmdline(5), OpenSSH 10.6p2
  `openbsd-compat/setproctitle.c`); wording in DECISIONS, HANDOFF and
  this log that described one person's setup is now stated generally;
  made-up paths in tests.

## 2026-12-22 07:27 UTC

- 0.1.2 was folded into two commits and pushed (63d50fe).
- In a terminal whose size changed while a prompt was up, git's line
  showed `^[[22;1R` and zsh's `;1R`. Lig asks the terminal where its
  cursor went after a resize and waits 200 ms (Lig fca2eb7,
  `CURSOR_REPORT_WAIT`); sshure resized the pty at once but held Lig's
  question until the answer, so the reply came late and Lig passed it
  to the shell as keys.
- A resize during a prompt now reaches the program only once it is let
  go. A unit test and a by-hand end-to-end check (a `WINCH` trap
  recording `stty size`: nothing during the prompt, `30 100` after `y`)
  fail with the resize delivered at once and pass with the change.
- Considered and not changed: replies to the program's own queries
  that arrive during a prompt stay dropped (passed on late, they would
  cause the same bug in Lig); focus changes during a prompt are not
  replayed.

## 2026-12-22 10:15 UTC

- The resize fix is committed (3e5cda6). The prompt state stays
  unboxed, with `#[expect(clippy::large_enum_variant)]` and its reason.
- Clippy's pedantic group is on in `Cargo.toml`, less seven lints
  (DECISIONS, "Lints"), plus `redundant_clone` and
  `needless_pass_by_ref_mut` from nursery. Its findings are fixed:
  arguments that were taken by value and never consumed now take
  references (`Session::typed` takes `&[u8]`), casts are checked,
  `DrawnQuery` keeps being taken by `prompt::draw` with an `expect`.
  Tests pass twice; behaviour unchanged.

## 2026-12-22 10:40 UTC

- v0.1.2 is released at 63d50fe, without the resize fix; the version is
  now 0.1.3 for it.

## 2026-12-22 10:45 UTC

- The prompt's left margin was one or two columns narrower than its
  right: the layout centred the box on `cols - 1`. It now centres
  exactly: the widest box leaves two columns (`SPARE_COLS`), and a
  narrower box is framed one column wider when the columns left over
  would be odd. The smallest screen for a prompt is 35 columns (was
  34). The size sweep checks the margins are equal at every size (it
  fails without the extra column).
- The layout snapshots now draw the screen around the box as `·` and
  keep the box's blank margin rows, so both margins show.
- Proposed, waiting for the owner: show control characters in a command
  line's arguments as `$'…'` escapes (`$'a\nb'`) instead of `?`.
- Every character `sanitize` does not show as itself is now written as
  its escape (`char::escape_default`), and a backslash as `\\` (owner's
  choice: exact), in every field; a commit message's newline reads `\n`
  instead of `?`. An argument with both a single quote and a backslash
  is single-quoted with `\'`; `shell-words` is now a dev-dependency.
- The answer keys are centred inside the box: their gap grows from 6 to
  7 columns where that evens the columns around them.
- Default_Ignorable_Code_Point now comes from `icu_properties` 2.4.0
  (ICU4X, Unicode 18.0.0) instead of hand-written ranges; the two
  matched at every code point before the switch.
- Cutting and wrapping work on units (`shown_text::units`): an escape,
  or a grapheme cluster by unicode-segmentation. Before, a joined emoji
  was split across rows, a cut kept half a flag, and a combining mark
  could follow the "…" alone. The smallest prompt stays 35 columns
  (owner's choice over falling back to one spare column at 34).

## 2026-12-22 11:32 UTC

- Thermos review of everything since v0.1.2; the owner approved all
  fixes:
  - `wrap` split a grapheme cluster wider than the row into rows wider
    than the box (a long ZWJ emoji run): such a unit is now split by
    character, and the size sweep includes such input.
  - The agent escaped a request before sending it and the wrapper
    escaped it again, so a newline showed as `\\n`: the agent now sends
    the raw request (`ShownRequest` is not serializable); an
    agent-to-wrapper test signs a file named with `\n` and `\`.
  - Cleanups: `Session::start` takes a `TerminalSize` (now `Copy`);
    `draw` consumes `DrawnQuery` (`into_string`), no lint `expect`;
    `units` takes `\u` without a whole `{hex}` as two characters; the
    resize test renamed and named as Evidence; `FAMILY` shared between
    tests; an exact cut assertion; the layout moved to
    `src/wrap/prompt/layout.rs` (`prompt.rs` was over 1000 lines).
- Checks: fmt, clippy (`-D warnings`), doc and the full suite twice after
  `cargo clean -p sshure` pass. Flake check: see the end of this session's
  report.


## 2026-12-22 11:46 UTC

- 0.1.3 is released; version set to 0.1.4. The escape, units, centring
  and layout-split work (split into three commits) goes into 0.1.4.

## 2026-12-22 14:49 UTC

- `sshure session-socket` removed (owner's request): `sshure shell-init nu`
  prints a JSON record (`exec`, `SSH_AUTH_SOCK`) that nushell's startup
  code acts on, so nushell is wrapped too; the module's `shellHook`
  covers it. New test `the_startup_line_wraps_nushell_once` (fails with
  `--wrap` left out of the nushell line).
- DECISIONS records the split: `shell-init` decides whether a shell is
  wrapped, `wrap` only checks that it can draw prompts; rejected `exec
  sshure shell-init` without `eval`, and the rule inside `wrap`.
- Checks: clippy, docs, the full suite and `nix flake check` pass.
- Next (approved): a wrapper re-registers with a restarted agent and asks
  for its old socket path back.

## 2026-12-22 14:59 UTC

- An open terminal survives an agent restart: when its channel closes,
  the wrapper waits on inotify changes in the socket directory and
  registers with the next agent for the same socket path
  (`Registration::SameSocket`); the agent takes only a free terminal
  socket path in its own directory. Tests
  `a_terminal_keeps_its_socket_when_the_agent_starts_again` (real agent
  stopped with SIGTERM and started again) and
  `a_terminal_gets_back_only_a_free_terminal_socket_of_the_agents_directory`;
  each fails with its rule removed. The guide no longer says to reopen
  terminals.
- Checks: fmt, clippy, docs and the full suite pass; flake check passes (exit 0, "all checks passed!").

## 2026-12-22, thermos review of the nushell and re-registration changes

- Both reviewers found no security hole, race or busy loop.
- Fixed: nushell output that cannot be written (non-UTF-8) falls back to
  the socket line, or unsets it, instead of failing `config.nu`
  (`a_socket_nushell_cannot_read_is_unset`); the inotify buffer leaves
  room for rustix's alignment; `register_terminal` returns
  `RegisteredTerminal { agent, channel, socket }` and takes its timeout
  from the caller; the wrapper's request loop is one `for id in 0..`
  loop with `ask_in_thread`; `register_again` returns its reason as an
  error; `SetSocket(Option<PathBuf>)`; a stale doc comment and
  `SocketDir: Clone`/`path` removed.
- Owner's call: re-registration stays a quiet best effort
  (`register_again` returns `Option`; DECISIONS "One socket per wrapped
  terminal", item 6, with the rejected ways of saying so).
- Home Manager wrote the nushell line through `extraConfig`, after the
  parts it writes from `settings` and `configFile` (home-manager
  `modules/programs/nushell.nix` at the pinned rev 3c830b3e, the
  `config.nu` `mkMerge`), so those ran twice. The module now puts it at
  the front of `config.nu` (`home.file.<configDir>/config.nu.text`,
  `mkBefore`); a check asserts it precedes every part, and fails with
  `mkAfter`. The "manages none of bash, zsh and fish" warning now counts
  nushell too (it fired for a nushell-only home).
- `nix` failed for a while mid-session (missing store libraries, "Too
  many open files in system"); the owner restored the system.
- Checks: fmt, clippy, docs and the full suite (215, 24, 6, 15, 22) pass.
- The first flake check failed: the module declared the nushell
  `config.nu` entry for homes without nushell (`mkIf` on its text); the
  `mkIf` now wraps the whole `home.file` entry. The flake check passes
  (exit 0, "all checks passed!").
- Version set to 0.1.5 (`session-socket` removed, nushell support, re-registration).

## 2026-12-28 04:25 UTC

- The Home Manager module's default package was the flake's own build (its own nixpkgs import), so overlays and pinned packages in the consumer's package set never reached its dependencies. It is now built from the `pkgs` the module receives; `packages.<system>` is unchanged. Checked: `nix flake check` passes; with plain nixpkgs the module default is the flake package's derivation, and a consumer overlay on one dependency changes it.
- Version set to 0.1.6 for the release.
