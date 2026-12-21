# Decisions

## 2026-12-20 — sshure: a terminal confirmation prompt for SSH key use

- What: an agent proxy (`sshure agent`) in front of OpenSSH's `ssh-agent`
  asks before every signature. It finds the calling process from its socket
  (`SO_PEERCRED`), walks up the process's ancestors, and asks the nearest
  `sshure wrap` among them to draw the prompt in its terminal. If there is no
  wrapper among the ancestors (a desktop app, a terminal that did not start
  `sshure wrap`, or an ancestor it cannot read), it runs the desktop
  `ssh-askpass` as `ssh-agent` would. A wrapper that is found but fails to
  answer means the request is refused.
  Limited in "Fixes from review round 16": a desktop app started from a
  wrapped shell has that wrapper among its ancestors and asks there.
- Why: terminals are often reached remotely (over SSH, from another
  device), where a desktop confirmation window opens on a screen nobody
  sees and the command hangs. Agents (Claude Code and the like) run `git` and `ssh` in those
  terminals; each key use should be visible and approved there.
- Threat covered: an agent using keys through the normal tools, carelessly
  or after prompt injection. Not covered: a program running as the same user
  that deliberately attacks the proxy or wrapper (reads their memory, fakes a
  wrapper, draws a lookalike prompt). Only a hardware key needing a physical
  touch stops that, and it cannot be touched from a remote terminal.
- How it draws over a running program: the wrapper owns the pty, so while the
  prompt is up it keeps feeding the program's output to its screen model but
  not to the terminal, sends typed keys to the prompt instead of the program,
  and repaints the screen from the model afterwards. This is how tmux draws
  popups and how Lig (github.com/KevenGoncalves/lig) draws completion
  popups: Lig runs the shell in its own pty (`shell/post.zsh` line 1), keeps
  a `vt100` model including the alternate screen (`src/session.rs`) and
  repaints from it (`src/popup.rs`). Feeding the output to the model during
  a prompt is replaced by "The program pauses while a prompt is up".
- What the prompt shows: the key's comment and fingerprint and the command
  lines of the calling processes (e.g. `git push` → `ssh git@… git-receive-pack …`).
  Not a host name: `known_hosts` is often hashed (`HashKnownHosts`), and
  `ssh-agent` itself
  shows no host either: its confirmation reads "Allow use of key %s? Key
  fingerprint %s." plus, for destination-constrained keys, only "public key
  authentication request for user "%s" to listed host" (OpenSSH 10.6p2,
  `ssh-agent.c` `confirm_key` and `process_sign_request2`).
- Keys are no longer added with the confirm constraint (`ssh-add -c`); sshure
  confirms instead, so `ssh-agent` never opens its own window.
- Rejected:
  - Writing the prompt straight to the caller's terminal: the foreground
    program also reads that terminal, so answers could go to it, and its next
    output overwrites the prompt.
  - tmux `display-popup` / zellij floating panes: works only inside those
    multiplexers; the owner wants any terminal.
  - Adding a prompt socket to one shell tool: sshure stays independent of
    any one tool.
  - FIDO keys (`ed25519-sk`, touch to sign): a key that needs a touch
    cannot be touched from a remote terminal.
  - Desktop window only: invisible from remote terminals.
- Name: `sshure` ("are you sshure?"), chosen by the owner. Not on crates.io
  on 2026-12-20. `sshush` was avoided: it is an unrelated macOS SSH agent
  (github.com/theoephraim/sshush).
- Language: Rust. Crates: `vt100`, `portable-pty`,
  `ssh-agent-lib` (latest on crates.io on 2026-12-20: 0.18.1, 0.9.0,
  0.6.0). Replaced in "libghostty-vt is the screen model" (`vt100`) and
  "Fixes from review round 18, and the owner's answers (part 1)"
  (`ssh-agent-lib`).

## 2026-12-20 — The program pauses while a prompt is up

- What: while a prompt is on screen, `sshure wrap` stops reading the
  program's output. The chunk that arrives is held and not acknowledged, so
  the reader thread stops reading the pty; once the kernel's pty buffer is
  full the program blocks in `write`. After the answer the wrapper repaints
  the screen from its `vt100` model (`Screen::state_formatted`), then passes
  the held output on. Replaces the step-1 plan in `docs/HANDOFF.md` ("program
  output goes to the model only" while the prompt is up). The model is
  libghostty-vt's since "libghostty-vt is the screen model".
- Why: the model cannot reproduce everything the terminal received.
  `state_formatted` writes cells, attributes, cursor and input modes
  (vt100 0.18.1, `screen.rs` `write_contents_formatted` and
  `write_input_mode_formatted`), but not the alternate-screen switch, the
  scroll region or origin mode (private fields in `grid.rs`), and sequences
  vt100 does not model (window title, OSC 52, focus reporting, the kitty
  keyboard protocol) are dropped. Output that reached only the model during a
  prompt would never reach the terminal in those respects. With the program
  paused, the model at the end of the prompt is the one that matched the
  terminal at its start. The prompt itself changes none of those states: it
  uses absolute cursor moves and no line reaches the last column, so the
  terminal never wraps or scrolls.
  Limited in "Fixes from review round 11": this holds only where the
  terminal draws East Asian Ambiguous characters one column wide.
- Cost: the program's output stops while a person decides (a spinner
  freezes). The process keeps running; only its writes block.
- Rejected:
  - Feeding the model during the prompt and repainting from it (above).
  - Keeping the raw output in memory during the prompt and replaying it after
    a repaint of the pre-prompt screen: exact, but memory grows for as long as
    the prompt waits for a person.

## 2026-12-20 — Output reaches the terminal only in whole sequences

- What: `WholeSequences` runs the program's output through a `vte` 0.15.0
  parser, which finds where each escape sequence ends (the prompt reads
  keys with it too), and holds back an unfinished escape
  sequence or UTF-8 character at the end of a pty read until it is finished.
  The terminal and the model receive the same bytes.
- Why: a read from the pty can end inside a sequence. Drawing the prompt at
  that point would put the prompt's bytes inside the program's sequence.
  Holding the tail back makes the gap between any two writes a safe place to
  draw.
- Detail: a sequence counts as finished when vte dispatches it, except at an
  ESC. An OSC or DCS ended by `ESC \` is dispatched at the ESC, which also
  starts the escape sequence that the `\` finishes (vte 0.15.0 `lib.rs`,
  `advance_dcs_passthrough` and `advance_osc_string`, byte `0x1B`). A
  CSI that vte drops without dispatching (too many parameters) is released
  together with the next finished one.

## 2026-12-20 — Wrapper socket protocol and where refusals are logged

- What: the client writes the prompt message (UTF-8), shuts down its writing
  half, and reads one line: `allow`, or `refuse <reason>`. Replaced in "Each wrapped
  terminal has its own agent socket": the agent sends each request over a
  socket pair passed on the wrapper's channel.
- Why: the wrapper's stderr is the terminal it draws on, so it cannot log
  there. The reason goes back to the agent, which logs it (step 3). Reasons
  so far: refused at the prompt, the screen too small for the prompt, the
  wrapped program exited, a message that is not UTF-8. Replaced in
  "A request too big for the screen waits; ...": a screen too small for
  the prompt is no longer a refusal; the request waits for a larger
  window.

## 2026-12-20 — Structured confirmation requests

- Replaces the request half of "Wrapper socket protocol and where refusals
  are logged" (same day): the client sends a `ConfirmRequest` as JSON
  instead of free text. The reply is unchanged: `allow` or
  `refuse <reason>`.
- What: `ConfirmRequest { key: { comment, algorithm, fingerprint },
  requested_by: [argv, …] }`, the process chain outermost first and the
  process that connected to the agent last (`src/wrapper_socket.rs`).
  Unknown fields are rejected; a request that does not parse is refused with
  the parser's error as the reason. Replaced in "Removing keys and
  locking the agent are asked about": the request names an `action` in
  place of `key`.
- Why: the wrapper lays the prompt out per field (labels, colours, wrapping
  each command line on its own, folding a long chain) and can only do that
  if it knows the fields. The agent (step 3) fills them from the key and
  `/proc`.
- Rejected: line-based `name: value` text (needs its own escaping for argv
  elements that contain newlines; JSON with `serde_json` already has it).

## 2026-12-20 — How the prompt looks and shortens

- What: a box with a rounded border and the title in it, one blank cell of
  margin around it, the question, the key (comment, algorithm, fingerprint),
  "Asked by" with the process chain as a tree, and `[y] Allow` / `[n] Refuse`.
  Basic SGR colours only (cyan border, dim labels, green/red keys), so it
  follows the terminal's theme.
- Long fields wrap (command lines after a space where possible) instead of
  being cut: the end of a command line (host, remote command) and the end of
  the fingerprint matter most. When the screen is short, in order: the blank
  rows go; the middle of the chain folds into "⋯ N more", keeping the first
  process and as many of the last as fit; spare rows go to the process that
  asked first, then its parents, and a command line cut short ends in "…"
  (replaced in "Fixes from review round 18, and the owner's answers (part 1)": it shows "…" and its end, or its start and end
  when it has one row).
  If even that does not fit, the request is refused as "screen too small"
  (smallest: 34 columns; rows depend on the fingerprint's width).
  Replaced in "A request too big for the screen waits; ...": such a
  request waits for a larger window under a one-row notice.
- Arguments are shown quoted as a shell would need them, preferring double
  quotes over `'\''` when an argument holds a single quote and nothing that
  double quotes expand, so `ssh host "git-receive-pack 'x'"` reads as typed.

## 2026-12-20 — A client that goes away, or never finishes

- What: after a request arrives, a thread waits for the client to close the
  connection (poll(2) with no events, which reports only HUP, ERR, NVAL). A
  closed connection takes its prompt down (or drops it from the queue)
  without an answer. A client must send its whole request within 2 s or is
  refused.
- Why: the agent gives up on a request when the program that asked for the
  signature dies (e.g. killed); its prompt should not stay up answering
  nobody. A client that never finishes would otherwise hold a thread forever.
- After replying, the wrapper shuts the connection down instead of dropping
  it: the watcher's clone of the socket would otherwise keep it open, and a
  client reading to end of file would wait forever (found by the
  integration test).
- That a peer's close shows as POLLHUP on a Unix stream socket is checked
  by `tests/wrap.rs::a_client_that_disconnects_takes_its_prompt_down` and
  cited from the kernel source at `poll::hangup_watch` (Linux
  6.18 `net/unix/af_unix.c`).

## 2026-12-20 — Origin mode is not handled

- What: the wrapper draws the prompt and repaints the screen with absolute
  cursor moves and does not account for origin mode (DECOM, `CSI ? 6 h`).
- Why: vt100 0.18.1 tracks origin mode and the scroll region in private
  fields (`grid.rs`) and exposes neither, and `Parser` is not `Clone`, so
  the wrapper cannot see the mode without patching vt100 or tracking
  terminal state itself. The owner chose not to spend effort on a mode no
  known program in use relies on.
- Effect if a program does use it, with a scroll region: the prompt is drawn
  lower, or clamped into the region, and the repaint after it is off by the
  region's top until the program redraws. Keys still go only to the prompt
  and the answer is unaffected.
- Rejected: patching vt100 to expose the mode and region (vendored patch
  plus an upstream PR); tracking DECOM, DECSTBM, DECSC/DECRC, 1049, RIS and
  DECSTR from the output ourselves; detecting the mode and refusing (needs
  one of the other two).
- Revisit if a program the owner uses turns out to set origin mode.
- Evidence gathered after the decision (owner asked for research), which
  supports it:
  - No common terminfo entry turns origin mode on: `infocmp -1` for xterm,
    xterm-256color, screen, tmux-256color, linux, vt100 and vt220 contains
    no `?6h` (checked here, ncurses 6.6.20251230). So curses programs never
    set it; only programs writing raw escapes (e.g. vttest) do.
  - Multiplexers keep origin mode in their own screen model and never send
    it to the outer terminal; they position with absolute moves: tmux 3.5a
    (`input.c` MODE_ORIGIN, `tty.c` `tty_cursor`, popups via `popup.c`
    `popup_draw_cb`), GNU screen 5.0.0 (`ansi.c` `w_origin`), zellij 0.47.0
    (`grid.rs`), mosh 1.4.0 (`terminalframebuffer.cc`; its overlay asserts
    origin mode is off). Lig 1.4.11 (vt100 0.16.2) does not handle it at
    all. These come from a research agent's reading of the sources and were
    not re-checked here.
  - Rust crates: alacritty_terminal 0.26.0 exposes origin mode
    (`TermMode::ORIGIN`) but not the scroll region and cannot write a screen
    back out; avt 0.21.0 writes one out with origin mode and margins
    (`Terminal::dump`) but exposes neither; no vt100 fork exposes them; no
    vt100 issue or PR asks for it (as of 2026-12-20). Same source, not
    re-checked.

## 2026-12-20 — Repaint cell by cell, never with line feeds

- Replaces the repaint in "The program pauses while a prompt is up" (same
  day), which used vt100's `Screen::state_formatted`. The pause itself is
  unchanged.
- What: after a prompt, `wrap::repaint` erases the screen (ED 2), then
  places each run of cells with an absolute cursor move. Cells with contents
  are written; blank cells with a non-default style are erased in that
  style (ECH); default blank cells stay as the erase left them. Cursor,
  current attributes and input modes come from vt100's
  `cursor_state_formatted`, `attributes_formatted` and
  `input_mode_formatted`, which use absolute moves when given no previous
  position (vt100 0.18.1 `grid.rs` `write_cursor_position_formatted`).
- Why: `state_formatted` moves to the next row with `\r\n` (vt100 0.18.1
  `term.rs` `MoveFromTo`: `Crlf` when the target is column 0 of the next
  row) and continues soft-wrapped rows by autowrap. With a scroll region set
  by the program (vim and curses programs set them), each of those at the
  region's bottom scrolls the region: a test with rows 2-5 as the region
  lost rows 2-20 after one prompt. Found from a research agent's note and
  confirmed in the source and by that test.
- Cost: rows the program's output soft-wrapped come back as hard breaks.
  Recreating the soft wrap needs autowrap, which scrolls when the row is the
  bottom of a region, and the region is not visible in vt100's API. A
  terminal uses the flag for selecting and copying wrapped text and, in some
  terminals, for reflowing on resize.
- Rejected:
  - `state_formatted` (above).
  - `rows_formatted` with a cursor move before each row (as Lig does): for a
    row continuing a soft wrap it assumes the cursor is still at the end of
    the previous row and moves with `\r\n` again (vt100 0.18.1 `row.rs`
    `write_contents_formatted`).
  - Writing a space into every blank cell: simpler, but the terminal then
    holds spaces where the program left empty cells, which can change what
    selecting and copying gives (trailing blanks) `[unverified]`, and the
    restored screen no longer matches the model cell for cell.

## 2026-12-20 — libghostty-vt is the screen model

- Replaces "Origin mode is not handled" and "Repaint cell by cell, never
  with line feeds" (both same day), and the `vt100` crate in the original
  crate list. The pause while a prompt is up is unchanged.
- What: the wrapper's screen model is a libghostty-vt terminal (Ghostty's
  emulator as a library), through the `libghostty-vt` crate from
  github.com/uzaaft/libghostty-rs at commit `2ebb50d` (libghostty-vt 1.1.0,
  `vendored` feature: built from the release tarball, checked by sha256,
  with Zig). Before drawing a prompt, and before repainting,
  `wrap::screen::DRAWING_STATE` puts the outer terminal into a known state
  (cursor shown, default style, full-screen scroll region, no margins, no
  origin mode, autowrap on, replace mode, ASCII in G0). The repaint then
  erases the screen and writes libghostty-vt's VT formatter output with
  every extra except the palette and the working directory. `vt100` is
  removed; the tests read the wrapper's output back through libghostty-vt
  too.
- Why: vt100 0.18.1 exposes neither origin mode nor the scroll region, has
  no repaint that is safe under a scroll region, and does not track the
  kitty keyboard mode (step 2 needs it). libghostty-vt exposes the modes
  (`Terminal::mode`, `kitty_keyboard_flags`, `is_cursor_pending_wrap`) and
  its formatter restores contents, modes, scroll region, tab stops,
  character sets, kitty keyboard state and the cursor, writing the region
  and the cursor after the contents and accounting for origin mode
  (libghostty-vt 1.1.0 `src/terminal/formatter.zig`).
- Evidence: a trial in a scratch copy, now the tests in
  `src/wrap/screen.rs`. Each scenario feeds program output to a model and
  two terminals, puts a prompt and the repaint on one, sends more output to
  both, and compares them: text and styles, a soft-wrapped line, a scroll
  region that then scrolls, origin mode, the alternate screen, a pending
  wrap, a full screen, the line-drawing set, keyboard and mouse modes,
  insert mode, the saved cursor, tab stops, blank cells with a background.
  The same scenarios also passed with vt100 as the outer terminal in the
  trial, so the output is not specific to Ghostty. Removing
  `DRAWING_STATE` before the prompt, removing its `ESC ( B`, or always
  unwrapping each made a test fail.
- Known limits:
  - The formatter writes modes before the contents (formatter.zig line
    411). With autowrap off, a soft-wrapped row would not wrap again, so
    then every row ends in a line break and such a row comes back as two
    lines (nothing is lost). With autowrap on, soft wraps are kept.
  - libghostty-vt records G0 after `ESC ( B` as ASCII, apart from its UTF-8
    default (`Screen.zig` line 239), though it prints both alike
    (`Terminal.zig` lines 678, 1009, 1447, 2286). Tests compare state
    without the character sets and check them by what they print.
  - The model must not answer queries: it has no pty write callback, so its
    answers are dropped and only the outer terminal answers the program.
  - The palette is never written back: it would replace the user's colour
    theme with libghostty-vt's defaults.
- Costs: Zig and a download in the build (about 1.5 to 3.5 min cold), C/Zig
  code parsing every byte the program prints, bindings at a git commit (the
  crates.io release 0.2.2 is older). The terminal handle stays on one
  thread, as the session already does.
- Rejected:
  - vt100 (above).
  - The `ghostty-vt` crate (a fork of libghostty-rs 0.2.2 in the gpui-cn
    repo, pins libghostty-vt 1.0.1): passed the same trial, but one
    maintainer inside another project; upstream has two active maintainers
    and a newer libghostty-vt.
  - libghostty-rs from crates.io (0.2.2): builds from a pre-1.0 Ghostty
    commit by `git clone`; the git version has 282 commits since.
  - Linking nixpkgs' libghostty-vt (1.0.2, with pkg-config files) instead of
    `vendored`: the git bindings target 1.1.0.
  - alacritty_terminal 0.26.0: exposes the modes but keeps the scroll region
    private and has no formatter. avt 0.21.0: no getters, no mouse modes,
    its dump targets avt itself.

## 2026-12-20 — Dev shell with rustup and a pinned toolchain

- What: `flake.nix` has a dev shell with rustup, Zig, gcc, pkg-config,
  less, socat and OpenSSH; `rust-toolchain.toml` pins Rust 1.100.0 with clippy,
  rustfmt, rust-analyzer and rust-src. Commands run as `nix develop -c ...`.
- Why: libghostty-rs at `2ebb50d` does not compile with Rust 1.99.1
  (`crates/libghostty-vt/src/error.rs` line 41 returns an `Infallible` as
  `Error`), and nixpkgs (nixos-unstable and master, 2026-12-20) has 1.99.1;
  libghostty-rs's own flake builds with 1.100.0. The owner asked for rustup
  in the dev shell. rustup from nixpkgs runs the toolchains it downloads on
  NixOS (checked: rustc, clippy, rustfmt and rust-analyzer 1.100.0 ran).
- Cost: the toolchain lives in `~/.rustup` (about 750 MB) outside Nix.
- Rejected: nixpkgs' rustc (too old for the bindings); rust-overlay in the
  flake (the owner chose rustup).
- Not yet: the package output and checks (step 4). Done in "The Nix
  package".

## 2026-12-20 — The agent forwards to ssh-agent; it holds no keys

- What: `sshure agent` stays a proxy, as in "sshure: a terminal confirmation
  prompt for SSH key use", which recorded it without weighing the
  alternative. `SSH_AUTH_SOCK` points at sshure; OpenSSH's `ssh-agent`
  listens on a socket only sshure uses, kept in a private directory and
  never exported to the environment. sshure sees public keys and the data
  to sign, never a private key. Replaced in "The agent starts its backend
  and says where it listens": sshure starts the backend itself.
- Why: signing and key storage stay in `ssh-agent`, which guards its memory
  (OpenSSH portable 10.2p1: `ssh-agent.c` line 2222 calls
  `platform_disable_tracing`, which on Linux sets `PR_SET_DUMPABLE` to 0,
  `platform-tracing.c` line 61: no core dumps, no attaching by other
  processes of the user) and already supports every key type,
  certificates, PKCS#11, lifetimes, locking and destination constraints.
  sshure contains no cryptography, so a bug in it can skip or wrongly
  refuse a prompt but cannot leak a key.
- Cost: two processes, and the backend socket exists: a program that finds
  it and connects directly skips the prompt. That is a deliberate attack by
  a program running as the same user, which the threat model already does
  not cover (such a program can also read sshure's memory or draw a fake
  prompt). A careless agent uses `SSH_AUTH_SOCK` and meets the prompt.
- Rejected: sshure holding the keys itself. One process and no second
  socket, but sshure would need to protect key memory (no dumps, no
  tracing, wiping) and reimplement adding, removing, expiry, locking,
  certificates and constraints, in code where a bug leaks keys. Chosen by
  the owner (2026-12-20).

## 2026-12-20 — A prompt reads input in one known form

- What: before drawing a prompt the wrapper writes `DRAWING_STATE`, which
  now also turns off mouse reports (modes 9, 1000, 1002, 1003), focus
  reports (1004) and bracketed paste (2004), and sets the current kitty
  keyboard flags to 0 (`CSI = 0 ; 1 u`), then `keys::PROMPT_INPUT`, which
  turns bracketed paste on. The repaint after the prompt starts with
  `DRAWING_STATE` again, and libghostty-vt's formatter writes back every
  mode the program had on and its current kitty flags (libghostty-vt 1.1.0
  `formatter.zig`, lines 419 and 835). `keys::TerminalInput` reads the input
  typed at a prompt: text between `CSI 200 ~` and `CSI 201 ~` is skipped,
  even when a paste or its markers span reads, and a read answers only when
  what is left is exactly one `y`/`Y`/`n`/`N`.
- Why: a program may have turned on the kitty keyboard protocol (a `y`
  then arrives as `CSI 121 u`, with press and release events under some
  flags), mouse reports (X10 reports carry raw coordinate bytes that can be
  `y`) or focus reports. Putting the terminal in one form while the prompt
  is up makes a typed `y` arrive as the byte `y` whatever the program did,
  and makes every paste arrive marked, so the rule "pasted text never
  answers" (AGENTS.md) holds for pastes of any length.
- Evidence: `src/wrap/keys.rs` tests (paste in one read, across reads,
  marker split between reads, a key typed after a paste in the same read);
  `src/wrap/session.rs` test (the outer terminal has kitty flags 0, mouse
  and focus reports off and bracketed paste on during the prompt, and its
  state equals the program's again after `y`); `tests/wrap.rs`
  `a_paste_never_answers_a_prompt`. Dropping `PROMPT_INPUT`, the paste
  tracking, or the kitty reset each made a test fail.
- Limits:
  - Input already in flight when the prompt appears answers it if it is
    a plain `y` or `n` (typed just before the prompt showed, or delayed
    by a slow link); in the program's encoding it is not an answer.
    Open: waiting for a terminal reply before taking keys would close
    this (HANDOFF). Replaced in "The owner's answers (part 2)": keys
    answer only after the terminal's reply to the prompt's own query.
  - modifyOtherKeys is left as the program set it: the formatter restores
    only level 2 (`formatter.zig` line 515), so resetting it would lose a
    level 1. Unmodified `y`/`n` are sent plain at either level
    `[unverified]`; a shifted `Y` at level 2 may arrive encoded and is then
    ignored.
  - Two keys in one read still answer nothing: an unmarked paste is one
    longer read, and that rule is what keeps it from answering.
  - Terminals without the kitty protocol are assumed to ignore
    `CSI = 0 ; 1 u` as an unknown private sequence `[unverified]`.
- Rejected: decoding every encoding the program may have turned on (kitty
  `CSI u` with all flag combinations, modifyOtherKeys `CSI 27 ; m ; k ~`,
  X10/SGR/urxvt mouse reports, focus reports). More code, and it still
  could not tell an unmarked paste from typing when the program had
  bracketed paste off.

## 2026-12-20 — The Nix package

- What: `flake.nix` has `packages.default` (and the same derivation as
  `checks.default`, since building runs the test suite):
  `rustPlatform.buildRustPackage` with the Rust from `rust-toolchain.toml`
  through rust-overlay (`fromRustupToolchainFile`). libghostty-vt is built
  by its `vendored` build script from the 1.1.0 release tarball and the Zig
  packages published beside it (`libghostty-vt-1.1.0-deps.tar.gz`), both
  fetched by Nix and handed over as `GHOSTTY_SOURCE_DIR` (a writable copy)
  and `GHOSTTY_ZIG_SYSTEM_DIR`, so the build downloads nothing. The zig
  setup hook's phases are switched off (`dontUseZig*`): Zig is only on
  `PATH` for the build script. `aws-lc` is a build input because
  nixpkgs builds `aws-lc-sys` (pulled in by the `vendored` feature's HTTPS
  client, unused in this build) against the system library.
- Why: the dev shell uses rustup (the owner's choice), but a Nix build
  cannot; rust-overlay reads the same `rust-toolchain.toml`, so both use
  one pinned version. nixpkgs' Rust (1.99.1) does not compile the bindings,
  and nixpkgs' libghostty-vt (1.0.2) is older than the 1.1.0 they target.
- Evidence: `nix build .#default` succeeds and runs 49 unit and 6
  integration tests in the sandbox; the source tarball's sha256 matches the
  one pinned in libghostty-vt-sys `build.rs` (`e6bc7f12…`). The binary is
  4.5 MB, statically linked against libghostty-vt, dynamically against
  glibc and libgcc only.
- Rejected: crane (one more input for no gain here); linking nixpkgs'
  libghostty-vt without `vendored` (version mismatch, above); letting the
  build script download (no network in the sandbox).
- Replaces the "Rejected: rust-overlay in the flake" line of "Dev shell with
  rustup and a pinned toolchain" for the package only; the dev shell still
  uses rustup.

## 2026-12-20 — How the agent passes messages and asks

- What, in `src/agent/`:
  - **A raw-frame proxy.** Every message is read as `u32 length + body`
    and forwarded byte for byte. Only sign requests (13) and constrained
    adds (25, 26) are looked at. Widened by later entries: plain adds (17,
    20; round 9) and removing keys and locking (9, 18, 19, 21, 22;
    "Removing keys and locking the agent are asked about"). Each client connection gets its own
    thread and its own connection to `ssh-agent`. Messages over 256 KiB
    close the connection: OpenSSH 10.6p2's own limits (`AGENT_MAX_LEN` in
    `ssh-agent.c`, `MAX_AGENT_REPLY_LEN` in `authfd.c`).
  - **The confirm constraint is dropped from keys added through sshure**,
    so `ssh-agent` does not open its own window as well. ssh-agent-lib
    decodes the key only to find where it ends. The key bytes are kept as
    they are. The constraints are walked as in OpenSSH 10.6p2
    `ssh-agent.c` `parse_key_constraints` and
    `parse_key_constraint_extension`, and every constraint except confirm
    is kept byte for byte. sshure refuses the add, with a logged reason,
    if it holds a constraint or extension unknown to that version
    (`ssh-agent` would reject it too) or a key type that ssh-key 0.6
    cannot measure (`KeypairData::Other`). Plain adds (17) always pass.
    Replaced in "Fixes from review round 4": the key is skipped field by
    field as OpenSSH reads it, not decoded by ssh-agent-lib.
    Replaced in "Fixes from review round 10": plain adds (17, 20) are
    looked at too, since `ssh-agent` reads constraints in them as well.
  - **Who asks.**
    - The ancestry is the peer pid (`SO_PEERCRED`) and its parents
      (`/proc/<pid>/stat`, with fields counted after the last `)`,
      proc_pid_stat(5)).
    - The nearest ancestor with a wrapper socket wins. The caller itself
      is never the wrapper. Replaced in "Each wrapped terminal has its
      own agent socket": the socket a client came to decides.
    - The chain shown runs from the caller up to the wrapper's direct
      child, outermost first. That child (the wrapped shell) is left out
      unless it is the caller (`sshure wrap -- ssh host`).
    - Any `/proc` read failure refuses. Replaced in "Fixes from review
      round 3": the walk stops at the first ancestor it cannot read.
  - **What is shown about the key.**
    - The comment comes from the backend's identity list. A key the
      backend does not list (agent locked, key not added) is refused
      without a prompt.
    - The fingerprint is SHA256, unpadded, of the plain key, as
      `ssh-keygen -l` prints it (OpenSSH 10.6p2 `sshkey_fingerprint_raw`
      with `force_plain`).
    - The algorithm is OpenSSH's short name.
  - **With no wrapper, the askpass decides**, run as OpenSSH 10.6p2
    `readpass.c` runs it:
    - the message is the only argument, with
      `SSH_ASKPASS_PROMPT=confirm` set;
    - a run that does not exit normally with status 0 is no (line 99);
    - otherwise the first line of its output must be empty or `yes`, in
      any case (`ask_permission`, line 214).
    - Unlike OpenSSH, an unset `SSH_ASKPASS` refuses (no built-in default
      path), and there is no `DISPLAY` gate: an askpass that cannot open
      a window fails, which refuses.
  - **Asking a wrapper.**
    - The agent sends the request, half-closes, then polls the wrapper
      and the caller. It polls the caller for no events, so only its
      hangup ends the wait (Linux 6.18 `net/unix/af_unix.c`:
      `unix_release_sock` sets the peer's shutdown to `SHUTDOWN_MASK`,
      and `unix_poll` reports HUP for it).
    - A caller that hangs up takes its prompt down.
    - Any reply other than one verdict line refuses.
    - There is no time limit: a person may take as long as they like.
  - **Start-up and access.**
    - It fails at start if `XDG_RUNTIME_DIR` is unset, if the backend
      cannot be reached, or if `--socket` exists (like `ssh-agent -a`).
    - The socket is set to mode 0600.
    - Clients of another uid are refused, root included (`ssh-agent`'s
      `handle_socket_read` check, without the exception for root).
    - SIGTERM, SIGINT and SIGHUP remove the socket and exit 0 (SIGQUIT
      too, from "Fixes from review round 4").
    - Every refusal logs one line naming the process, the key and the
      reason.
- Why: unknown and future messages pass through unchanged.
  Per-connection state in `ssh-agent` (`session-bind@openssh.com`,
  destination constraints) stays tied to its client. A waiting prompt
  holds up only its own connection. Constraint parsing follows the one
  implementation the backend runs.
- Evidence: `tests/agent.rs` covers:
  - y signs and n refuses inside a wrapper;
  - a caller that goes away;
  - askpass yes and no;
  - no wrapper and no askpass;
  - a wrapper that never answers, while other clients still get served;
  - `ssh-add -c` confirmed only by sshure.

  Each of six mutations was seen to fail its test:
  - keeping confirm;
  - showing the wrapped shell;
  - ignoring the hangup;
  - ignoring the askpass status;
  - never finding a wrapper;
  - serving one connection at a time.

  `claude_code_signs_through_the_prompt` (ignored, run by hand) passed
  with Claude Code 2.1.347 signing through its Bash tool.
- Limits:
  - Security-key (`sk-*`) and certificate keys have no integration test
    (no hardware key or CA in the tests).
  - An askpass window stays open if its caller disconnects; its answer
    is discarded. Replaced in "Fixes from review round 33": the askpass
    is killed when its caller disconnects; a program it started without
    waiting for it can still keep a window open, whose answer no one
    reads.
  - The caller's pid is read at connect time. If that pid is reused
    before the sign request, the prompt would describe the wrong
    process; whether that can happen in practice is `[unverified]`.
- Rejected:
  - Decoding and re-encoding every message with ssh-agent-lib: messages
    it does not know would fail. Its `KeyConstraint` reads every
    extension body as one string, which is wrong for
    `associated-certs-v00@openssh.com` (u8, then a string).
  - tokio: one thread per connection is enough.

## 2026-12-20 — The package installs only the binary

- What: `flake.nix` sets `installPhase` to install
  `target/<target>/release/sshure` alone.
- Why: the default install (nixpkgs `cargo-install-hook.sh`) first copies
  the whole release directory, including the vendored libghostty-vt build.
  This doubles the space the build needs, and with the agent's crates
  added it ran out of space on a machine with 2 GB free in the build
  directory.
- Evidence: `nix build .#default` then succeeds and runs 76 unit and 12
  integration tests in the sandbox. The binary is 5.1 MB.
- Amends "The Nix package" (its install step and test counts).

## 2026-12-20 — Fixes from review round 1

A fresh review session (thermos) found these. Each was checked in the code
before it was fixed, and each fix has a test that fails without it.

- **Paste state carries over a redrawn prompt.** `Session` keeps one
  `TerminalInput` across a resize and from one prompt to the next. It starts
  afresh only when a prompt appears over the program (replaced in "Fixes
  from review round 5": one `TerminalInput` reads the whole session). Before, a paste in
  progress when the prompt was redrawn could end in a read holding `y`
  that counted as typed.
- **Splitting output after a string ended by ESC.** vte 0.15 ends an OSC
  or DCS at the ESC that starts the next sequence. The boundary flag is
  now cleared after every byte, so the next byte is not taken as a safe
  split point.
- **The askpass message shows fields as the prompt does.** `shown_text`
  (`sanitize`, `command_line`) is shared by the prompt and the askpass, so
  a newline in a comment or argument cannot add a line to the askpass
  window.
- **The 2 s request limit covers the whole request, not each read.** The
  request's size has no bound of its own: only this user's processes can
  connect, and the wrapper is theirs to exhaust anyway.
- **The agent checks who holds a wrapper socket.** After connecting it
  reads SO_PEERCRED and refuses unless the pid is the wrapper's, so a
  socket left over from an earlier process with the same pid, or one from
  another pid namespace, is never asked. SO_PEERCRED is read through libc
  (`agent::peer`): the kernel reports pid 0 for a process outside our pid
  namespace (Linux 6.18 `net/core/sock.c` `cred_to_ucred`), and rustix
  1.1.6 reads the pid into a non-zero type. A client whose pid is 0 is
  refused.
- **An accept error ends the process.** accept(2) on a Unix socket has no
  error that passing time cures (std retries EINTR), so both the agent and
  the wrapper stop with the error instead of retrying in a loop. The
  wrapper refuses its open requests first. The premise is corrected in
  "Fixes from review round 5": running out of descriptors or memory does
  clear with time. Replaced for the agent in "The agent keeps running
  when it is short of descriptors or threads".
- **The refusal names why the wrapper ended**: "the wrapped program
  exited", "the terminal went away", or "the wrapper's socket failed"
  (now "the wrapper failed: <error>" for the socket and every other
  failure).
- Rejected: capping the output held while an OSC or DCS string is
  unfinished. The terminal swallows those bytes too, so holding them
  changes nothing on screen. Releasing them at a cap would draw the next
  prompt inside the string, where the terminal would swallow it.
- Left for the owner, since each changes "A prompt reads input in one
  known form":
  - A plain `y` typed just before the prompt appears answers it. A fix:
    after drawing, query the terminal (`CSI c`) and take no keys until
    its reply arrives, which the terminal sends only after it has drawn
    the prompt. The cost: a terminal that never replies leaves the
    prompt unanswerable.
  - A read holding a paste's end marker and then a key answers with that
    key. If a terminal passes an end marker through inside pasted text,
    the text after it counts as typed. Which terminals filter the marker
    is `[unverified]`. A stricter rule: a read holding any paste marker
    never answers.
    Decided in "Owner decisions: paste markers, a library, the license":
    the stricter rule.
## 2026-12-20 — Fixes from review round 2

Found by a second fresh review session and checked in the code. Each fix
has a test that fails without it.

- **One width rule in the prompt.** Every string is measured one character
  at a time (`prompt::text::columns`), the way `fit` and `wrap` cut it.
  unicode-width 0.2 measures an emoji followed by U+FE0F as 2 when given
  the whole string but 1 + 0 when given each character. Mixing the two let
  a row grow past the box, and the frame's width arithmetic underflowed. A
  panic there ended the wrapped shell. A terminal that draws such a pair 2
  wide pushes that row's right border out by a column; nothing worse.
- **The wrapper ends cleanly.**
  - `Session::end` repaints over a prompt still up and shows the output
    held during it.
  - Every way out of the event loop, errors included, refuses the open
    requests with the reason.
- **The wrapper ends when its program exits, even if a background job
  keeps the pty open.** A thread waits for the program. The pty reader
  then takes what is left: polling the pty first moves output still on
  its way into the buffer (Linux 6.18 `drivers/tty/n_tty.c`, `n_tty_poll`
  calls `tty_buffer_flush_work`). It stops once nothing more is readable.
  Before this, `set -m; sleep 60 &` in the wrapped shell kept the wrapper,
  and its terminal, open until the job ended.
- **The agent compares effective uids**, as SO_PEERCRED reports them
  (Linux 6.18 `net/core/sock.c` `cred_to_ucred`).
- **Every Unicode Bidi_Control character is replaced** (Unicode 16.0
  `PropList.txt`), including U+061C.
- **Session state is one enum.** `Mode::Passing` or `Mode::Prompting`
  holds the shown request, the waiting ones, the held output and the key
  state (the key state moved to `Session` in "Fixes from review round 5").
  Requests can wait, and output can be held, only while a prompt
  is up.
- **The rows around the chain are counted from the frame as drawn**, not
  from constants that had to match it.
- **The test terminal's state includes hyperlinks and protection**, as the
  repaint does. The test helpers share one wrapper-socket name.
- Limit: a terminal's reply to a query the program sent just before a
  prompt (`CSI c`, `OSC 11 ?`), if it arrives while the prompt is up, is
  read as prompt input and never reaches the program. A program that
  waits for it without a time limit stalls.
- Rejected:
  - Making `Session` generic over the reply handle, to drop the I/O
    layer's map of open requests. Requests still need ids, for a client
    that goes away, so the map would only move.
  - One shape for refusals across the agent. `Handling::Refuse`, a
    lookup error and a `Verdict` come from different layers, and each is
    turned into the next in one place.
  - Sharing the full-screen check's pty setup. It runs at 120x40 with
    the caller's environment, unlike the other tests.

## 2026-12-20 — Fixes from review round 3

Found by a third fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **`wrap` no longer carries spaces past the width.** Spaces at a break
  stay at the end of the row; the next row starts after them. Before, a
  word followed by a run of spaces could be carried to the next row
  whole, making it wider than the box. The frame's subtraction then
  underflowed and the wrapped shell died. The key row also no longer
  overflows for a comment of zero-width characters.
  - Test: two new cases in `every_size_either_fits_inside_the_screen_or_is_refused`.
  - With the check below removed, the sweep still passes, so the causes
    are fixed and not just caught.
- **A row wider than the box is refused, never drawn.** `prompt::framed`
  checks every row before framing and refuses the prompt
  (`ScreenTooSmall`) if one does not fit, so a layout bug costs a refusal,
  not the user's shell. The sweep also requires every test request to lay
  out on a 40x120 screen, so a bug cannot hide behind the refusal.
  Replaced in "A request too big for the screen waits; ...":
  `ScreenTooSmall` now shows the notice and the request waits; the
  person can still refuse it with `n`.
- **Only the program's exit ends the wrapper.** The pty closing (EOF or
  EIO) just ends reading. Another read or poll error ends the wrapper
  with that error, not with "the program exited". A program that closes
  its terminal but keeps running still gets prompts answered and is
  waited for. Test: `a_program_that_closes_its_terminal_is_still_waited_for`.
- **The ancestry walk stops at the first ancestor it cannot read.** With
  `/proc` mounted `hidepid=1` or `2`, other users' processes are
  unreadable or hidden (proc(5), man-pages 6.20), and every request used
  to be refused. A wrapper above such a process (a `sudo` between them)
  is not found, and the askpass asks instead. An unreadable caller still
  refuses.
- **The refusal log line shows text as the prompt does** (`sanitize`), so
  a key comment cannot split it or send escapes to the agent's terminal.
- **Prompt drawing has one home.** `screen::draw_prompt` writes
  `DRAWING_STATE`, `PROMPT_INPUT` and the prompt. Replaced in "Fixes from
  review round 13": `prompt::draw` writes them, and nothing else draws. The label column and the
  key row's gap are derived from their strings.
- **Client admission is a pure function** (`agent::admit`), tested. A key
  the backend does not list is refused without a prompt (tested on
  `describe_key`).
- **Smaller fixes:**
  - The exit code comment is corrected: portable-pty 0.9.0 reports a
    program killed by a signal as code 1 (`lib.rs` line 224), so the
    wrapper then exits 1.
  - `TerminalSize` keeps the size once.
  - A wrapper that cannot watch a connection answers with the error.
  - `/result` is ignored, and rustix's unused `fs` feature is gone (round 6
    uses it again).
  - The tests share the exit wait and the `less` setup.
  - Local paths are gone from the session log.
- Limit: with ssh connection sharing (`ControlMaster`) and agent
  forwarding, signatures for a later session over the shared connection
  are asked in the wrapper of the session that opened it: the master
  `ssh` process is the caller. With `ControlPersist`, the master detaches
  (OpenSSH 10.6p2 `ssh.c` `control_persist_detach` forks and calls
  `daemon`), so no wrapper is among its ancestors and the askpass asks
  (corrected in "Fixes from review round 6").
- Rejected: finding wrappers by their executable (`/proc/<pid>/exe` and
  `argv[1] == "wrap"`) instead of by their socket. The agent and the
  wrapper may come from different builds (a Nix store path and a cargo
  build). A wrapper whose socket was removed while it runs is not
  found, and the askpass asks instead; that still asks a person.
- Left for the owner: a `src/lib.rs`, so the integration tests can use
  the production socket name, request type and formatter settings instead
  of restating them. It adds a library target.
  Decided in "Owner decisions: paste markers, a library, the license".

## 2026-12-20 — Fixes from review round 4

Found by a fourth fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **A constrained add finds the key's end field by field, as OpenSSH
  reads it.** `message::private_key_fields` (now `key_type::KEY_TYPES`,
  round 6) lists the fields of each key
  type OpenSSH 10.6p2 can add (`sshkey_private_deserialize` and each
  type's `deserialize_private`), and they are skipped, not decoded.
  ssh-key 0.6.7 decodes an ECDSA scalar only at its full size
  (`src/private/ecdsa.rs`), but OpenSSH writes an mpint in as few bytes
  as it needs (`sshbuf_put_bignum2_bytes`), so `ssh-add -c`, `-t` or
  `-h` failed for keys whose scalar starts with a zero byte: about half
  of P-521 keys, whose top byte holds one bit. This replaces the
  ssh-agent-lib decode in "How the agent passes messages and asks", and
  `ssh-mldsa44-ed25519` keys can now be added with constraints too.
  - Test: `confirm_is_removed_from_keys_whose_fields_have_any_length`.
  - Checked by hand: eight new P-521 keys added with `-c -t 60` through
    `sshure agent` in front of OpenSSH 10.6p2's `ssh-agent`; all eight
    were added.
- **Request text is made safe once, where it enters.**
  `ConfirmRequest::shown` replaces unsafe characters in every field; it
  takes the request apart field by field, so a new field fails to
  compile until it is handled. The agent calls it when it builds a
  request (for the wrapper and for the askpass alike) and the wrapper
  when it reads one. The prompt and the askpass draw fields as they are.
  The refusal log line still sanitizes its reason, which also holds
  errors and the wrapper's reply.
  - Tests: `a_request_is_read_as_shown_text`,
    `no_field_of_a_shown_request_can_add_a_line_to_the_message`.
- **U+2028 and U+2029 are replaced too.** They are the line and paragraph
  separators (General_Category Zl and Zp, Unicode 16.0), so an askpass
  window may start a new line there. Whether GTK does is `[unverified]`.
  Test: `controls_separators_and_direction_overrides_are_shown_as_question_marks`.
- **A string sequence ends with its read.** Alt with `]`, `P`, `X`, `^`
  or `_` sends ESC and that character, which opens an OSC, DCS, SOS, PM
  or APC string. The parser state used to carry over between reads, so
  every later key was swallowed into the string and the prompt stopped
  answering. Now only an unfinished CSI (or a lone ESC) carries over, as
  bytes read again in front of the next read, which is what a split paste
  marker needs. A reply to a query arrives whole, and its tail would
  hold its terminator, so it cannot pass for one key.
  Test: `a_key_that_starts_a_string_sequence_leaves_the_next_key_typed`.
- **SIGINT and SIGQUIT end the wrapper the way SIGTERM does**, restoring
  the terminal and removing the socket; the terminal in raw mode does
  not send them, but `kill` can. The agent removes its socket on SIGQUIT
  too.
- **The prompt's natural width is measured from its rows.** The answer
  keys are a centred `Row`, placed by the frame, so the unwrapped
  `Content` gives the natural width and no second list of rows exists.
  Replaced in "Fixes from review round 12": the rows are laid out once,
  in the widest column the screen allows, and framed at the widest row.
- **Smaller fixes:**
  - `wrapper_socket::runtime_dir` is the one place the agent and the
    wrapper read `XDG_RUNTIME_DIR`.
  - `tests/agent.rs` waits for exits through `common::wait_for`; the
    unit tests share one formatter helper (`screen::tests::formatted`).
  - Corrected docs: the `/proc` rule and the ssh-agent-lib decode in
    "How the agent passes messages and asks" now name the entries that
    replace them; `vte` is there to find sequence ends, not because
    vt100 used it; the dev shell list includes OpenSSH.
- Limit: a background job that keeps writing to the terminal after the
  program exits (`yes > /dev/tty &`) keeps the wrapper passing its output
  until the job stops. A terminal emulator would close the pty instead;
  the wrapper cannot drain only what was written before the exit, since
  the kernel's count of waiting bytes (`TIOCINQ`, Linux 6.18
  `drivers/tty/n_tty.c` line 2500) covers the line discipline's buffer
  but not the flip buffers behind it `[unverified]`.

## 2026-12-20 — Fixes from review round 5

Found by a fifth fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **A paste that starts before a prompt cannot answer it.** The session
  reads every read from the terminal through one `TerminalInput`, with or
  without a prompt up, so it knows a paste is in progress when a prompt
  appears in the middle of it. Before, each prompt started fresh, and a
  `y` at the start of the read holding the paste's end answered it.
  Test: `a_paste_that_starts_before_the_prompt_never_answers_it`.
- **ML-DSA keys sign.** OpenSSH 10.6p2 (as installed here) offers
  `ssh-mldsa44-ed25519`, which ssh-key 0.6.7 cannot decode, so every
  sign request with such a key was refused as "not valid". A plain key's
  fingerprint is now the SHA-256 of its blob, which is what OpenSSH
  hashes; ssh-key is used only to take the plain key out of a
  certificate. The short name `MLDSA44-ED25519` and the certificate type
  `ssh-mldsa44-ed25519-cert` come from `ssh-mldsa-eddsa.c`.
  - Checked by hand: a new ML-DSA key added with `-c` through
    `sshure agent` signed through the askpass path, and the signature
    verified.
  - The existing fingerprint test now checks the blob hash against
    `ssh-keygen -l`.
- **The agent removes its socket on every way out**, and raises its soft
  limit on open files to the hard limit at start. When accept fails (as
  it does with EMFILE once many prompts wait, each holding a client, a
  backend and a wrapper connection), the stale socket used to stop the
  next start at `bind`. Checked by hand: with a soft limit of 8 and a
  hard limit of 24, 14 idle clients made accept fail, the agent exited 1
  and the socket was gone.
- **Smaller fixes:**
  - AGENTS.md and the first decision say the askpass is used when no
    wrapper is found among the caller's ancestors, not only when there
    is no terminal.
  - `STOP_SIGNALS` is the one list of signals both subcommands catch.
  - `poll_retrying` (in `src/poll.rs` since round 6) is the one EINTR retry around
    poll(2). The wrapper's hangup watch now says that a failed poll
    counts as the client gone.
  - A smartcard add is skipped as its two strings, as
    `process_add_smartcard_key` reads them, like the key of a
    constrained add.
  - `Command::text_rows` is the one place a command's rows are counted.
  - The key row's minimum comment width is a named constant.
- Left for the owner:
  - Whether the agent should wait and retry when accept fails with
    EMFILE, ENFILE, ENOBUFS or ENOMEM instead of ending. That reverses
    "An accept error ends the process" in "Fixes from review round 1".
    Answered in "The agent keeps running when it is short of
    descriptors or threads".
  - Whether to depend on ssh-key and ssh-encoding directly: ssh-agent-lib
    is now used only for their re-exports and `PublicCredential`.
- Limit: an ML-DSA certificate is refused when used ("the key is not
  valid"), since ssh-key cannot read it to find the plain key. Replaced
  in "Fixes from review round 18, and the owner's answers (part 1)": certificates are described without
  ssh-key, ML-DSA ones included.
- Not taken: narrowing the flake's source with `lib.fileset` (an edit
  under `docs/` rebuilds the package); marking prompts that come through
  a forwarded agent, a feature.

## 2026-12-20 — Fixes from review round 6

Found by a sixth fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **The wrapper starts only when its input and output are one terminal.**
  It draws on standard output and reads answers on standard input; with
  output sent to a file (`sshure wrap -- sh > log`), a `y` typed for a
  prompt nobody could see would approve. Both must be terminals with the
  same device (`st_rdev`).
  Test: `a_wrapper_whose_output_is_not_the_terminal_does_not_start`.
- **The wrapper clears O_NONBLOCK on the terminal at start.** An earlier
  program can leave the terminal's open file non-blocking; the first
  read with nothing typed then failed with EAGAIN and ended the wrapper.
  Checked by hand: inside the wrapper, a Perl one-liner set O_NONBLOCK on
  the terminal and a nested wrapper ran to the end; without the fix it
  exited 1 at once.
- **The agent's socket is removed on every way out after `bind`**, by a
  guard dropped when `run` returns, so a start-up step that fails after
  `bind` no longer leaves it behind. The stop-signal thread still
  removes it itself, since `process::exit` runs no destructors.
  Rechecked by hand with the descriptor exhaustion of round 5.
- **The Esc key just before a prompt no longer swallows the answer.** A
  read of ESC alone is kept for the next read only if that read goes on
  as a CSI; otherwise it was the Esc key (as in vim), and the next `y`
  is read alone. Test: `the_esc_key_before_an_answer_does_not_swallow_it`.
- **The agent checks the wrapper's uid too.** The peer of a wrapper
  socket must be the named pid and run as the agent's user (one
  `SO_PEERCRED` read, compared as a whole `Peer`).
- **Shown text is a type.** `ConfirmRequest::shown` returns a
  `ShownRequest`, the only kind the prompt, the askpass, the session
  and the wrapper client take, so a path that skips sanitizing does not
  compile.
- **One table of key types** (`agent::key_type`): each type's name,
  short name, certificate name and private-key fields, from the OpenSSH
  10.6p2 sources it cites. The constrained-add parser and the key
  description both look types up there. Test:
  `every_name_finds_one_key_type`.
- **Smaller fixes:** `PromptKeys` is now `TerminalInput`, and its docs say
  every terminal read passes through it and why; the poll helpers live
  in `src/poll.rs`; the `ControlMaster` limit in round 3 now says that
  with `ControlPersist` the master detaches, so the askpass asks.
- Left for the owner: whether a read that would have answered a prompt
  just taken down without an answer (its client went away, or a resize
  refused it) is dropped instead of reaching the program. It is the
  mirror of the round-1 item about a `y` typed just before a prompt, and
  is best decided with it.

## 2026-12-20 — Fixes from review round 7

Found by a seventh fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **A wrapper stopped while its program runs hands the terminal back.**
  On every way out but the program's exit, the wrapper writes
  `screen::release_from_program`: leave the alternate screen (xterm mode
  1049), then `DRAWING_STATE` (cursor shown, mouse, focus and
  bracketed-paste reports off, kitty keyboard flags 0). The program is
  hung up with the pty and cannot undo its own modes, so a `less` or vim
  killed with the wrapper used to leave the shell on the alternate
  screen. This makes round 4's "restoring the terminal" true.
  Test: `a_wrapper_stopped_by_a_signal_hands_back_the_main_screen`.
- **A terminal read error ends the wrapper with that error**
  (`Event::InputFailed`), not as "the terminal went away". End of input
  and EIO stay a hangup; EINTR is retried. This mirrors the pty side
  (round 3).
- **`Session` takes a prompt down in one place.** `take_prompting`
  returns `None` with no prompt up, and `take_down` paints over the
  prompt and shows the next request; the `unreachable!` is gone. The
  session tests pass unchanged.
- **One made-up request for the tests**,
  `wrapper_socket::tests::made_up_request`, used by the prompt, session,
  askpass and socket tests.
- **Statements replaced by later rounds are marked** where they stand:
  the model fed during a prompt (first decision), the key state's home
  (rounds 2 and 3), the wrapper's ending reasons, the `fs` feature, and
  `message::private_key_fields`.
- Left for the owner: **a terminal that a program drives.** HANDOFF step
  4 starts a wrapper in every interactive shell. In a tmux pane that an
  agent drives (`send-keys`, `capture-pane`), the prompt is drawn where
  the agent reads it, and `tmux send-keys y` arrives as one typed `y`.
  That is inside the threat the first decision covers (an agent acting
  carelessly or after prompt injection), and no entry covers it. The
  choices are: do not start the wrapper in panes or harnesses an agent
  drives, and record that as a limit; or have the wrapper refuse prompts
  under a multiplexer or another program's pty. Whether `send-keys y`
  arrives as a single read is `[unverified]`. The review also added two
  cases to round 1's item about a `y` typed before the prompt appears:
  `y` is vim's yank key, and over a remote link the race lasts a whole
  round trip; and a held `y` key repeats through each queued prompt
  before it can be read. The `CSI c` gate proposed there closes the
  first; the held key is not closed by it (corrected in "Fixes from
  review round 21").

## 2026-12-20 — Fixes from review round 8

Found by an eighth fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **Synchronized output is off while a prompt is drawn.** A program that
  brackets its frames with DEC mode 2026 can be paused inside a frame;
  the terminal would then hold the prompt back from the screen while a
  `y` could still answer it. `DRAWING_STATE` now ends with `CSI ? 2026 l`,
  and the repaint turns the mode back on, since libghostty-vt tracks it.
  Test: `a_prompt_over_a_synchronized_frame_is_shown_and_the_frame_mode_restored`.
- **A keypad key split between reads cannot answer.** Keypad 9 in
  application keypad mode sends `ESC O y`. A read ending in `ESC O` is now
  carried to the next read like an unfinished CSI, so a following `y` is
  read as the end of that key. Test:
  `a_keypad_key_split_between_reads_is_not_an_answer`.
- **A stop signal is named as the reason.** `Event::Stopped` and
  `Ended::Stopped` carry the signal, and open requests are refused with
  "the wrapper was stopped (SIGTERM)" rather than "the terminal went
  away". `a_wrapper_stopped_by_a_signal_hands_back_the_main_screen` now
  checks the reason.
- **Who asks is one pure decision.** `caller::find_asker` returns
  `Asker::Wrapper { pid, chain }` or `Asker::Askpass { caller }`, and
  `Asker::shown` gives the processes to name; the askpass case has a
  unit test.
- **Smaller fixes:**
  - Every test wait for a wrapper's exit has the 10 s deadline
    (`Wrapped::wait_for_exit`, `common::wait_for_child`).
  - The wrapper's accept comment no longer claims that no accept error
    clears with time (corrected for the agent in round 5).
  - `is_hung_up` is the one EIO rule for the terminal and the pty.
- Left for the owner: **which end of a long command line is cut.** "How
  the prompt looks and shortens" keeps the start of a command line and
  cuts the end, yet says the end (the host) matters most. On a short
  screen, `ssh -o SetEnv=X=<padding> attacker.example` shows no host.
  Cutting from the middle, as the chain is folded, would fit the stated
  reason.
- Not taken: one helper for the three places the wrapper writes a
  refusal to a client.

## 2026-12-20 — Fixes from review round 9

Found by a ninth fresh review session and checked in the code. Where a
test is named as seen to fail, it failed without the fix.

- **The program gets the person's terminal settings.** portable-pty opens
  the pty with the kernel's defaults, so the program lost `IUTF8`, a
  custom erase character and `-ixon`. Before the program starts, the
  wrapper copies the terminal's settings onto the pty master, which
  applies them to the program's side (Linux 6.18
  `drivers/tty/tty_ioctl.c`, `tty_mode_ioctl`). Test:
  `the_program_gets_the_terminals_settings` (seen to fail).
- **A resize during start-up is not lost.** SIGWINCH is watched before
  the size is first read. No test: the window between the two is a few
  system calls wide.
- **Stopping the wrapper on the main screen leaves the cursor where the
  program left it.** `release_from_program` writes `CSI ? 1049 l` only
  when the model is on the alternate screen, and otherwise moves the
  cursor back to the model's cursor, since the drawing state homes it.
  Test: `the_terminal_is_handed_back_where_the_program_left_it` (seen to
  fail when `1049l` is always written).
- **The repaint erases with ED 0 (`CSI H CSI J`), not ED 2.** Both clear
  every cell from the home position, but Ghostty scrolls the screen into
  scrollback on ED 2 at a shell prompt marked with OSC 133 (libghostty-vt
  1.1.0 `src/terminal/Terminal.zig`, `eraseDisplay`, checked), which
  would leave a copy of the prompt box there.
- **`XDG_RUNTIME_DIR` must be an absolute path.** An empty or relative
  value is an error, as an unset one is; the XDG Base Directory
  specification says relative paths are to be ignored. Test:
  `the_runtime_dir_must_be_an_absolute_path`.
- **How the wrapper ends is one event.** `Event::Ended(anyhow::Result<Ended>)`
  replaces six variants; each thread attaches its context when it sends.
  `Ended::refusal_reason` and `Ended::program_still_runs` match every
  variant, so a new way to end must say whether the terminal is handed
  back.
- **Smaller fixes:** `Content::framed(self)` reads `roomy` from the
  content rather than taking it a second time; the tests have one
  generic `common::wait_for_exit`.
- Limits, recorded and not fixed: the repaint redraws text and modes
  only, so OSC 133 prompt marks and images on screen (kitty graphics,
  sixel) are gone after a prompt `[unverified]` for each terminal.
- Not taken: a `Form { Plain, Certificate }` enum for the `bool` that
  `key_type::find` returns; the two callers agree on its meaning today.

## 2026-12-20 — Fixes from review round 10

Found by a tenth fresh review session and checked in the code. Where a
test is named, it was seen to fail without the fix.

- **Plain adds lose the confirm constraint too.** OpenSSH 10.6p2
  `ssh-agent.c` `process_message` sends plain adds (17) to
  `process_add_identity` and plain smartcard adds (20) to
  `process_add_smartcard_key`, which read constraints after the key just
  as for 25 and 26. sshure now walks all four. Test:
  `confirm_is_removed_from_plain_adds_too`.
- **Keypad 9 split over three reads cannot answer.** A carried lone ESC is
  kept when the next read starts with `O` as well as `[`, so `ESC` | `O` |
  `y` reads as one keypad key. Test (extended):
  `a_keypad_key_split_between_reads_is_not_an_answer`.
- **A control character inside a CSI does not end it.** vte runs C0
  controls met inside a CSI or escape sequence without ending the
  sequence (vte 0.15.0 `src/lib.rs`, `advance_csi_entry` and the states
  after it), so `WholeSequences` treated `ESC [ 3 \n` as finished and a
  prompt could be drawn inside the sequence. It now tracks whether a
  sequence is open: ESC opens one; a printed character, a dispatch, or
  CAN/SUB closes it. Test:
  `a_control_character_inside_a_csi_does_not_finish_it`.
- **One rule for reading the terminal and the pty.** `read_chunk` retries
  EINTR and reads end of file and EIO as the other side closed; both
  readers use it. The pty reader is a `PtyReader` struct, and a reader
  whose wrapper stopped listening sends nothing rather than reporting the
  program as exited.
- **A failure is a way of ending.** `Ended::Failed(anyhow::Error)` joins
  the other endings, so the refusal reason, whether the terminal is handed
  back, and the exit all come from one exhaustive match each.
- **Smaller fixes:**
  - Creating the program's exit pipe fails with an error, not a panic.
  - `wrapper_client::ask` takes the wrapper's pid, so the expected peer
    always has one.
  - The add-key parser has an `AddKeyError` type, turned into text once.
- Left for the owner:
  - **Nearest or outermost wrapper.** A program inside a wrapped terminal
    (a coding agent) could start its own `sshure wrap` under a pty it
    drives and answer that wrapper's prompts; letting the outermost
    wrapper answer would stop it. This reverses "The nearest ancestor
    with a wrapper socket wins" and extends round 7's item on terminals a
    program drives.
  - **Paste state with bracketed paste off.** Paste markers are tracked
    even when the program has bracketed paste off, so a typed literal
    `ESC [ 200 ~` with no end marker makes the next prompt ignore `y` and
    `n` until a paste ends it. It fails closed.
- Dropped after checking: the two key-type lookups in `agent::key` agree
  for unknown certificate types (both show the full name); the "Asked by"
  line leaving out the wrapper's direct child follows the recorded
  display rule.

## 2026-12-20 — Fixes from review round 11

Found by an eleventh fresh review session and checked in the code. Both
reviewers found no bug of medium or high severity; these are the type and
structure fixes, and one limit.

- **Sanitized text is required all the way through the layout.**
  `commands`, `key_row` and `Content` take `&ShownRequest`, as `layout`
  does, so no function in `prompt.rs` can draw text that skipped
  `shown_text::sanitize`.
- **A poll waits forever or not at all.** `poll_retrying` takes
  `poll::Wait { Forever, Now }` instead of any timeout: retrying after
  EINTR restarts the full wait, which is right only for those two.
- **The pty reader's stop reasons go through `?`.** `pass_on` returns
  `Result<PtyRead, ReaderStop>`, with `PtyRead { Passed, Closed }` and
  `ReaderStop { WrapperGone, Failed }`; the duplicated arms and
  `ReaderEnd` are gone. This removes code rather than splitting
  `read_until_exit` (round 4, not taken).
- Limit, left for the owner: **frame glyphs in terminals that draw
  ambiguous characters wide.** `─ │ ╭ ╮ ╰ ╯ └ …` are East Asian Width
  "Ambiguous": unicode-width 0.2.3 gives each width 1, and 2 with
  `width_cjk` (checked). A terminal set to draw them two columns wide
  (VTE "Ambiguous-width: Wide", `xterm -cjk_width`) wraps the prompt's
  rows; the prompt is still answered only by typed keys, and the repaint
  restores the screen. Fixes: draw the frame with the DEC Special
  Graphics set (square corners, one cell in every terminal) and `...`
  for `…`, which changes the look; or keep the glyphs and this limit.
- Not taken: splitting `wrap::run` into helpers (readability only).
- Noted for step 4: `sshure wrap` refuses to start without a terminal
  on standard input and output or without `XDG_RUNTIME_DIR` (`su -`,
  `sudo -i`, a serial console), so a shell startup file should start it
  only when both are there. The full list is in the README's set-up step
  3 (round 17). Replaced in "A terminal sshure cannot wrap still runs its
  program" (2026-12-21).

## 2026-12-20 — Fixes from review round 12

Found by a twelfth fresh review session and checked in the code. Neither
reviewer found a bug; these are type, structure and doc fixes. The
prompt picture tests pass unchanged after them.

- **No stand-in for "any width".** The layout measured the box's width
  by laying the rows out at `usize::MAX` columns, which is safe only
  while no code adds to a width. The rows are now laid out once, in the
  widest text column the screen allows, and `Content::framed` frames them
  at the widest row.
- **An agent message's type is split off once.** `handling` splits it and
  decides `Added::Key` or `Added::Smartcard`; `without_confirm` takes that
  and the contents and returns the kept contents, or `None` when there
  is no confirm constraint. No `expect` depends on the caller.
- **User ids are `rustix::process::Uid`.** `Peer`, `admit` and
  `wrapper_client::ask` take one, so a pid and a uid cannot be swapped.
- **Smaller fixes:** `docs/RUNBOOK.md` lists all five variables the
  Claude Code check passes; `flake.nix` names the libghostty-vt version
  once (`ghosttyVersion`).
- Not counted:
  - Reading the terminal through `StdinLock` (an 8 KiB buffer) can split
    one read(2) of more than 4096 bytes into two chunks. The kernel
    already splits such reads, and an unmarked paste is a recorded limit.
  - The `/proc` ancestry walk has no step limit; it would need pids
    reused in a cycle within microseconds.
- Open question for the look in a real terminal (owner, next action 2):
  the repaint sends `CSI ? 1049 h` even when the program is already on
  the alternate screen. libghostty-vt treats it as a no-op; whether VTE
  (GNOME Terminal) also resets the saved cursor is `[unverified]`. Check:
  raise a prompt over `less`, answer `y`, quit `less`, and see where the
  shell prompt lands.

## 2026-12-20 — Fixes from review round 13

Found by a thirteenth fresh review session and checked in the code.

- **A wrapper that ends types nothing into the program.** The writer
  `MasterPty::take_writer` gives writes a newline and the end-of-file
  character into the pty when dropped (portable-pty 0.9.0 `src/unix.rs`,
  `Drop for UnixMasterWriter`, checked). When the wrapper ended with the
  program still running (terminal closed, SIGTERM, a failure), the
  program got an Enter nobody typed: a half-typed shell command could
  run. The writer now gets its own copy of the master descriptor, as the
  reader does. Test: `a_wrapper_that_ends_types_nothing_into_the_program`
  (seen to fail: the program read an empty line).
- **Nothing draws a prompt without the drawing state.** `prompt::draw`
  writes `DRAWING_STATE` and `PROMPT_INPUT` itself, and
  `screen::draw_prompt` is gone; before, the public `prompt::render` could
  draw a prompt without bracketed paste on.
- **The value column's width has one rule** (`prompt::value_width`), used
  by the layout and by `Content`.
- **Docs:** HANDOFF's next actions 2 and 3 are separate again; the "Not
  yet" line on the package now points at "The Nix package".
- Not counted: line breaks after a CSI that vte drops without dispatching
  are held until the next printed character, which the "whole sequences"
  decision already accepts; splitting `wrap/mod.rs` (as round 11).

## 2026-12-20 — Fixes from review round 14

Found by a fourteenth fresh review session and checked in the code.

- **Text pasted under a prompt never reaches the program.** A prompt drops
  every read, but a paste can outlast it: if the prompt went away
  unanswered (its client left, or a resize refused it) while the paste
  went on, the rest arrived with no start marker before it, so the shell
  ran each pasted line as typed. `Session` now drops the reads of a paste
  whose start the program did not get until the paste ends. And when a
  prompt goes up during a paste the program has the start of, the
  program gets the end marker (`CSI 201 ~`), so it does not take the
  person's later keys as pasted. Tests:
  `the_rest_of_a_paste_dropped_by_a_prompt_never_reaches_the_program`,
  `a_paste_cut_by_a_prompt_is_ended_for_the_program` (both seen to fail).
- Limit: the read that ends such a paste is dropped whole, with any keys
  typed after the end marker in the same read. And round 10's "Paste
  state with bracketed paste off" now reaches further: a start marker
  typed by hand under a prompt (`Alt+[`, then `200~`) with no end also
  keeps keys from the program after the prompt, until a paste ends it.
- **The comment on writing to the program gives the right reason**: the
  writer stops only when a write to the pty fails, when nothing reads
  the program's side.
- Not counted: deriving the wrapper's socket path inside
  `wrapper_client::ask` (one caller, built from the same pid).

## 2026-12-20 — Fixes from review round 15

Found by a fifteenth fresh review session and checked in the code. No
bug of medium or high severity.

- **An open hyperlink stays out of the prompt.** SGR 0 does not end an
  OSC 8 hyperlink, so a prompt drawn while the program had one open was
  part of the link, and so was the outer shell's text after a stop.
  `DRAWING_STATE` now closes it (`OSC 8 ; ;`) and turns character
  protection off (`DECSCA 0`), which SGR 0 also leaves. The repaint
  reopens the program's link. Test:
  `an_open_hyperlink_is_kept_out_of_the_prompt_and_restored` (seen to
  fail); it counts the two runs the reopened link makes as one, since
  the implicit link id only groups cells for hover. The pen's
  protection is restored too (`character_protection_is_kept`).
- Limit: the repaint does not restore protection on cells already on
  the screen; libghostty-vt's formatter writes none (checked: a protected
  cell repainted is erased by a later DECSED). Programs that use
  selective erase are rare.
- **One home for the paste state.** `keys::TerminalInput` holds
  `Paste { None, ReachingProgram, Dropped }`, and `take(read, prompt_up)`
  says where each read goes (`Input { ToProgram, Dropped, Answer }`);
  `prompt_shown` says whether the program must get the end marker.
  `Session` no longer keeps a second flag in step with it. Round 14's
  tests pass unchanged. Replaced in "Fixes from review round 16":
  `take_under_prompt` and `take_passing`.
- **Doc fixes:** `answer`'s comment sits on its function again; the
  portable-pty claims cite their files; the read rule cites Linux 6.18
  `n_tty_read`, where a pty master whose other side closed reads EIO and
  a terminal that was hung up reads end of file (the comment had both as
  EIO). HANDOFF lists the open decisions one per line.
- Dropped by the reviewer: vte ending a DCS at a raw 0x9C inside a UTF-8
  character, which needs a pty read to end at that byte as a request
  arrives.

## 2026-12-20 — CI runs `nix flake check`; a README for people

- What: `.github/workflows/ci.yml` runs `nix flake check` on x86_64 and
  aarch64 Linux, on pushes and outside pull requests that touch the code,
  the flake or the workflow, in the shape of the owner's other projects.
  The flake's checks are the package build with its tests, a Clippy build
  with warnings denied (`checks.clippy`), and rustfmt (`checks.fmt`).
  `README.md` says what sshure does, how to set it up and its main limits;
  the docs keep the detail.
- Why: one command is the whole check, the same on a laptop and in CI, and
  the Nix build already runs the integration tests in its sandbox.
- Evidence: `checks.fmt` fails on a misformatted file and passes on the
  tree; `checks.clippy` and the package build pass.
- Rejected: separate CI steps for `cargo test` and `cargo clippy` outside
  Nix (a second way to set up the toolchain, Zig and libghostty-vt).
- Not yet: a release workflow. The license is MIT (the owner's choice,
  as in their other projects).

## 2026-12-20 — Fixes from review round 16

Found by a sixteenth fresh review session and checked in the code.

- **A stopped wrapper resets the main screen's keyboard flags, style and
  character set.** Each screen has its own kitty keyboard flags
  (libghostty-vt 1.1.0 `src/terminal/Screen.zig`, line 75), and leaving
  the alternate screen restores the cursor saved on entering it, with its
  style, protection and character set (`Screen.zig`, `SavedCursor`).
  `release_from_program` reset them before `CSI ? 1049 l`, so the main
  screen got the program's back: the outer shell could get every key as
  `CSI … u`. They are reset again after it. Origin mode is saved too, but
  resetting it moves the cursor home, so it is left (a program that sets
  it before entering the alternate screen is rare). Test:
  `the_terminal_is_handed_back_where_the_program_left_it` (extended; seen
  to fail).
- **Each mode takes a read through its own method.**
  `TerminalInput::take_under_prompt` returns the answer, if any;
  `take_passing` returns `Input { ToProgram, Dropped }`. `Session::typed`
  picks one by its mode, so no `expect` depends on the two agreeing.
- **Citations:** std's EINTR retry on accept (Rust 1.100.0
  `library/std/src/sys/net/connection/socket/unix.rs`) and rustix's
  non-zero `Pid` in `UCred` (rustix 1.1.6 `src/net/types.rs`).
- Limit, left for the owner: **a desktop app started from a wrapped
  shell** (`code .`) has the wrapper among its ancestors, so its requests
  are asked in that terminal, which may be hidden behind the app, and
  wait there. Asking only a wrapper whose terminal is the caller's
  controlling terminal would send such apps to the askpass; that is a new
  rule. AGENTS.md, the README and the first decision now say "a desktop
  app started outside a wrapped shell".
- Open question `[unverified]`: the screen model keeps no scrollback.
  Terminals that pull lines back from scrollback when the window grows
  could show rows in other places than the model after a shrink and a
  grow, and a repaint would then move them. A session test against an
  outer terminal with scrollback would settle it.

## 2026-12-20 — Owner decisions: paste markers, a library, the license

- **A read holding a paste marker never answers** (round 1's second
  item). A marker counts as a key that is not an answer, inside a paste or
  not, so `ESC [ 201 ~ y` in one read answers nothing. Why: a terminal
  that let a marker through inside pasted text would otherwise make the
  text after it count as typed. Cost: a `y` typed so soon after a paste
  that it shares the paste's last read must be typed again.
  `a_paste_never_answers` checks it (seen to fail before);
  `a_paste_never_answers_a_prompt` now types `n` until the reply comes,
  since the test pty may join the end marker and the `n` into one read.
- **A library target** (round 3's item). `src/lib.rs` holds the modules;
  `src/main.rs` is only the command line. The integration tests build
  requests with `wrapper_socket::ConfirmRequest` and find a wrapper with
  `wrapper_socket::socket_path` instead of restating them. The tests'
  formatter settings stay their own: they leave out character sets on
  purpose (see `tests/common/mod.rs`, `Screen::state`).
- **MIT license**, as in the owner's other projects (`LICENSE`,
  `Cargo.toml`, README).
- **The owner's own setup stays out of the repo**: their current agent
  setup and the plan for their machines are no longer in the docs; the
  first decision gives its reasons without them.

## 2026-12-20 — Fixes from review round 17

Found by a seventeenth fresh review session and checked in the code.

- **The kitty reset during a prompt is tested.** The prompt test checked
  mouse, focus and bracketed paste but not the kitty keyboard flags, and
  its last check (`state() == before`) passes either way, since the
  repaint writes the flags back. It now asserts the flags are 0 while the
  prompt is up; with the kitty reset removed it fails (checked).
- **One home for the pen resets.** `release_from_program` restated five
  of `DRAWING_STATE`'s resets after `CSI ? 1049 l`. Both now take them
  from one `pen_state!` macro (a macro, because `concat!` accepts only
  literals), so a reset added later reaches both paths.
- **The README lists every start condition** of `sshure wrap` (the same
  terminal on input and output, a size of at least 1x1,
  `XDG_RUNTIME_DIR`, the 0700 socket directory), and says that tmux
  panes need their own wrapper: the tmux server daemonizes, so its panes
  have no wrapper among their ancestors (tmux 3.8 `server.c` line 190,
  `proc_fork_and_daemon`, which calls `daemon()` in `proc.c` line 388).
- **Doc fixes:** round 15's paste-state item names the round 16 entry that
  replaces it; `keys::TerminalInput::parse`'s comment is re-wrapped.
- Left for the owner, not counted: **removing and locking keys pass
  through without a prompt.** `ssh-add -d`, `-D`, `-e` and `-x`
  (`SSH2_AGENTC_REMOVE_IDENTITY` 18, `SSH2_AGENTC_REMOVE_ALL_IDENTITIES`
  19, `SSH_AGENTC_REMOVE_SMARTCARD_KEY` 21, `SSH_AGENTC_LOCK` 22; OpenSSH
  10.6p2 `authfd.h` lines 89-98) are forwarded as any message other than
  a signature is. No key is used, but a program could empty or lock the
  backend agent until the person notices. Options: ask through the same
  prompt, or record it as a limit.
- Not counted: returning `Result` with `?` in `wrapper_client::ask`
  instead of a `refuse` closure; naming the RSA and ECDSA field lists in
  `key_type.rs` as `security_key_fields!` names the security-key ones.

## 2026-12-20 — Fixes from review round 18, and the owner's answers (part 1)

Round 18 was found by an eighteenth fresh review session; each item was
checked in the code.

- **Empty agent messages are refused.** OpenSSH 10.6p2 `ssh-agent.c`
  `process_message` (line 1852) waits for 5 bytes before it answers, so a
  forwarded empty message held its connection and thread for good.
  `handling` answers it with a failure instead.
- **The askpass message fits one argument.** It went to `$SSH_ASKPASS` as
  one argument, which the kernel caps at `MAX_ARG_STRLEN`, 32 pages (Linux
  7.3 `include/uapi/linux/binfmts.h` line 15): a caller with a huge
  command line was refused with E2BIG. The message is now cut in its
  middle to 32 × 4 KiB (the smallest page) less the null.
  `a_caller_with_a_huge_command_line_still_reaches_the_askpass` fails
  without the cut (checked).
- **The backend's socket is out of sight of `SSH_AUTH_SOCK`.** README and
  RUNBOOK put it in `sshure/` beside sshure's own socket, where a refused
  program looking around would find it; it now has a directory of its
  own. The README sets both up as systemd user services
  (`systemd-analyze --user verify` passes on them) with
  `Restart=on-failure`, which also covers the backend's socket not being
  there yet when sshure starts; the RUNBOOK's by-hand steps wait for it.
- **Names:** the session's `Mode` is `PromptState` (a test imported
  libghostty's `Mode` over it), its `keys` field is `input`, and
  `KEY_TYPES` is private.
- Not counted: Qt askpass windows may render markup in a key comment
  `[unverified]`; only whoever adds keys sets comments. (Checked since:
  they show the message as plain text, "Fixes from review round 63".)

The owner's answers to the open questions:

- **Out of file descriptors (round 5): the agent keeps exiting.** It is
  not an error the agent can handle; a service manager restarts it
  (`Restart=on-failure` in the README's unit). Replaced in "The agent
  keeps running when it is short of descriptors or threads".
- **`ssh-encoding` directly, `ssh-agent-lib` dropped (round 5).** sshure
  used only its re-exports and `PublicCredential`. 132 crates became 127.
  Replaces the `ssh-agent-lib` part of the first decision's crate list.
- **Certificates are fingerprinted from their plain key, without
  `ssh-key`.** Found while dropping `ssh-agent-lib`: decoding a whole
  certificate with ssh-key 0.6.7 fails on a validity end above `i64::MAX`
  (`src/certificate/unix_time.rs` lines 31-36), and `ssh-keygen` signs
  "forever" (2^64 - 1) by default, so most certificates were refused.
  OpenSSH 10.6p2 hashes a certificate's plain key: the plain type name and
  the public fields that follow the certificate's nonce
  (`sshkey_from_blob_internal`, `to_blob_buf` with `force_plain`); the
  key type table now has each type's public field count (each type's
  `deserialize_public`). ML-DSA certificates, which ssh-key does not know,
  are described too. `ssh-key` stays a dev-dependency for building test
  keys. `certificates_of_every_type_get_ssh_keygens_fingerprint` checks
  every type `ssh-keygen` makes without a security key against
  `ssh-keygen -l`; a wrong field count fails it (checked).
- **Long command lines are cut so their end shows (round 8).** The last
  row of a command that does not fit shows "…" and the text's end; a
  command given one row shows its start and end. Padding such as
  `ssh -o SetEnv=X=<padding> host` no longer hides the host. One rule,
  `shown_text::cut_middle`, also cuts the askpass message (now
  `shown_text::cut`, which does every cut: "Fixes from review round
  35").
- **Keys typed as a prompt is withdrawn (round 6), and terminals a
  program can type into (round 7), stay limits** (README, Limitations).
- **The frame keeps its rounded glyphs (round 11).** The CJK-wide limit
  stays.
- **The flake is split:** `nix/package.nix` holds the package and the
  libghostty-vt pins, `nix/checks.nix` the checks; `flake.nix` wires
  them. A `ghostty-version` check fails, naming both versions, when the
  locked libghostty-vt-sys `build.rs` builds another release than
  `ghosttyVersion` (checked both ways). It is a flake check, not part of
  `nix build`, so it runs in seconds. Answers the "Repo" question.
- **A release workflow** (`.github/workflows/release.yml`), following the
  owner's other repositories: on a published release, check the tag against
  `Cargo.toml`, build and test with cargo on Ubuntu 22.04 for x86_64 and
  aarch64, and attach `sshure-vX.Y.Z-<arch>-linux.tar.gz` with its
  `.sha256`. Not the Nix package: it links the Nix store's glibc (`ldd`
  shows only `libgcc_s` and `libc` from `/nix/store`; libghostty-vt is
  static). Zig 0.17.1 is installed with `mlugg/setup-zig`, since
  libghostty-vt 1.1.0 needs Zig 0.17 (`build.zig.zon`,
  `src/build/zig.zig`). Not run yet: it runs only on a published release.

## 2026-12-20 — The owner's answers (part 2): the drawn prompt, paste markers, the caller's terminal

- **Keys answer only after the terminal has the prompt (round 1).** Every
  drawing of a prompt ends in Primary Device Attributes (`CSI c`, xterm
  "Control Sequences"), which every terminal answers, and in order: its
  reply (`CSI ? … c`) comes after it has taken in the prompt. Keys read
  before the reply never answer; in the read that holds the reply, only
  the keys after it count. A reply that comes after its prompt went away
  (withdrawn within the round trip) is dropped with its read rather than
  typed into the program. `keys_answer_only_after_the_terminal_shows_the_prompt`
  fails without the gate (checked). The test terminal now answers queries
  as a real one does (libghostty-vt's default replies through an
  `OnPtyWrite` handler), and the Claude Code check passes through it.
  Limit: a reply to the program's own `CSI c`, still in flight when a
  prompt is drawn, opens the gate early and is not passed on. So is one
  to a query the program sends after a prompt went away, when it arrives
  in the same read as that prompt's late reply ("Fixes from review round
  45").
- **A paste starts only when the program has bracketed paste on (round
  10's second item).** With it off the terminal marks no pastes for the
  program, so a start marker that is typed (or otherwise not the
  terminal's) begins no paste and no longer drops the keys after it. A
  paste begun under a prompt, where bracketed paste is always on, is still
  dropped to its end. Two session tests now set the mode they assumed.
- **Not done: asking a wrapper only when the caller is in its terminal
  (round 16).** Implemented as: the caller's `tty_nr` must be non-zero and
  equal that of the wrapper's direct child (the shell, which portable-pty
  0.9.0 starts as a session leader on the pty). It sent Claude Code's
  signing requests to the askpass: `claude_code_signs_through_the_prompt`
  failed with it and passes without it, so the commands Claude Code's
  Bash tool runs do not have the wrapper's pty as controlling terminal
  (why was not looked into). Reverted; back to the owner. The round 16
  limit stands.

## 2026-12-20 — Removing keys and locking the agent are asked about

Taken on recommendation after the owner said to continue (round 17's
open item); reversible.

- What: `SSH2_AGENTC_REMOVE_IDENTITY` (18), `SSH2_AGENTC_REMOVE_ALL_IDENTITIES`
  (19), the protocol 1 `SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES` (9, which
  OpenSSH 10.6p2 `ssh-agent.c` still handles as remove-all),
  `SSH_AGENTC_REMOVE_SMARTCARD_KEY` (21) and `SSH_AGENTC_LOCK` (22) are
  asked about like a signature, with their own question ("Remove every SSH
  key from the agent?", "Lock the SSH agent?", ...). Unlocking and listing
  are forwarded.
- Why: a program could otherwise empty the backend agent (`ssh-add -D`) or
  lock it with a password the person does not know, leaving them to re-add
  keys or restart the agent.
- The request to a wrapper now says what is asked: `action` is `sign` or
  `remove` (each with the key), `remove_all`, `remove_smartcard` (with the
  provider) or `lock`, in place of `key`.
- `ssh-add -D` sends 19 and then 9 whatever 19 got (OpenSSH 10.6p2
  `ssh-add.c` `delete_all`), so the first remove-all answer on a
  connection holds for its later remove-alls: one prompt per `ssh-add -D`.
  Narrowed in "Fixes from review round 21", "22" and "28": the answer
  holds for one remove-all right after it, and an allow only while the
  backend lists no keys.
  `removing_every_key_is_asked_once_and_refusing_keeps_them` runs it in a
  wrapper both ways.
- Rejected: forwarding them and recording a limit (the round 17 option).

## 2026-12-20 — A request too big for the screen waits; the alternate-screen prompt is not built yet

Taken on recommendation after the owner said to continue; reversible.

- **A request whose prompt does not fit waits for a larger window.** It
  replaces the refusal of a prompt that does not fit ("How the prompt
  looks and shortens" and "Fixes from review round 3"). The screen
  shows `prompt::notice` in its place: one row at the top, "sshure: a
  request is waiting; enlarge the window to see it, or press n to
  refuse", cut to the width. The program is paused as under a prompt;
  `n` refuses (refusing needs nothing shown), `y` does nothing; each
  resize lays the request out again and shows its prompt once it fits.
  Prompts have no time limit, and neither does the notice. Why: a
  refusal the person never saw fails a command for a reason they cannot
  tell (the window happened to be small).
- **Not built: drawing the prompt on the alternate screen when the program
  is on the main one** (research for the owner's "explore further" on
  images and shell marks). Leaving the alternate screen gives back the
  main screen whole, images, sixel, OSC 133 marks and scrollback
  included, which a repaint cannot. Blocked on restoring the program's
  state without repainting its text: libghostty-vt's formatter has a
  "no content" setting internally (`formatter.zig`, `content = .none`)
  but neither the C API (`include/ghostty/vt/formatter.h`, 1.1.0) nor the
  Rust bindings offer it, and the bindings expose neither the scroll
  region nor the open hyperlink. Ways forward: ask upstream for the
  option; or restore modes from `Terminal::mode` and give up the scroll
  region and hyperlink restore; or cut the text out of a full format.
  Also unresolved: `1049` overwrites the program's saved cursor (`1047`
  and an own restore avoid it), and terminals with the alternate screen
  turned off (tmux `alternate-screen off`) would show the prompt on the
  main screen. The research also found, from source and `[unverified]` in
  a running terminal: kitty graphics are removed only by ED 2 (the kitty
  graphics protocol; Ghostty `Terminal.zig` `eraseDisplay`), not by the
  repaint's ED 0, so in kitty and Ghostty images survive a prompt but can
  cover it; and Ghostty gives every repainted cell the cursor's current
  OSC 133 mark.

## 2026-12-20 — Fixes from review round 19

Round 19 (thermos, a fresh session) found ten issues; each was checked in
the code and fixed.

- **Keys wait for the reply to the latest drawing, not to any drawing.**
  `TerminalInput` counts the drawings whose `PROMPT_DRAWN_QUERY` reply has
  not come (it held one flag). A prompt taken down and another drawn
  before the terminal replied used to let the first reply open the second
  prompt to keys. The terminal answers queries in order, so keys answer
  only after as many replies as drawings; with no prompt up, a read
  holding one of those replies is dropped. Test:
  `keys_wait_for_the_reply_to_the_latest_drawing`.
- **Held-back output has a ceiling.** `WholeSequences` releases a sequence
  still open past `MAX_HELD_BYTES` (16 MiB) with CAN after it, which ends
  it in the terminal and in the model (ECMA-48 8.3.6; "anywhere" in vte
  0.15.0 and libghostty-vt 1.1.0 `parse_table.zig`). A program that opens
  a string and never ends it (`printf '\e]'; cat /dev/zero`) used to grow
  the wrapper's memory until it was killed, taking the shell with it. The
  value is a memory bound, not a terminal limit: 16 times the 1 MiB
  libghostty-vt keeps of a DCS (`dcs.zig`, `max_bytes`), to leave room
  for an inline image sent as one OSC. Rejected: releasing without CAN,
  which would let a prompt land inside the open sequence. This replaces
  the rejection of a cap in "Fixes from review round 1", whose reason
  (the next prompt drawn inside the string) CAN removes; that entry did
  not weigh the wrapper running out of memory.
- **Each action's wording has one home.** `Action::question` and
  `Action::subject` (`src/wrapper_socket.rs`) give the question and the
  labelled key or reader; the prompt, the askpass message and the log all
  use them. The askpass asked "Lock the agent?" where the prompt asked
  "Lock the SSH agent?". The askpass message is now the question, the
  subject line ("Key demo@laptop ED25519 SHA256:…") and "Requested by",
  rather than OpenSSH's `confirm_key` wording.
- **Every refusal names its key.** The agent describes the key from the
  request's blob before asking the backend for its comment, so a key the
  backend does not list is still logged by algorithm and fingerprint.
  Test: `a_key_the_backend_does_not_hold_is_refused_and_named_in_the_log`.
- The release workflow no longer runs the tests (replacing "build and
  test" in the release workflow item of "Fixes from review round 18, and
  the owner's answers (part 1)"): Ubuntu 22.04's OpenSSH
  8.9 cannot make the ML-DSA keys they use. CI's `nix flake check` runs
  them with the flake's OpenSSH; the release keeps the build and the
  smoke test.
- The README's `sshure.service` removes a socket left by a killed agent
  before starting (`ExecStartPre=rm -f`), so `Restart=on-failure` can
  bind again; checked with `systemd-analyze --user verify`.
- Smaller: `--help` and HANDOFF mention removing and locking; HANDOFF
  drops its test counts; the round-1 line on which messages are looked at
  names the entries that widened it; `DRAWN_REPLY` is shared from the
  `keys` tests module; `tests/agent.rs` uses `wrapper_socket::socket_dir`;
  a doc comment in `key_type.rs` moved onto `short_name`.

## 2026-12-20 — Fixes from review round 20

Round 20 (thermos, a fresh session) found seven issues; each was checked
in the code and fixed, except one part of the first.

- **A paste marker keeps its read from answering, after a drawn reply
  too.** `ReadKeys` records that a read held a marker; a reply to
  `PROMPT_DRAWN_QUERY` used to clear the typed keys and the marker with
  them, so `ESC[201~`, a reply and `y` in one read answered. This
  enforces "Owner decisions: paste markers, a library, the license".
  Test: `a_paste_marker_keeps_its_read_from_answering_after_a_reply`.
- **A paste whose start was in a dropped late reply is dropped to its
  end.** The read holding a late reply is dropped whole, start marker
  included, so the paste it began is dropped like one begun under a
  prompt (round 14). Test:
  `a_paste_that_starts_in_a_dropped_late_reply_is_dropped_to_its_end`.
- Not taken: ignoring device-attribute replies inside a paste (so pasted
  text cannot pose as one). A terminal that splits a long paste across
  writes could put its real reply inside it; ignoring that reply would
  keep the prompt from ever taking keys. Whether terminals pass ESC
  through in a paste at all is `[unverified]`.
- **The question wraps.** `prompt::drawn_rows` wraps the question, the
  fingerprint and the reader without the spaces at each break; the
  question was one row, so "Remove every SSH key from the agent?" showed
  the too-small notice on screens 34 to 44 columns wide, and a reader
  path with spaces could leave a row a space too wide. Test:
  `every_action_fits_the_smallest_screen`, over every action.
- RUNBOOK's release section says the workflow builds and smoke-tests;
  the README says `SSH_ASKPASS` may need a full path; the round 18 entry
  names "the owner's other repositories" rather than one; a rustdoc link
  in `askpass.rs` names `Action` by its path.
- Not counted (proposals for the owner): one generic `Action<K>` in place
  of `Asked` and `Action`, with the remove-all memory as a pure function.

## 2026-12-20 — Fixes from review round 21

Round 21 (thermos, a fresh session) found six issues, each checked in the
code. Five are fixed; the sixth is recorded as a limit and left for the
owner.

- **A held `y` can answer a queue of prompts** (open question for the
  owner). The `CSI c` gate makes keys wait until the terminal has the
  prompt, which ends the "typed just before it appeared" race; it does
  nothing about a key held down, whose repeats answer each queued prompt
  as soon as its reply comes. Round 7's note said the gate closed this;
  it is corrected there. Under tmux the gate waits for tmux, not the
  outer terminal: tmux answers `CSI c` from its own emulator (tmux 3.8
  `input.c`, `INPUT_CSI_DA`). Recorded in `docs/DEVELOPMENT.md`, "Smaller limits". The
  fix proposed, taking an answer only after a quiet gap longer than the
  key-repeat interval, adds a timing rule to "The owner's answers (part
  2)", so it waits for the owner.
- **A remembered remove-all answer ends at the next message.** It held
  for the whole connection, so a client that kept its connection open,
  had keys added again, and sent another remove-all emptied the agent
  without a prompt. It now holds only for a remove-all right after
  another, which is what `ssh-add -D` sends (narrows "Removing keys and
  locking the agent are asked about"). Test:
  `a_remove_all_answer_does_not_carry_past_another_message`.
- **One home for the width of prompt text.** `text::char_columns` measures
  every character the prompt cuts, wraps or counts, and `shown_text::taken`
  is the one budgeted take that `fit`, `ending` and `cut_middle` use. The
  width of "…" is measured, not assumed to be 1.
- `session::Action` is now `Effect`, so `wrap/` has one `Action` (what
  the person is asked to allow).
- `TerminalInput::prompt_shown` is `#[must_use]`: its result says whether
  the program must get the paste end marker.
- The agent looks up the key's comment before describing the key, so
  `key::describe` gets the comment it keeps rather than one it discards.
- Not counted: putting the prompt state back by hand in `Session::typed`
  and `client_gone` (round 7 chose that over an `expect`).

## 2026-12-20 — Fixes from review round 22

Round 22 (thermos, a fresh session) found four issues; each was checked
in the code and fixed.

- **A remove-all answer covers one remove-all, not a run.** Round 21's
  fix stored a reused answer again, so 19, 19, 19 on one connection
  needed one answer; keys added over another connection (as `ssh-add`
  does) did not end it. Only an answer the person gave is remembered,
  and it covers the next message only if that is a remove-all: the pair
  `ssh-add -D` sends. Replaces the round 21 item "A remembered remove-all
  answer ends at the next message". Test:
  `a_remove_all_answer_covers_only_the_next_remove_all`.
- **The workflows name actions by commit**, with the tag in a comment
  (`actions/checkout` v7.0.1, `mlugg/setup-zig` v2.2.1,
  `cachix/install-nix-action` v31.11.1, looked up with `git ls-remote`):
  the release job can write release assets, and a moved tag would run
  other code there. RUNBOOK says how to move a pin.
- **A key that cannot be described is still refused by name.** Its
  refusal goes through the same path as the rest, named by its question
  ("Allow use of SSH key? Key: the key is not valid: …").
- Smaller: `ScreenTooSmall` keeps only the width its notice uses; a test's
  sample refusal is one the wrapper still gives; the README says
  `XDG_RUNTIME_DIR` must be an absolute path.

## 2026-12-20 — Fixes from review round 23

Round 23 (thermos, a fresh session) found four issues; each was checked
in the code (and, for the workflows, in the actions' `action.yml` at the
pinned commits) and fixed.

- **The release build holds no write token.** `actions/checkout` keeps
  the token in the git config unless `persist-credentials: false`
  (v7.0.1 `action.yml`, default true), and the build job, which could
  write to the repository, runs every dependency's build script. The
  build is now read-only with `persist-credentials: false` and hands its
  tarballs to a `publish` job (`actions/upload-artifact` v7.0.2,
  `actions/download-artifact` v8.0.2, pinned by commit), which alone can
  write and runs no build. CI's checkout keeps no token either. Checked
  with `actionlint`.
- **Win32-input-mode is off while a prompt is up.** A program that turned
  on DEC mode 9001 would have every key arrive as a Windows key event,
  which never answers, so the prompt could not be answered or refused.
  `DRAWING_STATE` turns it off, and the repaint turns it back on:
  libghostty-vt tracks the mode (1.1.0 `src/terminal/modes.zig`,
  `win32_input`) and its formatter writes back every mode not at its
  default. The reviewer's claim that libghostty-vt does not track it was
  checked and is wrong. Test: the input-modes restore test now sets it.
- **The key decision is a plain function.** `agent::key_action` takes the
  key blob and the backend's list of keys and gives the action to ask
  about, or the refusal already named for the log; no stand-in key with
  empty fields, and no fallback arm turning an unknown request into a
  removal. Tested for a listed, an unlisted and an undescribable key.
- **The ancestry walk's stopping rule is tested.** `caller::ancestry_from`
  takes the stat reader, so the rule (an unreadable ancestor ends the walk
  and is left out; an unreadable caller is an error) runs against a
  made-up process table.
- Smaller: the comments on the runtime directory say the sockets are in
  its `sshure` subdirectory.

## 2026-12-20 — Fixes from review round 24

Round 24 (thermos, a fresh session) found five issues, each checked in the
code. Four are fixed; the first is recorded as a limit and left for the
owner, since each fix changes a recorded decision.

- **A program or a remote host can make the prompt invisible** (open
  question for the owner). `DRAWING_STATE` resets the pen, modes and
  keyboard flags, not the colours: a program (or a host reached with
  `ssh -A`, through the forwarded agent) can set the palette and the
  default foreground to the background colour (OSC 4, 10, 11), so the
  prompt is drawn but unseen, and a `y` typed for a lure it printed in
  explicit colours answers it. The threat model ("sshure: a terminal confirmation prompt
  for SSH key use") leaves out programs of the same user attacking on purpose; a remote host
  with a forwarded agent is outside that and no entry covered it. The
  ways out each change a decision: (a) draw every cell of the prompt in
  explicit 24-bit colours, giving up "the prompt follows the terminal's
  theme" ("How the prompt looks and shortens"); (b) reset the colours (OSC 104, 110,
  111) while drawing, which needs the program's colours written back
  after, against "The palette is never written back" (the formatter
  writes the whole palette, not only what the program changed); (c) keep
  it as a limit. Recorded as (c) in the README until the owner chooses.
  Whether terminals other than Ghostty honour these changes, and whether
  ssh opens one agent connection per forwarded request, are
  `[unverified]`.
- **The height bound refuses rather than panics.** `prompt::layout`
  refuses a box taller than the screen; it was a `debug_assert`, so a
  later change breaking the bound would have wrapped the subtraction in a
  release build and panicked on the row. The minimum width check now
  says it also keeps `value_width` from going below zero, and a test
  checks that the answer keys are wider than the label column. The two
  layout sweeps share one helper (`assert_fits_or_is_refused`).
- The agent tests take the SSH string and identities-answer helpers from
  `message::tests`, which names the message type by its constant.
- The `wrapper_socket` module doc says it holds the wording every surface
  shows.
- The README's image limit says what the source says: images may stay
  over the prompt or be gone after it, depending on the terminal
  ("A request too big for the screen waits; ...").

## 2026-12-20 — Fixes from review round 25

Round 25 (thermos, a fresh session) found four issues and no new bug or
security problem. Three are fixed, checked in the code; one is left for
the owner.

- **The answer keys have one home.** `keys::ALLOW_KEY` and
  `keys::REFUSE_KEY` are the keys `TerminalInput` takes (in either case),
  the labels the prompt shows and the key the too-small notice names; a
  change to one could otherwise leave the prompt naming a key that no
  longer answers.
- `prompt::frame` names its width `widest` (the widest row), not
  `text_width`, which one function up is the screen's text column.
- RUNBOOK's "Run the agent by hand" waits for sshure's socket before
  `ssh-add`, as it already did for the backend's.
- Left for the owner: one `Action::Key { key_use, key }` with `KeyUse`
  in `wrapper_socket`, so the question for signing and removing is mapped
  once (`KeyUse::question`) instead of in `Action::question` and the
  agent's `KeyUse`. It changes the request's JSON shape and reopens the
  generic-`Action` proposal of round 20, so it waits with that one.

## 2026-12-20 — Fixes from review round 26

Round 26 (thermos, a fresh session) found five issues; each was checked
in the code (OpenSSH and libghostty-vt in their source) and fixed.

- **Prompt rows are drawn single width.** `prompt::draw` writes DECSWL
  (`ESC # 5`) after each row's cursor move. A program, or a host reached
  with `ssh -A`, could set rows to double width (`ESC # 6`) so that only
  the first half of each prompt row showed, hiding the host at the end of
  the command line and `[n] Refuse`. libghostty-vt 1.1.0 ignores line
  attributes (`stream.zig` takes only `ESC # 8`), so the repaint cannot
  give the program's double-width rows back: they stay single width until
  it redraws (README, limitations). Test:
  `every_row_is_drawn_single_width`.
- **RSA keys under a signature algorithm's name get OpenSSH's
  fingerprint.** `key_type` maps `rsa-sha2-256`, `rsa-sha2-512` and their
  certificate names to the RSA row (`ALIASES`) instead of keeping rows of
  their own, and `key::describe` hashes every known key as OpenSSH writes
  it back: under its type's own name (`to_blob_buf`, OpenSSH 10.6p2
  `sshkey.c`, which takes the name from the key's type). Such a key was
  logged under a fingerprint `ssh-keygen -l` does not show. Test:
  `an_rsa_key_under_a_signature_name_gets_its_rsa_fingerprint`.
- **The held lone ESC follows `unfinished_start`.** `TerminalInput::parse`
  keeps a read's trailing ESC only when the next read's first byte would
  make a sequence `unfinished_start` holds; it had its own copy of the
  bytes (`[` and `O`).
- **`Action::subject` gives a typed `Subject`** (a key or a reader) with
  its label and its one-line form, which the prompt's rows, the askpass
  message and the log all use; the prompt matched the actions again.
- **A refusal is named in one place.** `key_action` returns an `Unasked`
  (the name and the reason) and `confirm` writes "name: reason" once.
- Smaller: the comment on the remembered remove-all verdict says it can
  be a refusal no one gave.

## 2026-12-20 — Fixes from review round 27

Round 27 (thermos, a fresh session) found two low issues; both were
checked (the first in OpenSSH 10.6p2's source) and fixed.

- **Webauthn key names are aliases too.** `webauthn-sk-ecdsa-sha2-nistp256@openssh.com`
  and its certificate name are signature-only (`.sigonly = 1`,
  `ssh-ecdsa-sk.c`), and OpenSSH writes such a key back as
  `sk-ecdsa-sha2-nistp256@openssh.com`: `sshkey_impl_from_type_nid`
  (`sshkey.c`) takes the first impl of the type in `keyimpls`, which is
  the plain one. Their own row in `key_type` gave a fingerprint
  `ssh-keygen -l` does not show; they are now in `ALIASES`, whose doc
  covers every signature-only name. Test:
  `a_webauthn_key_gets_its_security_key_fingerprint`.
- **A sequence split between reads reaches the program whole while a
  drawn reply is due.** The read that finishes it may hold the reply and
  be dropped, which left the program half a sequence that the next key
  typed would end. `TerminalInput::take_passing` holds back a read's
  unfinished end while a reply is due and sends it with the next read
  that reaches the program (`Input::ToProgram` carries the bytes). The
  cost: while a reply is due, an Esc key reaches the program with the
  next key; in a terminal that never replies, always (such a terminal
  cannot answer prompts either: "Fixes from review round 1", the `CSI c`
  gate, and "The owner's answers (part 2)"). Not handled: a
  sequence split exactly as a prompt goes up, whose start already reached
  the program. Tests:
  `a_late_reply_split_between_reads_leaves_the_program_no_half_sequence`,
  `a_sequence_held_back_reaches_the_program_whole`.

## 2026-12-20 — Fixes from review round 28

Round 28 (thermos, a fresh session) found five issues; each was checked
in the code and fixed.

- **U+FE0F counts one column.** The prompt measured the emoji
  presentation selector as zero columns, while a terminal may draw the
  character before it two columns wide, so a row holding a run of such
  pairs could push its end (the host of a command line) off the screen.
  `char_columns` counts it as one: a row is never narrower than drawn,
  and a terminal that draws a pair one column wide moves that row's
  border in by a column. This corrects round 2's "nothing worse" (one
  border pushed out by a column per row). The layout sweep now also asserts each drawn row's width
  (`assert_fits_or_is_refused`).
- **A remembered remove-all "yes" covers only an empty agent.** Round
  22's answer to a client repeating remove-all was reused while the run
  of remove-all requests lasted, even if a key had been added to the
  backend between them by another client. It is now reused only while
  the backend lists no keys (`message::key_count`); otherwise the person
  is asked again. Test: the last step of
  `a_remove_all_answer_covers_only_the_next_remove_all`.
- **Held-back input is plain bytes.** `TerminalInput::take_passing`
  returns the bytes for the program, empty when nothing passes, and
  `held_back` is a `Vec<u8>`; the `Input` enum it replaced added a type
  without a case the bytes could not say.
- **CI docs name every check.** `ci.yml`'s header and `HANDOFF.md` list
  the libghostty-vt version check that `nix flake check` runs.
- **The unfinished-request test uses the request's real field.**
  `tests/wrap.rs` started its cut-off request with a field the request
  type no longer has; it now starts with `action`.

## 2026-12-20 — Fixes from review round 29

Round 29 (thermos, a fresh session) found two low issues; both were
checked and fixed.

- **The prompt undoes 8-bit replies.** Typed keys answer a prompt only
  after the terminal's reply to the device-attributes query drawn with
  it, recognised as `ESC [ ? … c`. A program that sent S8C1T to xterm
  would get that reply with an 8-bit CSI, which vte 0.15 does not
  dispatch as a sequence, so the prompt could be neither answered nor
  refused. `DRAWING_STATE` now sends S7C1T (`ESC SP F`). libghostty-vt
  1.1.0 does not track S8C1T, so the formatter cannot set it back: a
  program that set it gets 7-bit replies after a prompt. No test: the
  test terminal (libghostty-vt) does not honour 8-bit controls, so it
  cannot show the difference.
  - Not handled: VT52 mode (`CSI ? 2 l` in xterm), where the query is
    not understood at all. Leaving it (`ESC <`) is not defined in ANSI
    mode, and what other terminals do with it is `[unverified]`.
  - Rejected: also accepting an 8-bit reply in `keys`. In a UTF-8
    terminal the reply's form (`0x9B` or `C2 9B`) is `[unverified]`,
    and a second form of the reply is a second rule to keep in step.
- **The release workflow's Zig is checked.** `release.yml` pinned Zig
  0.17.1 with a comment saying it was the flake's Zig, which `nix flake
  update` could make false. `nix flake check` now compares the two
  (`zig-version` in `nix/checks.nix`); it was seen to fail with the pin
  set to 0.17.0.
- Not counted, done: `read_program_output`'s doc now says a background
  job that keeps writing keeps the wrapper running (the limit in
  "Fixes from review round 4").
- Not counted, left: one home for writing a verdict reply and for the
  request's encoding (`wrapper_socket` `to_wire`/`from_wire`); the
  remove-all memory as a pure function with the key count passed in
  (round 20's "Not counted", raised again since the rule has changed
  twice; for the owner, with the `Action<K>` merge); `LABEL_WIDTH`
  asserting the third label; two pairs of same-named functions
  (`listed_keys`, `command_line`); a few doc comments to re-wrap.

## 2026-12-20 — Fixes from review round 30

Round 30 (thermos, a fresh session) found five issues. Each was checked
in the code; four were fixed, and one would change an earlier decision,
so it is left for the owner.

- **CI runs when only `release.yml` changes.** The `zig-version` check
  (round 29) reads `release.yml`, but CI's path filters left it out, so
  an edit to the pinned Zig alone started no run. Both filters now list
  it.
- **`DRAWING_STATE`'s doc lists every reset.** The S7C1T clause had
  been inserted mid-list and the summary left out win32-input-mode,
  synchronized output and S7C1T. The doc now has a summary of every reset
  and one line per source.
- **The `wrap` module doc says what the module decides.** It said the
  module only moves bytes; it also decides how the wrapper ends (the
  refusal reason, the exit code). The split of `run` that rounds 4 and
  10 turned down stays as it is.
- **The paste test's evidence is stated correctly.** "Fixes from review
  round 1" names `tests/wrap.rs` `a_paste_never_answers_a_prompt` among
  the tests that fail without paste tracking. It does not: its writes may
  be read together, and a read of more than one key never answers. With
  the paste state between reads turned off, the `keys` tests
  `a_paste_never_answers` and
  `a_paste_marker_split_between_reads_still_counts` failed and the
  integration test passed three runs out of three, also with the paste's
  parts in separate writes. The test's comment now says it checks the
  whole wrapper refuses a paste, and the `keys` tests cover the tracking.
- **Left for the owner: messages sshure does not know pass through
  unasked.** Every message type other than sign, the removals, lock and
  the adds is forwarded unchanged, extensions included ("How the
  agent passes messages and asks": "unknown and future messages pass
  through unchanged"). In
  OpenSSH 10.6p2 none of them uses a key: `process_message`
  (`ssh-agent.c`) handles requests for the key list, the adds, unlock and
  `SSH_AGENTC_EXTENSION`, whose only names are
  `session-bind@openssh.com` and `query` (`process_extension`). A future
  message or extension that signs would pass without a prompt. The
  alternative is to forward only the known types (11, 17, 20, 23, 25, 26,
  and 27 for those two names) and refuse the rest with a logged reason;
  the cost is that sshure would refuse whatever a newer OpenSSH adds until
  sshure knows it.
- Not counted: `tests/full_screen_program.rs` restates the wrapper's
  start and the request helper, since `Wrapped::start` fixes the size and
  environment.
- Dropped: widening the README's tmux limit to any terminal in between
  (mosh): the same mechanism as round 21's item, and round 1 records
  input delayed by a slow link as a limit.

## 2026-12-20 — Fixes from review round 31

Round 31 (thermos, a fresh session) found one low issue, checked and
fixed; it found no bug in the code.

- **The entries that said a prompt that does not fit is refused name
  what replaced them.** The wrapper's refusal reasons ("Wrapper socket
  protocol and where refusals are logged"), "How the prompt looks and
  shortens" and "Fixes from review round 3" still said a prompt that
  does not fit is refused, without the "Replaced in" line that later
  entries carry; each now names "A request too big for the screen waits;
  ...". That entry said it replaced round 4's refusal; it names the two
  entries that made it.

## 2026-12-20 — Fixes from review round 32

Round 32 (thermos, a fresh session) found three issues; each was checked
in the code. Two were fixed; one needs a new type parameter, so it is
left for the owner.

- **A request thread that cannot start ends the wrapper.** The wrapper
  started each request's thread with `thread::spawn`, which panics when
  the thread cannot be created (the process limit reached, say). The
  panic ended only the accept thread; the listener stayed bound, so
  later clients connected and waited unanswered, with nothing logged.
  `accept_requests` now starts the thread with `thread::Builder` and, on
  failure, ends the wrapper as an accept error does ("Fixes from review
  round 1"), which refuses the open requests with the reason. The agent's
  accept loop does the same for its client threads, so the failure is
  returned and logged like an accept error rather than a panic. No test:
  making thread creation fail needs a process limit on the test process.
  Replaced in "A request whose thread cannot start is refused, and the
  wrapper goes on" (the wrapper) and "The agent keeps running when it is
  short of descriptors or threads" (the agent).
- **`key_action` keeps the comment or the reason in one value.** It held
  `(comment, unlisted)`, of which two of four combinations could occur;
  it is now one `Result<String, String>`. The `key_action` tests pass
  unchanged.
- **Left for the owner: one record of the open wrapper requests.**
  `Session` keeps the open request ids and `Io` keeps a map from id to
  the client's stream, kept in step by an `expect` (`src/wrap/mod.rs`,
  `Effect::Reply`). They agree on every path today. The fix is to give
  `Session` the reply handle (`Session<C>`, `Effect::Reply(C, Verdict)`),
  which deletes the map and the `expect` but adds a type parameter.
- Not counted: `prompt::Command` takes the width in each method rather
  than storing it; most arms of `message::handling` return early from
  inside a `let`.

## 2026-12-20 — Fixes from review round 33

Round 33 (thermos, a fresh session) found three issues; each was checked
in the code and fixed.

- **A caller that goes away takes the askpass window down.** The wrapper
  path watched the caller and dropped a request whose caller hung up;
  the askpass path waited on the window's output alone and acted on its
  answer. So a window left on the desktop after `ssh-add -D` was killed
  could still, clicked later, remove every key for no one. This broke "A
  client that goes away, or never finishes" for callers with no wrapper.
  `askpass::ask` now polls the window's output together with the
  caller's hangup (`poll::hangup_watch`); a caller that hangs up first
  gets `Outcome::CallerGone`, as through a wrapper, and the askpass is
  killed and reaped. `Outcome` moved to `agent` since both ways of
  asking return it. Killing reaches the askpass process only: a program
  it started and did not wait for may keep a window open, whose answer
  no one reads. Tests: `a_caller_that_hung_up_gets_no_answer` (unit) and
  `a_caller_that_goes_away_takes_the_askpass_window_down` (an askpass
  that never answers, a remove-all whose caller hangs up; the backend
  keeps its key). With the hangup ignored, the integration test timed
  out waiting for the window to go.
- **A wrapper does not replace a live wrapper's socket.** A wrapper
  removed any socket named for its pid as left over. A wrapper in
  another pid namespace that shares the runtime directory (a container)
  can have the same pid as a live one, and replaced its socket, taking
  its prompts away. The wrapper now connects first: a refused connection
  or no file means left over, and it is replaced; a socket that answers
  stops this wrapper from starting, with the reason. Test:
  `a_left_over_socket_is_replaced_and_a_live_one_is_kept`.
- **An unreadable added key is logged by its cause.** Every add-key
  message is read to its constraints to find a confirm constraint, so a
  key of a type sshure does not know was refused as "cannot remove the
  confirm constraint", even for `ssh-add` without `-c`. The reason now
  reads "cannot read an added key's constraints, which are checked for
  confirm: unknown key type …".
- Not counted, unchecked: whether VTE (GNOME Terminal) applies its
  right-to-left controls (`CSI Ps SP k`, DEC modes 2500 and 2501) to the
  prompt's rows; if so, `DRAWING_STATE` should reset them. Left for a
  check in a real terminal, with the owner's step 2 in `HANDOFF.md`.

## 2026-12-20 — Fixes from review round 34

Round 34 (thermos, a fresh session) found four issues; each was checked
in the code (the fourth in OpenSSH 10.6p2's source) and fixed.

- **A remembered remove-all "yes" counts every key.** Round 28 reused
  it only while the backend listed no keys, counted over the client's
  own backend connection. A connection that sent
  `session-bind@openssh.com` is not shown keys restricted to other hosts
  (`ssh-agent.c` `process_request_identities` skips a key
  `identity_permitted` refuses), but remove-all removes them too
  (`process_remove_all_identities`). So such a key, added after an
  allowed remove-all, could be removed by the next one unasked. The keys
  are now counted over a new connection, which bound no session and so
  sees every key (`identity_permitted`: "local use"). The three places
  that connect to the backend share `connect_backend`. No test: it needs
  a session bound with a host key's signature, which the tests do not
  build.
- **The too-small notice leaves the last column free.** It was cut to the
  screen's width, so on a small screen it reached the last column, which
  the box never uses so that drawing never wraps or scrolls
  (`FRAME_COLS`). It is cut one column short now. Its test found that
  `fit` and `ending` gave "…" (one column) for a width of 0; they give
  nothing now. Tests: `the_notice_leaves_the_last_column_free`,
  `a_cut_text_stays_within_its_width`.
- **Three entries name what replaced them.** "How the agent passes
  messages and asks" said an askpass window stays open after its caller
  goes (replaced in round 33); "Structured confirmation requests" showed
  the request with `key` (replaced by `action`); "Removing keys and
  locking the agent are asked about" said a remove-all answer holds for
  the connection's later remove-alls (narrowed in rounds 21, 22 and 28).

## 2026-12-20 — Fixes from review round 35

Round 35 (thermos, a fresh session) found five issues; each was checked
in the code and fixed.

- **Invisible characters are shown as `?`.** Shown text kept the
  default-ignorable characters other than the Bidi_Control ones (the soft
  hyphen U+00AD, the word joiner U+2060, U+FEFF, the Hangul fillers, the
  tag characters, ...). unicode-width 0.2 gives them no width, so the
  prompt laid them out as nothing, but a terminal that does not support
  one may draw it a column wide (`[unverified]` per terminal); a run of
  them could wrap a row over the rows below and scroll the question away
  while `[y] Allow` stayed. `sanitize` now replaces every
  Default_Ignorable_Code_Point (Unicode 18.0.0
  `DerivedCoreProperties.txt`, from nixpkgs' unicode-character-database
  18.0.0), which includes every Bidi_Control character (`PropList.txt`),
  except the zero width joiner and VARIATION SELECTOR-16 that emoji need;
  the prompt counts those two as one column each (`char_columns`),
  extending round 28's rule for U+FE0F. The askpass message and the log
  go through `sanitize` too. Test:
  `invisible_characters_are_shown_as_question_marks_but_emoji_keep_theirs`.
- **One rule for cutting text.** `cut_middle`, `fit` and `ending` each
  cut with "…"; `cut_middle` still gave "…" for a limit of 0, the case
  round 34 fixed in the other two. `shown_text::cut` now does all three
  (`Kept::Start`, `End`, `StartAndEnd`); `fit`, `ending` and `both_ends`
  name it for the prompt's columns. `a_cut_text_stays_within_its_width`
  covers all three.
- **Doc comments on the right functions.** The comment on `listed_keys`
  had been left on `connect_backend`.
- **The reply count is kept in one place.** Both `take_under_prompt` and
  `take_passing` counted the drawn-prompt replies off; `parse` does it
  now and says whether the read held one still due. The `keys` tests
  pass unchanged.
- **CI's path list is written once.** `push` and `pull_request` share it
  through a YAML anchor (GitHub changelog, 2025-09-18, "Actions: YAML
  anchors and non-public workflow templates"; actionlint 1.7.12 accepts
  it), so a path added to one is in both.
- Not counted: the rustfmt check names its files by hand; the agent tests
  write message numbers by hand.

## 2026-12-20 — Fixes from review round 36

Round 36 (thermos, a fresh session) found three issues and no bug in the
code; each was checked. Two were fixed; one is the owner's to decide.

- **The terminal is raw before the program starts.** `wrap::run` entered
  raw mode after starting the program and the terminal reader, so a key
  typed in between was echoed by the kernel past the screen model, and
  Ctrl-C, Ctrl-\ or Ctrl-Z acted on the wrapper. Raw mode now starts
  right after the pty copies the terminal's settings (which must still
  be the person's own) and before the program starts; its guard restores
  the terminal on every way out. No test: the window is the few calls
  between the two.
- **`Session::end` says why it drops an unfinished tail.** Output the
  program left half written when it exited (held by `WholeSequences`) is
  not sent on: the start of a string sequence would swallow what the
  outer shell writes next. This was the behaviour; the doc now states it.
- **Left for the owner: fold the review-round entries.** About 1500 of
  this file's lines are "Fixes from review round N" entries, and finding
  a current rule (removing every key, say) means following a chain of
  them. Nothing is committed yet, so they could become commit messages,
  with each subject folded into one entry stating the rule as it is and
  keeping the open and rejected items. A large edit, to decide before
  the first commit.
- Not counted: `RequestId` as a newtype; `key_action` checking the
  lookup result twice.

## 2026-12-20 — Fixes from review round 37

Round 37 (thermos, a fresh session) found four issues; each was checked
in the code and fixed.

- **A socket left by a gone process is removed.** A wrapper killed
  before it could remove its socket (SIGKILL, the OOM killer) left it in
  place; once an ancestor of a later caller had that pid, the agent took
  the file for that ancestor's wrapper, connecting was refused, and every
  request from below it was refused until someone removed the file (an
  open point in `HANDOFF.md`). On a refused connection the agent now
  removes the socket and refuses that one request with the reason; the
  next request looks past it. Removing it races no wrapper: a wrapper
  listens before it starts its program (`wrap::run`), so one with
  descendants always answers. Test:
  `a_socket_left_by_a_gone_process_refuses_once_and_is_removed` (with
  the removal left out, the file stayed and the test failed).
  - Rejected: removing every refusing socket when a wrapper starts. It
    could remove the socket of another wrapper between its bind and its
    listen, and it does nothing until a wrapper starts.
- **One way to refuse unanswered.** `wrapper_client::ask` and
  `askpass::ask` each built the refusal with a closure while their caller
  turned an error into the same refusal; both now return
  `Result<Outcome, String>`, an error being the reason.
- **One rule for a caller that hangs up while an answer is due.**
  `poll::await_answer` waits for the answer or the caller's hangup, the
  hangup winning when both are ready; the wrapper and the askpass paths
  use it.
- **One label for the processes that asked.** The prompt said "Asked by"
  and the askpass message "Requested by" (round 19 chose that wording
  for the askpass without naming the prompt's); both now use
  `wrapper_socket::CHAIN_LABEL`, "Asked by", next to the other labels.
  Reversible by changing the constant.
- Not counted: splitting `wrapper_socket.rs` into the request and the
  socket; code comments that name review-round entries, which need new
  targets only if those entries are folded (round 36, the owner's).

## 2026-12-20 — Fixes from review round 38

Round 38 (thermos, a fresh session) found no issue in the code and three
in this file: entries that a later entry changed, with no pointer to it.
Each was checked against the code and given a "Replaced in" line:

- "A prompt reads input in one known form": input in flight answering a
  prompt, listed as open, was closed by "The owner's answers (part 2)".
- "How the prompt looks and shortens": a cut command line ending in "…",
  replaced in round 18 (its end shows).
- Round 5's ML-DSA certificate limit and its round-18 entry's
  `cut_middle`, replaced in rounds 18 and 35; also the first entry's
  crates and the repaint through vt100, replaced by "libghostty-vt is the
  screen model" and round 18.

Checked and sound: the reviewers could not check the ML-DSA certificate's
private fields (`key_type.rs`). OpenSSH 10.6p2 `ssh-mldsa-eddsa.c`
`ssh_mldsa44_ed25519_deserialize_private` reads only the secret key after
a certificate, and sshure's `certificate_private_fields: [S, S]` is the
certificate, then that key.

## 2026-12-20 — Fixes from review round 39

Round 39 (thermos, a fresh session) found two issues; both were checked
in the code. One was fixed and one is recorded as a limit.

- **One rule for a socket left over.** The wrapper (before binding) and
  the agent (before asking) each treated a refused connection to a
  `wrap-<pid>.sock` as left over and removed it, each with its own
  reasoning and failure handling. `wrapper_socket::connect` now says what
  is at a socket path (`AtSocket::Live`, `Absent`, or `LeftOver` with the
  removal's result), with the reason a refused connection is never a
  wrapper starting up stated once; both callers match on it. The tests
  of both callers pass unchanged.
- **Limit: a drawn prompt's `CSI c` reply can outlive the wrapper.** Each
  drawing ends with the query; a wrapper that ends (the program exits,
  a stop signal) within one terminal round trip of a drawing exits before
  the reply arrives, and the reply reaches whatever reads the terminal
  next: the shell the wrapper was started from shows it as typed text.
  Nothing reads the terminal after a wrapper that is the terminal's own
  command.
  - Rejected: reading the terminal at exit until the due replies arrive.
    A terminal that never answers `CSI c` would keep the wrapper from
    ever exiting, and keys typed meanwhile would be swallowed; a time
    limit on the wait would have no source to state.
- Not counted, done: `shown_text::sanitize` cites Unicode 18.0.0 for
  U+2028 and U+2029 (Zl and Zp there too), as its other citations do;
  `askpass`'s `enum Read` is `AskpassEnd`, so it no longer shadows
  `std::io::Read`.
- Dropped: a program's own `CSI c` reply opening the key gate early
  (recorded in "The owner's answers (part 2)").

## 2026-12-20 — Fixes from review round 40

Round 40 (thermos, a fresh session) found one issue, checked in the code
and fixed; no bug or security issue otherwise.

- **The caller is watched until the askpass exits.** Round 33 watched
  the caller only while the askpass's output was open; the answer is its
  output and its exit status, and after the output closed the agent
  waited for the exit without watching the caller. An askpass that
  closed its output and kept its window up could still answer for a
  caller that had gone. The agent now also waits on a pidfd for the
  askpass (`pidfd_open`, readable when the process exits and valid for
  its zombie: pidfd_open(2), man-pages 6.20) together with the caller's
  hangup, and kills it if the caller goes first. Test:
  `a_caller_that_goes_away_takes_the_askpass_window_down` now also runs
  an askpass that closes its output; without the pidfd wait that case
  timed out. Needs Linux 5.3 or later (pidfd_open(2)).

## 2026-12-20 — Fixes from review round 41

Round 41 (thermos, a fresh session) found one bug, checked in the code
and fixed.

- **An Esc key typed just before a late reply reaches the program.**
  While a drawn prompt's reply is due, a read ending in Esc is held back
  (round 27). When the next read is that reply, arriving after its prompt
  was taken down, the read is dropped, and the held Esc was dropped with
  it, so vim stayed in insert mode; round 27's recorded cost said it
  would reach the program with the next key. `parse` now says when it
  let a carried Esc go as a key of its own (`esc_key_before`), and
  `take_passing` sends that Esc though it drops the reply's read. A held
  start of the reply itself is still dropped
  (`a_late_reply_split_between_reads_leaves_the_program_no_half_sequence`).
  Test: `an_esc_key_held_back_survives_the_late_reply_after_it`, which
  failed before the fix.
- Noted, not counted: with nested wrappers, an outer wrapper's prompt
  can take an inner wrapper's late reply as its own (the recorded
  limit on a program's own `CSI c` reply), and the inner prompt then
  takes no keys until it is drawn again. Added to the nested-wrapper open
  point in `HANDOFF.md`.

## 2026-12-20 — Review round 42

Round 42 (thermos, a fresh session) found no bug and one issue, which
would change a recorded decision; it is left for the owner.

- **Left for the owner: walk past a left-over socket.** The agent picks
  the nearest ancestor whose socket file exists (`find_asker` with
  `exists()`), then `wrapper_client::ask` classifies that socket with
  `wrapper_socket::connect` and refuses on `Absent` or `LeftOver`. So a
  left-over socket whose pid an ancestor now has is refused once and
  removed ("Fixes from review round 37"), even when a live wrapper is
  further up; and a wrapper that ends between the two checks gives an "is
  gone" refusal. Both fail closed. The alternative: `find_asker` takes a
  function that classifies each ancestor's socket (`Live` is a wrapper,
  `Absent` and `LeftOver` are not, the latter logged and removed), so the
  walk goes on past it and one check decides. It changes round 37's
  "refuse once" and its test
  (`a_socket_left_by_a_gone_process_refuses_once_and_is_removed`).
- Not counted: `poll::Awaited`, `askpass::AskpassEnd` and
  `agent::Outcome` all say "an answer, or the caller hung up".

## 2026-12-20 — Fixes from review round 43

Round 43 (thermos, a fresh session) found one bug and three quality
issues; each was checked in the code and fixed.

- **The rest of a sequence whose start the program did not get is
  dropped.** A read's unfinished end is carried to the next read. When
  that start went to a prompt, or was dropped with its read (a late reply,
  a dropped paste), the bytes that finished the sequence reached the
  program alone, as text: `n` and the start of an Up arrow under a
  prompt, then `OA` with no prompt, opened a line in vim and typed `A`.
  `TerminalInput` now records where the unfinished end went
  (`UnfinishedWent`: to the program, held back while a reply is due, or
  withheld), in place of a separate held-back copy, so the three cases
  cannot be mixed; a withheld start takes the bytes that finish its
  sequence with it (`sequence_end`, the same reading as
  `unfinished_start`). This extends rounds 27 and 41, whose tests pass
  unchanged. Also, a read that ends inside a sequence no longer answers:
  `y` then the start of a key is two keys. Tests:
  `the_rest_of_a_sequence_whose_start_a_prompt_took_never_reaches_the_program`,
  `the_rest_of_a_sequence_whose_start_was_dropped_never_reaches_the_program`,
  `a_read_ending_inside_a_sequence_does_not_answer` (all three failed
  before the fix), and
  `a_sequence_ends_at_its_final_byte_or_before_a_byte_that_cannot_go_on`.
- **One lookup names a key.** `key::describe` found the key type, then
  `short_name` found it again with its own handling of unknown types; the
  name now comes from the same lookup (`shown_name`).
- **The agent tests write messages one way.** Three tests built agent
  messages with bare numbers and read replies three ways; they now use
  named message numbers, `ssh_string`, `send_message` and
  `agent_exchange` (`tests/agent.rs`).
- **`POLL` states why it is 10 ms:** a wait's check interval, on which no
  result depends.

## 2026-12-20 — Fixes from review round 44

Round 44 (thermos, a fresh session) found one quality issue. It was
checked in the code; one bug it pointed to is fixed, and its refactor
is left for the owner.

- **A sequence whose start reached the program is not sent again.** When
  the start of a sequence (`ESC [`) reached the program with no reply
  due, and a prompt was then drawn and taken down before its reply came,
  the read that went on with the sequence (`1`) held back the whole
  unfinished tail (`ESC [1`), so the program got `ESC [` twice. Now only
  a tail that starts within the bytes going to the program is held back;
  one whose start an earlier read gave the program goes on to it. Test:
  `a_sequence_whose_start_reached_the_program_is_not_sent_again` (failed
  before the fix).
- **Left for the owner: route whole keys, not bytes.** `TerminalInput`
  routes bytes and records where the unfinished tail went; rounds 27, 41,
  43 and 44 each fixed a case of that. `sequence_end` also reads a C0
  byte inside a CSI as its end, where vte goes on with the CSI; a
  terminal does not send that, so nothing depends on it. The alternative:
  `parse` yields finished keys with their byte ranges from one vte pass,
  one pure function sends each to the program, the prompt or nowhere, and
  unfinished bytes are never routed (`UnfinishedWent`, `sequence_end` and
  `withhold_unfinished` go). Its cost: with no reply due, a key split
  across two reads reaches the program one read later. It is a new
  abstraction, so it waits for approval.

## 2026-12-21 — Fixes from review round 45

Round 45 (thermos, a fresh session) found four issues; each was checked
in the code or its sources.

- **The prompt ends synchronized output in its older form too.** A
  program can begin a frame with `DCS = 1 s ST`, the form before mode
  2026 (st's patch supports only it, per the comments on christianparpart's
  "Synchronized Output" gist; which other terminals do is `[unverified]`).
  The terminal would then hold the prompt back while answering its
  `CSI c`, opening the key gate as round 8 found for mode 2026.
  `DRAWING_STATE` now also sends `DCS = 2 s ST`; a terminal that does not
  know it drops the DCS. libghostty-vt 1.1.0 does not track the form, so
  such a frame is not begun again after the prompt. The synchronized
  frame test checks that the prompt sends it.
- **Limit: a program's reply that arrives with a prompt's late reply is
  dropped.** When a prompt goes away within the round trip and the
  program then sends `CSI c`, both replies can come in one read, which is
  dropped whole. The replies are byte for byte the same, so keeping the
  program's means knowing where in the read the due one ends: the
  key-by-key routing left for the owner in round 44, not another case in
  the byte routing. Recorded next to round 1's limit ("The owner's
  answers (part 2)").
- **Limit: a prompt drawn while the person has scrolled back.** A
  terminal that does not jump to the bottom on output answers the
  prompt's `CSI c` though the prompt is out of view. No sequence moves the
  terminal's view; the README lists it under Limitations. The owner
  accepted it as a limit (2026-12-21).
- **One grammar for an unfinished sequence.** `unfinished_start` and
  `sequence_end` each wrote out which escape sequences are unfinished;
  `unfinished_start` now is the last ESC after which `sequence_end` finds
  no end, and the Esc-key check uses `sequence_end` too. The tests pass
  unchanged.
- Not counted: two doc comments wrap past the line width.

## 2026-12-21 — The prompt draws in its own 24-bit colours

Owner's answer to round 24's open item. Replaces "the prompt follows the
terminal's theme" in "How the prompt looks and shortens", and round 24's
limit on colours that hide the prompt.

- **What:** every span of the prompt sets a 24-bit text colour and a
  24-bit background (SGR `38;2` and `48;2`, xterm "Control Sequences"):
  light text and cyan, green and red accents on a dark grey
  (`prompt::Style::pen`, `BACKGROUND`). Labels and muted text use a grey,
  not SGR 2 (dim), whose colour each terminal derives itself.
- **Why:** a program, or a host reached with `ssh -A`, can redefine the
  palette and the default colours (OSC 4, 10, 11), and the basic colours
  the prompt used come from them. 24-bit colours do not, so the prompt
  cannot be drawn in the colour behind it.
- **Evidence:** `every_text_colour_stands_out_from_the_background` checks
  each text colour against the background with the WCAG 2.2 contrast
  ratio (at least 4.5:1, its level for normal text);
  `every_cell_is_drawn_in_its_own_colours` checks that every span sets
  both colours.
- **Cost:** the prompt no longer follows the terminal's theme.
- **Limit:** a terminal without 24-bit colour maps these to its nearest
  palette colours, which a program can redefine (`[unverified]` which
  terminals do).
- **Rejected:** resetting the palette (OSC 104, 110, 111) while drawing:
  the program's colours would have to be written back after, and the
  formatter writes back the whole palette, not what the program changed.

## 2026-12-21 — Holding `y` is expected

Owner's answer to round 21's first item: a held `y` that answers several
queued prompts in a row, each once the terminal has drawn it, is what a
person holding the key asks for, so it is not a limitation and nothing
changes. The README no longer lists it. Round 21's second item (under
tmux, the prompt counts as drawn once tmux has it) stays open.

## 2026-12-21 — The agent starts its backend and says where it listens

Owner's request. Replaces the setup in "The agent forwards to ssh-agent;
it holds no keys" (a backend started separately, its socket passed in)
and the agent's `--socket` option. The agent still holds no keys.

- **What:**
  - `sshure agent` starts its backend, `<program> -D -a <socket>`
    (`--backend`, default `ssh-agent`), with the socket at
    `$XDG_RUNTIME_DIR/sshure/backend.sock`, or uses one already running
    (`--backend-socket`). The two are one `agent::Backend` enum.
  - It listens at the fixed `$XDG_RUNTIME_DIR/sshure/agent.sock` and
    prints `SSH_AUTH_SOCK=<path>; export SSH_AUTH_SOCK;` once it listens,
    as `ssh-agent -D` does (OpenSSH 10.6p2 `ssh-agent.c`, line 2531),
    staying in the foreground.
  - A socket at either path that answers stops the agent (another agent
    runs); one that refuses connections, left by a killed agent, is
    replaced.
- **How the backend is tied to the agent:**
  - Ready once it prints its `SSH_AUTH_SOCK=` line: `ssh-agent -D` binds
    its socket before printing it (lines 2493 to 2537), so there is no
    wait loop.
  - It gets SIGTERM when the agent ends (PR_SET_PDEATHSIG, prctl(2),
    man-pages 6.20, set before exec on the main thread, which lives as
    long as the process), on which `ssh-agent` removes its socket
    (`cleanup_handler`, line 2603). The agent also sends it SIGTERM
    itself, since the exec of a set-group-ID `ssh-agent` clears that
    setting: "Fixes from review round 60".
  - When it exits, the agent ends with an error: every request would fail.
- **Evidence:** `the_agent_starts_its_backend_and_ends_with_it` (keys
  added and listed through sshure; stopping the agent stops the backend
  and removes both sockets; killing the backend ends the agent);
  `a_second_agent_does_not_start_and_a_left_over_socket_is_replaced`;
  every `tests/agent.rs` test reads the printed line.
- **Not done: forking into the background** as `ssh-agent` does without
  `-D`. A service manager (systemd, the Nix modules) runs it in the
  foreground.
- **Rejected: hiding the backend socket from the user's other programs**
  in a mount namespace of an unprivileged user namespace. The owner of a
  user namespace has every capability in it from the parent namespace
  (Linux `security/commoncap.c`, `cap_capable_helper`: "The owner of
  the user namespace in the parent of the user namespace has all caps"),
  and a process that refuses tracing still lets in whoever has
  `CAP_SYS_PTRACE` in its namespace (`kernel/ptrace.c`,
  `task_still_dumpable` falls back to `ptrace_has_cap`). So any program
  of the same user can still reach the socket through
  `/proc/<pid>/root`. The threat model stays as it was: programs that use
  `SSH_AUTH_SOCK` as usual meet the prompt; one that sets out to get past
  it can.

## 2026-12-21 — Each wrapped terminal has its own agent socket

Owner's request. Replaces "Who asks" in "How the agent passes messages
and asks" (the nearest ancestor with a wrapper socket wins), the
protocol half of "Wrapper socket protocol and where refusals are logged"
(the agent connecting to a wrapper's socket), and the left-over socket
handling of rounds 37 and 42 (round 42's open item goes with it).

- **What:**
  1. `sshure wrap` connects to the agent's own socket and sends the agent
     extension message `terminal@sshure.invalid`
     (`wrapper_socket::TERMINAL_EXTENSION`; an implementation's own
     extensions carry its domain, draft-ietf-sshm-ssh-agent-16 3.8, and
     sshure has none, so it uses the reserved `.invalid`, RFC 2606).
  2. The agent opens `terminal-<agent pid>-<n>.sock` next to its own
     socket and replies `SSH_AGENT_EXTENSION_RESPONSE` with its path; the
     wrapper sets it as its program's `SSH_AUTH_SOCK`.
  3. The connection stays open as the wrapper's channel. For each request
     from a client of the terminal's socket, the agent sends the wrapper
     one end of a new socket pair over it (SCM_RIGHTS, unix(7)); the
     request and its answer go over the pair as before, and the agent
     closing its end withdraws the request.
  4. The wrapper ending closes the channel; the agent then removes the
     terminal's socket, and the clients it still serves are refused at
     their next request that asks.
- **Who asks:** the socket a client came to. The agent's own socket asks
  through the askpass. The process chain is read from `/proc` only to show
  it ("Asked by"), up to the wrapper's direct child when the wrapper is an
  ancestor, else the caller alone (`caller::shown_chain`).
- **Why:** pairing by socket replaces guessing from the process tree. It
  removes the `/proc` walk as a decision, the pid-named wrapper sockets,
  a socket left by a process whose pid was reused, and a wrapper of
  another pid namespace sharing the directory.
- **The wrapper registers through the agent's own socket**, not an
  inherited `SSH_AUTH_SOCK`: in a tmux server started from one terminal,
  that is the first terminal's socket, gone once it closes.
- **Without an agent the wrapper does not start**, saying why, rather
  than run the program with no prompts. An agent that ends later leaves
  the program running; its terminal socket is gone, so `ssh` says it
  cannot reach the agent.
- **What a terminal socket now means:**
  - A detached `ssh` connection master (`ControlPersist`) and a tmux
    server keep the socket of the terminal they started in, so they ask
    there, even while the person works elsewhere, and fail once that
    terminal closes.
  - A program inside a wrapped terminal can still start its own wrapper
    under a pty it drives and answer its prompts (round 7's "Nearest or
    outermost wrapper" item); it can as well use the agent's own socket.
    Both are deliberate attacks by a program of the same user.
- **Evidence:** `tests/wrap.rs` runs the wrapper against a stand-in
  agent that registers it and sends requests over the channel
  (`common::StandInAgent`); `the_program_gets_the_terminals_socket_and_not_the_inherited_one`,
  `without_an_agent_the_wrapper_does_not_start`. `tests/agent.rs` signs
  through real wrappers, through a made-up one registered with
  `register_terminal`, and checks
  `a_terminal_whose_wrapper_is_gone_refuses_and_loses_its_socket`.
- **Rejected:**
  - The wrapper creating its own socket and passing each client's
    connection on to the agent: the agent would then need another way to
    tell which wrapper a connection came from.
  - A separate control socket for registration: the extension message
    keeps one socket, and a plain `ssh-agent` answers it with
    `SSH_AGENT_FAILURE`, which the wrapper reports.

## 2026-12-21 — NixOS and Home Manager modules

Owner's request. Replaced in "Only a Home Manager module" (the NixOS
module is gone).

- **What:** `nixosModules.default` and `homeManagerModules.default`
  (`nix/modules/`), sharing their options (`nix/modules/options.nix`):
  `services.sshure.{enable, package, backend, askpass}`. Each makes a
  user service running `sshure agent` (`Restart=on-failure`, wanted by
  `default.target`), installs the package, and sets `SSH_AUTH_SOCK` to
  `${XDG_RUNTIME_DIR}/sshure/agent.sock` (NixOS: `environment.extraInit`;
  Home Manager: `home.sessionVariables`).
- **`backend` is one tagged value** (`lib.types.attrTag`): `{ program }`
  or `{ socket }`, as `agent::Backend`, so both cannot be set. Default:
  OpenSSH's `ssh-agent`.
- **Another agent that sets `SSH_AUTH_SOCK` fails an assertion** naming
  it, rather than being turned off quietly: NixOS
  `programs.ssh.startAgent`, `programs.gnupg.agent.enableSSHSupport`,
  `services.gnome.gcr-ssh-agent.enable` (on by default with GNOME's
  keyring, nixpkgs `nixos/modules/services/desktops/gnome/gcr-ssh-agent.nix`,
  which asserts against `startAgent` the same way); Home Manager
  `services.ssh-agent.enable`, `services.gpg-agent.enableSshSupport`.
- **NixOS's `askpass` defaults to `programs.ssh.askPassword`** when
  `programs.ssh.enableAskPassword` is on; Home Manager's has no default.
- **Evidence:** `checks.modules` (`nix/checks.nix`) evaluates a NixOS
  system and a Home Manager home with sshure on: both user units run this
  package's agent with `--backend` OpenSSH's `ssh-agent`, `SSH_AUTH_SOCK`
  is set, and each conflicting agent fails evaluation (Home Manager throws
  on any failed assertion when its config is read, `modules/default.nix`
  `moduleChecks`, so its check compares sshure on and off). Removing the
  `startAgent` assertion fails the check (tried).
- **Home Manager is a flake input** only for that check; it follows the
  flake's nixpkgs.
- **Not done:**
  - A NixOS VM test that starts the service: it needs KVM, which this
    machine lacks, and `nix flake check` would fail without it.
  - Starting terminals inside `sshure wrap` from the modules: each
    terminal has its own setting; the README says what to set.
  - Setting `SSH_AUTH_SOCK` for apps the desktop starts outside a shell
    (`environment.d`, `systemctl --user set-environment`).

## 2026-12-21 — The README is for users

Owner's request. The README covers what sshure does, installing with
the Nix modules, starting terminals inside `sshure wrap`, use, and a
short list of limitations. Setup without Nix is in
`docs/manual-setup.md`, building and testing in `docs/DEVELOPMENT.md`.
The flake URL in the README is `github:yuxqiu/sshure` (the owner's
answer).

## 2026-12-21 — Without an agent the wrapper warns and runs the program

Owner's answer. Replaces "Without an agent the wrapper does not start"
in "Each wrapped terminal has its own agent socket".

- **What:** when registering with the agent fails (no agent, or not an
  sshure agent), `sshure wrap` prints the reason and that this terminal
  has no prompts, then runs the program with `SSH_AUTH_SOCK` set to the
  agent's own socket.
- **Why the agent's own socket:** requests from the terminal fail until
  the agent runs and are asked about in the askpass window after; they
  never reach a backend unasked. Keeping an inherited `SSH_AUTH_SOCK`
  could hand them to another agent that asks nobody.
- **Evidence:**
  `without_an_agent_the_program_runs_with_the_agents_own_socket_and_a_warning`.

## 2026-12-21 — An opt-in shell hook starts the wrapper

Owner's request.

- **What:** `shell/sshure.sh` (bash, zsh) and `shell/sshure.fish` run
  the interactive shell again inside `sshure wrap` (`exec`), unless its
  terminal is wrapped already. `sshure wrap` gives its program
  `SSHURE_WRAPPED_TTY`, its pty's path (portable-pty 0.9.0
  `MasterPty::tty_name`); the hook compares it with `tty`. A tmux pane is
  a terminal of its own, so its shell is wrapped too, though it inherits
  the variable (a pane given an ended wrapper's pty number: "Fixes from
  review round 59"). The shell started again is the running one
  (`/proc/$$/exe`; fish: `status fish-path`).
- **Guards:** only with a terminal on standard input and output and
  `XDG_RUNTIME_DIR` set, so the wrapper's own start checks pass and the
  `exec` does not end the shell. Replaced in "A terminal sshure cannot
  wrap still runs its program" (the guards did not cover every start
  check) and "Fixes from review round 48" (the shell's arguments); a
  shell whose program is gone: "Fixes from review round 65".
- **The modules' `services.sshure.shellHook`** (default off) adds the hook
  first (`lib.mkBefore`) to bash, zsh and fish interactive setup, so that
  setup runs once, inside the wrapper.
- **Evidence:** `the_shell_hook_wraps_bash_once`, `..._zsh_once`,
  `..._fish_once` (the hook starts the wrapper from a plain terminal, and
  sourced again inside it does nothing);
  `the_program_gets_the_terminals_socket_and_not_the_inherited_one` checks
  the variable; `checks.modules` checks the option adds the hook.
- **Cost:** a shell started again by `exec` is not a login shell.

## 2026-12-21 — Fixes from review round 46

Round 46 (thermos, a fresh session) found six issues; each was checked
in the code or its sources.

- **A wrapped shell's startup files kept pointing it at the agent's own
  socket.** The NixOS `extraInit` (that module is gone since, "Only a
  Home Manager module"), Home Manager's session variables and the manual
  setup set `SSH_AUTH_SOCK` without looking at what `sshure
  wrap` had set, so a shell that read them asked in the askpass window.
  One snippet, `shell/sshure-env.sh`, now keeps a socket already under
  `$XDG_RUNTIME_DIR/sshure/` and sets the agent's otherwise. Home Manager
  puts it in `home.sessionVariablesExtra`
  (home-manager `modules/home-environment.nix`, the
  `hm-session-vars.sh` text), which its fish module translates with
  babelfish 1.2.1 (tried: the `case` becomes a `switch` and behaves the
  same); the manual setup sources it. Tested in
  `the_program_gets_the_terminals_socket_and_not_the_inherited_one`, which
  fails with the unconditional export. Replaced in "Sessions get
  `SSH_AUTH_SOCK` from `sshure session-socket` through Home Manager's
  `sshAuthSock`".
- **The askpass had no display.** The service starts with
  `default.target`, before the desktop exports `DISPLAY`, and the askpass
  inherits the agent's environment. The module now sets `SSH_ASKPASS` to
  a script that reads `DISPLAY`, `WAYLAND_DISPLAY` and `XAUTHORITY` from
  `systemctl --user show-environment` on each call and runs the askpass,
  as nixpkgs' `askPasswordWrapper` (`nixos/modules/programs/ssh.nix`)
  does for ssh-agent; it exports only when there is something to export,
  since `export` alone prints the environment. The manual setup gives
  the same script; its `import-environment` advice could not reach a
  service already running. Checked with a stand-in `systemctl`;
  `checks.modules` checks the unit's `SSH_ASKPASS` runs the askpass.
- **Not changed: a switch restarts the agent**, which ends `ssh-agent`, its
  keys and every wrapped terminal's socket. The owner chose this, as Home
  Manager's own `services.ssh-agent` does (it sets no `X-SwitchMethod`,
  home-manager `modules/services/ssh-agent.nix`); the README says to add
  keys again and reopen terminals after a switch that updates sshure.
  Rejected: `X-SwitchMethod=keep-old`, which leaves an update unapplied
  until a manual restart.
- **Wording from the ancestry design** in `askpass.rs`, `caller.rs` and
  the handoff now speaks of sockets; a doubled round-45 entry here was
  removed.
- **One rule for claiming a socket path.** The agent's sockets and the
  backend's each wrote out "live: stop; refused: remove the left-over";
  `claim_socket_path` in `src/agent/mod.rs` now holds it, and the
  wrapper-side `AtSocket` and `connect`, which only the agent used, are
  gone.
- **One registration message.** `wrapper_socket::terminal_registration`
  builds the request that the wrapper sends and that the agent's test
  and the tests' stand-in agent expect.

## 2026-12-21 — Only a Home Manager module

Owner's decision. Replaces "NixOS and Home Manager modules".

- **What:** the flake has `homeManagerModules.default` and no NixOS
  module. Its options and service are as before, in one file
  (`nix/modules/home-manager.nix`).
- **Why:** sshure is a per-user service and needs nothing from the
  system, so the system-level module only duplicated the user one.
- **Cost:** the module cannot see the system's agents
  (`programs.ssh.startAgent`, `services.gnome.gcr-ssh-agent`); the README
  tells NixOS users to turn them off. Its `askpass` has no default
  (NixOS's took `programs.ssh.askPassword`).
- **Evidence:** `checks.modules` evaluates a Home Manager home with
  sshure on, checks the unit's `ExecStart` and `SSH_ASKPASS`, that
  `services.ssh-agent` fails evaluation, and that the shell hook is added
  only with `shellHook` on.

## 2026-12-21 — The test terminal answers while a test waits for the exit

- **What:** `Wrapped::wait_for_exit` (`tests/common/mod.rs`) takes in the
  wrapper's output while it waits, so the test terminal answers queries
  then too, and shows the screen if the wait times out.
- **Why:** `the_shell_hook_wraps_fish_once` failed in about one run of
  three under the whole wrap suite. fish 4.9.3 asks for the cursor
  position and device attributes at each new prompt and holds typed keys
  back until the answer (`src/reader/reader.rs`, `NewPrompt` query;
  `src/input/decode.rs`, `enqueue_event`). When that query came after
  `exit` was typed, the test terminal, which only answered while the test
  read the screen, never answered it, and fish held `exit` past the
  deadline. A real terminal answers all the time.
- **Evidence:** the screen at the timeout showed fish's prompt with
  nothing typed after it; with the fix, 25 runs of the wrap suite
  passed, against 5 failures in 12 runs before.

## 2026-12-21 — Fixes from review round 47

Round 47 (thermos, a fresh session) found nine issues; each was checked
in the code or its sources.

- **A registration waited on the backend.** The agent connected to the
  backend before reading a connection's first message, so with the
  backend down no terminal could register, and a dropped registration
  read "the backend agent closed the connection". A connection whose
  first message is `wrapper_socket::terminal_registration()` now becomes
  a terminal's channel before any backend connection; later in a
  connection the message is an ordinary extension and goes to the
  backend. `Handling::RegisterTerminal` is gone, and `message::exchange`
  no longer names the backend (its callers add who it was). Tested by
  `a_terminal_registers_while_the_backend_is_down`, which fails with the
  backend connected first.
- **A request lost at the open-file limit ended the wrapper.** The
  kernel closes a passed descriptor that would take the receiver past
  `RLIMIT_NOFILE` (unix(7), man-pages 6.20); whether it also sets
  `MSG_CTRUNC` then is `[unverified]`. Either way the wrapper treated it
  as a broken channel and closed the shell. `receive_request_stream` now
  returns `FromAgent::{Request, Lost, Closed}`; a lost request is
  skipped, and the agent, whose write to it fails, refuses it with a
  logged reason. Tested with a byte sent without its descriptor. The
  agent also raises its open-file limit before starting the backend,
  which holds a connection per waiting client. The wrapper keeps its
  limit: its program would inherit a raised one.
- **CI skipped changes to `shell/`**, which the wrap tests and the module
  check cover; `shell/**` is in its paths now.
- **Stopping the service could be recorded as a failure.** systemd sent
  SIGTERM to sshure and the backend both, and a backend that ended first
  made sshure exit with an error. The unit has `KillMode=mixed`
  (systemd.kill(5), systemd 262.2: SIGTERM to the main process only);
  so does the manual setup's. Checked by `checks.modules`.
- **With no `askpass`, an inherited `SSH_ASKPASS` was used.** The unit
  now has `UnsetEnvironment=SSH_ASKPASS` then (systemd.exec(5), systemd
  262.2), as the option says; checked by `checks.modules`. A stale line
  about the README's flake URL was corrected.
- **Left for the owner:**
  - The shell hook `exec`s `sshure wrap` after checking only part of the
    wrapper's start checks (a terminal of size 0x0, stdin and stdout on
    different terminals, a relative `XDG_RUNTIME_DIR`, a deleted current
    directory), so a refusal closes the session. This contradicts "An
    opt-in shell hook starts the wrapper", which says the wrapper's start
    checks pass. Options: the wrapper warns and runs the program
    unwrapped on any start check, as it does without an agent; or a
    distinct exit code and a hook that does not `exec`.
  - One wire module for the agent protocol (framing, SSH strings, all
    message numbers) shared by the agent, the wrapper and the tests, in
    place of `wrapper_socket` and `agent::message` importing each other.
  - A `SocketDir` type for the socket layout (`agent.sock`,
    `backend.sock`, `terminal-<pid>-<n>.sock`), used by agent, wrapper
    and tests.
  - Renaming `wrapper_socket` (wrappers have no socket of their own
    now) and `wrap::socket`, with the wire module.

## 2026-12-21 — A terminal sshure cannot wrap still runs its program

Owner's answer to round 47's open item. Replaces the start refusal noted
for step 4 in "Fixes from review round 11", and the hook's guards in "An
opt-in shell hook starts the wrapper".

- **What:** `wrap::run` is `start_program` (every check and step up to
  the program's start) and `serve_program`. When `start_program` fails
  (no terminal on standard input and output, two different terminals, a
  size of zero, `XDG_RUNTIME_DIR` unset or relative, a deleted current
  directory, a pty that cannot be opened), `run_unwrapped` prints why and
  `exec`s the program unwrapped. Its `SSH_AUTH_SOCK` is the agent's own
  socket, or unset without a usable runtime directory, so requests are
  asked about in the askpass window or fail, never reach an agent that
  does not ask. `SSHURE_WRAPPED_TTY` names the terminal, so the shell
  hook does not try again.
- **Why:** one rule with "Without an agent the wrapper warns and runs the
  program": a terminal without prompts beats a shell that does not start,
  and with the hook, a refusal ended the login (a serial console being
  the recovery path).
- **Rejected:** a "could not start" exit code with a hook that does not
  `exec`: a shell process above every wrapper, and the rule in three
  scripts.
- **Evidence:**
  `a_wrapper_that_cannot_wrap_its_terminal_warns_and_runs_the_program`
  (standard output not the terminal: the warning, the program's exit
  code, the agent's socket, the terminal named);
  `the_shell_hook_on_a_terminal_sshure_cannot_wrap_runs_the_shell_once_more`
  (a relative `XDG_RUNTIME_DIR`: the startup file runs twice, not in a
  loop, and `SSH_AUTH_SOCK` is unset).
- A program that cannot be started is not a terminal that cannot be
  wrapped: see "Fixes from review round 52".

## 2026-12-21 — Fixes from review round 48

Round 48 (thermos, a fresh session) found six issues; each was checked
in the code or its sources.

- **Other Home Manager agents took `SSH_AUTH_SOCK` back.** ssh-agent,
  gpg-agent's SSH support, ssh-tpm-agent, yubikey-agent and
  proton-pass-agent set it through `sshAuthSock`, whose shell code runs
  after `sshure wrap` has set it (home-manager
  `modules/misc/ssh-auth-sock.nix`). The module now asserts
  `!sshAuthSock.enable`, one rule for all of them; `checks.modules` tries
  it with yubikey-agent. Replaced in "Sessions get `SSH_AUTH_SOCK` from
  `sshure session-socket` through Home Manager's `sshAuthSock`".
- **The shell hook dropped the shell's arguments.** It started the bare
  binary again, so `bash -ic cmd` never ran `cmd`, and `nix develop`'s
  rcfile was lost. The hook now wraps only a shell whose arguments after
  its name just make it interactive or a login shell (`-l`, `-i`,
  `--login`, `--interactive`), and passes them on; any other is left
  alone, as running it again would run its command twice. A login shell
  started with `-l` stays one inside the wrapper. Tested by
  `the_shell_hook_leaves_a_shell_given_a_command_alone` (fails with the
  old hook) and `the_shell_hook_wraps_a_zsh_login_shell_once`; the hook
  tests now source it from each shell's own startup file.
- **Registering had no time limit**, so a stopped agent held up every new
  terminal before its shell started. `register_terminal` gives the reply
  `REGISTRATION_TIMEOUT` (2 s; the agent answers right after binding a
  socket), then the wrapper warns and goes on. Connecting is not bounded:
  a listening socket's backlog takes the connection without the agent.
  Tested with a socket that never answers.
- **The test fixture raced ssh-agent's start.** It waited for the socket
  file, which exists before `listen`; it now waits for ssh-agent's
  `SSH_AUTH_SOCK=` line, as `backend::ready` does.
- **Stale test text:** a doubled doc comment and an old "socket is
  removed" line.
- **Who asks, passed through four parameters**: taken with the
  refactors the owner approved (below).
- **Left for the owner:**
  - With `ssh -A` into a host that runs sshure, `shell/sshure-env.sh`
    replaces the forwarded `SSH_AUTH_SOCK` with that host's agent; Home
    Manager's `sshAuthSock` keeps a forwarded one when `SSH_CONNECTION`
    is set. Answered in "A forwarded agent is kept".
  - Round 5's "retry instead of ending" weighs more now that the agent
    starts its backend: ending on an accept or thread failure ends
    `ssh-agent` and its keys too. Answered in "The agent keeps running
    when it is short of descriptors or threads".

## 2026-12-21 — One home for the wire format and the socket layout

Owner's answer to round 47's three refactors, and round 48's "who asks"
item.

- **`agent_protocol`** (`src/agent_protocol.rs`): the SSH agent wire
  format (framing, `ssh_string`, every message number and key
  constraint) in one module. `agent::message` keeps what the agent does
  with each message; `terminal_protocol` builds the registration with
  it; the tests use it rather than their own framing, encoder and
  numbers. It replaces the two modules importing each other.
- **`socket_dir::SocketDir`**: where the sockets are (`agent()`,
  `backend()`, `terminal(agent_pid, n)`), with the runtime directory
  check and the directory's creation. The agent, the wrapper and the
  tests use it rather than joining file names.
- **Renamed:** `wrapper_socket` is `terminal_protocol` (wrappers have no
  socket of their own since "Each wrapped terminal has its own agent
  socket"), and `wrap::socket` is `wrap::channel`. AGENTS.md and
  DEVELOPMENT.md name the three shared modules.
- **`Asker` carries what it asks with**: `Askpass(Option<OsString>)` or
  `Terminal(..)`, with `wrapper_pid()` and `ask()`; a `Caller` (stream,
  pid, asker) replaces four parameters through `confirm` and `ask`, and
  the message loop handles the first message as it does the rest. Became
  `ClientSocket` in "Fixes from review round 54".
- **Evidence:** the tests pass unchanged in what they check (two
  framing tests moved with the framing).

## 2026-12-21 — A forwarded agent is kept

Owner's answer to round 48's `ssh -A` item: keep the forwarded agent, as
Home Manager does.

- **What:** in an SSH session (`SSH_CONNECTION` not empty) whose
  `SSH_AUTH_SOCK` is set and is not under `$XDG_RUNTIME_DIR/sshure/`,
  the shell snippet (`shell/sshure-env.sh`) leaves `SSH_AUTH_SOCK` alone,
  and `sshure wrap` gives it to its program without registering the
  terminal (`wrap::forwarded_agent`, used both when wrapping and when
  running unwrapped). The wrapper says so: "no prompts in this terminal;
  its SSH key requests go to the forwarded agent at ...".
- **Why:** the person sits at the machine the agent was forwarded from,
  and that agent asks there; a terminal on this host would ask about
  keys that are not here. Home Manager's `sshAuthSock` keeps a forwarded
  socket under the same condition (home-manager
  `modules/misc/ssh-auth-sock.nix`).
- **Evidence:** `forwarded_agent`'s unit test;
  `in_an_ssh_session_the_program_keeps_the_forwarded_agent` (fails with
  the rule turned off); `checks.session-snippet` runs the snippet in sh
  and, translated by babelfish, in fish, over eleven cases. The snippet is
  replaced by `sshure session-socket` (see "Sessions get `SSH_AUTH_SOCK`
  from `sshure session-socket` ...").
- **Rejected:** replacing a forwarded agent with this host's sshure,
  which would ask on this host about the wrong keys.
- **Limits:**
  - Any `SSH_AUTH_SOCK` set in an SSH session counts as forwarded, as in
    Home Manager: one a login script sets for a local agent (an old
    gpg-agent line, say) is kept too, without prompts; the notice above
    names it. Narrowing the rule to the path sshd makes for a forwarded
    agent was not done: it would depart from Home Manager's rule the
    owner chose, and the path is sshd's choice `[unverified]`.
  - A sshure socket inherited into an SSH session (tmux started inside
    one) is not forwarded, so it is replaced as before.

## 2026-12-21 — The agent keeps running when it is short of descriptors or threads

Owner's answer to round 48's item and round 5's open question. Replaces
"An accept error ends the process" (round 1) for the agent, and the
owner's earlier answer "Out of file descriptors (round 5): the agent
keeps exiting".

- **What:** the agent polls its socket and accepts once a client waits.
  Out of file descriptors (EMFILE, ENFILE), it closes a spare descriptor
  it holds open on `/dev/null`, accepts the waiting connection, closes
  it (the client sees a refusal, logged as "refused a client: ... (out
  of file descriptors)"), and opens the spare again; if another thread
  took the freed number first, the spare is opened again after the next
  client is accepted. When a thread for a client cannot start, that
  client is refused and logged. Every other accept failure, or no spare
  to give up, still ends the agent: retrying would spin on the queued
  connection. That includes ENOBUFS and ENOMEM, which closing a
  descriptor does not cure.
- **Why:** the agent starts its backend; ending it ends `ssh-agent` and
  the keys added to it, for a shortage that passes. The poll matters:
  accept takes a descriptor number before it waits (Linux 6.18
  `net/socket.c`, `__sys_accept4_file`), so without it a blocked accept
  out of descriptors fails at once and the spare refuses the next client
  to come, even after the shortage ends.
- **Evidence:** libev 4.33 `ev.pod`, "The special problem of accept()ing
  when you can't", describes the spare descriptor (for one thread).
  `an_agent_out_of_file_descriptors_refuses_clients_and_goes_on` lowers
  the running agent's limit to its lowest free descriptor number
  (`prlimit`), checks that a client is refused and logged, restores the
  limit and checks that the next client is served. It fails without the
  spare, and fails without the poll (the served client is refused).
- **Rejected:**
  - Waiting and retrying accept, which spins while the connection
    stays queued; ending, as before.
  - A cap on live clients from the descriptor limit (round 49's
    suggestion): it needs each client's exact descriptor count, which
    differs by request (askpass, a terminal's stream); kept for the
    owner if the spare's race shows up.
- **Limit:** a terminal's socket that hits a shortage with no spare to
  give up stops listening, and its terminal loses prompts until the
  wrapper is started again; the agent logs it.

## 2026-12-21 — Fixes from review round 49

Round 49 (thermos, a fresh session) found seven issues while the
forwarded-agent and descriptor changes were being made; each was checked
in the code or the kernel source.

- **The spare descriptor did not come back** once another thread took
  its number, and a blocked accept out of descriptors refused the next
  client even after the shortage. Both fixed in "The agent keeps running
  when it is short of descriptors or threads" (spare reopened after the
  next accepted client; poll before accept, as accept takes a descriptor
  number before it waits: Linux 6.18 `net/socket.c`
  `__sys_accept4_file`). The terminal-socket case is recorded there as
  a limit.
- **A kept forwarded agent was silent.** The wrapper now says where its
  requests go; the wider rule is recorded in "A forwarded agent is kept",
  which also notes it in AGENTS.md, the README and `manual-setup.md`.
- **The full-screen check failed from an SSH session**: it keeps the
  caller's environment, so the wrapper kept the session's agent and never
  registered with the stand-in. It drops `SSH_CONNECTION`; the RUNBOOK
  says so.
- **The descriptor change named no replaced answer, nor why ENOBUFS and
  ENOMEM still end the agent.** Both are in its entry now, and the old
  answer has a "Replaced in" pointer.
- **The ECONNABORTED arm had no source.** Removed: Linux 6.18 returns it
  from accept only when the new socket has no peer name (`net/socket.c`
  `do_accept`), and an accepted Unix stream socket keeps its peer
  (`net/unix/af_unix.c` `unix_getname`, `unix_release_sock`). The
  reason the open-file limit is raised is given once, at
  `raise_open_file_limit`.
- **The descriptor test restarted sshure with a tuned limit of 32.** It
  now lowers the running agent's limit to its lowest free descriptor
  number with `prlimit` and restores it; the second way to start sshure
  is gone.
- **Not taken:** a pure function for the accept failure. With
  ECONNABORTED gone it is one match on EMFILE or ENFILE; the integration
  test covers the arm.
- **Seen once, not reproduced:** `the_shell_hook_leaves_a_shell_given_a_command_alone`
  failed once in about thirty full runs, with no message; it now prints
  the exit status and the screen when it fails.

## 2026-12-21 — Fixes from review round 50

Round 50 (thermos, a fresh session) found six issues; each was checked
in the code, Home Manager's source or OpenSSH's.

- **`shellHook` did nothing for a shell Home Manager does not manage**,
  silently: the module only sets `programs.<shell>` init text, which
  Home Manager writes only under `programs.<shell>.enable`
  (home-manager `modules/programs/bash.nix`, `zsh/default.nix`,
  `fish.nix`). The module now warns when the hook is on and none of the
  three is managed; the option text and README say how to source the
  hook by hand. `checks.modules` checks the warning comes and goes.
- **Where a program's requests go was decided twice**, and a failure
  after registering printed two notices and left a terminal socket
  behind. One pure function, `unprompted_socket`, gives the socket and
  the words for a terminal without prompts (tested), used both when
  wrapping and when running unwrapped. Registration now comes after the
  checks that can fail before the program starts, and before raw mode,
  which would print the notice without carriage returns. Changed in
  "Fixes from review round 54": input is raw before registering, output
  only after.
- **Stale text:** the tool lists in AGENTS.md and DEVELOPMENT.md now name
  bash, zsh and fish; "the Nix modules" is "the Home Manager module";
  the prompt layout comment names the subject, not the fingerprint.
- **Tests restated wire values:** `SSH_AGENTC_UNLOCK` (23, OpenSSH
  10.6p2 `authfd.h`) joins `agent_protocol`; the unit tests use the
  constants, and the integration tests compare replies through
  `Verdict`.
- **`StandInAgent::has_registrations` dropped the channel it found**;
  it now keeps it.
- **Left for the owner:** a request thread that cannot start ends the
  wrapper ("Fixes from review round 32"). That rule guarded a listener
  the wrapper no longer has; today a dropped request stream is refused
  by the agent with a logged reason, as a lost request already is
  (`FromAgent::Lost`). The reviewer suggests going on to the next
  request instead, matching "The agent keeps running when it is short
  of descriptors or threads". Answered in "A request whose thread cannot
  start is refused, and the wrapper goes on".

## 2026-12-21 — The README is shorter

Owner's request: the README had too much detail for users. It now holds
what a user needs: what sshure does, the install steps, the options, how
to get the prompt, use, and the limits a user meets, in short
paragraphs and lists. The smaller limits (shell integration marks, stray
characters after a wrapper exits, tmux answering `CSI c`, `ssh-add -c`)
moved to `docs/DEVELOPMENT.md`, "Smaller limits"; how to source the hook
by hand is in `docs/manual-setup.md`. Extends "The README is for users".

## 2026-12-21 — A request whose thread cannot start is refused, and the wrapper goes on

Owner's answer to round 50's item. Replaces the wrapper half of "A
request thread that cannot start ends the wrapper" ("Fixes from review
round 32").

- **What:** when the wrapper cannot start a thread for a request (the
  process limit reached, say), it reads the request, refuses it with
  "starting a thread for the request: <error>", which the agent logs,
  and takes the next request as usual. It writes nothing to the
  terminal, which shows the program.
- **Why:** round 32's rule guarded a listener the wrapper no longer has;
  ending the wrapper hung up the person's shell over one request. A
  passing shortage now costs one refused request, as in the agent.
- **Reading first:** closing a Unix stream with data unread makes the
  peer's read fail with ECONNRESET before it reaches the reply (Linux
  6.18 `net/unix/af_unix.c`, `unix_release_sock`), so the reason would
  be lost. The test saw exactly that before the read was added.
- **Evidence:** `a_request_whose_thread_cannot_start_is_refused_and_the_next_is_asked`
  lowers the running wrapper's `RLIMIT_NPROC` to one with `prlimit`,
  checks the refusal and its reason, restores the limit and answers a
  prompt for the next request. It fails with the old rule.
- **Rejected:** a message on the terminal, which would draw over the
  program and the wrapper's screen model.

## 2026-12-21 — Fixes from review round 51

Round 51 (thermos, a fresh session) found six issues; each was checked
in the code or in Home Manager's source.

- **The askpass path went into its script unquoted**, so a path with a
  space ran something else and `$` or `;` ran as shell code. It is
  quoted (`lib.escapeShellArg`); `checks.modules` now uses
  `/made up/askpass` and fails without the quoting.
- **A trailing `/` in `XDG_RUNTIME_DIR` broke the login snippet's match**
  of a terminal's socket (`/r//sshure/*` against `/r/sshure/...`), so a
  wrapped shell outside SSH lost its prompts. The snippet drops one
  trailing `/` (`${XDG_RUNTIME_DIR%/}`, which babelfish translates to
  `string replace`); `checks.session-snippet` has two such cases and
  fails without the fix. (The snippet is replaced by `sshure
  session-socket`, whose unit test has the case.) The Rust side compares path components
  (`Path::starts_with`).
- **A registration was taken on a terminal's socket too.** Only the
  agent's own socket takes one now; on a terminal's socket the message
  goes to the backend like any extension, which refuses it. Tested by
  `a_terminal_registers_only_through_the_agents_own_socket` (fails
  without the check).
- **Loose tuples for where requests go:** `Unprompted` (forwarded agent,
  the agent's socket, unset; `Display` gives the notice's words) and
  `ProgramAgent` (a registered terminal, or unprompted) replace them;
  the unit test compares values.
- **A failed reopen of the spare descriptor was silent.** It is logged
  (`open_spare_descriptor`).
- **The module needs Home Manager 26.11 or later**, the first release
  with `sshAuthSock.enable` (release-26.05's
  `modules/misc/ssh-auth-sock.nix` has only `sshAuthSock.initialization`;
  both branches fetched on 2026-12-21). The README and the module say so.
- **Left for the owner (new abstractions):**
  - One listening loop for the agent's socket and the terminals'
    (`accept_clients`, `accept_until_closed`), with a socket guard that
    removes its file and a `SpareDescriptor` type.
  - One home for "is this one of sshure's sockets", now written in Rust
    and in the shell snippet: a `sshure` subcommand the snippet calls,
    or one case table read by both checks.
- **Not counted:** two `unsafe` borrows of the pty master; the log line
  and askpass message joined separately.

## 2026-12-21 — One listening loop for the agent's sockets

Owner's answer to round 51's first proposal.

- **What:** `agent::listening` holds what the agent's own socket and
  each terminal's share: `ListeningSocket` (listens, and removes its file
  when dropped), `SpareDescriptor` (gives itself up to refuse one client
  when the agent is out of descriptors, and opens again), and
  `serve_clients` (poll, accept, a thread per client), which stops when
  an optional channel hangs up. It replaces `accept_clients` and
  `accept_until_closed`.
- **Why:** the out-of-descriptors rule, where rounds 49 and 51 found
  bugs, has one home; a terminal's socket file cannot be left behind on
  a way out; `terminal.rs` no longer reaches into the agent's accept
  code.
- **Evidence:** every test passes unchanged;
  `an_agent_out_of_file_descriptors_refuses_clients_and_goes_on` still
  fails with the spare turned off.
- Behaviour is unchanged, including the limit recorded in "The agent
  keeps running when it is short of descriptors or threads".

## 2026-12-21 — Fixes from review round 52

Round 52 (thermos, a fresh session) found four issues; three held up,
each checked in the code or OpenSSH's source.

- **A program that cannot be started ran the unwrapped path**, printing
  three messages and exiting 1. `wrap_terminal` (the checks, the pty,
  registering) now comes before `Wrapped::start_program`: only the first
  falls back to running unwrapped; the second says why once and exits
  127, a shell's code for a command it cannot find (POSIX.1-2017 XCU
  2.8.2). Shells give 126 to a command found but not executable;
  portable-pty reports both in words only (portable-pty 0.9.0
  `cmdbuilder.rs` `search_path`), so 127 serves both. Tested by
  `a_program_that_cannot_be_started_is_reported_once` (fails on the old
  path).
- **The second remove-all's window was stated too strongly.** The
  comment now says what holds: an allow carries over only if the backend
  lists no keys when checked; a key added over another connection
  between that check and the removal is removed unasked. A limit: one
  round trip wide, and it removes a key, never uses one. This narrows
  "Fixes from review round 28" and "34".
- **The `RLIMIT_NPROC` test cannot hold as root** (setrlimit(2): root is
  not held to it). It is skipped as root, saying so. It does not hang
  either way: the request stream has a read deadline.
- **Not a bug: the ML-DSA certificate's fields.** OpenSSH 10.6p2 reads
  only the private key after an ML-DSA certificate
  (`ssh-mldsa-eddsa.c`, `ssh_mldsa44_ed25519_deserialize_private`), as
  the table has it; the table now cites it. The add path had no
  certificate test, so
  `certificates_of_every_key_type_are_added_with_confirm_through_sshure`
  adds an RSA, three ECDSA, an Ed25519 and an ML-DSA certificate with
  `-c` through sshure and finds them in the backend; it fails with the
  ML-DSA count the review suspected.
- **For the owner:** without a usable runtime directory, the login
  snippet leaves an inherited `SSH_AUTH_SOCK` while `sshure wrap` removes
  it. Tied to the open question of the snippet calling `sshure`.

## 2026-12-21 — Fixes from review round 53

Round 53 (thermos, a fresh session) found five issues; each was checked
in the code or OpenSSH's source.

- **`sshure agent` did not start for a csh user.** With neither `-s` nor
  `-c`, `ssh-agent` prints `setenv SSH_AUTH_SOCK ...;` when `SHELL` ends
  in `csh` (OpenSSH 10.6p2 `ssh-agent.c`, lines 2404 to 2408), which
  `backend::ready` does not take. The backend is started without
  `SHELL`, keeping the `<program> -D -a <socket>` contract.
  `the_agent_starts_its_backend_and_ends_with_it` runs with a made-up
  `tcsh` `SHELL` and fails without the fix.
- **A failure after binding could leave a socket file** (its path was
  recorded before the permissions were set, and no guard existed yet).
  `SocketFiles`, `claim_socket_path` and the socket file removal moved
  into `agent::listening`; `ListeningSocket::bind` builds the guard right
  after binding, so its drop removes the file on any later failure.
- **`tests/agent.rs` was over 1000 lines.** The fixture is in
  `tests/common/agents.rs` and the hand-run Claude Code check in
  `tests/claude_code.rs` (RUNBOOK updated).
- **`Started` and `Wrapped` repeated five fields:** they share
  `WrapperState`. Where the program's requests go (`forwarded_agent`,
  `Unprompted`, `ProgramAgent`, `agent_for_program`) and its tests moved
  to `wrap::program_agent`.
- **Two 4096-byte buffers had no reason given:** each says any size
  reads the same bytes.
- Not counted: a pasted `CSI ? ... c` counts as the terminal's reply to
  the wrapper's `CSI c`, as a program's own reply does (round 12's
  entry); a typed key is still needed to allow.

## 2026-12-21 — Sessions get `SSH_AUTH_SOCK` from `sshure session-socket` through Home Manager's `sshAuthSock`

Owner's choice ("yes build it") of the options left in HANDOFF after
round 53. Replaces the login snippet (`shell/sshure-env.sh`, from "Fixes
from review round 46") and the module's assertion on
`!sshAuthSock.enable` (from "Fixes from review round 48").

- **What:** `sshure session-socket` prints the socket a session's
  programs use: a forwarded agent in an SSH session, else an
  `SSH_AUTH_SOCK` already under `$XDG_RUNTIME_DIR/sshure/` (a wrapped
  terminal's), else the agent's own socket; with no absolute runtime
  directory it prints nothing and says why on stderr, and it exits 0
  (`src/session_socket.rs`, the same `forwarded_agent` that `sshure
  wrap` uses). The Home Manager module turns on `sshAuthSock` and sets
  its bash, fish and nushell code to run that command, with
  `sshure.service` as the socket's provider.
- **Why:**
  - One rule, in Rust and tested there, instead of a shell copy of it
    that babelfish translated for fish (a failed command substitution
    and `test -z` on an unset variable do not keep their meaning there,
    babelfish 1.2.1).
  - Home Manager's `sshAuthSock` (home-manager release-26.11
    `modules/misc/ssh-auth-sock.nix`) already places the code in bash,
    zsh, fish and nushell startup, keeps a forwarded agent in an SSH
    session, and adds the `set-SSH_AUTH_SOCK` user service, which runs
    `dbus-update-activation-environment --systemd SSH_AUTH_SOCK` so
    programs started by systemd or D-Bus get the socket too; the
    snippet had no such step.
  - Another Home Manager agent that sets `sshAuthSock.initialization`
    (ssh-agent, gpg-agent's SSH support, yubikey-agent, ...) now fails
    evaluation with "conflicting definition values" (nixpkgs
    `lib/options.nix`, `mergeEqualOption` for `str`), so the assertion
    is no longer needed.
- **Behaviour change:** with no absolute `XDG_RUNTIME_DIR`, the shell
  now gets an empty `SSH_AUTH_SOCK`, which OpenSSH treats as no agent
  (OpenSSH 10.6p2 `authfd.c:129`), instead of keeping an inherited one.
  sshure cannot listen without a runtime directory, so an inherited
  socket there is not one of sshure's.
- **Evidence:** `session_socket`'s unit tests; `checks.session-socket`
  runs the module's bash and fish code over eleven cases and fails when
  the command does not keep a terminal's socket (tried);
  `the_program_gets_the_terminals_socket_and_not_the_inherited_one` runs
  the command inside `sshure wrap`; `checks.modules` checks the
  `set-SSH_AUTH_SOCK` service and the conflict with yubikey-agent.
- **Rejected:** keeping the snippet with a shared case table (B): two
  copies of the rule, and no systemd/D-Bus step; the command alone
  without `sshAuthSock` (A): the module would place it in each shell
  itself, which Home Manager already does.
- **Cost:** the binary runs wherever Home Manager places the code,
  unless the shell is in an SSH session with `SSH_AUTH_SOCK` set: bash
  login shells (`profileExtra`), every zsh (`envExtra`, `.zshenv`), every
  fish (`shellInit`) and nushell (`extraConfig`) (home-manager
  release-26.11 `modules/misc/ssh-auth-sock.nix`), so zsh and fish
  scripts run it too; the reason there is no agent goes only to a
  terminal ("Fixes from review round 55"). The manual setup puts
  `export SSH_AUTH_SOCK="$(sshure session-socket)"` in the profile.

## 2026-12-21 — Fixes from review round 54

Round 54 (thermos, a fresh session) found five issues; each was checked
in the code.

- **A Ctrl-C typed while the wrapper registered closed the new shell.**
  Registration, which can wait for the agent, ran before raw mode (round
  50, for the notice's carriage returns), while the wrapper already
  caught SIGINT and SIGQUIT: the signal queued a stop, which hung up the
  program just started, and typed keys were echoed past the screen
  model. Raw mode is now entered in two steps (`RawMode::enter_input`,
  `enter_output`): input before registering (no echo, no signals, no
  line editing), output after it, so a notice still ends its lines.
  `keys_typed_while_the_wrapper_registers_neither_echo_nor_signal`
  reads the terminal's settings while a stand-in agent holds the answer,
  and fails with raw mode entered after registering (tried). Rejected:
  full raw mode first with the notices written with `\r\n`, which would
  tie the notices' text to the terminal's mode.
- **"One of sshure's sockets" took any path under the directory**
  (`Path::starts_with`): `backend.sock`, the backend that never asks,
  and paths through `..`. An `SSH_AUTH_SOCK` pointed at the backend was
  kept by `sshure session-socket`, so its shell signed without prompts.
  `SocketDir::is_asking_socket` now takes only `agent.sock` or a
  terminal's socket name, directly in the directory; its unit test and
  `session_socket`'s cover the backend and `..`. The rule has one home,
  as the shell copy is gone ("Sessions get `SSH_AUTH_SOCK` from `sshure
  session-socket` ...").
- **Who may register followed how a client is asked**
  (`matches!(asker, Asker::Askpass(_))`), not the socket it came to.
  Owner approved a new type ("can do this new layer"): `ClientSocket`
  (`Agent { askpass }` or `Terminal(..)`) replaces `Asker`; it says who
  asks (`ask`, `wrapper_pid`) and whether a client may register
  (`takes_registrations`). The listening loop clones one value per
  client instead of calling an `Asker` factory, and the askpass path is
  read once into an `Arc<OsStr>`. Rejected: only renaming `Asker`,
  which keeps the registration rule as a pattern match at its one use.
  `a_terminal_registers_only_through_the_agents_own_socket` fails with
  `takes_registrations` always true (tried).
- **Tests rebuilt the `ssh-add` command by hand**, and their copies had
  drifted (no `HOME`). `ssh_add` takes the whole argument list and
  `dir_with_key` makes the runtime directory and key, for the fixture
  and the test that starts its own backend.
- **HANDOFF's next actions were mostly done work.** They now list only
  open work; the finished redesign moved to the current state.

## 2026-12-21 — Fixes from review round 55

Round 55 (thermos, a fresh session) found three issues; each was checked
in the code.

- **`sshure session-socket` said there was no agent when it printed a
  forwarded one**: it reported the missing runtime directory before
  looking for a forwarded agent, so `ssh -A` into a host without
  `XDG_RUNTIME_DIR` printed "no SSH agent for this session" in every
  shell that ran it. The reason is printed only when there is no socket
  to print. `tests/session_socket.rs` runs the command: a forwarded
  agent without a runtime directory prints the socket and nothing on
  standard error (fails with the message printed first, tried);
  `checks.session-socket` has that case too. The help text and the cost
  line of "Sessions get `SSH_AUTH_SOCK` from `sshure session-socket` ..."
  (which said only login shells run it) are corrected.
  Owner's choice ("sounds good"): the reason goes to standard error
  only when that is a terminal. A person starting a shell sees it; a zsh
  or fish script under cron, which runs the command too, stays quiet, as
  with Home Manager's own ssh-agent, whose shell code sets
  `$XDG_RUNTIME_DIR/ssh-agent` without a check and says nothing
  (home-manager `modules/services/ssh-agent.nix`). The failure still
  shows where the agent is used: `ssh-add` says it cannot reach one
  (OpenSSH 10.6p2 `ssh-add.c:946`); `ssh` goes on without an agent and
  says so only in its debug output (`sshconnect2.c`,
  `get_agent_identities`). Rejected: quiet everywhere (a person at a
  shell would not learn why), loud everywhere (mail from every cron run
  of a zsh or fish script). `tests/session_socket.rs` checks both: told
  at a test terminal, nothing on a pipe; each fails with the other
  choice (tried).
- **Where requests go without prompts was decided twice**:
  `session_socket` and `Unprompted::new` each chose forwarded agent,
  else the agent's socket, else none. `Unprompted` moved to
  `session_socket.rs`, takes the environment's values and finds the
  forwarded agent itself (`Unprompted::here` for this process), and
  `session_socket` is a wrapped terminal's socket kept, else
  `Unprompted`'s socket. Not done: one place that sets the variable in
  the wrapper, since the wrapped and the unwrapped program are built
  with different command types (portable-pty's `CommandBuilder`, std's
  `Command`).
- **Docs out of date**: DEVELOPMENT.md named the removed login snippet;
  it and the RUNBOOK called `nix flake check --max-jobs 1` what CI runs,
  while CI runs `nix flake check --print-build-logs`; the CI header did
  not list the session-socket check.

## 2026-12-21 — Fixes from review round 56

Round 56 (thermos, a fresh session) found five issues; each was checked
in the code.

- **Three docs said only login shells run `sshure session-socket`**
  (AGENTS.md, DEVELOPMENT.md, HANDOFF), after round 55 corrected it
  elsewhere. They now say a shell's startup files set it; DEVELOPMENT.md
  names where (bash login shells, every zsh and fish).
- **`session_socket::print` ended in an `unreachable!`** that held only
  because `Unprompted::new` never gave `Unset` with a socket directory,
  a rule in another function. `Unprompted::Unset` carries why there is
  no directory (`Unset { why }`), `Unprompted::new` and `session_socket`
  take the directory as a `Result`, and `session_socket` returns the
  reason as its error, so `print` has one match with no impossible arm.
  `forwarded_agent` is private: `Unprompted::new` is its one caller.
- **The askpass window showed a blank where the prompt showed a
  stand-in** for a caller without a command line (a zombie's) or with
  no process named: "Asked by: " or "Asked by: ; ssh".
  `ShownRequest::callers` gives the lines both show, with
  "(no command line)" and "(no process named)" as `ShownCaller::Missing`
  (the prompt draws those muted). Its unit test, and the askpass one,
  which fails with the old mapping (tried).
- **The RUNBOOK's "Run the agent by hand" left the agent's standard
  error on the terminal** it then wraps, so its log lines landed on the
  wrapped screen, past the wrapper's screen model. They go to
  `agent.log`.
- **The listening loop and the agent call each other in a cycle**
  (`serve_clients` → `serve` → `terminal::serve` → `serve_clients`), and
  `serve_clients` takes the whole `Agent` for its spare descriptor and
  that call. Owner approved ("sounds good"): `serve_clients` takes the
  `SpareDescriptor` and a function that serves one client, which
  `agent::serving` builds from the agent and the `ClientSocket`, so
  `listening` uses nothing from the agent module and reads top to
  bottom. Logging a client's error stays in `start_client`, one place for
  both sockets. The tests pass unchanged (the descriptor and thread
  tests drive this loop).

## 2026-12-21 — Fixes from review round 57

Round 57 (thermos, a fresh session) found seven issues; each was checked
in the code or its sources.

- **A request through an agent forwarded from a wrapped terminal names
  only the local `ssh`.** `ssh -A` binds each forwarded agent connection
  with `session-bind@openssh.com` and its forwarding flag set (OpenSSH
  10.6p2 `clientloop.c:1861`, `client_request_agent`; the message in
  `authfd.c`, `ssh_agent_bind_hostkey`), but sshure passes the message on
  without reading it, so a signature asked for on the remote host shows
  "Asked by: ssh devbox", as the login does. Built once the owner
  approved it: "A request through a forwarded agent names the host it
  came from".
- **An ancestor gone between reading the ancestry and reading its
  command line refused the request** ("reading the callers' command
  lines: No such file or directory"), while the ancestry walk takes a
  gone ancestor as the end of the chain. `caller::command_line` gives a
  gone process no command line, shown "(no command line)" as a zombie's
  is. Its unit test reads a pid no process can have and fails without
  the change (tried).
- **The agent's listening loop ended in an `unreachable!`** that held
  only because the loop returns `Ok` only when a watched channel hangs
  up. It is two functions over one step (`serve_next`):
  `serve_clients_forever`, whose `Result<Infallible>` says it returns
  only an error, for the agent's socket, and `serve_clients_until_hangup`
  for a terminal's.
- **The wrapper's `env_remove` arm for a terminal without prompts cannot
  run**: `agent_for_program` always has a socket directory, so its
  `Unprompted` is never `Unset`. Owner approved ("yes"): `Unprompted` is
  only `Forwarded` or `AgentSocket`, always a socket, and
  `Unprompted::new` takes a socket directory; without one,
  `Unprompted::with_or_without_dir` gives a forwarded agent or why there
  is no agent (`Err`), for `sshure session-socket` and the unwrapped
  program. The wrapper sets the socket unconditionally. (The functions
  are now methods of `SessionEnv`: "The session's environment is read
  once, and host keys travel as a type".)
- **The nushell line was never run.** `checks.session-socket` runs every
  case in nushell (0.117.0) too, and fails when the command drops a
  terminal's socket (tried); without a runtime directory nushell sets
  an empty string, which `ssh` takes as no agent.
- **The manual setup gave programs started by systemd or D-Bus no
  socket**, which Home Manager's `set-SSH_AUTH_SOCK` service does. It
  adds a one-shot service running `dbus-update-activation-environment
  --systemd SSH_AUTH_SOCK=%t/sshure/agent.sock` (dbus 1.16.4 takes
  `VAR=VAL`, its `--help`).
- **"Login code" in the CI header, DEVELOPMENT.md and the RUNBOOK** is
  "startup code", and they name nushell.

## 2026-12-21 — Fixes from review round 58

Round 58 (thermos, a fresh session) found four issues; each was checked
in the code.

- **The test harness could read the screen before a program's last
  output arrived.** `Wrapped::wait_for_exit` returned once the wrapper
  was reaped, and `catch_up` only takes what the reader thread already
  has, so output written just before the exit could still be on its way.
  `wait_for_exit` now ends with `Screen::read_to_end`, which takes output
  until the reader sees the pty's end (no process holds its other side),
  and panics if that does not come within `DEADLINE`. This may explain
  the one unexplained failure of
  `the_shell_hook_leaves_a_shell_given_a_command_alone` ("Fixes from
  review round 49") [unverified: not reproduced].
- **The owner's setup showed in the docs**: DECISIONS' first entry named
  a tool as one to change upstream and said the owner has no FIDO key.
  Both rejected alternatives now give their reasons without it.
- **DEVELOPMENT.md listed the shells that run `sshure session-socket`
  without nushell.** It points to "Sessions get `SSH_AUTH_SOCK` from
  `sshure session-socket` ...", which lists them; the copies of that list
  were what rounds 55 to 57 kept missing.
- **A test decoded the key count by hand** (`tests/agent.rs`), as the
  decoder was in the agent's private `message` module.
  `agent_protocol::key_count` holds it, used by the agent and the test,
  with a unit test; the test's comments no longer restate message
  numbers.
- Not done (optional, as the round says): splitting the request wording
  out of `terminal_protocol.rs` (573 lines).

## 2026-12-21 — A request through a forwarded agent names the host it came from

Owner's answer to round 57's item ("sounds good").

- **What:** the agent reads each `session-bind@openssh.com` message a
  connection sends (`message::forwarding_bind`), and when one binds it
  for forwarding and the backend accepts it, keeps the host key, shown
  as `ssh-keygen -l` shows its type and fingerprint. A request on that
  connection carries them (`ConfirmRequest::forwarded_from`), and
  "Asked by" ends with them: "forwarded through the host with key …"
  for each host on the way, and "a program on the host with key …" for
  the last (`ShownRequest::callers`; emphasised in the prompt, joined
  with the rest in the askpass message).
- **Why:** `ssh -A` binds each agent connection it forwards, with its
  forwarding flag set and the key of the host it forwards to (OpenSSH
  10.6p2 `clientloop.c:1861`, `client_request_agent`; the message in
  `PROTOCOL.agent`, section 1). Without reading it, a signature asked
  for on the remote host showed only the local "ssh -A devbox", as the
  login itself does.
- **What it counts:** only binds the backend accepted (it checks the
  host key's signature over the session id, `ssh-agent.c`
  `process_ext_session_bind`), and only for forwarding: a bind for
  logging in (`sshconnect2.c:1658`, flag 0), as `ssh` on the remote host
  sends for the host it logs in to, adds no line, so the program on the
  last host forwarded to is named. A host key sshure cannot read is
  shown as why (sent as a `HostKey`: "The session's environment is read
  once, and host keys travel as a type").
- **Evidence:** `a_request_through_a_forwarded_agent_names_the_host_it_came_from`
  binds a connection with a made-up host key whose signature the real
  `ssh-agent` accepts, and reads the askpass message; it fails with the
  forwarding flag read the wrong way (tried). Unit tests for the parser,
  the chain's order and the drawn prompt.
- **Rejected:** naming the remote program, which the agent cannot see;
  a separate prompt row, which would change the layout's row budget
  for one line the chain already has room for.

## 2026-12-21 — Fixes from review round 59

Round 59 (thermos, a fresh session) found five issues; each was checked
in the code. Three are fixed, two are left for the owner.

- **A tmux pane could be left unwrapped.** The hook skipped a terminal
  whose path equals `SSHURE_WRAPPED_TTY`, but a tmux server started in a
  wrapped terminal keeps that variable, and a new pane can get the
  ended wrapper's pty number again (the kernel reuses free pty numbers).
  That pane had no prompts and a dead `SSH_AUTH_SOCK`. `sshure wrap` now
  also sets `SSHURE_WRAPPER_PID` to its own process id (in an unwrapped
  run, the id of the process that becomes the program), and the hooks
  skip a terminal only when the path matches *and* `/proc/<pid>` exists.
  This carries out "An opt-in shell hook starts the wrapper", which says
  a tmux pane is wrapped. Rejected: checking that the wrapper is the
  parent of the shell's session leader, which is exact but needs the
  shell to parse `/proc/<pid>/stat` (whose second field may hold spaces)
  in both sh and fish. Cost: if the ended wrapper's process id has been
  given to another process too, the pane is still skipped [unverified:
  how soon Linux reuses process ids under the configured `pid_max`].
  Evidence: `the_shell_hook_wraps_a_terminal_whose_wrapper_has_ended`
  (bash and fish), which fails with either old hook.
- **The rule for counting a forwarding bind was written inside the
  socket loop.** `message::bound_for_forwarding(request, reply)` holds
  it (a forwarding `session-bind` the backend answered with
  `SSH_AGENT_SUCCESS`), with unit tests for a refused bind and a bind not
  for forwarding.
- **The test tools were listed twice in the Nix files.** `nix/package.nix`
  defines `testTools` once, used for `nativeCheckInputs` and, through
  `passthru.testTools`, by the dev shell in `flake.nix`.
- **Left for the owner:** sending host keys as a type
  (`HostKey { Known { algorithm, fingerprint }, Unreadable(reason) }`)
  rather than display text, and reading the session's environment once
  into a `SessionEnv` with the decisions as methods (one home for the
  "requests fail" wording, which `wrap/mod.rs` also has). Both are
  new abstractions.
- Of the optional notes, the kernel citation for `MAX_ARG_STRLEN` named
  Linux 7.3.9; the headers checked are Linux 7.3 (nixpkgs
  `linuxHeaders`), and it now says so. Not done: a restart loop when
  `ttyname` fails (needs a sandbox with its own `/dev/pts` where the
  wrap keeps failing), and a host named twice if a client binds the same
  session again [unverified].

## 2026-12-21 — The session's environment is read once, and host keys travel as a type

Owner approved both of round 59's open items ("all sound good").

- **`SessionEnv`:** `session_socket.rs` read `SSH_CONNECTION` and
  `SSH_AUTH_SOCK` through a helper and had seven entry points, with the
  socket directory in three shapes. `SessionEnv::here()` reads the two
  variables once, and the decisions are its methods: `unprompted`
  (given a socket directory, for the wrapper), `unprompted_or_no_agent`
  and `session_socket` (given the directory or why there is none), over
  the private `forwarded_agent`. `NoAgent` holds why there is no socket
  directory; displayed, it is the end of the wrapper's sentence ("fail
  (SSH_AUTH_SOCK is unset)"), next to `Unprompted`'s, so the wrapper no
  longer words it itself. Behaviour is unchanged: the unit tests assert
  the same results, only built through `SessionEnv`.
- **`HostKey`:** `ConfirmRequest::forwarded_from` held finished display
  text, so a key sshure could not read became a string in the same field
  as a key's type and fingerprint, and the agent worded it. It is now
  `HostKey { Known { algorithm, fingerprint }, Unreadable(reason) }`,
  sanitized in `ConfirmRequest::shown` and worded in
  `ShownRequest::callers`: "the host with key ED25519 SHA256:…", or "a
  host whose key sshure cannot read (…)". Evidence: the callers unit
  test has an unreadable key with a control character in its reason,
  and fails when that reason is not sanitized (tried); the forwarded
  request integration test is unchanged and passes.
- **Rejected:** reusing `KeyIdentity` for host keys, which has a
  comment field a host key does not have. (Both now hold a `KeyName`:
  "A key's type and fingerprint are one type, `KeyName`".)

## 2026-12-21 — Fixes from review round 60

Round 60 (thermos, a fresh session) found three issues; each was checked
in the code. It started before the `HostKey` and `SessionEnv` changes
and read the tree while they were made; none of its findings is about
them.

- **A set-group-ID `ssh-agent` would outlive `sshure agent`.** The
  backend was tied to the agent only by the parent-death signal, which
  the exec of a set-user-ID or set-group-ID binary clears (prctl(2),
  man-pages 6.20, `PR_SET_PDEATHSIG`). Debian's `ssh-agent` was
  set-group-ID (`_ssh`, "only used by ssh-agent": Debian changelog,
  1:8.4p1-6); current Debian `debian/rules` no longer sets it [unverified
  for Ubuntu 22.04's 8.9p1]. A backend left running signs unasked at its
  socket, and the next agent refuses to start beside it. `backend::spawn`
  now opens a pidfd for the backend before anything waits for it, and
  `Leftovers::clear` (the sockets and the backend, cleared on a stop
  signal, when `run` returns, and when the backend ends) sends SIGTERM
  through it. A pidfd never reaches a process given the same pid later;
  `ESRCH` (already ended and waited for) is ignored. The parent-death
  signal stays for an agent that is killed. Cost: a signal in the moment
  between the backend's start and its pidfd being kept leaves only the
  parent-death signal. Rejected: refusing a set-group-ID `--backend`,
  which would turn away the distribution's own `ssh-agent`. Evidence:
  `the_agent_starts_its_backend_and_ends_with_it` passes with the
  parent-death signal removed, and fails with both removed (tried).
- **The backend's key list was read in two modules.** `agent_protocol`
  read the count and returned the rest; `message::comment_for_key` read
  the entries; `key_count` trusted the count. `agent_protocol::identities`
  reads every entry into `Identity { key_blob, comment }`, used for the
  key's comment, for "no keys, so removing all needs no prompt", and by
  the integration test. The request is now `request_identities`, apart
  from the parsing. A list with fewer keys than its count is refused, so
  removing all keys is asked about rather than allowed.
- **Left for the owner:** a shared `KeyName { algorithm, fingerprint }`
  held by `KeyIdentity` and `HostKey::Known`, with one sanitizing
  function. It is a new type and changes `KeyIdentity` on the wire
  (serde's `flatten` does not work with `deny_unknown_fields`).
- One unexplained failure: `removing_every_key_is_asked_once_and_refusing_keeps_them`
  timed out once in a full run after the key-list change (the message
  was not kept); it passed in 8 runs alone and 10 runs of the agent
  tests [unverified: cause]. The change differs only for a malformed
  list, where it asks rather than allows.

## 2026-12-21 — Fixes from review round 61

Round 61 (thermos, a fresh session) found four issues, all low; each
was checked in the code.

- **A backend whose first line could not be read was left running.**
  `backend::spawn` killed and waited for the backend when its pidfd
  could not be opened or its first line was wrong, but not when reading
  the line failed (a line that is not UTF-8). Every step after the start
  is now `backend::listening`, and any error from it kills and waits for
  the backend. Evidence: `a_backend_that_does_not_start_is_stopped`
  (a made-up backend that prints `\xff`, ignores SIGTERM as a set-group-ID
  one would ignore the parent-death signal, and sleeps); it fails with
  the old `spawn` (tried).
- **A clean stop could exit 1.** Since round 60 the agent sends its
  backend SIGTERM as it ends, and the thread waiting for the backend
  could then wake and exit 1 ("the backend agent ended") before the
  stopping thread exited 0. `Leftovers::clear` sets `stopping`, and that
  thread leaves the exit to the ending. Evidence:
  `the_agent_starts_its_backend_and_ends_with_it` now asserts the stop
  succeeds. The race was not seen without the fix (0 in 15 runs; the
  stopping thread exits before `ssh-agent` does), so the fix rests on
  reading the code.
- **A command line could keep a prompt from ever showing.** `wrap` lets
  spaces past the width stay on a row, to be trimmed; a character of no
  width after them (a combining mark, which `sanitize` keeps) stayed on
  that row too, so the spaces could no longer be trimmed and the row was
  wider than the box at every size: the request waited and could only be
  refused. A character after such spaces now starts a row. Evidence:
  `a_character_of_no_width_after_spaces_past_the_width_starts_a_row`
  (text ending in the mark, and the mark followed by a space and a
  word); it fails without the fix (tried).
- **`agent::message` and its tests were visible beyond their use.** Both
  are private now.

## 2026-12-21 — Fixes from review round 62

Round 62 (thermos, a fresh session) found two issues, both quality; each
was checked in the code. The bug and security pass found none.

- **The registration error named `SSH_AUTH_SOCK`,** which the wrapper
  does not register through (`agent_for_program` uses the agent's own
  socket). It now says "the process listening there does not know the
  extension, so it is not an sshure agent"; the error's context names
  the socket.
- **The pty master's descriptor was borrowed in two places by an
  `unsafe` block whose lifetime nothing checked.** `wrap::master_fd`
  borrows it for as long as the pty master is borrowed, so the compiler
  refuses a use after the pty moves or is dropped; it holds the one
  `unsafe` block.

## 2026-12-21 — Fixes from review round 63

Round 63 (thermos, a fresh session) found one issue, and raised one
`[unverified]` concern, checked here.

- **A doc comment sat on the wrong function:** round 62's `master_fd`
  went in under `serve_program`'s comment. Each has its own now.
- **Markup in the askpass message (checked, not a fault):** a Qt askpass
  might render `<`, `>` and `&` in a command line as rich text, and a
  command line is the requester's to shape. `ksshaskpass` shows a
  confirmation with `KMessageBox::questionTwoActions` (plasma/ksshaskpass
  `src/main.cpp`), which puts the text in a `QLabel` without
  `Qt::PlainText` (frameworks/kwidgetsaddons `src/kmessagebox.cpp`); a
  `QLabel` guesses the format with `Qt::mightBeRichText`, which looks for
  a tag only before the first line break (qtbase
  `src/gui/text/qtextdocument.cpp`). The message's first line is the
  question alone, with no `<` or `&`, so the whole message is plain text.
  `askpass::message` says so, and
  `the_message_starts_with_a_line_a_qt_askpass_takes_as_plain_text`
  holds it. Rejected: escaping markup, which askpass programs that show
  text as it is (`x11-ssh-askpass`, `gnome-ssh-askpass`) would show as
  `&lt;`.

## 2026-12-21 — A key's type and fingerprint are one type, `KeyName`

Owner's answer to round 60's item ("you can build it").

- **What:** `KeyName { algorithm, fingerprint }`, as `ssh-keygen -l`
  shows them, is held by `KeyIdentity { comment, name }` and by
  `HostKey::Known(KeyName)`. `KeyName::shown` sanitizes both fields, for
  keys and host keys alike. `agent::key::name(blob)` reads a key's name;
  the agent adds the comment from the backend's list where it has one,
  and a host key no longer goes through an empty comment.
- **Wire:** a key in a request is now
  `{"comment": …, "name": {"algorithm": …, "fingerprint": …}}`. Agent and
  wrapper are one binary, and a terminal's registration ends with the
  agent that holds it, so no wrapper meets an agent of another version.
  serde's `flatten` would have kept the old shape, but serde does not
  support it with `deny_unknown_fields` (serde.rs, field attributes,
  `flatten`).
- **Evidence:** behaviour is unchanged: the tests assert the same text;
  the integration test's JSON expectation has the new shape.

## 2026-12-21 — Fixes from review round 64

Round 64 (thermos, a fresh session) found five issues; each was checked
in the code. Four are fixed; one waits for the owner.

- **Waits for the owner: the wrapper's screen model starts empty**, with
  the cursor in the corner (`Session::new`, `screen::screen_model`),
  whatever the terminal shows. When `sshure wrap` starts partway down a
  screen (the shell hook after an SSH login's banner, or a wrapper
  started by hand), the program writes from that row while the model
  records it from the top; the first prompt's repaint (`CSI H CSI J`,
  then the model) erases the lines above and moves the program's output
  up. Found by reading the code; not yet reproduced in a test.
- **`run_unwrapped`'s comment left out the forwarded agent** it keeps.
  It now says requests go where `SessionEnv::unprompted_or_no_agent`
  says, and when `SSH_AUTH_SOCK` is removed.
- **"Asked by" was laid out as processes, though some lines are hosts.**
  `Command` and `commands` are `ChainEntry` and `chain_entries`, and
  `chain_rows` says spare rows go from the last entry back (for a
  forwarded request, the host it came from first), as its loop does.
  Evidence: `spare_rows_go_first_to_the_host_a_forwarded_request_came_from`.
- **Tests built the same wire messages by hand:** `sign_request`,
  `Agents::public_key_blob` and `Agents::fingerprint_of` in
  `tests/common/agents.rs`, and one `bind` in the `message` tests, replace
  the copies. Left: `only_child` in `tests/agent.rs` reads parent pids as
  `agent::caller` does, which is private to the agent and not shared
  protocol; the two wait helpers wait for different child types.
- **The agent's socket name was written twice** in `socket_dir.rs`; it
  is `AGENT_SOCKET_NAME`, and the unit test checks `agent()` asks too. A
  registration test uses a terminal socket named by `SocketDir::terminal`.

## 2026-12-21 — Fixes from review round 65

Round 65 (thermos, a fresh session) found four issues, all low; each was
checked in the code. It also proposed reading the socket directory into
`SessionEnv`, which "The session's environment is read once, and host
keys travel as a type" decided against; not counted.

- **The hook could end a shell whose program was replaced.** After an
  upgrade replaces a running shell's program, its `/proc/<pid>/exe` link
  reads `<path> (deleted)` (fish's `status fish-path` gives the same),
  and the hook `exec`ed a wrapper that could not start it: the terminal
  closed. Both hooks now start the wrapper only when that path is an
  executable file. Evidence:
  `the_shell_hook_leaves_a_shell_whose_program_is_gone_alone` (bash and
  fish run from a copy the startup file deletes); it fails with either
  old hook (tried).
- **Claiming a socket named "another sshure agent" and said the agent
  stops** for every socket, though a terminal's socket only fails that
  registration. `ListeningSocket::bind` takes the likely holder from its
  caller (for a terminal's socket, an earlier agent with this pid, whose
  name it holds), and `claim_socket_path` says the caller fails.
- **`confirm`'s comment named `caller_pid`,** which it does not take.
- **The integration tests listed the repaint's terminal state by hand.**
  `wrap::REPAINTED_EXTRAS` exports the set the repaint restores, and
  `Screen::state` leaves character sets out of it, as the unit tests do.
