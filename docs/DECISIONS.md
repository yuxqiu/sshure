# Decisions

One entry per subject. Each states the rule as it is now (**What**), why
(**Why**), what shows it (**Evidence**), what was turned down or replaced
and why (**Rejected**; an earlier design is written "Earlier: X; replaced
because Y"), and what is still open or accepted as a limit (**Open**).
"Owner's choice" marks a decision the repository's owner made. Later
review rounds add to these entries rather than writing new ones (see
"Review rounds", the last entry).

## What sshure is, and the threat it covers

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- An SSH agent proxy (`sshure agent`) in front of OpenSSH's `ssh-agent`
  asks before every signature, and before keys are removed or the agent
  locked. Each `sshure wrap` gets a socket of its own from the agent and
  gives it to its program as `SSH_AUTH_SOCK`. A request on that socket
  from a process the wrapper started is asked in that terminal; every
  other request is asked in the desktop `ssh-askpass` window; a request
  that cannot be shown to a person is refused with a logged reason.
- The wrapper owns the pty its program runs in, so while a prompt is up
  it holds the program's output, sends typed keys to the prompt instead
  of the program, and afterwards gives the program's screen back. This is
  how tmux draws popups and how Lig (github.com/KevenGoncalves/lig) draws
  completion popups: Lig runs the shell in its own pty (`shell/post.zsh`
  line 1), keeps a `vt100` model including the alternate screen
  (`src/session.rs`) and repaints from it (`src/popup.rs`).
- The prompt names the key (comment, type, fingerprint), the command
  lines of the processes that asked, and, for a request through a
  forwarded agent, the hosts it came through by their keys. It names no
  host from `known_hosts`, which is often hashed (`HashKnownHosts`);
  `ssh-agent` itself shows none either: its confirmation reads "Allow use
  of key %s? Key fingerprint %s." plus, for destination-constrained keys,
  only "public key authentication request for user "%s" to listed host"
  (OpenSSH 10.6p2, `ssh-agent.c` `confirm_key` and
  `process_sign_request2`).
- Keys are not added with the confirm constraint (`ssh-add -c`); sshure
  confirms instead, so `ssh-agent` never opens its own window.
- Name: `sshure` ("are you sshure?"), owner's choice. Not on crates.io on
  2026-12-20. `sshush` was avoided: it is an unrelated macOS SSH agent
  (github.com/theoephraim/sshush).
- Language: Rust. License: MIT (owner's choice, as in the owner's other
  projects; `LICENSE`, `Cargo.toml`, README).
- The owner's own agent setup and machines stay out of the repository;
  the reasons here stand without them.

**Why**
- Terminals are often reached remotely (over SSH, from another device),
  where a desktop confirmation window opens on a screen nobody sees and
  the command hangs. Agents (Claude Code and the like) run `git` and
  `ssh` in those terminals; each key use should be visible and approved
  there.
- Threat covered: an agent using keys through the normal tools,
  carelessly or after prompt injection. Not covered: a program running as
  the same user that deliberately attacks the proxy or wrapper (reads
  their memory, connects to the backend's socket, starts its own wrapper
  under a pty it drives, draws a lookalike prompt). Only a hardware key
  needing a physical touch stops that, and it cannot be touched from a
  remote terminal.

**Rejected**
- Writing the prompt straight to the caller's terminal: the foreground
  program also reads that terminal, so answers could go to it, and its
  next output overwrites the prompt.
- tmux `display-popup` / zellij floating panes: work only inside those
  multiplexers; the owner wants any terminal.
- Adding a prompt socket to one shell tool: sshure stays independent of
  any one tool.
- FIDO keys (`ed25519-sk`, touch to sign): a key that needs a touch
  cannot be touched from a remote terminal.
- Desktop window only: invisible from remote terminals.
- Earlier crates `vt100`, `ssh-agent-lib` (latest on crates.io on
  2026-12-20: 0.18.1 and 0.6.0); replaced because vt100 cannot restore a
  screen safely ("The screen model and the repaint") and sshure used only
  re-exports of ssh-agent-lib ("How a key is named").

**Open**
- A terminal that a program drives (a tmux pane an agent controls with
  `send-keys` and `capture-pane`, or a wrapper a program starts under a
  pty it owns) shows the prompt where the program reads it and takes the
  program's `y` as typed. This stays a limit (owner's choice): it is a
  deliberate act by a program of the same user, and the wrapper cannot
  tell such a pty from a person's. Whether `tmux send-keys y` arrives as
  a single read is `[unverified]`.

## The agent forwards to a backend `ssh-agent` it starts

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `sshure agent` holds no keys. It starts its backend,
  `<program> -D -a <socket>` (`--backend`, default `ssh-agent`), with the
  socket at `$XDG_RUNTIME_DIR/sshure/backend.sock`, or uses one already
  running (`--backend-socket`); the two are one `agent::Backend` enum.
  sshure sees public keys and the data to sign, never a private key.
- The backend is ready once it prints its `SSH_AUTH_SOCK=` line:
  `ssh-agent -D` binds its socket before printing it (OpenSSH 10.6p2
  `ssh-agent.c`, lines 2493 to 2537), so there is no wait loop. The
  backend is started without `SHELL`: with neither `-s` nor `-c`,
  `ssh-agent` prints `setenv SSH_AUTH_SOCK ...;` when `SHELL` ends in
  `csh` (lines 2404 to 2408), which `ready` does not take.
- Every step after the backend's start is `backend::listening`; any
  error there kills and waits for the backend.
- The backend ends with the agent: it gets SIGTERM on the agent's death
  (`PR_SET_PDEATHSIG`, prctl(2), man-pages 6.20, set before exec on the
  main thread, which lives as long as the process), on which `ssh-agent`
  removes its socket (`cleanup_handler`, line 2603). `backend::spawn` also
  opens a pidfd for the backend before anything waits for it, and
  `Leftovers::clear` (the sockets and the backend, cleared on a stop
  signal, when `run` returns, and when the backend ends) sends SIGTERM
  through it; `ESRCH` is ignored. `Leftovers::clear` sets `stopping`, so
  the thread waiting for the backend leaves the exit to the ending and a
  clean stop exits 0.
- When the backend exits on its own, the agent ends with an error: every
  request would fail.
- The agent prints `SSH_AUTH_SOCK='<path>'; export SSH_AUTH_SOCK;` once
  it listens at `$XDG_RUNTIME_DIR/sshure/agent.sock`, as `ssh-agent -D`
  does (line 2531), and stays in the foreground. The path is quoted by
  `shell_syntax::quoted`, the rule `shell-init` uses, so a path that is not
  UTF-8 is printed too.

**Why**
- Signing and key storage stay in `ssh-agent`, which guards its memory
  (OpenSSH portable 10.2p1: `ssh-agent.c` line 2222 calls
  `platform_disable_tracing`, which on Linux sets `PR_SET_DUMPABLE` to 0,
  `platform-tracing.c` line 61: no core dumps, no attaching by other
  processes of the user) and already supports every key type,
  certificates, PKCS#11, lifetimes, locking and destination constraints.
  sshure contains no cryptography, so a bug in it can skip or wrongly
  refuse a prompt but cannot leak a key.
- The agent starts the backend (owner's request) so one service holds
  both; the pidfd covers a set-group-ID `ssh-agent`, whose exec clears
  the parent-death signal (prctl(2), man-pages 6.20, `PR_SET_PDEATHSIG`).
  Debian's `ssh-agent` was set-group-ID (`_ssh`, "only used by
  ssh-agent": Debian changelog, 1:8.4p1-6); current Debian `debian/rules`
  no longer sets it `[unverified]` for Ubuntu 22.04's 8.9p1. A backend
  left running signs unasked at its socket, and the next agent refuses to
  start beside it. A pidfd never reaches a process given the same pid
  later.

**Evidence**
- `the_agent_starts_its_backend_and_ends_with_it` (keys added and listed
  through sshure; stopping the agent stops the backend, removes both
  sockets and succeeds; killing the backend ends the agent; run with a
  made-up `tcsh` `SHELL`). It passes with the parent-death signal removed
  and fails with both it and the pidfd removed (tried).
- `a_backend_that_does_not_start_is_stopped` (a made-up backend that
  prints `\xff`, ignores SIGTERM and sleeps); fails when a failed read of
  the first line leaves the backend running (tried).
- `a_backend_is_ready_once_it_prints_its_socket` (unit).
- The race in which the backend's waiter exits 1 during a clean stop was
  not seen (0 in 15 runs); `stopping` rests on reading the code.

**Rejected**
- sshure holding the keys itself: one process and no second socket, but
  sshure would need to protect key memory (no dumps, no tracing, wiping)
  and reimplement adding, removing, expiry, locking, certificates and
  constraints, in code where a bug leaks keys. Owner's choice.
- Hiding the backend socket from the user's other programs in a mount
  namespace of an unprivileged user namespace. The owner of a user
  namespace has every capability in it from the parent namespace (Linux
  `security/commoncap.c`, `cap_capable_helper`: "The owner of the user
  namespace in the parent of the user namespace has all caps"), and a
  process that refuses tracing still lets in whoever has
  `CAP_SYS_PTRACE` in its namespace (`kernel/ptrace.c`,
  `task_still_dumpable` falls back to `ptrace_has_cap`). So any program
  of the same user can still reach the socket through `/proc/<pid>/root`.
- Refusing a set-group-ID `--backend`: it would turn away the
  distribution's own `ssh-agent`.
- Earlier: the backend started separately and its socket passed in
  (`--socket`); replaced because the agent now starts it (owner's
  request).

**Open**
- The backend socket exists: a program that finds it and connects
  directly skips the prompt. That is the deliberate attack the threat
  model leaves out; a careless agent uses `SSH_AUTH_SOCK` and meets the
  prompt.
- A signal in the moment between the backend's start and its pidfd being
  kept leaves only the parent-death signal.
- Not done: forking into the background as `ssh-agent` does without
  `-D`; a service manager runs it in the foreground.

## The agent's sockets, start-up and access

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `XDG_RUNTIME_DIR` must be set and an absolute path (an empty or
  relative value is an error, as the XDG Base Directory specification
  says relative paths are to be ignored), and a directory owned by this
  user with mode 0700, as the specification requires of it
  (`SocketDir::from_env`, which the agent, the wrapper, `shell-init` and
  the tests all use). Otherwise another user could listen where
  the agent's socket goes, and the keys a person adds through it would
  reach that user; sshure then acts as with no runtime directory. Test:
  `a_runtime_dir_other_users_can_use_is_not_used`, and the `$open` case
  in `nix/check-session-socket.sh`. The sockets live in its `sshure`
  subdirectory (mode 0700), each socket mode 0600.
  `socket_dir::SocketDir` is the one home of the layout: `agent()`,
  `backend()`, `terminal(agent_pid, n)`, `agent_lock()`, the runtime
  directory check and the directory's creation.
- One agent at a time: an agent locks `agent.lock` (`flock`, through
  `File::try_lock`) before claiming any socket and holds it until it has
  removed its sockets, so two agents starting at once over a stale
  `agent.sock` cannot each remove the other's socket and leave the
  running one unreachable (test `one_agent_at_a_time_holds_the_lock`). The
  lock file is never removed: removing it would let a later agent lock a
  new file while a running one holds the old. Rejected: relying on the
  socket check alone, which checks and then removes, so it races.
- Claiming a socket path (`claim_socket_path` in `agent::listening`): a
  socket that answers means another holder is live, and the caller fails
  naming the likely holder (another sshure agent for `agent.sock`; for a
  terminal's socket, an earlier agent with this pid); one that refuses
  connections, or a symbolic link left there (see "Which callers a
  terminal asks, and a closed terminal's socket"), is removed and
  replaced.
- `ListeningSocket::bind` builds its guard right after binding, so the
  file is removed on any later failure and when the socket is dropped;
  `SocketFiles` holds every file the agent made (sockets and links),
  through its own `insert` and `remove`, and removes them when it ends. The stop-signal thread clears them itself,
  since `process::exit` runs no destructors.
- Clients of another uid are refused, root included (`ssh-agent`'s
  `handle_socket_read` check, without the exception for root). Effective
  uids are compared, as SO_PEERCRED reports them (Linux 6.18
  `net/core/sock.c` `cred_to_ucred`). SO_PEERCRED is read through libc
  (`agent::peer`): the kernel reports pid 0 for a process outside our pid
  namespace (`cred_to_ucred`), and rustix 1.1.6 reads the pid into a
  non-zero type (`src/net/types.rs`, `UCred`); a client whose pid is 0 is
  refused. Admission is a plain function, `admit`, with uids as
  `rustix::process::Uid`.
- `STOP_SIGNALS` (SIGHUP, SIGINT, SIGQUIT, SIGTERM) is the one list both
  subcommands catch; the agent then removes its files and exits 0.
- Every refusal logs one line naming the process, the action and the
  reason.

**Why**
- A killed agent leaves its sockets; refusing to start beside them would
  need a person to remove them, while replacing a live one would take its
  clients away.

**Evidence**
- `a_second_agent_does_not_start_and_a_left_over_socket_is_replaced`;
  `the_runtime_dir_must_be_an_absolute_path`;
  `only_a_visible_client_of_this_user_is_admitted`.
- Checked by hand: a start-up step failing after `bind`, and an exit
  after descriptor exhaustion (soft limit 8, 14 idle clients, from when
  accept failures still ended the agent), leave no socket.

**Rejected**
- Earlier: pid-named wrapper sockets (`wrap-<pid>.sock`) that the agent
  connected to, with their own left-over handling (the wrapper connecting
  before replacing one, the agent removing a refusing one and refusing
  that request once); replaced because each terminal now gets its socket
  from the agent ("One socket per wrapped terminal").

## The agent keeps running when it is short of descriptors or threads

Decided: 2026-12-21; last changed: 2026-12-21.

**What**
- `agent::listening` holds what the agent's own socket and each
  terminal's share: `ListeningSocket`, `SpareDescriptor`, and one loop,
  `serve_clients`, whose `Until` says when it stops: `Never` for the
  agent's socket (only an error ends it), `Hangup(channel)` for a
  terminal's, and `NoneWaiting` for a terminal's socket once its path is
  a link. The loop takes the
  spare and a function that serves one client, which `agent::serving`
  builds, so `listening` uses nothing from the agent module; logging a
  client's error stays in `start_client`.
- The loop polls the socket and accepts once a client waits. Out of file
  descriptors (EMFILE, ENFILE), it closes a spare descriptor held open on
  `/dev/null`, accepts the waiting connection, closes it (the client sees
  a refusal, logged as "refused a client: ... (out of file
  descriptors)"), and opens the spare again; if another thread took the
  freed number first, the spare is opened again after the next client is
  accepted, and a failed reopen is logged. When a thread for a client
  cannot start, that client is refused and logged.
- Every other accept failure, or no spare to give up, ends the agent:
  retrying would spin on the queued connection. That includes ENOBUFS
  and ENOMEM, which closing a descriptor does not cure. std retries
  EINTR on accept (Rust 1.100.0
  `library/std/src/sys/net/connection/socket/unix.rs`).
- The agent raises its soft open-file limit to the hard limit at start,
  before starting the backend, which holds a connection per waiting
  client (`raise_open_file_limit` gives the reason once). The wrapper
  keeps its limit: its program would inherit a raised one.

**Why**
- The agent starts its backend; ending it ends `ssh-agent` and the keys
  added to it, for a shortage that passes (owner's choice).
- The poll matters: accept takes a descriptor number before it waits
  (Linux 6.18 `net/socket.c`, `__sys_accept4_file`), so without it a
  blocked accept out of descriptors fails at once and the spare refuses
  the next client to come, even after the shortage ends.
- No ECONNABORTED arm: Linux 6.18 returns it from accept only when the
  new socket has no peer name (`net/socket.c` `do_accept`), and an
  accepted Unix stream socket keeps its peer (`net/unix/af_unix.c`
  `unix_getname`, `unix_release_sock`).

**Evidence**
- libev 4.33 `ev.pod`, "The special problem of accept()ing when you
  can't", describes the spare descriptor (for one thread).
- `an_agent_out_of_file_descriptors_refuses_clients_and_goes_on` lowers
  the running agent's limit to its lowest free descriptor number
  (`prlimit`), checks that a client is refused and logged, restores the
  limit and checks that the next client is served. It fails without the
  spare, and fails without the poll.

**Rejected**
- Earlier: an accept error ended the agent (and the owner first kept
  that, with a service manager's `Restart=on-failure` to restart it);
  replaced because ending also ends the backend and its keys, and running
  out of descriptors or threads does clear with time.
- Waiting and retrying accept: it spins while the connection stays
  queued.
- A cap on live clients from the descriptor limit: it needs each
  client's exact descriptor count, which differs by request (askpass, a
  terminal's stream).
- A pure function for the accept failure: with ECONNABORTED gone it is
  one match on EMFILE or ENFILE, and the integration test covers it.

**Open**
- A terminal's socket that hits a shortage with no spare to give up
  stops listening, and its terminal loses prompts until the wrapper is
  started again; the agent logs it.
- The spare's race with other threads; a client cap is kept for the
  owner if it shows up.

## How the agent passes messages

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- A raw-frame proxy: every message is read as `u32 length + body` and
  forwarded byte for byte. Each client connection gets its own thread and
  its own connection to the backend. Messages over 256 KiB close the
  connection: OpenSSH 10.6p2's own limits (`AGENT_MAX_LEN` in
  `ssh-agent.c`, `MAX_AGENT_REPLY_LEN` in `authfd.c`).
- Looked at: sign requests (13); the adds (17, 20, 25, 26), to drop the
  confirm constraint; the removals and lock (9, 18, 19, 21, 22); a
  forwarding `session-bind@openssh.com` extension (27), to name the host;
  a terminal's registration as a connection's first message on the
  agent's own socket. Every other message, extensions included, passes
  through unasked.
- `message::handling` splits a message's type off once and says what to
  do with it. An empty message is answered with a failure: OpenSSH 10.6p2
  `ssh-agent.c` `process_message` (line 1852) waits for 5 bytes before it
  answers, so a forwarded empty one held its connection and thread for
  good.
- A connection whose first message is the registration becomes a
  terminal's channel before any backend connection, so terminals register
  while the backend is down; later in a connection the same message is an
  ordinary extension and goes to the backend.
- The wire format (framing, `ssh_string`, every message number and key
  constraint, `identities`) lives in `agent_protocol`, shared by the
  agent, the wrapper's registration and the tests.

**Why**
- Unknown and future messages pass through unchanged. Per-connection
  state in `ssh-agent` (`session-bind@openssh.com`, destination
  constraints) stays tied to its client. A waiting prompt holds up only
  its own connection.
- Unknown messages pass (owner's choice): in OpenSSH 10.6p2 none of them
  uses a key: `process_message` (`ssh-agent.c`) handles requests for the
  key list, the adds, unlock and `SSH_AGENTC_EXTENSION`, whose only names
  are `session-bind@openssh.com` and `query` (`process_extension`). A new
  message that uses a key is a reason to update sshure.

**Evidence**
- `tests/agent.rs`: y signs and n refuses inside a wrapper; a caller that
  goes away; askpass yes and no; no askpass; a wrapper that never
  answers while other clients are still served;
  `a_terminal_registers_while_the_backend_is_down`. Mutations seen to
  fail: showing the wrapped shell, ignoring the hangup, ignoring the
  askpass status, serving one connection at a time.
- `claude_code_signs_through_the_prompt` (ignored, run by hand) passed
  with Claude Code 2.1.347 signing through its Bash tool.

**Rejected**
- Decoding and re-encoding every message with ssh-agent-lib: messages it
  does not know would fail. Its `KeyConstraint` reads every extension body
  as one string, which is wrong for `associated-certs-v00@openssh.com`
  (u8, then a string).
- tokio: one thread per connection is enough.
- Forwarding only the known types (11, 17, 20, 23, 25, 26, and 27 for
  the two extension names) and refusing the rest: sshure would refuse
  whatever a newer OpenSSH adds until sshure knows it.

**Open**
- Security-key (`sk-*`) keys have no integration test (no hardware key in
  the tests).
- The caller's pid is read at connect time; if it is reused before the
  sign request, the prompt would describe the wrong process; whether that
  can happen in practice is `[unverified]`.

## The confirm constraint is dropped from added keys

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- Every add (17, 20, 25, 26) is read to its constraints, and the confirm
  constraint is dropped, so `ssh-agent` does not open its own window as
  well. OpenSSH 10.6p2 `ssh-agent.c` `process_message` sends plain adds
  (17) to `process_add_identity` and plain smartcard adds (20) to
  `process_add_smartcard_key`, which read constraints after the key just
  as for 25 and 26.
- The key is skipped field by field as OpenSSH reads it, not decoded: the
  table `agent::key_type` (`KEY_TYPES`, private) lists, for each type
  OpenSSH 10.6p2 can add, its name, short name, certificate name, public
  field count and private-key fields (`sshkey_private_deserialize` and
  each type's `deserialize_private` and `deserialize_public`). A smartcard
  add is skipped as its two strings, as `process_add_smartcard_key` reads
  them. An ML-DSA certificate's private fields are the certificate, then
  the secret key (`ssh-mldsa-eddsa.c`,
  `ssh_mldsa44_ed25519_deserialize_private`).
- The constraints are walked as in `parse_key_constraints` and
  `parse_key_constraint_extension`, and every one except confirm is kept
  byte for byte. `without_confirm` returns the kept contents, or `None`
  with no confirm constraint.
- An add that holds a constraint or extension unknown to that version, or
  a key of a type not in the table, is refused with a logged reason
  (`AddKeyError`, turned into text once): "cannot read an added key's
  constraints, which are checked for confirm: unknown key type …".
  `ssh-agent` would reject an unknown constraint too.

**Why**
- ssh-key 0.6.7 decodes an ECDSA scalar only at its full size
  (`src/private/ecdsa.rs`), but OpenSSH writes an mpint in as few bytes
  as it needs (`sshbuf_put_bignum2_bytes`), so `ssh-add -c`, `-t` or `-h`
  failed for keys whose scalar starts with a zero byte: about half of
  P-521 keys. Skipping fields also covers `ssh-mldsa44-ed25519`, which
  ssh-key does not know.

**Evidence**
- `confirm_is_removed_from_keys_whose_fields_have_any_length`;
  `confirm_is_removed_from_plain_adds_too`;
  `certificates_of_every_key_type_are_added_with_confirm_through_sshure`
  (an RSA, three ECDSA, an Ed25519 and an ML-DSA certificate added with
  `-c`, then found in the backend); `every_name_finds_one_key_type`.
- Checked by hand: eight new P-521 keys added with `-c -t 60` through
  sshure in front of OpenSSH 10.6p2's `ssh-agent`; all were added.

**Rejected**
- Earlier: ssh-agent-lib decoding the key to find its end; replaced
  because of the ECDSA scalar size above.
- Earlier: a `bool` for whether `key_type::find` found a certificate
  (an enum was first rejected, as its two callers agreed on the bool's
  meaning); replaced by `KeyForm { Plain, Certificate }` when the owner
  asked for one enum per choice ("Code structure").

## How a key is named

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `KeyName { algorithm, fingerprint }`, as `ssh-keygen -l` shows them, is
  held by `KeyIdentity { comment, name }` and by `HostKey::Known`.
  `KeyName::shown` sanitizes both fields. On the wire a key is
  `{"comment": …, "name": {"algorithm": …, "fingerprint": …}}`.
- `agent::key::name(blob)` reads a key's name: the fingerprint is the
  unpadded SHA-256 of the plain key, as OpenSSH hashes it
  (`sshkey_fingerprint_raw` with `force_plain`). A certificate is hashed
  from its plain key, without ssh-key: the plain type name and the public
  fields that follow the certificate's nonce (`sshkey_from_blob_internal`,
  `to_blob_buf` with `force_plain`), using the table's public field
  counts; ML-DSA certificates included (short name `MLDSA44-ED25519`,
  certificate type `ssh-mldsa44-ed25519-cert`, from `ssh-mldsa-eddsa.c`).
- Signature-only names are aliases of their key type (`ALIASES`):
  `rsa-sha2-256`, `rsa-sha2-512` and their certificate names map to RSA,
  and `webauthn-sk-ecdsa-sha2-nistp256@openssh.com` and its certificate
  name to `sk-ecdsa-sha2-nistp256@openssh.com`. Every known key is hashed
  as OpenSSH writes it back, under its type's own name (`to_blob_buf`,
  OpenSSH 10.6p2 `sshkey.c`; `sshkey_impl_from_type_nid` takes the first
  impl of the type in `keyimpls`, the plain one; webauthn is `.sigonly =
  1` in `ssh-ecdsa-sk.c`). The shown name comes from the same lookup
  (`shown_name`).
- The comment comes from the backend's identity list, read whole by
  `agent_protocol::identities` into `Identity { key_blob, comment }`; a
  list with fewer keys than its count is an error. The agent names the
  key from its blob before asking for the comment, so a key the backend
  does not list (agent locked, key not added) is refused without a
  prompt but still named by type and fingerprint; a key that cannot be
  described is refused by its question ("Allow use of SSH key?: the key
  is not valid: …"). `described` gives what the log names the
  request by, with the action to ask about or why it is refused unasked;
  `confirm` adds that name to every refusal.

**Why**
- Decoding a whole certificate with ssh-key 0.6.7 fails on a validity end
  above `i64::MAX` (`src/certificate/unix_time.rs` lines 31-36), and
  `ssh-keygen` signs "forever" (2^64 - 1) by default, so most
  certificates were refused. ssh-key also cannot read ML-DSA keys.
- `ssh-encoding` is used directly and `ssh-agent-lib` dropped (owner's
  choice): sshure used only its re-exports and `PublicCredential`; 132
  crates became 127. `ssh-key` stays a dev-dependency for building test
  keys.
- `KeyName` (owner's choice) gives keys and host keys one type and one
  sanitizing function. Agent and wrapper are one binary, and a terminal's
  registration ends with the agent that holds it, so no wrapper meets an
  agent with another wire shape.

**Evidence**
- `certificates_of_every_type_get_ssh_keygens_fingerprint` checks every
  type `ssh-keygen` makes without a security key against `ssh-keygen -l`
  (a wrong field count fails it);
  `an_rsa_key_under_a_signature_name_gets_its_rsa_fingerprint`;
  `a_webauthn_key_gets_its_security_key_fingerprint`;
  `a_key_the_backend_does_not_hold_is_refused_and_named_in_the_log`;
  `a_listed_key_is_asked_about_with_its_comment`,
  `a_key_the_backend_does_not_list_is_refused_unasked_by_name`,
  `a_key_that_cannot_be_described_is_refused_by_its_question` (unit).
- Checked by hand: an ML-DSA key added with `-c` through sshure signed
  through the askpass path, and the signature verified.

**Rejected**
- serde's `flatten` to keep the older flat key shape: serde does not
  support it with `deny_unknown_fields` (serde.rs, field attributes,
  `flatten`).
- Reusing `KeyIdentity` for host keys: it has a comment a host key does
  not have.

## Removing keys and locking the agent are asked about

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `SSH2_AGENTC_REMOVE_IDENTITY` (18), `SSH2_AGENTC_REMOVE_ALL_IDENTITIES`
  (19), `SSH_AGENTC_REMOVE_SMARTCARD_KEY` (21) and `SSH_AGENTC_LOCK` (22)
  (OpenSSH 10.6p2 `authfd.h` lines 89-98) are asked about like a
  signature, each with its own question ("Remove every SSH key from the
  agent?", "Lock the SSH agent?", ...). The request names the action:
  `sign` or `remove` (each with the key), `remove_all`,
  `remove_smartcard` (with the provider) or `lock`. Unlocking
  (`SSH_AGENTC_UNLOCK`, 23, OpenSSH 10.6p2 `authfd.h`) and listing are
  forwarded.
- The protocol 1 `SSH_AGENTC_REMOVE_ALL_RSA_IDENTITIES` (9) is refused
  without asking or reaching the backend, with a logged reason. No answer
  is remembered between messages.

**Why**
- A program could otherwise empty the backend agent (`ssh-add -D`) or
  lock it with a password the person does not know, leaving them to
  re-add keys or restart the agent. No key is used, but the harm is real.
- Message 9 (owner's choice, "reasonable, since it is legacy"):
  `ssh-add -D` sends 19, then 9, ignoring 9's reply (OpenSSH 10.6p2
  `ssh-add.c` `delete_all`: "ignore error-code for ssh1"), and its exit
  status comes from 19 alone; `ssh-agent` removes every key on either
  (`ssh-agent.c` `process_message`, both to
  `process_remove_all_identities`). Refusing 9 keeps one prompt per
  `ssh-add -D` with no memory and no window. Only an SSH-1 era client
  would send 9 alone, and it now fails.

**Evidence**
- `removing_every_key_is_asked_once_and_refusing_keeps_them` (one prompt
  each time, in a wrapper, both answers; the log shows 9 refused);
  `every_remove_all_is_asked_and_the_protocol_1_one_is_refused`; the unit
  test in `message.rs`. Asking about 9 again fails both integration
  tests.

**Rejected**
- Forwarding them and recording a limit.
- Earlier: 9 asked about too, with the first remove-all answer on a
  connection reused for the next. It was narrowed several times: from
  the whole connection to the next message, then to the pair `ssh-add -D`
  sends, then to an allow reused only while the backend listed no keys,
  counted over a fresh backend connection (one that sent
  `session-bind@openssh.com` is not shown keys restricted to other hosts:
  `ssh-agent.c` `process_request_identities` skips a key
  `identity_permitted` refuses, while `process_remove_all_identities`
  removes them too), then into a plain function
  `earlier_remove_all_verdict`. Replaced because each version kept a
  window of one round trip in which a key added over another connection
  was removed unasked, and the memory needed a backend check.
- A type owning the remembered verdict: it kept the mechanism and its
  window.

## One socket per wrapped terminal

Decided: 2026-12-21; last changed: 2026-12-22.

**What**
1. `sshure wrap` connects to the agent's own socket (not an inherited
   `SSH_AUTH_SOCK`) and sends the agent extension message
   `terminal@sshure.invalid` (`terminal_protocol::TERMINAL_EXTENSION`,
   built by `terminal_registration`; an implementation's own extensions
   carry its domain, draft-ietf-sshm-ssh-agent-16 3.8, and sshure has
   none, so it uses the reserved `.invalid`, RFC 2606).
2. Only the agent's own socket takes a registration
   (`ClientSocket::takes_registrations`); on a terminal's socket the
   message goes to the backend like any extension, which refuses it.
3. The agent opens `terminal-<agent pid>-<n>.sock` next to its own socket
   and replies `SSH_AGENT_EXTENSION_RESPONSE` with its path; the wrapper
   sets it as its program's `SSH_AUTH_SOCK`. The wrapper waits
   `REGISTRATION_TIMEOUT` (2 s; the agent answers right after binding a
   socket) for the reply, then warns and goes on as a terminal without
   prompts. Connecting is not bounded: a listening socket's backlog takes
   the connection without the agent.
4. The connection stays open as the wrapper's channel. For each request
   from a client of the terminal's socket that the terminal is to ask,
   the agent sends the wrapper one end of a new socket pair over it
   (SCM_RIGHTS, unix(7); received by
   `terminal_protocol::receive_request_stream`); the request and its
   answer go over the pair, and the agent closing its end withdraws the
   request. A descriptor the kernel drops because it would take the
   wrapper past `RLIMIT_NOFILE` (unix(7), man-pages 6.20) is a lost
   request (`FromAgent::Lost`): the wrapper skips it, and the agent,
   whose write fails, refuses it with a logged reason. Whether the
   kernel also sets `MSG_CTRUNC` then is `[unverified]`.
5. The wrapper ending closes the channel; the agent then replaces the
   terminal's socket with a link to its own ("Which callers a terminal
   asks, and a closed terminal's socket").
6. The agent ending (a restart, an upgrade) removes the terminal's
   socket and closes the channel. The wrapper then waits for the next
   agent and registers with it for the same path
   (`Registration::SameSocket`, the path after the extension name),
   which its program still has as `SSH_AUTH_SOCK`; the terminal asks
   again. The agent takes such a path only when it is a terminal's
   socket in its own directory (`is_terminal_socket`) that nothing live
   listens on (`claim_socket_path`), and logs a refusal. The wrapper
   waits on inotify(7) changes in the socket directory (create, mode,
   rename), trying at once and after each change: the agent sets its
   socket's mode after `UnixListener::bind` has listened (Rust 1.100.0
   std `os/unix/net/listener.rs`: `bind`, then `listen`), so a change
   comes when connecting can succeed. It registers again with no reply
   timeout, since no person waits for it: an agent starting its backend
   answers late. The keys are the new backend's: a restarted backend
   holds none. It is a best effort and gives up without a word when the
   directory cannot be watched or is removed: the terminal then stays as
   the agent's end left it. Rejected: saying so on the terminal (the
   line lands over the program's screen), in the system log (no one
   looks there), or ending the wrapper (it closes the terminal).
- `ClientSocket` (`Agent` or `Terminal(Arc<Terminal>)`) says, per
  client, which terminal may ask (`asking_terminal`) and whether it may
  register; the askpass is the agent's (`Agent.askpass`), for every
  request no terminal asks (`askpass::NoTerminal`).
- `SocketDir::is_terminal_socket` is the one rule for "a wrapped
  terminal's socket": a terminal's socket name directly in the
  directory (not `agent.sock` or `backend.sock`, not a path through
  `..`).
- A failed registration names the socket and says "the process listening
  there does not know the extension, so it is not an sshure agent".

**Why**
- Pairing by socket replaces guessing from the process tree: no
  pid-named wrapper sockets, no socket left by a process whose pid was
  reused, no wrapper of another pid namespace sharing the directory.
- Registering through the agent's own socket: in a tmux server started
  from one terminal, an inherited `SSH_AUTH_SOCK` is the first terminal's
  socket, gone once it closes.
- A lost request must not end the wrapper (it was treated as a broken
  channel and closed the shell).

**Evidence**
- `tests/wrap.rs` runs the wrapper against a stand-in agent that
  registers it and sends requests over the channel
  (`common::StandInAgent`);
  `the_program_gets_the_terminals_socket_and_not_the_inherited_one`.
  `tests/agent.rs` signs through real wrappers and through a made-up one
  registered with `register_terminal`;
  `a_terminal_registers_only_through_the_agents_own_socket` (fails with
  `takes_registrations` always true).
  `a_terminal_keeps_its_socket_when_the_agent_starts_again` (a real
  agent stopped with SIGTERM and started again; the same program signs
  through the prompt after; fails without `register_again`);
  `a_terminal_gets_back_only_a_free_terminal_socket_of_the_agents_directory`
  (fails without the directory check); `terminal_protocol`'s
  `a_registration_is_read_back_and_nothing_else_is_one`. The lost request is tested with a
  byte sent without its descriptor; the registration timeout with a
  socket that never answers.

**Rejected**
- The wrapper creating its own socket and passing each client's
  connection on to the agent: the agent would then need another way to
  tell which wrapper a connection came from.
- A separate control socket for registration: the extension message keeps
  one socket, and a plain `ssh-agent` answers it with
  `SSH_AGENT_FAILURE`, which the wrapper reports.
- Deciding who may register from how a client is asked (`Asker`), or only
  renaming it: the rule belongs to the socket a client came to.
- Earlier: the agent found the nearest ancestor with a wrapper socket
  (`wrap-<pid>.sock`) and connected to it, checking the peer's pid and
  uid; replaced because of the guessing above (owner's request).

## Which callers a terminal asks, and a closed terminal's socket

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- A request on the agent's own socket is asked in the askpass window.
- A request on a terminal's socket is asked in that terminal only when
  the caller descends from its wrapper: `Ancestry::started_by(wrapper)`
  is `StartedBy::Wrapper`, the wrapper's pid in the caller's ancestry,
  the caller included (a wrapper acting as its own client). A walk that
  left parents out without finding it (`StartedBy::CannotTell`) counts
  as not started by it (`asking_terminal`). Otherwise it is asked in
  the askpass window, or refused where none can be shown. The rule only
  ever moves a request to the askpass window, never to another terminal.
  It is one pure method, `ClientSocket::asking_terminal(ancestry)`, which
  gives the terminal or the `NoTerminal` reason (test:
  `a_terminal_asks_only_the_clients_its_wrapper_started`); `SSH_ASKPASS`
  stays with the agent and is lent to `confirm`. Rejected: carrying it in
  `Caller` or lending `&Agent` to `confirm`; it describes the agent, not
  the caller, and `confirm` needs nothing else of the agent.
- A request is asked in a terminal only while its wrapper takes requests:
  `Terminal::open_request` hands the wrapper a stream, never waiting
  (`MSG_DONTWAIT`: a stopped wrapper's full channel fails the send rather
  than holding up its terminal's requests; test
  `a_channel_nobody_reads_fails_a_send_instead_of_waiting`); when it cannot
  (the channel is closed or full: the wrapper is ending, gone or stopped), the request is
  asked through the askpass, and `RequestStream::ask` sends it on the
  stream the wrapper took. Sending it is bound by the time the wrapper
  gives itself to read it (`REQUEST_TRANSFER_TIMEOUT`, 2 s, a value chosen rather than measured: far above a local socket's transfer, short against a person waiting), so a wrapper
  stopped after taking the stream, with a request larger than the socket
  buffer, refuses that request rather than holding the agent's thread
  and its backend connection (test
  `a_request_the_wrapper_does_not_read_stops_being_sent`). Rejected:
  shortening long "Asked by" lines before sending, which would bound the
  size but not the wait.
- When a wrapper's channel closes, its socket path is replaced by a
  symbolic link to the agent's own socket: made under `<name>.link`
  (`socket_dir::link_in_making`), then renamed over the socket, so the
  path never goes missing. One an agent killed between the two steps
  left is removed by the next agent's cleanup, under the agent's lock. If the link
  cannot be made, the error is logged and the socket removed. The links
  are the agent's files (`SocketFiles`), removed when it ends; a killed
  agent leaves them as it leaves sockets. A link points at `agent.sock`,
  so it works across agent restarts. `claim_socket_path` removes a link
  at a path it is about to listen on: a new agent with a killed one's pid
  would otherwise reach itself through the old link and refuse to
  register the terminal.
- The ancestry is the peer pid (`SO_PEERCRED`) and its parents
  (`/proc/<pid>/stat`, with fields counted after the last `)`,
  proc_pid_stat(5)), read once, and also gives "Asked by"
  (`caller::shown_chain`: from the caller up to the wrapper's direct
  child, outermost first, that child left out unless it is the caller;
  with no wrapper, the caller alone). The walk stops at the first
  ancestor it cannot read or that is gone (`ancestry_from`, tested
  against a made-up process table); an unreadable caller is an error.
  With `/proc` mounted `hidepid=1` or `2`, other users' processes are
  unreadable or hidden (proc(5), man-pages 6.20). An ancestor gone before
  its command line is read is shown "(no command line)"
  (`caller::command_line`). Gone means `ENOENT`, or `ESRCH` for one
  reaped after its file was opened (Linux 6.18 `fs/proc/base.c`
  `proc_single_show`, `proc_pid_cmdline_read`; `proc::is_gone`). The
  stat file is read as bytes and parsed after the last `)`: the process
  name in it is written unescaped (`fs/proc/array.c` `do_task_stat`), so
  it need not be UTF-8 (test
  `a_process_whose_name_is_not_utf8_has_an_ancestry`).
- The askpass is the agent's (`Agent.askpass`), reached from every
  socket. Why no terminal asks is `askpass::NoTerminal` (the agent's own
  socket; a caller the wrapper did not start; a wrapper that could not
  take the request), which begins the reason a request is refused when
  `SSH_ASKPASS` is not set. A wrapper that could not take a request is
  also logged with its error as the request goes to the askpass.

**Why**
- Owner's choice after the costs were laid out. A program started from a
  wrapped shell that left its process tree on purpose (`code .`, fresh or
  handed to a running VS Code; a daemon; tmux's server; ssh's
  ControlPersist master, shared by every terminal) was asked in a
  terminal that may be hidden or no longer the one in use. Claude Code's
  Bash commands run in sessions of their own (setsid; measured, Claude
  Code 2.1.347) but stay its descendants, so they keep the terminal.
- A closed terminal's link (owner: "sounds good"): a program that
  outlived its terminal (an editor started from it) is asked in the
  askpass window rather than failing to reach an agent. A Unix socket is
  reached through a symbolic link: `connect` on the link reached the
  listening socket (measured, Linux 6.18).
- One rule for a terminal that cannot take a request (owner: make it
  consistent): once a wrapper's process is gone it is in no caller's
  ancestry, so the caller rule already sends those requests to the
  askpass. The request (with its "Asked by" chain, read from `/proc`) is
  built before the wrapper is given its stream, since the wrapper waits
  only `REQUEST_TRANSFER_TIMEOUT` for a request once it has one; when the
  stream cannot be opened, it is built again for the askpass. `open_request` covers a wrapper that ends as a request comes
  (its channel closes between the request and the stream). During the
  wrapper's ending wait its channel is still open, so a request then is
  refused with its ending reason ("How the wrapper ends").
- A client that connects to a terminal's socket as its channel closes,
  both seen in one wake-up, is still taken: once the path is a link,
  `serve_clients(.., Until::NoneWaiting)` serves the clients already queued before the socket
  is closed, which would reset them, so they reach the askpass by the
  same rule. A link left under the temporary name by an agent killed
  while making it is removed before the next is made. Test:
  `a_client_connecting_as_its_terminal_closes_leads_to_the_askpass`
  (the agent is stopped with SIGSTOP while both happen).
- Sources: VS Code `src/vs/code/node/cli.ts` line 490 (`detached:
  true`); libuv `src/unix/process.c` line 371 (`setsid`); tmux 3.8
  `proc.c` line 388 (`daemon(1, 0)`; the server forks in `server.c` line
  190, `proc_fork_and_daemon`); OpenSSH `ssh.c` line 1932 (`daemon(1,
  1)`; 10.6p2 `control_persist_detach` forks and calls `daemon`).

**Evidence**
- `a_wrapper_started_only_the_callers_it_is_an_ancestor_of` (unit);
  `a_link_left_at_a_socket_path_is_removed_even_where_it_leads_to_a_live_socket`;
  `a_terminal_asks_only_the_callers_its_wrapper_started` (a `setsid`
  child, as Claude Code's commands, stays in the terminal; a signer whose
  parent exited goes to the askpass);
  `a_closed_terminals_socket_leads_to_the_askpass` (a client connected
  before the close signs through the askpass). Each fails with its rule
  removed. `without_a_wrapper_or_ssh_askpass_signing_is_refused` checks
  the reason names the agent's own socket.

**Rejected**
- The caller's controlling tty (`tty_nr` of the caller equal to that of
  the wrapper's direct child): it sent Claude Code's signing requests to
  the askpass (`claude_code_signs_through_the_prompt` failed with it).
- Falling back to the terminal when no askpass can be shown: a second
  path, against "Fail loudly" in AGENTS.md.
- Keeping pairing by socket alone: a hidden or stale terminal was asked.
- Keeping the closed terminal's socket open: a descriptor per terminal
  ever opened, with no moment to close it. Leaving it as is: the
  program's `ssh` cannot reach an agent.
- Refusing a client connected before its terminal closed ("the wrapper of
  this terminal is gone"): two rules for one case.
- Earlier, the nearest ancestor with a wrapper socket asked (then the
  outermost was weighed, to stop a program answering its own nested
  wrapper); replaced by sockets per terminal, then narrowed by this
  caller rule. Finding wrappers by their executable (`/proc/<pid>/exe`
  and `argv[1] == "wrap"`) was rejected then: agent and wrapper may come
  from different builds.

**Open**
- Accepted cost: Toolbox and Distrobox (and a Docker or Podman container
  given the socket by hand) start processes under the container runtime
  (`conmon`, `containerd-shim`), not the shell `[unverified]`; their
  requests go to the askpass window, or are refused without a desktop.
  An ancestor `/proc` cannot read (hidepid, another user's `sudo`) ends
  the walk, and the request goes to the askpass window; a parent that
  exits as the request comes does the same.
- The ancestry walk has no step limit; a loop would need pids reused in a
  cycle within microseconds.
- A terminal window started from a wrapped terminal (`xterm &` in
  terminal A) keeps A's socket (the one socket rule), and its callers
  have A's wrapper among their ancestors, so A asks about them, though A
  may be out of sight: the request waits for a person there, never
  passes. Its shell is not wrapped either, since A's wrapper started it
  ("Shell startup", one wrapper in each line of processes). One started
  outside A's process tree (`setsid -f xterm`, a desktop launcher) asks
  about its own programs. Narrowing this needs a test of which terminal
  a caller sits in, which is the controlling-tty rule rejected above.

## The askpass window

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `$SSH_ASKPASS` is run as OpenSSH 10.6p2 `readpass.c` runs it: the
  message is the only argument, with `SSH_ASKPASS_PROMPT=confirm` set; a
  run that does not exit normally with status 0 is no (line 99);
  otherwise the first line of its output must be empty or `yes`, in any
  case (`ask_permission`, line 214).
- Unlike OpenSSH, an unset `SSH_ASKPASS` refuses (no built-in default
  path), and there is no `DISPLAY` gate: an askpass that cannot open a
  window fails, which refuses.
- The message is the question, the subject line ("Key demo@laptop
  ED25519 SHA256:…") and "Asked by" with the callers
  (`ShownRequest::callers`, the lines the prompt shows, with "(no command
  line)" and "(no process named)" for `ShownCaller::Missing`), all shown
  text ("Text from requests"). Its first line is the question alone.
- The message is cut in its middle to 32 × 4 KiB (the smallest page) less
  the null: the kernel caps one argument at `MAX_ARG_STRLEN`, 32 pages
  (Linux 7.3 headers, nixpkgs `linuxHeaders`,
  `include/uapi/linux/binfmts.h` line 15).
- `askpass::ask` waits with `poll::await_answer` on the window's output,
  a pidfd for the askpass (`pidfd_open`, readable when the process exits
  and valid for its zombie: pidfd_open(2), man-pages 6.20) and the
  caller's hangup; a caller that hangs up first gets `Awaited::CallerGone`
  and the askpass is killed and reaped. It returns
  `Result<Awaited<Verdict>, String>`, an error being the refusal's
  reason.

**Why**
- A window left on the desktop after its caller was killed could still,
  clicked later, remove every key for no one; an askpass that closed its
  output and kept its window up could still answer.
- A caller with a huge command line was refused with E2BIG.
- Qt askpass windows: `ksshaskpass` shows a confirmation with
  `KMessageBox::questionTwoActions` (plasma/ksshaskpass `src/main.cpp`),
  which puts the text in a `QLabel` without `Qt::PlainText`
  (frameworks/kwidgetsaddons `src/kmessagebox.cpp`); a `QLabel` guesses
  the format with `Qt::mightBeRichText`, which looks for a tag only before
  the first line break (qtbase `src/gui/text/qtextdocument.cpp`). The
  first line is the question alone, with no `<` or `&`, so the whole
  message is plain text.

**Evidence**
- `a_caller_that_hung_up_gets_no_answer` (unit);
  `a_caller_that_goes_away_takes_the_askpass_window_down` (an askpass that
  never answers and one that closes its output, each for a remove-all
  whose caller hangs up; the backend keeps its key);
  `a_caller_with_a_huge_command_line_still_reaches_the_askpass`;
  `the_message_starts_with_a_line_a_qt_askpass_takes_as_plain_text`; the
  askpass unit test of missing callers.

**Rejected**
- Escaping markup: askpass programs that show text as it is
  (`x11-ssh-askpass`, `gnome-ssh-askpass`) would show `&lt;`.
- OpenSSH's `confirm_key` wording ("Allow use of key %s?"): one question
  per action for every surface ("One action type and its wording").

**Open**
- Killing reaches the askpass process only: a program it started and did
  not wait for may keep a window open, whose answer no one reads.
- Needs Linux 5.3 or later (pidfd_open(2)).
- The service's environment and `DISPLAY`: see "The Home Manager module".

## The request and its answer between agent and wrapper

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- The agent sends a `ConfirmRequest` as JSON over the request stream and
  shuts down its writing half; the wrapper answers one line, `allow` or
  `refuse <reason>`, and shuts the stream down. `terminal_protocol` holds
  all four halves (`send_request`, `read_request`, `answer`,
  `read_answer`); the agent and `wrap/channel.rs` use them, and every
  verdict the wrapper writes goes through `terminal_protocol::answer`.
- `ConfirmRequest { action, requested_by: [argv, …], forwarded_from }`:
  the action with its key, the process chain outermost first with the
  process that connected last, and the hosts of a forwarded request.
  Unknown fields are rejected; a request that does not parse is refused
  with the parser's error as the reason. The wrapper must receive the
  whole request within `REQUEST_TRANSFER_TIMEOUT` (2 s), or refuses it.
- The agent then waits with `poll::await_answer` for the answer or the
  caller's hangup, the hangup winning when both are ready. It polls the
  caller for no events, so only its hangup ends the wait (Linux 6.18
  `net/unix/af_unix.c`: `unix_release_sock` sets the peer's shutdown to
  `SHUTDOWN_MASK`, and `unix_poll` reports HUP for it;
  `poll::hangup_watch`). A caller that hangs up withdraws the request:
  the agent closes its end, and the wrapper takes the prompt down (or
  drops the request from the queue) without an answer.
- There is no time limit on the person: a prompt waits as long as they
  like.
- Any reply other than one verdict line refuses. The refusal's reason
  goes back to the agent, which logs it: refused at the prompt, the
  wrapped program exited, the terminal went away, the wrapper was stopped
  (with the signal), the wrapper failed (with the error), starting a
  thread for the request failed.
- `poll::poll_retrying` is the one EINTR retry around poll(2) and takes
  `poll::Wait { Forever, Now }`: retrying after EINTR restarts the full
  wait, which is right only for those two.

**Why**
- The wrapper's stderr is the terminal it draws on, so it cannot log
  there.
- The wrapper lays the prompt out per field (labels, colours, wrapping
  each command line on its own, folding a long chain), which needs the
  fields.
- The agent gives up on a request when the program that asked dies; its
  prompt should not stay up answering nobody. A client that never
  finishes its request would otherwise hold a thread forever. The wrapper
  shuts the stream down after answering because the hangup watcher's
  clone would otherwise keep it open, and a reader waiting for the end
  would wait forever.

**Evidence**
- `tests/wrap.rs` sends broken and unfinished bodies and compares the
  reply bytes (the integration tests keep raw writes and reads, so the
  wire format is what they test); `a_sent_request_is_read_as_shown_text_once`.

**Rejected**
- Line-based `name: value` text: it needs its own escaping for argv
  elements that contain newlines; JSON with `serde_json` already has it.
- Earlier: free UTF-8 text over a connection to a pid-named wrapper
  socket; replaced by the structured request, then by the socket pair
  over the terminal's channel.
- One shape for refusals across the agent: a refusal, a lookup error and
  a `Verdict` come from different layers, each turned into the next in
  one place.

## A request through a forwarded agent names the host it came from

Decided: 2026-12-21; last changed: 2026-12-21.

**What**
- The agent reads each `session-bind@openssh.com` message a connection
  sends (`message::forwarding_bind`), and when one binds it for
  forwarding and the backend accepts it
  (`message::bound_for_forwarding(request, reply)`: a forwarding
  `session-bind` answered with `SSH_AGENT_SUCCESS`), keeps the host key.
  A request on that connection carries the keys
  (`ConfirmRequest::forwarded_from`, each a `HostKey { Known(KeyName),
  Unreadable(reason) }`, sanitized in `ConfirmRequest::shown`), and
  "Asked by" ends with them (`ShownRequest::callers`): "forwarded through
  the host with key …" for each host on the way, and "a program on the
  host with key …" for the last; a key sshure cannot read reads "a host
  whose key sshure cannot read (…)". The prompt emphasises them; the
  askpass message joins them with the rest.
- Only binds the backend accepted count (it checks the host key's
  signature over the session id, `ssh-agent.c`
  `process_ext_session_bind`), and only for forwarding: a bind for
  logging in (`sshconnect2.c:1658`, flag 0), as `ssh` on the remote host
  sends for the host it logs in to, adds no line, so the program on the
  last host forwarded to is named.

**Why**
- `ssh -A` binds each agent connection it forwards, with its forwarding
  flag set and the key of the host it forwards to (OpenSSH 10.6p2
  `clientloop.c:1861`, `client_request_agent`; the client side in
  `authfd.c`, `ssh_agent_bind_hostkey`; the message in `PROTOCOL.agent`,
  section 1). Without reading it, a signature asked for on the remote
  host showed only the local "ssh -A devbox", as the login itself does
  (owner's choice, "sounds good").
- Host keys travel as a type, not finished text (owner's choice), so an
  unreadable key is not a string in the same field as a fingerprint, and
  the wording lives with the other wording.

**Evidence**
- `a_request_through_a_forwarded_agent_names_the_host_it_came_from` binds
  a connection with a made-up host key whose signature the real
  `ssh-agent` accepts, and reads the askpass message; it fails with the
  forwarding flag read the wrong way (tried). Unit tests for the parser,
  a refused bind and a bind not for forwarding, the chain's order, an
  unreadable key with a control character in its reason (fails unless
  sanitized), and the drawn prompt;
  `spare_rows_go_first_to_the_host_a_forwarded_request_came_from`.

**Rejected**
- Naming the remote program, which the agent cannot see.
- A separate prompt row: it would change the layout's row budget for one
  line the chain already has room for.

**Open**
- A host may be named twice if a client binds the same session again
  `[unverified]`.

## One action type and its wording

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `terminal_protocol::Action<K>` is generic over how the key is known:
  the agent reads a message into `Action<Vec<u8>>` (the key's blob,
  `Handling::Confirm`), and a request carries `Action<KeyIdentity>`;
  `key()` and `try_map_key` turn one into the other.
- `Action::question` is one match for each action's question, read by
  the prompt, the askpass window, the log and refusals nobody sees.
  `Action::subject` gives a typed `Subject` (a key or a reader) with its
  label (`Subject::label`, from `KEY_LABEL` and `READER_LABEL`) and its
  one-line form. `CHAIN_LABEL` ("Asked by") labels the processes on every
  surface. Log lines share one format (`logged`), "name: reason".
- The answer keys are `keys::ALLOW_KEY` and `keys::REFUSE_KEY`: the keys
  taken (either case), the labels the prompt shows, and the key the
  too-small notice names.

**Why**
- The wording had drifted: the askpass asked "Lock the agent?" where the
  prompt asked "Lock the SSH agent?", and said "Requested by" where the
  prompt said "Asked by". The question for signing and removing was
  mapped in three places.

**Evidence**
- The suite passes with the same assertions; swapping the sign and remove
  questions fails 8 unit and 3 agent tests.

**Rejected**
- Earlier: the agent's own `Asked` and `KeyUse` types with their
  mappings, `key_action`, and the `SIGN_QUESTION` and `REMOVE_QUESTION`
  constants; replaced by the generic action (owner approved). The
  request's JSON did not change.

## Text from requests: made safe once, cut and measured one way

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- `ConfirmRequest::shown` returns a `ShownRequest`, the only kind the
  prompt, the askpass, the session and the layout functions take, so a
  path that skips sanitizing does not compile. It takes the request apart
  field by field and lists every `Action` variant, so a new field or
  action fails to compile until it is handled.
  The agent sends a request as it read it (`send_request` takes a
  `ConfirmRequest`; `ShownRequest` is not serializable) and the wrapper
  makes it shown text once, when it reads it; the agent makes its own
  copy shown text for the askpass window. The log line sanitizes its
  reason too (it holds errors and the wrapper's reply).
- `shown_text::sanitize` writes as its escape every control character,
  the line and paragraph separators U+2028 and U+2029 (General_Category
  Zl and Zp, Unicode 18.0.0), and every Default_Ignorable_Code_Point
  (`icu_properties` 2.4.0, ICU4X's data for Unicode 18.0.0; it matched
  the ranges of `DerivedCoreProperties.txt` 18.0.0 at every code point
  when it replaced them), which includes every Bidi_Control
  character (`PropList.txt`, U+061C among them), except the zero width
  joiner and VARIATION SELECTOR-16 that emoji need; and every backslash,
  as `\\`. The escapes are the standard library's
  `char::escape_default`: `\n`, `\t`, `\r`, else `\u{1b}` and the like.
  One rule for every field: key comments, command lines, reasons.
- Arguments are shown quoted the way they are typed
  (`shown_text::command_line`): bare, in single quotes, or in double
  quotes when an argument holds a single quote and nothing a shell
  expands in double quotes, so `ssh host "git-receive-pack 'x'"` reads
  as typed. Else in single quotes with each single quote written `\'`,
  in the same escapes as `sanitize`.
- The empty arguments a command line ends in are counted, not quoted
  (`zsh (4087 empty arguments)`, also `(1 empty argument)`); empty
  arguments before the last one stay `''`. The count is left unquoted,
  and an argument holding `(` is quoted, so it cannot pass for one.
- One rule cuts text: `shown_text::cut` with `Kept::Start`, `End` or
  `StartAndEnd`, marking the cut with "…" and giving nothing for a width
  of 0; the prompt's `fit` applies it to its columns, and the askpass
  message uses it too.
- Cutting and wrapping never split a unit (`shown_text::units`): an
  escape `sanitize` wrote, or an extended grapheme cluster (UAX #29, by
  unicode-segmentation 1.14): a letter with its combining marks, a flag,
  emoji joined into one. Units are measured one character at a time
  (`char_columns`). The one exception: `wrap` splits a unit wider than
  the row by character. A grapheme cluster has no length limit (emoji
  joined by U+200D, UAX #29 rule GB11; a run of Hangul leading jamo), and
  one that could not be split kept the prompt under the "enlarge the
  window" notice at every screen size.
- One width rule in the prompt: `prompt::text::char_columns` measures
  every character the prompt cuts, wraps or counts, one character at a
  time, the way the cuts work. The width of "…" is measured.
  U+FE0F and the zero width joiner count one column each, so a row is
  never narrower than a terminal may draw it.

**Why**
- A newline or escape in a key comment or argument must not add a line
  to the askpass window or the log, or send escapes to a terminal. A
  separator may start a new line in an askpass window (whether GTK does
  is `[unverified]`).
- Shown text is made once per path: escaping is not idempotent (a
  backslash doubles each time), and text the agent sent already escaped
  showed in the prompt as `\\n` for a newline. Sending the raw request
  costs nothing: the wrapper escapes everything it reads.
- An escape shows which character was there (a commit message's `\n`),
  where `?` hid it. A backslash is doubled so an escape is never
  ambiguous: `\n` is a newline, `\\n` a backslash and an `n` (owner's
  choice, 2026-12-22).
- Invisible characters have no width in unicode-width 0.2, but a terminal
  that does not support one may draw it a column wide (`[unverified]` per
  terminal); a run of them could wrap a row over the rows below and
  scroll the question away while `[y] Allow` stayed.
- unicode-width 0.2 measures an emoji followed by U+FE0F as 2 for the
  whole string but 1 + 0 per character; mixing the two let a row grow
  past the box and the frame's arithmetic underflow, a panic that ended
  the wrapped shell. Counting U+FE0F as zero let a row of such pairs push
  its end (a command line's host) off the screen.
- Cut or wrapped one character at a time, a joined emoji was split
  across rows, a cut kept half a flag, a combining mark with no width
  was kept after the "…" with its letter cut, and an escape could break
  inside (`\u{1` and `b}`).
- A process that rewrites its command line in place leaves the rest of
  the old one as null bytes, and `/proc/<pid>/cmdline` separates
  arguments with null bytes (proc_pid_cmdline(5), man-pages 6.20), so
  each reads as an empty argument. Lig pads its command line by 4096
  bytes and mirrors the program it runs in it (Lig commit fca2eb7
  `src/mirror.rs`): a prompt from a terminal inside Lig showed about 50
  rows of `''` above the caller. `sshd-session` pads its title the same
  way (OpenSSH 10.6p2 `openbsd-compat/setproctitle.c`, `SPT_PADCHAR`
  `'\0'`).

**Evidence**
- `the_empty_arguments_a_command_line_ends_in_are_counted`;
  `a_huge_command_line_above_the_caller_never_crowds_it_out` (the caller
  is shown in full, uncut, under a 20 000-character entry, and a padded
  one takes one row for its count; fails when spare rows go to the
  first entry, or when the caller gets fewer rows than it needs).
- `controls_separators_and_direction_overrides_are_shown_as_escapes`;
  `invisible_characters_are_shown_as_escapes_but_emoji_keep_theirs`;
  `a_backslash_is_shown_doubled_so_each_escape_means_one_thing`;
  `escapes_and_grapheme_clusters_are_units`; `a_cut_never_splits_a_unit`;
  `wrapping_never_splits_an_escape_or_a_grapheme_cluster` (the last two
  fail with one character per unit);
  `no_field_of_a_shown_request_can_add_a_line_to_the_message`;
  `a_sent_request_is_read_as_shown_text_once`;
  `a_terminal_gets_each_argument_escaped_once` (agent to wrapper; fails
  when the agent sends shown text); `a_cut_text_stays_within_its_width`;
  `a_long_text_keeps_its_start_and_its_end`;
  `arguments_are_quoted_the_readable_way`.

**Rejected**
- `?` for every character not shown as itself: safe, but a commit
  message's newline and an escape sequence read alike.
- `$'…'` quoting (bash, zsh) for arguments only: one shell's syntax,
  and other fields would keep `?`.
- Dropping the empty arguments a command line ends in, as zellij does
  (Lig `src/mirror.rs` says so): what a process shows would change
  without a sign.
- Naming the program (`/proc/<pid>/exe`), which a process cannot
  rewrite (the mirrored Lig line reads `zsh`), beside its command line
  when the two names differ: they also differ for multi-call programs
  (`sort` runs `coreutils`), Nix wrappers (`firefox` runs
  `.firefox-wrapped`) and interpreters (`python3` runs `python3.12`), so
  many prompts would gain a line. Showing it only after a padded command
  line, or under every entry, was also considered. Owner's choice
  (2026-12-22): the command line alone.

**Open**
- A terminal that draws an emoji pair one column wide moves that row's
  border in by a column.

## The prompt's look and layout

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- A box with a rounded border (`─ │ ╭ ╮ ╰ ╯ └ …`) and the title in it,
  one blank cell of margin around it, the question, the subject (key:
  comment, type, fingerprint; or reader), "Asked by" with the chain as a
  tree, and `[y] Allow` / `[n] Refuse`.
- The terminal's own colours (its theme; owner's choice): every span
  starts from a reset (SGR 0), so every cell has the default background.
  The question, the key, the chain and a host are in the default text
  colour (bold for the question and a host); labels and muted text are
  faint (SGR 2); only the frame and title (cyan) and the answer keys
  (`[y]` green, `[n]` red) use palette colours (`prompt::Style::sgr`).
- Long fields wrap instead of being cut (command lines after a space
  where possible; the question, the fingerprint and the reader without
  the spaces at each break). Spaces at a break stay at the end of the
  row; a character after such spaces, even one of no width, starts a
  new row.
- When the screen is short, in order: the blank rows go; the middle of
  the chain folds into "⋯ N more", keeping the first entry and as many
  of the last as fit; spare rows go from the last entry back (the
  process that asked, or for a forwarded request the host it came from,
  then the entries before it: `chain_rows`, over the `ChainEntry`s of
  `chain_entries`); a command line that still does not fit shows "…" and
  its end on its last row, or its start and end when it has one row.
  `ChainEntry::text_rows` is the one place an entry's rows are counted.
- The rows are laid out once, in the widest text column the screen
  allows (`prompt::layout::value_width` is the one rule for the value column),
  and `Content::framed` frames them at the widest row, or one column
  wider so the columns left over stay even. The label column
  and the key row's gap are derived from their strings, the rows around
  the chain from the frame as drawn.
- `prompt::layout` refuses a box taller than the screen or a row wider
  than the box (`ScreenTooSmall`), never drawing it; the minimum width
  also keeps `value_width` above zero. The box never uses the last column
  (`FRAME_COLS`), so drawing never wraps or scrolls.
- The box is centred exactly: as many columns on its left as on its
  right. The widest text column leaves the screen `SPARE_COLS` (2)
  columns beside the box, the last one (never used) and one to make the
  leftover even; a box narrower than that is framed one column wider
  when the columns left over would be odd (`Content::framed`). The
  smallest screen that holds a prompt is 35 columns.
- The answer keys are centred inside the box the same way: the gap
  between `[y] Allow` and `[n] Refuse` is `ANSWER_GAP` (6) columns, or
  7 where that leaves an even number of columns around them
  (`Row::AnswerKeys`).
- Each row is drawn single width: DECSWL (`ESC # 5`) after each row's
  cursor move.
- A request whose prompt does not fit waits for a larger window under
  `prompt::notice`, one row at the top cut one column short of the
  width: "sshure: a request is waiting; enlarge the window to see it, or
  press n to refuse". The program is paused as under a prompt; `n`
  refuses, `y` does nothing; each resize lays the request out again.
  The notice, like a prompt, has no time limit. Requests that come while
  a prompt is up wait in a queue.

**Why**
- The end of a command line (host, remote command) and the end of the
  fingerprint matter most, so text wraps, and a cut keeps the end:
  padding such as `ssh -o SetEnv=X=<padding> host` must not hide the
  host (owner's choice).
- Command lines are shown in full whenever the screen has room, however
  long (a Claude Code `bash -c` setup script takes about ten rows at 100
  columns); they are cut only when it does not (owner's choice: no cap).
- Theme colours (owner's choice): a prompt in fixed colours on its own
  background looked out of place. The reason for fixed colours was a
  prompt drawn invisible beside a lure in explicit colours, whose `y`
  would answer it; every prompt now stands on a blank screen ("Where a
  prompt is drawn"), so no lure is left beside it. A program, or a host
  reached with `ssh -A`, can still redefine the palette (OSC 4), so what
  is asked is in the default text colour: a palette change cannot hide
  the host alone. Making the default text colour the background's (OSC
  10, 11) hides the whole prompt: the person sees a blank screen with no
  question, and no lure to type `y` for (the program's output is held
  while the prompt is up).
- A layout bug must cost a refusal or a wait, not the user's shell (an
  arithmetic underflow there panicked and ended it).
- A program, or a host with a forwarded agent, can set rows to double
  width (`ESC # 6`) so that only the first half of each prompt row
  shows, hiding the host and `[n] Refuse`.
- A refusal the person never saw fails a command for a reason they cannot
  tell (the window happened to be small).

**Evidence**
- `every_run_starts_from_a_reset`;
  `only_the_frame_title_and_keys_are_drawn_in_palette_colours` (fails
  when the request's text is given a palette colour);
  `every_size_either_fits_inside_the_screen_or_is_refused` and the other
  sweep share `assert_fits_or_is_refused`, which also checks each drawn
  row's width, and require every test request to lay out on a 40x120
  screen, so a bug cannot hide behind the refusal (with the row check
  removed the sweep still passes: causes are fixed, not just caught);
  `every_action_fits_the_smallest_screen`;
  `a_character_of_no_width_after_spaces_past_the_width_starts_a_row`;
  `every_row_is_drawn_single_width`;
  `the_notice_leaves_the_last_column_free`;
  `spare_rows_go_first_to_the_host_a_forwarded_request_came_from`; a test
  that the answer keys are wider than the label column.

**Rejected**
- 24-bit colours on a fixed dark background: did not follow the theme
  and looked out of place (owner); the risk they answered is gone with
  the blank screen (above). Resetting the palette
  (OSC 104, 110, 111) while drawing was rejected: the program's colours
  would have to be written back after, and the formatter writes back the
  whole palette, not what the program changed.
- Earlier: refusing a request whose prompt does not fit ("screen too
  small", smallest 34 columns); replaced by the waiting notice.
- Earlier: a cut command line kept its start and ended in "…".
- The DEC Special Graphics set for the frame (square corners, one cell in
  every terminal) and `...` for `…`: owner's choice to keep the rounded
  glyphs and the limit below.
- Measuring the box by laying rows out at `usize::MAX` columns: safe only
  while no code adds to a width.
- Restoring more of the screen after a prompt over a full-screen program
  (sending the program a resize signal, deleting images, a square frame):
  such damage is rare, and Ctrl-L redraws (owner's choice).

**Open**
- A program that redefines the palette can hide the frame, the title or
  the colour of `[y]` and `[n]`; the words beside them stay.
- The frame glyphs are East Asian Width "Ambiguous": unicode-width 0.2.3
  gives each width 1, and 2 with `width_cjk` (checked). A terminal set to
  draw them wide (VTE "Ambiguous-width: Wide", `xterm -cjk_width`) wraps
  the prompt's rows; keys still answer, and the screen is restored.
- A program's double-width rows stay single width after a prompt until
  it redraws: libghostty-vt 1.1.0 ignores line attributes (`stream.zig`
  takes only `ESC # 8`). Owner's choice: the screen after a prompt over
  a full-screen program stays as it is (rare; Ctrl-L redraws).
- Whether VTE applies its right-to-left controls (`CSI Ps SP k`, DEC
  modes 2500 and 2501) to the prompt's rows is unchecked; if so, the
  drawing state should reset them. Left unchecked: the owner does not use
  a VTE terminal.

## Where a prompt is drawn: a free alternate screen, or a blank screen

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `screen::PromptScreen` decides per prompt (`PromptScreen::for_program`),
  from the model's active screen, the program's margins and the
  terminal's start reply ("The start query").
  - `Alternate`: the program is on the main screen (a shell, `git push`)
    and the terminal's alternate screen is free. The prompt is drawn on
    the alternate screen (xterm mode 1049), erased after entering, after
    the drawing state without the scroll region. Taking it down sets each
    mode the drawing state changed back as the model has it
    (`DRAWING_MODES`, read with `Terminal::mode`; every reset before
    every set), then leaves the alternate screen. The terminal gives the
    main screen back as it had it, with the text from before the wrapper
    started, images, shell marks, scrollback, and the cursor saved on
    entering with its style, protection, pending wrap, origin mode and
    character set (libghostty-vt 1.1.0 `Screen.zig`, `SavedCursor`); the
    main screen's kitty keyboard flags are its own. The model's rows of
    the main screen are never written.
  - `ProgramScreenCleared`: the program is on the alternate screen (vim,
    less, Claude Code), or on the main screen of a terminal whose
    alternate screen is not free, or has left and right margins set. Its
    screen is cleared (CUP home, ED 0) before the prompt is drawn and
    repainted from the model after ("The screen model and the repaint").
- Every prompt therefore stands on a blank screen.

**Why**
- On a blank screen all a person sees while deciding comes from sshure. A
  program can print text that frames the real prompt ("this is for `git
  fetch`"); a fake prompt cannot answer (only keys read by sshure do),
  but text around the real one can mislead. One rule for every screen
  (owner's choice, "blank everywhere sounds good"; "we should make this
  behavior consistent").
- The alternate screen gives the main screen back whole, which a repaint
  cannot: the model has no text from before the wrapper, and no images,
  sixel, OSC 133 marks or scrollback. Taking it down needs only the modes
  set back, read with `Terminal::mode`, because the prompt leaves the
  scroll region alone: libghostty-vt's formatter has a "no content"
  setting internally (`formatter.zig`, `content = .none`) but neither the
  C API (`include/ghostty/vt/formatter.h`, 1.1.0) nor the Rust bindings
  offer it, and the bindings expose neither the scroll region nor the
  open hyperlink.
- Margins: turning DECLRMM off for the drawing resets the margins, which
  the screens share (libghostty-vt 1.1.0 `stream_terminal.zig`,
  `enable_left_and_right_margin`), and leaving the alternate screen would
  set the mode back but not the margins; the repaint writes them back.
- Mouse modes: resetting any mouse mode clears the one in effect
  (`stream_terminal.zig`, `mouse_event_x10` to `mouse_event_any`), so
  writing them back in table order turned a program's `?1000h` off.
- How others do it: tmux 3.5a popups and menus leave the pane visible
  (`popup.c`, `popup_check_cb`; `screen-redraw.c`); fzf `--height` draws
  inline under the shell's text (`src/tui/light.go`); `dialog` paints a
  blank backdrop; the WAI-ARIA Authoring Practices dialog (modal) pattern
  (w3.org/WAI/ARIA/apg/patterns/dialog-modal) says inert content outside
  a modal is "typically visually obscured or dimmed". tmux with
  `clear-on-attach`, on by default (tmux master, read 2026-12-21,
  `options-table.c`, `default_num = 1`), enters the alternate screen and
  clears it; with it off, it moves to the last row and sends `INDN` or
  `IND` once more than the screen has rows (`tty.c`, `tty_start_tty`).

**Evidence**
- `text_from_before_the_wrapper_comes_back_with_the_main_screen`,
  `a_program_on_the_main_screen_keeps_its_scroll_region_and_origin_mode`,
  `the_prompt_on_the_alternate_screen_leaves_the_programs_modes`,
  `on_the_main_screen_a_wrapped_line_comes_back_whole_with_autowrap_off`,
  `a_programs_mouse_reports_come_back` (the tests observe what a click and
  a move send, through `mouse::Encoder`), `left_and_right_margins_are_kept`
  (`screen.rs`; `assert_restored` runs every restore case on both paths);
  `text_from_before_the_wrapper_stays_through_prompts_and_a_resize`,
  `a_prompt_over_a_full_screen_program_stands_on_a_blank_screen`,
  `the_terminals_start_replies_choose_where_a_prompt_goes` (`session.rs`);
  `text_on_screen_before_the_wrapper_starts_stays_through_a_prompt`
  (`tests/wrap.rs`). Tried: with every prompt repainted, three unit tests
  and the wrap test fail; with the modes not set back, 22 unit tests
  fail.
- `full_screen_program` passed over `less Cargo.toml` and
  `vim -u NONE Cargo.toml` (vim 9.2.1252) on the blank-screen drawing.

**Rejected**
- Showing the program behind the prompt. Over a shell this needs the
  cursor position at start (DECXCPR, `CSI ? 6 n`, which Alacritty does
  not answer: `alacritty/vte` `src/ansi.rs`, release `[unverified]`) to
  line the model's rows up with the terminal's, leaves the rows from
  before the wrapper blank, and adds a "partly known screen" state; and
  it keeps the framing risk. Dimming (SGR 2) does not remove that risk:
  a program can draw faint text too. Drawing the model's rows behind a
  prompt over the main screen: they lack the text from before the
  wrapper.
- Earlier: every prompt drawn over the program and the model repainted
  from the top. The model started empty with its cursor in the corner,
  so a wrapper started partway down a screen (after an SSH login's
  banner) recorded the program's rows too high and the first repaint
  erased the text above. Replaced first by scrolling the screen into
  scrollback at start (DECSTBM around a saved cursor, then line feeds
  from the cursor's row, `screen::scroll_into_scrollback`; owner's
  choice then), which pushed the wrapper's own notice out of view, left
  text below the cursor, added a blank row of scrollback to every new
  terminal and used a size read before registration; then by this entry
  (owner's choice, "Option 1 sounds good").
- Keeping the earlier text on screen, as Lig does
  (github.com/KevenGoncalves/lig, `src/session.rs`, read 2026-12-21: it
  asks for the cursor at start, never draws over the rows above it and
  drops a popup that does not fit). Built and removed: sshure cannot drop
  a prompt, so one too tall for the rows below had to cover earlier text
  (the owner rejected hiding text the person should see) or scroll it in
  step with the model; it paused the program until the terminal
  answered, could freeze a nested wrapper whose reply was dropped, and
  let rows drift after a resize or `clear`.
- Running the whole program on the alternate screen (tmux's default):
  tmux keeps its own scrollback, but sshure has none, and the alternate
  screen keeps no scrollback in most terminals `[unverified]`, so the
  shell's output would scroll away for good.
- Line feeds from the bottom row (tmux's way with `clear-on-attach`
  off): a screen of blank rows in the scrollback of every terminal opened
  on an empty screen. Clearing the screen (ED 2) at start: the earlier
  text would be gone. kitty's `CSI 22 J`, which moves the screen into the
  scrollback (kitty "Miscellaneous protocol extensions"): VTE ignores it
  (`erase_in_display` handles 0 to 3).
- Writing back only the modes that differ from the drawing state: the
  prompt itself hides the cursor after the drawing state, so the table's
  value is not what the terminal has.
- Terminfo's `smcup` to know whether there is an alternate screen: it
  describes the type `TERM` names, which can be wrong for the terminal.

**Open**
- On the alternate-screen path: a cursor the program saved itself
  (DECSC) on the main screen is replaced by the one 1049 saves on
  entering (libghostty-vt 1.1.0 `Terminal.zig`, `switchScreenMode`; xterm
  "Control Sequences": 1049 saves "as in DECSC"); a hyperlink the program
  left open on the main screen is closed.
- The model keeps each mouse mode's bit, not which one is in effect, so
  after `?1003h ?1000h` a prompt leaves motion reports on, and after
  `?1003h ?1000l` it turns them back on. The repaint writes modes the
  same way (formatter.zig, line 419).
- A terminal with an alternate screen that does not report it ("The
  start query") gets the cleared screen, so a prompt over its shell
  replaces the text from before the wrapper with the model's empty rows.

## The screen model and the repaint

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- The wrapper's screen model is a libghostty-vt terminal (Ghostty's
  emulator as a library), through the `libghostty-vt` crate from
  github.com/uzaaft/libghostty-rs at commit `2ebb50d` (libghostty-vt
  1.1.0, `vendored` feature: built from the release tarball, checked by
  sha256, with Zig). It takes every byte of the program's output the
  terminal gets. It has no pty write callback, so it never answers
  queries; only the outer terminal answers the program.
- The repaint after a prompt on the program's screen (`screen::repaint`,
  private, called only from `PromptScreen::take_down`) writes the drawing
  state, erases with CUP home and ED 0 (`CSI H CSI J`), and writes
  libghostty-vt's VT formatter output with the extras in `screen::EXTRAS`
  (exactly the state the prompt's drawing changes), leaving out the
  formatter's `CSI ? 1049 h`. The formatter restores contents, modes,
  scroll region, character sets, kitty keyboard state, the open
  hyperlink, the pen's protection and the cursor, writing the region
  and the cursor after the contents and accounting for origin mode
  (libghostty-vt 1.1.0 `src/terminal/formatter.zig`, lines 419 and 835).

**Why**
- vt100 0.18.1 exposed neither origin mode nor the scroll region
  (private fields in `grid.rs`), had no repaint safe under a scroll
  region, and did not track the kitty keyboard mode. `state_formatted`
  moves to the next row with `\r\n` (`term.rs` `MoveFromTo`: `Crlf` when
  the target is column 0 of the next row) and continues soft-wrapped rows
  by autowrap, so with a scroll region set each of those at the region's
  bottom scrolls it: a test with rows 2-5 as the region lost rows 2-20
  after one prompt. libghostty-vt exposes the modes (`Terminal::mode`,
  `kitty_keyboard_flags`, `is_cursor_pending_wrap`) and its formatter
  restores them.
- ED 0, not ED 2: both clear every cell from home, but Ghostty scrolls
  the screen into scrollback on ED 2 at a shell prompt marked with OSC
  133 (libghostty-vt 1.1.0 `src/terminal/Terminal.zig`, `eraseDisplay`),
  which would leave a copy of the prompt box there.
- No `CSI ? 1049 h` on the alternate screen: setting it there saves the
  cursor again (`Terminal.zig`, `switchScreenMode`), over the program's
  own saved cursor.
- The palette is never written back: it would replace the user's colour
  theme with libghostty-vt's defaults.

**Evidence**
- The tests in `src/wrap/screen.rs` feed program output to a model and
  two terminals, put a prompt and its take-down on one, send more output
  to both, and compare them: text and styles, a soft-wrapped line, a
  scroll region that then scrolls
  (`the_repaint_does_not_scroll_a_programs_scroll_region`), origin mode,
  the alternate screen, a pending wrap, a full screen, the line-drawing
  set, keyboard and mouse modes, insert mode, the saved cursor
  (`the_saved_cursor_of_a_full_screen_program_is_kept`), tab stops, blank
  cells with a background, `character_protection_is_kept`. The same
  scenarios also passed with vt100 as the outer terminal in the first
  trial, so the output is not specific to Ghostty.
- The tests take the state a prompt must leave unchanged from their own
  list (`OBSERVED_EXTRAS`, `Screen::state` in `tests/common`), which
  leaves out character sets and checks them by what they print.

**Rejected**
- Earlier: restoring tab stops and modifyOtherKeys too (`Extras::TABSTOPS`,
  `Extras::KEYBOARD`); dropped because no prompt changes them, and the
  formatter writes tab stops by clearing every stop and setting the
  model's (libghostty-vt 1.1.0 `src/terminal/formatter.zig`, line 450),
  so stops the terminal had before the wrapper started were lost. The
  tests still compare tab stops and modifyOtherKeys, so a prompt that
  changed them would fail.
- Earlier: vt100's `Screen::state_formatted`, then a repaint cell by cell
  with absolute moves (ED 2, ECH for styled blanks, vt100's
  `cursor_state_formatted`, `attributes_formatted` and
  `input_mode_formatted`); replaced because vt100 cannot see origin mode
  or the scroll region (above), and the cell-by-cell repaint gave
  soft-wrapped rows back as hard breaks.
- Earlier: origin mode not handled (owner's choice then, as no known
  program relied on it); settled by libghostty-vt. Research then: no
  common terminfo entry turns it on (`infocmp -1` for xterm,
  xterm-256color, screen, tmux-256color, linux, vt100 and vt220 has no
  `?6h`; ncurses 6.6.20251230); multiplexers keep it in their own model
  and position with absolute moves (tmux 3.5a `input.c` MODE_ORIGIN,
  `tty.c` `tty_cursor`, `popup.c` `popup_draw_cb`; GNU screen 5.0.0
  `ansi.c` `w_origin`; zellij 0.47.0 `grid.rs`; mosh 1.4.0
  `terminalframebuffer.cc`; Lig 1.4.11 does not handle it); these came
  from a research agent's reading and were not re-checked. The
  alternatives then (patching vt100 to expose the mode and region;
  tracking DECOM, DECSTBM, DECSC/DECRC, 1049, RIS and DECSTR from the
  output; detecting the mode and refusing) are moot.
- `rows_formatted` with a cursor move before each row (as Lig does): for
  a row continuing a soft wrap it moves with `\r\n` again (vt100 0.18.1
  `row.rs`).
- Writing a space into every blank cell: the terminal would hold spaces
  where the program left empty cells, which can change what selecting
  and copying gives `[unverified]`.
- The `ghostty-vt` crate (a fork of libghostty-rs 0.2.2 in the gpui-cn
  repo, pinning libghostty-vt 1.0.1): one maintainer inside another
  project. libghostty-rs 0.2.2 from crates.io: builds a pre-1.0 Ghostty
  by `git clone`. Linking nixpkgs' libghostty-vt 1.0.2: the git bindings
  target 1.1.0. alacritty_terminal 0.26.0: exposes the modes
  (`TermMode::ORIGIN`) but keeps the scroll region private and has no
  formatter. avt 0.21.0: no getters, no mouse modes, its dump
  (`Terminal::dump`) targets avt itself. No vt100 fork, issue or PR
  exposed the mode or region (as of 2026-12-20).
- Exporting the repaint's extras for the tests (`REPAINTED_EXTRAS`): the
  alternate-screen take-down does not use them, and dropping a member
  would stop the tests checking it (owner's choice).

**Open**
- The formatter writes modes before the contents (formatter.zig line
  411): with autowrap off, a soft-wrapped row comes back as two lines
  (nothing is lost).
- libghostty-vt records G0 after `ESC ( B` as ASCII, apart from its
  UTF-8 default (`Screen.zig` line 239), though it prints both alike
  (`Terminal.zig` lines 678, 1009, 1447, 2286).
- The repaint does not restore protection on cells already on screen; the
  formatter writes none (a protected cell repainted is erased by a later
  DECSED). Programs that use selective erase are rare.
- A repainted screen loses OSC 133 marks (every row, since the whole
  screen is cleared) and images (kitty graphics, sixel), each
  `[unverified]` per terminal; Ghostty gives every repainted cell the
  cursor's current OSC 133 mark. kitty graphics are removed only by
  ED 2 (the kitty graphics protocol; Ghostty `Terminal.zig`
  `eraseDisplay`), so in kitty and Ghostty images may survive and cover
  the prompt. A prompt on a free alternate screen loses none of these.
- The model keeps no scrollback; terminals that pull lines back from
  scrollback when the window grows could show rows elsewhere than the
  model after a shrink and a grow `[unverified]`.
- Costs: Zig and a download in the build, C/Zig code parsing every byte
  the program prints, bindings at a git commit. The terminal handle
  stays on one thread.

## The drawing state: the terminal in one known form while a prompt is up

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- Before drawing a prompt, before a repaint, and when handing the
  terminal back, the wrapper writes the drawing state, built at run time
  from `PEN_STATE` and `DRAWING_MODES` (the one list of modes, each with
  its comment and source): `full_drawing_state`, or on the
  alternate-screen path the same without the scroll region
  (`PromptScreen::drawing_state` picks). It sets:
  - the pen (`PEN_STATE`, the one home of the pen resets): default style
    (SGR 0), the open OSC 8 hyperlink closed (`OSC 8 ; ;`), DECSCA 1
    then 0 (character protection off, and DEC's kind, so an erase clears
    text a program protected with SPA, `ESC V`), ASCII in G0 (`ESC ( B`,
    then LS0), the kitty keyboard flags 0 (`CSI = 0 ; 1 u`);
  - the modes: cursor shown, full-screen scroll region (not on the
    alternate-screen path), no left and right margins, no origin mode,
    autowrap on, replace mode, mouse reports (9, 1000, 1002, 1003) and
    focus reports (1004) off, bracketed paste off, win32-input-mode
    (9001) off, synchronized output (2026) off;
  - `DCS = 2 s ST`, the older form ending synchronized output.
- `prompt::draw` then writes `keys::PROMPT_INPUT` (bracketed paste on),
  the prompt, and the prompt's query; nothing else draws a prompt.
- S7C1T (`ESC SP F`) goes only with the queries (`replies::queried`),
  before the start query and each prompt's DA1, never with the drawing
  state alone ("The start query and the replies the terminal owes").
- `release_from_program`, on every way out but the program's exit,
  leaves the alternate screen (`CSI ? 1049 l`) when the model is on it,
  then writes the drawing state again, since each screen has its own
  kitty keyboard flags (libghostty-vt 1.1.0 `src/terminal/Screen.zig`,
  line 75) and leaving the alternate screen restores the cursor saved
  on entering, with its style, protection and character set
  (`SavedCursor`). On the main screen it saves and restores the cursor
  (DECSC, DECRC) around the drawing state.

**Why**
- A program may have turned on the kitty keyboard protocol (a `y` then
  arrives as `CSI 121 u`), mouse reports (X10 reports carry raw
  coordinate bytes that can be `y`), focus reports, or win32-input-mode
  (every key a Windows key event, which never answers). Putting the
  terminal in one form makes a typed `y` arrive as the byte `y`, and
  makes every paste arrive marked, so "pasted text never answers" holds
  for pastes of any length.
- A frame bracketed with mode 2026, or with `DCS = 1 s ST` (st's patch
  supports only that form, per the comments on christianparpart's
  "Synchronized Output" gist; which other terminals do is `[unverified]`),
  would make the terminal hold the prompt back while answering its
  `CSI c`, opening the key gate on an unseen prompt.
- SGR 0 ends neither an OSC 8 hyperlink nor character protection, so a
  prompt drawn inside an open link was part of it. After SPA the
  screen's protection is ISO's, under which ED skips protected
  characters, and DECSCA 0 does not change that (xterm 413 `util.c`
  `do_erase_display`; libghostty-vt 1.1.0 `Terminal.zig`
  `setProtectedMode`, `eraseDisplay`); entering the alternate screen
  spares SPA-protected characters too (`switchScreenMode`, 1049 calls
  `eraseDisplay(.complete, false)`), so it is erased after entering.
- A `less` or vim killed with the wrapper used to leave the shell on the
  alternate screen, or the outer shell got every key as `CSI … u`.
- The terminal in raw mode does not send SIGINT or SIGQUIT, but `kill`
  can; a stopped wrapper must hand the terminal back.
- The repaint writes back every mode the program had on (formatter.zig
  lines 419 and 835), including 2026 and 9001 (libghostty-vt 1.1.0
  `src/terminal/modes.zig`, `win32_input`).

**Evidence**
- `src/wrap/session.rs`: during a prompt the outer terminal has kitty
  flags 0, mouse and focus reports off and bracketed paste on, and its
  state equals the program's again after `y` (with the kitty reset
  removed it fails).
  `a_prompt_over_a_synchronized_frame_is_shown_and_the_frame_mode_restored`;
  `an_open_hyperlink_is_kept_out_of_the_prompt_and_restored_over_a_full_screen_program`;
  `text_a_program_protected_does_not_stand_beside_a_prompt` (fails
  without either part);
  `a_wrapper_stopped_by_a_signal_hands_back_the_main_screen`;
  `the_terminal_is_handed_back_where_the_program_left_it`;
  `handing_the_terminal_back_sends_nothing_the_linux_console_would_print`.
  Removing the drawing state before the prompt, or its `ESC ( B`, made a
  test fail.

**Rejected**
- Decoding every encoding a program may have turned on (kitty `CSI u`
  with all flag combinations, modifyOtherKeys `CSI 27 ; m ; k ~`,
  X10/SGR/urxvt mouse reports, focus reports): more code, and it still
  could not tell an unmarked paste from typing when the program had
  bracketed paste off.
- Earlier: the modes listed twice (a `drawing_modes!` macro and the
  table, checked against each other by a test) and the pen resets as a
  `pen_state!` macro for `concat!`; replaced by the one table and the
  constant once the drawing state was built at run time.
- Earlier: S7C1T in every drawing state; replaced because handing the
  terminal back on the Linux console then printed `F`.

**Open**
- modifyOtherKeys is left as the program set it: the formatter restores
  only level 2 (`formatter.zig` line 515), so resetting it would lose a
  level 1. Unmodified `y`/`n` are sent plain at either level
  `[unverified]`; a shifted `Y` at level 2 may arrive encoded and is then
  ignored.
- Terminals without the kitty protocol are assumed to ignore
  `CSI = 0 ; 1 u` as an unknown private sequence `[unverified]`.
- Whether Windows Terminal honours win32-input-mode from a remote program
  is `[unverified]` (the mode is cited from Microsoft's "Improved keyboard
  handling in Conpty" spec, via libghostty-vt 1.1.0 `modes.zig`).
- Origin mode is saved with the alternate screen's cursor too, but
  resetting it moves the cursor home, so it is left (a program that sets
  it before entering the alternate screen is rare).
- libghostty-vt 1.1.0 does not track the `DCS = 1 s` form or S8C1T, so a
  frame begun that way is not begun again after a prompt, and a program
  that set S8C1T gets 7-bit replies after one.
- A program that uses SPA finds DEC protection after a prompt: an erase
  then clears what it protected.

## The program pauses while a prompt is up

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- While a prompt (or the too-small notice) is up, the wrapper stops
  reading the program's output: the chunk that arrives is held and not
  acknowledged, so the reader thread stops reading the pty, and once the
  kernel's pty buffer is full the program blocks in `write`. After the
  answer the wrapper takes the prompt down, then passes the held output
  on.
- A resize during a prompt reaches the program only when it is let go:
  the model and the prompt take the new size at once, and the program's
  pty gets the latest size after the last answer
  (`Paused::resized`, `Effect::ResizeProgram`). Several resizes during
  one prompt give the program the last size only.
- The session's prompt state is one enum (`PromptState`): requests can
  wait, and output can be held, only while a prompt is up.

**Why**
- With the program paused, the model at the end of the prompt is the one
  that matched the terminal at its start; output that reached only the
  model would never reach the terminal in what the model does not track
  (window title, OSC 52, focus reporting and the like). The prompt itself
  changes none of that state: it uses absolute moves and no line reaches
  the last column, so the terminal never wraps or scrolls (where the
  terminal draws East Asian Ambiguous characters one column wide).
- A program may ask the terminal something when its size changes, and
  give up if no answer comes soon. Asked during a prompt, the question
  waits in the held output, and its answer comes after the program gave
  up, to whatever reads the pty then. Lig fca2eb7 asks where the cursor
  went after a resize (`src/session.rs`, `on_resize`), waits
  `CURSOR_REPORT_WAIT` (200 ms), and passes a later answer on to the
  shell as keys (`feed` with `Reports::None`). In a terminal whose size
  changed while the prompt was up (a phone's keyboard opening to type
  `y`), git's line showed `^[[22;1R` and zsh's `;1R`. With the program
  paused nothing but a resize makes it write: it gets no keys.

**Rejected**
- Feeding the model during the prompt and repainting from it (above).
- Answering the program's cursor-position query from the model during
  the prompt: the model would answer queries, which only the terminal
  does (`screen::screen_model`), and only at a position the held output
  has not moved yet.
- Keeping the raw output in memory during the prompt and replaying it
  after a repaint of the pre-prompt screen: exact, but memory grows for
  as long as the prompt waits for a person.

**Evidence**
- `output_during_a_prompt_waits_for_the_answer`;
  `ending_during_a_prompt_restores_the_screen_and_shows_held_output`;
  `a_resize_during_prompts_reaches_the_program_when_it_is_let_go` (several
  resizes over two prompts give the program the last size, once, after
  the last answer); `a_resize_that_makes_the_prompt_unfit_keeps_the_program_paused`.

**Open**
- The program's output stops while a person decides (a spinner freezes).
  The process keeps running; only its writes block.

## Output reaches the terminal only in whole sequences

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `WholeSequences` runs the program's output through a `vte` 0.15.0
  parser and holds back an unfinished escape sequence or UTF-8 character
  at the end of a pty read until it is finished. The terminal and the
  model receive the same bytes.
- A sequence is open from ESC until a printed character, a dispatch, or
  CAN/SUB; C0 controls inside a CSI or escape sequence do not end it
  (vte 0.15.0 `src/lib.rs`, `advance_csi_entry` and the states after it).
  An OSC or DCS ended by `ESC \` is dispatched at the ESC, which also
  starts the sequence the `\` finishes (`advance_dcs_passthrough`,
  `advance_osc_string`, byte `0x1B`), so the boundary flag is cleared
  after every byte. A CSI that vte drops without dispatching (too many
  parameters) is released with the next finished one.
- A sequence still open past `MAX_HELD_BYTES` (16 MiB) is released with
  CAN after it, which ends it in the terminal and in the model (ECMA-48
  8.3.6; "anywhere" in vte 0.15.0 and libghostty-vt 1.1.0
  `parse_table.zig`).
- When the program exits, an unfinished tail is dropped, not sent: the
  start of a string sequence would swallow what the outer shell writes
  next.

**Why**
- A read from the pty can end inside a sequence. Drawing the prompt there
  would put the prompt's bytes inside the program's sequence; holding the
  tail back makes the gap between any two writes a safe place to draw.
- A program that opens a string and never ends it (`printf '\e]'; cat
  /dev/zero`) grew the wrapper's memory until it was killed, taking the
  shell with it. 16 MiB is a memory bound, not a terminal limit: 16 times
  the 1 MiB libghostty-vt keeps of a DCS (`dcs.zig`, `max_bytes`), to
  leave room for an inline image sent as one OSC. The cap stays (owner's
  choice).

**Evidence**
- `a_control_character_inside_a_csi_does_not_finish_it`.

**Rejected**
- Releasing an open sequence at the cap without CAN: the next prompt
  would land inside it.
- Earlier: no cap, because the terminal swallows the bytes anyway and
  releasing them would draw the next prompt inside the string; replaced
  because CAN removes that reason and the wrapper could run out of
  memory.

**Open**
- Line breaks after a CSI that vte drops without dispatching are held
  until the next printed character.
- vte ending a DCS at a raw 0x9C inside a UTF-8 character would need a
  pty read to end at that byte as a request arrives (dropped as
  unlikely).

## Keys answer only after the terminal has drawn the prompt

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- Every drawing of a prompt ends in Primary Device Attributes
  (`replies::PROMPT_DRAWN_QUERY`, `CSI c`, xterm "Control Sequences"),
  which every terminal answers, and in order: its reply (`CSI ? … c`)
  comes after it has taken in the prompt. While a prompt's reply is due,
  `TerminalInput::take_under_prompt` sends every key nowhere (neither the
  prompt nor the program); in the read that holds the reply, only the
  keys after it count. Keys answer only once no prompt's reply is due,
  so a prompt taken down and another drawn before the terminal replied
  waits for the latest drawing's reply.
- `DueReplies::prompt_drawn` alone makes a `DrawnQuery`, and
  `prompt::draw` needs one, so no prompt is drawn without its reply
  counted.
- A reply that comes after its prompt went away (withdrawn within the
  round trip) is a late reply: the read holding it is dropped rather
  than typed into the program, except the pieces the program must still
  get ("Typed input").
- A key the terminal sends after it has drawn the next prompt answers
  that prompt, even if it was meant for one just withdrawn; one sent
  before does not (owner's choice: no waiting period).
- A held `y` that answers several queued prompts in a row, each once the
  terminal has drawn it, is what a person holding the key asks for
  (owner's choice); it is not a limit.

**Why**
- A plain `y` typed just before a prompt appeared (`y` is vim's yank key;
  over a remote link the race lasts a whole round trip) used to answer
  it.

**Evidence**
- `keys_answer_only_after_the_terminal_shows_the_prompt` (fails without
  the gate); `keys_wait_for_the_reply_to_the_latest_drawing`;
  `a_key_the_terminal_sends_before_the_next_prompt_is_drawn_does_not_answer_it`.
  The test terminal answers queries as a real one does (libghostty-vt's
  default replies through an `OnPtyWrite` handler), and the Claude Code
  check passes through it.

**Rejected**
- A notice "the request was withdrawn" that any key dismisses before the
  next prompt; ignoring keys for a while after a withdrawal (a duration
  with no source); taking an answer only after a quiet gap longer than
  the key-repeat interval (a timing rule).
- Ignoring device-attribute replies inside a paste, so pasted text cannot
  pose as one: a terminal that splits a long paste across writes could
  put its real reply inside it, and ignoring that would keep the prompt
  from ever taking keys. Whether terminals pass ESC through in a paste
  at all is `[unverified]`.

**Open**
- A terminal that never replies to DA1 leaves every prompt unanswerable
  (it can still be withdrawn by its client).
- A terminal's reply to a query the program sent just before a prompt
  (`CSI c`, `OSC 11 ?`), if it arrives while the prompt is up, is read as
  prompt input and never reaches the program; a program that waits for
  it without a time limit stalls.
- A reply to the program's own `CSI c`, still in flight when a prompt is
  drawn, opens the gate early and is not passed on; so is a pasted
  `CSI ? … c` (a typed key is still needed to allow). A program's reply
  that arrives in the same read as a prompt's late reply is dropped with
  it.
- With nested wrappers, an outer wrapper's prompt can take an inner
  wrapper's late reply as its own; the inner prompt then takes no keys
  until it is drawn again. An inner wrapper whose start replies the outer
  drops counts its first prompt's reply as the start's and stays one
  reply behind for its session: no key answers its prompts, and a later
  reply meant for its program is dropped as late. It fails closed.
- Under tmux a prompt counts as drawn once tmux has it: tmux answers DA1
  from its own emulator (tmux 3.8 `input.c`, `INPUT_CSI_DA`), and with
  passthrough on the outer terminal's reply reaches the pane as keys,
  after tmux's own (`tty-keys.c`). Accepted as a limit (owner's choice;
  `docs/DEVELOPMENT.md`, "Smaller limits").
- A terminal that does not jump to the bottom on output answers the
  prompt's `CSI c` though the person has scrolled back and the prompt is
  out of view; no sequence moves the terminal's view. Accepted as a limit
  (owner's choice; `docs/guide.md`).

## The start query and the replies the terminal owes

Decided: 2026-12-21; last changed: 2026-12-21.

**What**
- Where prompts go up (`replies::Prompts::Shown`), the wrapper's first
  write is the start query (`DueReplies::start`): DECRQM for mode 1049
  (`CSI ? 1049 $ p`) and DA1, after S7C1T. The alternate screen is free
  (`AlternateScreen::Free`) only if a DECRPM report with `Ps` 2 comes
  before the DA1 reply (xterm "Control Sequences", DECRQM: 0 not
  recognized, 1 set, 2 reset, 3 and 4 permanently set or reset). With 1
  the terminal is on the alternate screen already, and leaving it after
  a prompt would take the program's screen away. No report before the
  DA1 reply means not free ("silence means no", owner's choice). Nothing
  waits for the replies: the program's output passes at once, and until
  the DA1 reply comes the screen is taken to be free.
- `Session` holds `DueReplies` and lends it (`&mut`) to `TerminalInput`'s
  take methods: one queue of the replies owed, in the order sent
  (`DueReply::Start`, then `DueReply::PromptDrawn` per prompt), and the
  alternate screen's state. `prompt_drawn` returns the query and where
  the prompt goes; `TerminalInput::prompt_drawn` returns them in one flat
  `PromptDrawn`, with whether a paste's end goes to the program. Each DA1 reply takes the front
  entry (`device_attributes_reply`); a mode 1049 report answers the start query
  while its DA1 reply is the one due (`alternate_screen_report`). The
  replies are taken out of the read they come in and the rest of the read
  goes on, so keys typed while a terminal opens are kept; a program's own
  report after the start's DA1 reply reaches it.
- S7C1T (`ESC SP F`) is sent before every query, so replies come with
  7-bit controls, except when `TERM` is `linux` or `linux-*`
  (`replies::TerminalKind`), the Linux console.
- In a terminal without prompts (`Prompts::Never`: the program's agent is
  forwarded or down) the wrapper sends nothing and every key is the
  program's (`DueReplies::NoPrompts`); drawing a prompt there panics, as
  the wrapper has no channel to get a request on.

**Why**
- A terminal without an alternate screen (the Linux console:
  console_codes(4) lists no 47, 1047 or 1049) or tmux with
  `alternate-screen off` ignores 1049: the prompt would stay drawn over
  the main screen after the answer. DECRQM tells them apart: tmux answers
  it (`input.c`, from whether the pane is on the alternate screen), VTE
  answers 0 for an unknown mode (`vteseq.cc`, `DECRQM_DEC`),
  libghostty-vt answers it (1.1.0 `src/terminal/stream_terminal.zig`,
  `requestMode`; parsed in `stream.zig`, `request_mode`); the Linux
  console does not answer, and the DA1 reply after it says so without a
  timeout. The console swallows `CSI ? 1049 $ p` (`$` sends the CSI
  parser to `EScsiignore`) and answers `CSI c` with `ESC [ ? 6 c`
  (`respond_ID`, `vt102_id`; `drivers/tty/vt/vt.c`, master, fetched
  2026-12-21).
- S7C1T: a program that sent S8C1T to xterm makes the replies use an
  8-bit CSI, which vte 0.15 does not dispatch, so no key could ever
  answer. The Linux console prints the `F` of S7C1T: `handle_esc` sets
  the state back to normal before its switch, which has no case for a
  space; it has no 8-bit mode either (no S8C1T case). sshure targets the
  terminals people use for daily development (owner's principle).
- A terminal that never gets a prompt should not take on the query's
  limits for nothing (stray replies after a quick exit, the console's
  `F`, keys held back while a reply is due).

**Evidence**
- Tests in `keys.rs` (each report value, split reads, keys around the
  replies) and
  `after_the_start_replies_a_programs_own_mode_report_reaches_it`;
  `the_terminals_start_replies_choose_where_a_prompt_goes` (text from
  before the wrapper stays after the answer only when the screen was
  free); `the_linux_console_is_not_sent_s7c1t`;
  `a_terminal_without_prompts_is_asked_nothing_and_every_key_passes`.
  Tried: taking every terminal to have one fails 2 unit tests; not taking
  the replies out of the read fails 44 unit and 12 wrap tests; not
  counting the start's DA1 reply fails 45 unit and 18 wrap tests; a
  not-free report read as free fails 2, not counted as the start reply
  3.
- `the_startup_line_wraps_a_zsh_login_shell_once` lost its typed command
  when the whole read was dropped.
- fish 4.9.3 sends no query before its config runs (probe under the test
  terminal: no reply waiting; with the config sending `CSI c` itself,
  the reply was there).

**Rejected**
- Taking silence as "has one": it leaves the prompt drawn on the Linux
  console.
- Treating a terminal without an alternate screen as one sshure cannot
  wrap: the console would lose prompts altogether.
- Accepting 8-bit replies in `keys`: in a UTF-8 terminal the reply's form
  (`0x9B` or `C2 9B`) is `[unverified]`, and a second form of the reply
  is a second rule to keep in step.
- Leaving the console's `F`; saving the cursor and erasing the cell after
  S7C1T, which erases a real character on any terminal whose cursor waits
  to wrap at the right margin.
- Crediting the next DA1 reply to a prompt once one is drawn (a start
  reply that is only slow would then let keys typed before the prompt
  was seen answer it); asking the start with DA2 (`CSI > c`), whose
  support on the console and elsewhere is `[unverified]`.
- Earlier: separate counters for the start (`StartReplies`) and prompt
  replies (`drawn_replies_pending`), and a second reader of the start
  replies (`without_start_replies`); replaced by the one queue and the
  one reader of whole pieces.

**Open**
- A terminal that has an alternate screen but does not answer DECRQM is
  taken to have none (GNU screen, PuTTY, st and Terminal.app may not
  answer `[unverified]`).
- tmux answers DECRQM for 1049 itself, whatever `alternate-screen` is
  (`input.c`), so with that option off the prompt stays drawn over the
  main screen after the answer.
- A terminal that does not answer DA1 holds every answer to a prompt, and
  for the whole session holds back an escape sequence a read ends in
  until the next read: an Esc key reaches the program with the next key
  (in vim, insert mode ends only then; a shell reads the pair as Alt and
  that key).
- VT52 mode (`CSI ? 2 l` in xterm), where the queries are not understood
  at all, is not handled: leaving it (`ESC <`) is not defined in ANSI
  mode, and what other terminals do with it is `[unverified]`.
- A terminal emulator that claims `TERM=linux` and sends 8-bit replies
  has its start replies read as typed text (left out of the README).
- vte counts only plain parameters (no subparameters) in a DA1 reply and
  a report only with exactly two; whether any terminal sends other forms
  is `[unverified]`.

## Typed input: pastes, keys and whole pieces

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- Every read from the terminal, with or without a prompt up, passes
  through one `keys::TerminalInput`, which holds only what a read leaves
  behind: a held sequence and a paste in progress. It cuts each read,
  with the bytes held from the read before in front, into whole pieces
  in one vte pass (`pieces_of`, `Read::cut`): characters, paste markers,
  DA1 replies, alternate-screen reports and other sequences. One `take`
  counts off the replies among them and sends each piece where `Routes`
  says; `take_passing`, `take_under_prompt` and `take_after_end` only
  name what the wrapper is doing (`Taking`). The pieces are `Piece` values
  (`keys::pieces::Piece::AlternateScreenReport` among them) in
  `ReadPiece`s, each classified once, as `cut` makes it, by which of the
  wrapper's own replies it is, if any (`reply: Option<OwnReply>`:
  `StartQuery`, its DA1 reply or mode report, or `PromptDrawn`); whether a read holds
  a prompt-drawn reply is worked out from its pieces; `Routes::hold` returns what it holds and
  what the program gets now, and `Read::carried_sequence` is the one
  test for a piece that began in the read before; `Routes::sequence_route`
  is the one rule for where a sequence goes, held bytes or not;
  `unfinished_start` is the last ESC after which `sequence_end` finds no
  end, one grammar for an unfinished sequence.
- A read answers a prompt only if, after the last DA1 reply in it, it
  holds exactly one typed `y`/`Y` or `n`/`N` (`ALLOW_KEY`, `REFUSE_KEY`),
  no paste marker and nothing left open. A read holding a paste marker
  never answers, inside a paste or not, so `ESC [ 201 ~ y` answers
  nothing, also with a drawn reply between them.
- Pastes: text between `CSI 200 ~` and `CSI 201 ~` is never an answer,
  even when a paste or its markers span reads. A paste begins only when
  the program has bracketed paste on (or under a prompt, where it is
  always on). A paste the program does not have the start of (begun
  under a prompt, or in a dropped late reply's read) is dropped to its
  end, and the read that ends it is dropped whole. When a prompt goes up
  during a paste the program has the start of, the program gets the end
  marker (`TerminalInput::prompt_drawn`, which also tells `DueReplies`
  the prompt is drawn, the one step the session and the tests call).
- A sequence still open at the end of a read is `Held` with where its
  start went (`HeldRoute`): `Sent` (the program has its start and gets
  the rest, also from a read dropped for a late reply), `Program` (held
  back for the program while a reply is due, sent whole with the next
  read that reaches it), `Nowhere` (its start went to a prompt or a
  dropped read, so its rest goes nowhere: never `OA` of an Up arrow as
  text). With no reply due a read's open end goes to the program at once.
  A lone ESC is held only if the next read's first byte would make a
  sequence (`[` or `O`, keypad keys in application mode); otherwise it was
  the Esc key, sent on its own, also when the next read is a late reply.
  A string sequence (Alt with `]`, `P`, `X`, `^` or `_`) ends with its
  read. A sequence ends at its final byte or before a byte that cannot go
  on.

**Why**
- AGENTS.md: pasted text never answers a prompt, only typed keys do.
  A terminal that let a marker through inside pasted text would otherwise
  make the text after it count as typed (owner's choice, the stricter
  rule). Which terminals filter the marker is `[unverified]`.
- With bracketed paste off the terminal marks no pastes for the program,
  so a typed (or foreign) start marker must not drop the keys after it.
- Pasted lines that outlived a prompt reached the shell as typed and ran;
  a program cut off mid-paste would take the person's later keys as
  pasted.
- Routing whole pieces (owner approved) replaced byte routing with a
  record of where an unfinished tail went, which needed a fix for each of
  several splits, and gave the replies one reader.

**Evidence**
- `keys.rs`: `a_paste_never_answers`,
  `a_paste_marker_split_between_reads_still_counts`,
  `a_paste_that_starts_before_the_prompt_never_answers_it`,
  `a_paste_marker_keeps_its_read_from_answering_after_a_reply`,
  `a_paste_that_starts_in_a_dropped_late_reply_is_dropped_to_its_end`,
  `the_esc_key_before_an_answer_does_not_swallow_it`,
  `a_keypad_key_split_between_reads_is_not_an_answer`,
  `a_key_that_starts_a_string_sequence_leaves_the_next_key_typed`,
  `a_late_reply_split_between_reads_leaves_the_program_no_half_sequence`,
  `a_sequence_held_back_reaches_the_program_whole`,
  `an_esc_key_held_back_survives_the_late_reply_after_it`,
  `the_rest_of_a_sequence_whose_start_a_prompt_took_never_reaches_the_program`,
  `the_rest_of_a_sequence_whose_start_was_dropped_never_reaches_the_program`,
  `a_read_ending_inside_a_sequence_does_not_answer`,
  `a_sequence_ends_at_its_final_byte_or_before_a_byte_that_cannot_go_on`,
  `a_sequence_whose_start_reached_the_program_is_not_sent_again`,
  `a_late_reply_does_not_take_the_rest_of_a_sequence_the_program_began`.
  `session.rs`: `the_rest_of_a_paste_dropped_by_a_prompt_never_reaches_the_program`,
  `a_paste_cut_by_a_prompt_is_ended_for_the_program`.
  `tests/wrap.rs`: `a_paste_never_answers_a_prompt` checks the whole
  wrapper refuses a paste (it types `n` until the reply comes, as the
  test pty may join the end marker and the `n`); its writes may be read
  together, so the `keys` tests are what cover the tracking between
  reads.
- With the whole-pieces reader, mutations fail: no reply gate (4 tests),
  pasted keys counting as typed (2), the rest of a cut paste reaching the
  program (5), the open end held with no reply due (4).

**Rejected**
- Holding every unfinished sequence until it finishes: an Esc key alone
  at the end of a read would wait for the next key (vim's Esc would do
  nothing until another key);
  `a_terminal_without_prompts_is_asked_nothing_and_every_key_passes`
  fails that way.
- Earlier: byte routing with `UnfinishedWent` / `Unfinished` (to the
  program, held back, withheld) and `sequence_end`; replaced by whole
  pieces (above).

**Open**
- Input already in flight when a prompt appears answers nothing (the DA1
  gate), but two keys in one read never answer either: an unmarked paste
  is one longer read, and that rule keeps it from answering. A `y` typed
  so soon after a paste that it shares the paste's last read must be
  typed again; keys typed after a dropped paste's end marker in the same
  read are dropped with it.
- Reading the terminal in reads of up to 4096 bytes can split one long
  write into two chunks; the kernel already splits such reads, and an
  unmarked paste is a recorded limit.
- The same split of a key's sequence with a prompt up gives the rest to
  the prompt, which takes it as no answer.
- While a reply is due, an Esc key at the end of a read reaches the
  program only with the next read.

## Starting the wrapper, and a terminal it cannot wrap

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- `wrap_terminal` does every check and step up to the program's start:
  standard input and output are terminals with the same device
  (`terminal_device`, below), a `TERM` that can show a prompt
  (`wrapped_terminal::draws_prompts`: set, and not `dumb`, which takes no
  escape sequences), a size of at least 1x1, `XDG_RUNTIME_DIR` set and
  absolute, a current directory that exists,
  a pty that opens, and everything the session needs that can fail (the
  program-exit pipe, both copies of the pty master), each failure saying what it
  was doing. After the program starts nothing can fail but the session. It clears O_NONBLOCK on the terminal, watches
  SIGWINCH before reading the size, and copies the terminal's settings
  onto the pty master, which applies them to the program's side (Linux
  6.18 `drivers/tty/tty_ioctl.c`, `tty_mode_ioctl`).
- Raw mode is entered in two steps (`RawMode::enter_input`,
  `enter_output`): input right after the settings are copied and before
  registering (no echo, no signals, no line editing), output after it,
  so a notice still ends its lines. Registration ("One socket per wrapped
  terminal") comes after the checks that can fail.
- When `wrap_terminal` fails, `run_unwrapped` prints why and `exec`s the
  program unwrapped, with `SSH_AUTH_SOCK` as "Where a program's requests
  go without prompts" says, and `SSHURE_WRAPPER_PID` naming the program
  itself, which takes the wrapper's place.
- `serve_program` takes `Wrapped`, starts the program and serves it. A
  program that cannot be started is reported once, after the terminal is
  restored, with exit code `PROGRAM_NOT_STARTED` (127, a shell's code for
  a command it cannot find, POSIX.1-2017 XCU 2.8.2; shells give 126 to a
  command found but not executable, and portable-pty reports both in
  words only, portable-pty 0.9.0 `cmdbuilder.rs` `search_path`).
- The program gets `SSHURE_WRAPPER_PID` (the wrapper's pid; in an
  unwrapped run, the pid of the process that becomes the program), for
  `sshure shell-init`.

**Why**
- With output sent to a file (`sshure wrap -- sh > log`), a `y` typed for
  a prompt nobody could see would approve.
- An earlier program can leave the terminal non-blocking; the first read
  then failed with EAGAIN and ended the wrapper. portable-pty opens the
  pty with the kernel's defaults, so the program lost `IUTF8`, a custom
  erase character and `-ixon`.
- Keys typed before raw input mode were echoed past the screen model, and
  Ctrl-C, Ctrl-\ or Ctrl-Z acted on the wrapper (a SIGINT during a slow
  registration queued a stop that hung up the program just started).
- A terminal without prompts beats a shell that does not start (owner's
  choice): with a startup file starting the wrapper, a refusal ended the
  login, a serial console being the recovery path. Applies to `su -`,
  `sudo -i`, a serial console.

**Evidence**
- `the_program_gets_the_terminals_settings`;
  `keys_typed_while_the_wrapper_registers_neither_echo_nor_signal` (reads
  the terminal's settings while a stand-in agent holds the answer);
  `a_wrapper_that_cannot_wrap_its_terminal_warns_and_runs_the_program`
  (standard output not the terminal: the warning, the program's exit
  code, the agent's socket, the program named as its own wrapper);
  `the_startup_line_on_a_terminal_sshure_cannot_wrap_runs_the_shell_once_more`
  (a relative `XDG_RUNTIME_DIR`: the startup file runs twice, not in a
  loop); `a_program_that_cannot_be_started_is_reported_once`.
- Checked by hand: a nested wrapper ran after a Perl one-liner set
  O_NONBLOCK on the terminal.

**Rejected**
- Earlier: the wrapper refused to start on any failed check; replaced
  because a refusal under a startup file ended the session.
- A "could not start" exit code with a startup hook that does not `exec`:
  a shell process above every wrapper, and the rule in three scripts.
- Full raw mode first with notices written with `\r\n`: it ties the
  notices' text to the terminal's mode.

**Open**
- No test for a resize during start-up or the window before raw mode:
  each is a few system calls wide.

## How the wrapper ends

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- Only the program's exit ends serving it. A thread waits for the
  program; the pty reader then takes what is left (polling the pty first
  moves output still on its way into the buffer, Linux 6.18
  `drivers/tty/n_tty.c`, `n_tty_poll` calls `tty_buffer_flush_work`) and
  stops once nothing more is readable, so a background job holding the
  pty (`set -m; sleep 60 &`) does not keep the wrapper open. The pty
  closing (end of file or EIO) only ends reading; a program that closes
  its terminal but keeps running still gets prompts and is waited for.
- One rule reads both the terminal and the pty (`read_chunk`): EINTR is
  retried; end of file and EIO are the other side closed (Linux 6.18
  `n_tty_read`: a pty master whose other side closed reads EIO, a
  terminal that was hung up reads end of file). Any other error is a
  failure.
- How the wrapper ends is one value, `Ended` (`ProgramExited`,
  `TerminalGone`, `Stopped(signal)`, `Failed(error)`), sent as
  `Event::Ended`. Exhaustive matches beside it give the refusal reason
  for open and waiting requests (`refusal_reason`), whether the program
  still runs and the terminal is handed back (`program_still_runs`), and
  whether the terminal is still there to wait for replies
  (`terminal_still_there`). Every way out of the event loop, errors
  included, refuses the open requests with the reason.
- `Session::end` takes a prompt still up down and shows the output held
  during it. On every way out but the program's exit the wrapper hands
  the terminal back (`release_from_program`, "The drawing state"). The
  program's writer holds its own copy of the pty master's descriptor.
- When the program has exited or a stop signal came and the terminal
  still owes a reply (`Session::reply_due`), the wrapper reads the
  terminal on in raw mode (`wait_for_due_replies`) until the replies have
  come, the terminal goes, a stop signal comes, or `DUE_REPLY_WAIT` (10 s)
  passes; then it warns after leaving raw mode. Keys typed meanwhile are
  dropped; requests that come are refused with the reason the wrapper
  ended (or sent to the askpass by the agent, "Which callers a terminal
  asks"). Every way out but `TerminalGone` waits.
- When a request's thread cannot start, the wrapper reads the request,
  refuses it with "starting a thread for the request: <error>" (logged
  by the agent), and takes the next request; it writes nothing to the
  terminal.
- A killed program's exit code: portable-pty 0.9.0 reports a program
  killed by a signal as code 1 (`lib.rs` line 224), so the wrapper then
  exits 1.
- A failed read of the terminal's size on SIGWINCH ends the wrapper with
  that error, while serving and during the ending wait alike.

**Why**
- portable-pty's `MasterPty::take_writer` writes a newline and the
  end-of-file character into the pty when dropped (portable-pty 0.9.0
  `src/unix.rs`, `Drop for UnixMasterWriter`), so a wrapper that ended
  with the program running typed an Enter nobody typed and a half-typed
  command could run.
- Waiting for due replies (owner's choice, "wait sounds good"): a program
  that exits within one round trip of a query would otherwise leave the
  reply to the parent shell as typed text. The usual exit has every reply
  already and does not wait. How others do it: Neovim sends DA1 at every
  exit and reads until its reply, up to `EXIT_TIMEOUT_MS` 1000
  (`src/nvim/tui/tui.c`, PR 32151); kitty's kittens do the same with 2 s
  (`tools/tui/loop/run.go`, `do_roundtrip_to_terminal`); vim, with a
  request pending, sleeps 100 ms and then `tcflush`es its input
  (`src/term.c`, `stoptermcap`); fish 4.9.3 waits up to 10 s for DA1 at
  start (`src/input/decode.rs`, `LONG_READ_TIMEOUT`). The bound: no
  project measured one; 10 s is fish's, set after 2 s proved too short
  over SSH (fish-shell issues 11841, Windows Terminal, and 12571,
  Terminal.app at login), where the late reply showed up as typed text.
- A thread that cannot start costs one refused request, as in the agent
  (owner's choice). Reading the request first: closing a Unix stream with
  data unread makes the peer's read fail with ECONNRESET before it
  reaches the reply (Linux 6.18 `net/unix/af_unix.c`,
  `unix_release_sock`).

**Evidence**
- `a_program_that_closes_its_terminal_is_still_waited_for`;
  `a_wrapper_stopped_by_a_signal_hands_back_the_main_screen` (checks the
  reason names the signal);
  `a_wrapper_that_ends_types_nothing_into_the_program`;
  `a_wrapper_whose_program_exits_at_once_waits_for_the_terminals_replies`
  (without the wait the parent shell's line holds the 20 bytes of replies
  in every run); `after_the_end_reads_count_off_the_replies_due`;
  `a_request_whose_thread_cannot_start_is_refused_and_the_next_is_asked`
  (lowers the running wrapper's `RLIMIT_NPROC` to one with `prlimit`;
  skipped as root, who is not held to it, setrlimit(2)).

**Rejected**
- `tcflush` at exit (vim's): it discards only what has arrived, not a
  reply still crossing a slow link, and throws away keys typed for the
  parent shell. A new DA1 at every exit (Neovim's): a round trip for
  every exit when sshure knows which replies are due.
- Earlier: not waiting at exit, because a terminal that never answers
  would keep the wrapper from exiting and a time limit had no source;
  replaced once the bound had one (fish's) and a never-answering
  terminal costs only the bound.
- Earlier: a request thread that could not start ended the wrapper (it
  guarded a listener the wrapper no longer has); replaced because it hung
  up the person's shell over one request. A message on the terminal
  instead: it would draw over the program and the model.
- Splitting `wrap::run` into more helpers for readability alone.

**Open**
- A background job that keeps writing to the terminal after the program
  exits (`yes > /dev/tty &`) keeps the wrapper passing its output until
  the job stops (`read_program_output`'s doc says so): the kernel's
  count of waiting bytes (`TIOCINQ`, Linux 6.18 `drivers/tty/n_tty.c`
  line 2500) covers the line discipline's buffer but not the flip
  buffers behind it `[unverified]`, so the wrapper cannot drain only what
  was written before the exit.
- A terminal that never answers costs every quick exit the 10 s bound.
- Not covered by a test: the ending wait stopping at the first typed
  read, and a request refused during the ending wait.

## Where a program's requests go without prompts

Decided: 2026-12-21; last changed: 2026-12-21.

**What**
- `wrap::program_agent::agent_for_program` gives the program a
  `ProgramAgent`: a registered terminal's socket, or `SessionSocket`, which
  is `Inherited` (a wrapped terminal's socket already set), `Forwarded`
  (a forwarded agent) or `Agent` (the agent's own socket), always
  a socket.
- One rule decides where requests go without prompts of their own, for
  shells (`shell-init`) and for a program the wrapper
  runs without prompts alike (`SessionEnv::session_socket`): a wrapped
  terminal's socket already in `SSH_AUTH_SOCK` is kept while it is
  there; else a forwarded agent; else the agent's own socket.
  `SessionEnv::here()` reads `SSH_CONNECTION` and `SSH_AUTH_SOCK`, and
  whether a file is at that path, once (`AuthSock`: unset, gone or
  present); `session_socket_or_no_agent` adds the case of no socket
  directory, over the private `forwarded_agent`; `session_socket_here` reads
  it for this process once, and `shell-init` decides both whether to
  wrap and which socket to set from that one value. `NoAgent` holds why there is no socket
  directory; displayed, it ends the wrapper's sentence ("fail
  (SSH_AUTH_SOCK is unset)"). The reason is printed once, before it:
  `wrap::run` reads the socket directory once, and when that fails it is
  the reason the program runs unwrapped.
- A forwarded agent: in an SSH session (`SSH_CONNECTION` not empty) whose
  `SSH_AUTH_SOCK` is set and is outside sshure's socket directory
  (`SocketDir::contains`; so the backend's socket, which never asks, is
  not taken for one), the agent is kept, and the wrapper gives it to its program without
  registering the terminal and without a word. `shell-init` does not
  wrap a shell in such a session (when `SessionEnv::session_socket` keeps `SessionSocket::Forwarded`):
  the wrapper could show no prompt there, and where it cannot wrap (no
  usable runtime directory) it would print a notice at every login.
  Owner's choice ("this is good"). Test:
  `the_startup_line_leaves_a_shell_with_a_forwarded_agent_alone`.
- When registering fails (no agent, not an sshure agent, no reply in
  time), the wrapper prints the reason and that this terminal has no
  prompts, and runs the program with the socket that rule gives. When it
  cannot wrap the terminal at all, `run_unwrapped` says so, and the
  program gets the same, or no `SSH_AUTH_SOCK` without a usable runtime
  directory. Inside a wrapped terminal (`sshure wrap -- sh > log`, or
  `TERM=dumb`), the program so keeps that terminal's socket, which asks
  there about the programs its wrapper started.

**Why**
- The person sits at the machine the agent was forwarded from, and that
  agent asks there; a terminal on this host would ask about keys that are
  not here. Home Manager's `sshAuthSock` keeps a forwarded socket under
  the same condition (home-manager `modules/misc/ssh-auth-sock.nix`);
  owner's choice.
- Silently (owner's choice, "we should not bother users"): keeping the
  forwarded agent is what a person who ran `ssh -A` wants, the line came
  at every login, and when the local terminal is wrapped its prompts
  still show in the same window, so "no prompts in this terminal" read as
  false.
- The agent's own socket rather than another inherited one: requests
  then fail until the agent runs and are asked in the askpass window
  after; they never reach a backend unasked. A socket not sshure's could
  be another agent that asks nobody; sshure's own always ask someone, so
  a wrapped terminal's is kept. One rule for shells and for the
  wrapper's programs (owner's choice, "we need to have one consistent
  rule"); before, the wrapper always gave the agent's own socket.

**Evidence**
- `in_an_ssh_session_the_program_keeps_the_forwarded_agent` (the screen
  holds only the program's output; fails with the rule turned off);
  `without_an_agent_the_program_runs_with_the_agents_own_socket_and_a_warning`;
  `session_socket`'s and `program_agent`'s unit tests
  (`a_program_without_prompts_in_a_wrapped_terminal_keeps_its_socket`,
  `a_failed_registration_in_a_wrapped_terminal_keeps_its_socket`);
  `a_program_run_without_prompts_keeps_the_wrapped_terminals_socket`
  (`tests/wrap.rs`, with `TERM=dumb`). Turning the kept-socket rule off
  fails these.

**Rejected**
- Replacing a forwarded agent with this host's sshure: it would ask on
  this host about the wrong keys.
- Rewording the forwarded-agent line to say where requests go: still a
  line at every login.
- Earlier: without an agent the wrapper did not start; replaced because a
  terminal without prompts beats no shell (owner's choice).
- Narrowing "forwarded" to the path sshd makes: it departs from Home
  Manager's rule the owner chose, and the path is sshd's choice
  `[unverified]`.
- Reading the socket directory into `SessionEnv`: the directory is
  given where a decision needs it.

**Open**
- Any `SSH_AUTH_SOCK` set in an SSH session counts as forwarded, as in
  Home Manager: one a login script sets for a local agent (an old
  gpg-agent line) is kept silently, without prompts; the person debugs
  that themselves (owner's choice).
- A sshure socket inherited into an SSH session (tmux started inside one)
  is not forwarded; a wrapped terminal's that is still there is kept, as
  anywhere.
- An agent that ends after a terminal registered leaves the program
  running; its terminal socket is gone, so `ssh` says it cannot reach the
  agent.
- The wrapped and unwrapped programs set the variable in two places,
  since they are built with different command types (portable-pty's
  `CommandBuilder`, std's `Command`) that share no trait; what to set is
  decided once (`program_env`), and a helper over both would need a
  trait or closures for a four-line loop.

## Shell startup: `sshure shell-init`

Decided: 2026-12-21; last changed: 2026-12-22.

**What**
- `shell-init` decides and `wrap` carries out (owner's question,
  2026-12-22): `shell-init` holds the rule for whether a shell runs
  inside a wrapper, and where its requests go; `sshure wrap` runs the
  program it is given and checks only that it can draw prompts on its
  terminal (one terminal on both ends, a `TERM` that draws prompts, a
  registration with the agent), running the program without prompts
  when it cannot. `shell-init` uses the wrapper's own check
  (`draws_prompts`) rather than restating it, so it does not restart a
  shell into a wrapper that would run it without prompts.
- `sshure shell-init <sh|bash|zsh|fish|nu> [--wrap <shell pid>]` prints one
  line the shell evaluates (`eval "$(sshure shell-init bash --wrap $$)"`;
  fish: `eval (sshure shell-init fish --wrap $fish_pid | string
  collect)`): with `--wrap`, when the rule says so, `exec` of the wrapper
  with the shell and its arguments; otherwise the line setting
  `SSH_AUTH_SOCK` by the session-socket rule, or unsetting it when there
  is no agent. Every word is quoted for its shell. The `exec` runs the
  same command in every shell (`shell_init::wrap_argv`).
- Nushell cannot evaluate code a command prints, so `shell-init nu`
  prints a JSON record, `{"exec": [...] | null, "SSH_AUTH_SOCK": "..." |
  null}`, and the nushell lines (the `nu` template) act on it: `exec`
  with the list spread (nushell 0.117.0 runs `exec` from `config.nu` and
  replaces the process, measured), else set or hide the variable. JSON
  text is UTF-8 (RFC 8259, 8.1), so a path that is not is an error
  there. The lines go first in `config.nu`, read when nushell is
  interactive; `$nu.pid` is the shell's pid. Test:
  `the_startup_line_wraps_nushell_once`; `tests/session_socket.rs`
  reads the socket from the record.
- Of `session_socket` and `shell_init`, only `shell_init::print` and
  `shell_init::Shell` are public, for the command line, with
  `shell_syntax` (its `Syntax`) and `wrapped_terminal` (the variable
  names, for the tests); the rest is `pub(crate)`, so unused code is
  warned about. `socket_dir` and `terminal_protocol` follow the same
  rule: public only what the integration tests use.
- When `shell-init --wrap` cannot read the shell or find its own program,
  it still prints the line setting `SSH_AUTH_SOCK`, so the shell does
  not keep an inherited agent that does not ask. It says why by the
  same rule as a missing agent (`session_socket::say_to_a_person`: on
  standard error when that is a terminal). Test:
  `shell_init_that_cannot_read_the_shell_still_sets_the_socket` (nothing
  said on a pipe).
- The startup lines are templates in `nix/startup-lines.json`, filled in
  by one Nix function (`nix/startup-line.nix`) that the Home Manager
  module and `checks.modules` both call, and by the same rule in the
  shell-startup tests, which run them
  (`tests/shell_init.rs`, `startup_line`), and `checks.modules` finds in
  `docs/manual-setup.md`, so the lines written and shown are the ones
  tested. The tests name the marking variables through
  `wrapped_terminal`'s constants.
- The wrap rule is one pure function, `shell_init::wrap_command`, over
  the shell (`ShellProcess`) and what its session decides
  (`SessionWrapping`: a person opted out, the session keeps a forwarded
  agent, or wrapping is allowed, with the still-running wrapper the
  environment names, if any; `session_wrapping` reads it, from the same `session_socket_here`
  value that sets the socket). A shell is wrapped when its session allows it; the
  shell's standard input and output are one terminal (the same device,
  as the wrapper requires); the still-running wrapper the environment
  names (`SSHURE_WRAPPER_PID`, `running_wrapper_here`) is not among the
  shell's parents (`Ancestry::started_by` over `proc::ancestry`, the agent's
  rule for which terminal asks; see the bullet on one wrapper in each
  line of processes); its arguments only make it
  interactive or a login shell (`-i`, `-l`, `-il`, `--login`,
  `--interactive`), and are passed on; it is not a login shell on a text
  console; its program is still an executable file at its path. A login
  shell starts again as one (`-l` added for one a login program named
  `-zsh`; "The Home Manager module" has why). `/proc` is read in `shell_process`,
  `proc::ancestry`, `terminal_device_at` and `running_wrapper_here` only; the command line is
  split by `proc::arguments`, as for the agent's "Asked by" chain, but
  the shell's own process gone is an error here, where the agent shows a
  caller gone as an empty command line. A tmux server leaves the process
  tree of the wrapper it started in (it detaches with `daemon`, tmux
  commit 24721d9 `proc.c`, `proc_fork_and_daemon`), so a pane's shell is
  wrapped too. A program in a pane not on screen waits for its
  answer until the pane is shown (keys reach only the shown pane); the
  guide names this cost (owner's choice). A person opts out with
  `SSHURE_NO_WRAP` (`wrapped_terminal::NO_WRAP_VARIABLE`, set and not
  empty): `shell-init` then only sets `SSH_AUTH_SOCK`; for a tmux server,
  `set-environment -g`, which new panes inherit (tested with tmux 3.8).
  Owner's choice; Lig has the same kind of switch (`LIG_DISABLE`, Lig
  commit fca2eb7 `shell/pre.bash`). Test:
  `the_startup_line_leaves_a_shell_that_opted_out_alone`. Rejected: not wrapping when
  `TMUX` or `STY` is set; the tmux server detaches (`daemon`), so pane
  programs would descend from no wrapper and every request would go to
  the askpass, refused without a desktop.
- `shell-init` leaves a shell whose `TERM` cannot show a prompt as it
  is (`draws_prompts`, the wrapper's own rule), so a `dumb` terminal is
  not wrapped and gets no warning at every shell. Test:
  `a_dumb_terminal_is_not_wrapped`.
- The mark a wrapper gives its program (`SSHURE_WRAPPER_PID`), reading
  it (`running_wrapper_here`), and
  which terminal a descriptor or a name is (`terminal_device`,
  `terminal_device_at`) live in `wrapped_terminal`, which the wrapper and
  `shell-init` share; quoting for sh and fish lives in `shell_syntax`,
  which `shell-init` and the agent's announcement share.
- Terminals are compared by device number, `wrapped_terminal::terminal_device`
  (`TIOCGDEV`): the shell's standard input against its output, and the
  wrapper's standard input against its output. A terminal opened as
  `/dev/tty` (`xargs -o bash`) has
  `/dev/tty` as its name and 5:0 as its `st_rdev`, but `TIOCGDEV` gives
  the terminal it stands for (Linux 6.18 `drivers/tty/tty_io.c`,
  `tty_ioctl`, `real_tty`; measured under `script`: 34817 for both the
  `/dev/tty` descriptor and `/dev/pts/1`). Test:
  `the_startup_line_leaves_a_shell_reading_the_wrapped_terminal_as_dev_tty`.
- One wrapper in each line of processes: a shell is not wrapped when
  the wrapper its environment names still runs and is among its parents
  (`wrap_command`). This replaces the rule that left a shell only on the
  terminal a still-running wrapper named (`SSHURE_WRAPPED_TTY`, now
  removed with its only reader). A program between the wrapper and the
  shell that runs the shell on a pty of its own, and starts from the
  shell's startup when the shell is not on its pty, made the old rule
  loop: Lig starts from `.zshrc` when `$LIG_TTY != $TTY` (Lig commit
  fca2eb7 `shell/pre.zsh`), sshure's line runs before it from `.zshenv`,
  and each saw a pty not its own and started the other again, so the
  terminal never reached a shell prompt; a reproduction with util-linux
  `script` standing in for Lig started 123 wrappers in 6 s. The program `sshure wrap` runs unwrapped
  takes its place, so it is its own wrapper. When the shell's parents
  cannot all be read (the walk stops at an unreadable parent,
  `WalkEnd::Unread`: `hidepid`, a `sudo`) while a wrapper runs that is
  not among those read, the shell is not wrapped
  (`WrapDecision::CannotTell`), and `shell-init` says why: the wrapper
  could be among those hidden. The walk records where it stopped, so a
  shell entered into a pid namespace (`nsenter`), whose parent pid reads
  0, counts as fully read; deriving that from the last pid being 1 got
  it wrong (review, 2026-12-22). This holds only while the wrapper's own
  `/proc` directory is visible: a shell of another user (`su other`)
  under `hidepid=2` does not see it, so it counts no wrapper as running
  and is wrapped. With `hidepid=1` or `2` the first process's files are
  closed to other users (proc(5), man-pages 6.20), so the walk does not
  read them: a parent pid of 1 ends it at the top (`proc::FIRST_PROCESS`,
  whose parent pid reads 0 in its namespace), and a tmux pane's shell is
  still wrapped. Tests:
  `the_startup_line_leaves_a_shell_a_pty_program_inside_the_wrapper_started`
  (fails before this rule, with a new wrapper started each time),
  `the_startup_line_wraps_a_shell_a_wrapper_named_did_not_start`, and
  `shell_init`'s unit tests.
  - Cost: a terminal window started from a wrapped shell (`alacritty &`)
    is not wrapped, and its programs are asked in the terminal it was
    started from ("Which callers a terminal asks", the `xterm &`
    bullet); `setsid -f` starts it outside that process tree. The guide
    names this.
  - Cost: GNU screen's windows are not wrapped. Its backend (`SCREEN`)
    is a child of the client started in the wrapped shell (measured with
    screen 5.0.3: window ← `SCREEN` ← `screen` ← shell), so the outer
    wrapper asks while attached, and after a detach the backend has left
    the wrapper's tree and its windows' requests go to the askpass. The
    old rule wrapped each window. Accepted (owner's choice, 2026-12-22):
    no rule tells screen from Lig, which look the same while attached.
    `screen -dmS` starts the backend with the first process as its
    parent (measured), so its windows are wrapped; the guide lists this
    with tmux's hidden-pane wait under its known limitations.
  - Mature tools guard against nesting by their own variable or terminal:
    tmux refuses only with `TMUX` set and the client's terminal one of
    its own panes (tmux commit 24721d9 `server-client.c`,
    `server_client_check_nested`); screen's snippets use `STY`, zellij's
    autostart `ZELLIJ`, Lig `LIG_TTY` with exemptions by variable
    (`LIG_DISABLE`, `INSIDE_EMACS`, `MC_SID`; Lig issue #66 added the
    last, for Midnight Commander's subshell on its own pty). None walks
    the process tree; Lig's fish startup alone also checks its direct
    parent against `LIG_PID` (`shell/pre.fish`).
  - Rejected: a variable alone (set once, never cleared), since a tmux
    server copies the environment and its panes would go unwrapped, every
    request to the askpass; Lig's direct-parent check, since Lig sits
    between the wrapper and the shell; the session or process group,
    which a pty program gives the shell anew; finding the process that
    holds the shell's pty master (`/proc/*/fdinfo`), which reads every
    process's descriptors and still takes a terminal window started from
    a wrapped shell for the wrapper's; a cap on nesting depth, since one
    wrapper per line of processes already ends it.
- The session-socket rule (`SessionEnv::session_socket`, the one rule in
  "Where a program's requests go without prompts"): an `SSH_AUTH_SOCK`
  that is a wrapped terminal's socket and is still there (an
  agent that ends removes every terminal's socket and link, and an agent
  that starts removes the sockets a killed one left, which refuse
  connections (`listening::remove_dead_terminal_sockets`; links stay,
  as they lead to the agent's socket), so a tmux pane opened after a
  restart is not given a dead path); else a forwarded agent in an SSH
  session; else the agent's own socket; with no absolute runtime directory, no socket, and the reason
  goes to standard error only when that is a terminal (exit 0).
- With no agent the nushell lines (the `nu` template, which the module
  writes and `docs/manual-setup.md` shows) hide the variable.
- The agent replies to a registration only once the terminal's socket
  and everything it serves with are ready, so a wrapper never gives its
  program a socket the agent then drops.
- The shell passes its pid because the rule reads the shell's standard
  output (`/proc/<pid>/fd/1`): a shell that forked for `$(...)` would
  leave the pipe as its child's output. fish evaluates the line with
  `eval`, not `| source`: under `source` the `exec` got the pipe as
  standard input and the wrapper refused.
- Manual setup without Home Manager: the same lines in each shell's
  startup file (`docs/manual-setup.md`), and a one-shot service running
  `dbus-update-activation-environment --systemd
  SSH_AUTH_SOCK=%t/sshure/agent.sock` (dbus 1.16.4 takes `VAR=VAL`, its
  `--help`).

**Why**
- One startup call decides both wrapping and `SSH_AUTH_SOCK` (owner's
  choice): shells already ran a command at startup, so the wrap rule
  moved into Rust behind the same call, with one home and unit tests at
  no extra process.
- The rule lives in `shell-init`, not in `wrap`, because only it runs
  while the shell's own process is there to read: its arguments (`-c`,
  `--rcfile`, `-l`), its program and its parents. After `exec` the
  shell's command line is gone, a "leave it" would mean starting the
  shell a second time, and a sshure that cannot run would close the
  terminal; `eval "$(...)"` fails safe, the shell going on.
- A shell given a command (`bash -ic cmd`) or an rcfile (`nix develop`)
  would run it twice if started again.
- A tmux server started in a wrapped terminal keeps
  `SSHURE_WRAPPER_PID` after that wrapper ends, and the kernel can give
  the pid to another process; only a running wrapper among the shell's
  parents leaves the shell, so a pane is wrapped either way, unless the
  pid now belongs to the shell or a process between the pane and it
  (`script` in a pane).
- After an upgrade replaces a running shell's program, its
  `/proc/<pid>/exe` reads `<path> (deleted)` (fish's `status fish-path`
  the same), and a wrapper that cannot start it closed the terminal.
- The reason on standard error only at a terminal (owner's choice, "sounds
  good"): a person starting a shell sees it; a zsh or fish script under
  cron, which runs the line too, stays quiet, as with Home Manager's own
  ssh-agent, whose shell code says nothing (home-manager
  `modules/services/ssh-agent.nix`). The failure still shows where the
  agent is used: `ssh-add` says it cannot reach one (OpenSSH 10.6p2
  `ssh-add.c:946`); `ssh` says so only in its debug output
  (`sshconnect2.c`, `get_agent_identities`).
- With no runtime directory sshure cannot listen, so an inherited socket
  there is not sshure's; no `SSH_AUTH_SOCK` (or an empty one, nushell) is
  no agent to OpenSSH (OpenSSH 10.6p2 `authfd.c:129`).

**Evidence**
- `shell_init`'s unit tests (over `wrap_command` and `rendered`) and
  `session_socket`'s; `tests/session_socket.rs` (a forwarded agent
  without a runtime directory prints the socket and nothing on standard
  error; the reason told at a test terminal, nothing on a pipe; each
  fails with the other choice); `the_startup_line_wraps_bash_once`,
  `the_startup_line_wraps_fish_once`,
  `the_startup_line_wraps_a_zsh_login_shell_once`,
  `the_startup_line_leaves_a_shell_given_a_command_alone`,
  `the_startup_line_wraps_a_terminal_whose_wrapper_has_ended`,
  `the_startup_line_leaves_a_shell_whose_program_is_gone_alone`,
  `the_startup_line_on_a_terminal_sshure_cannot_wrap_runs_the_shell_once_more`
  (each sources the line from the shell's own startup file);
  `the_program_gets_the_terminals_socket_and_not_the_inherited_one` runs
  the rule inside `sshure wrap`; `checks.session-socket` runs the
  module's bash, fish and nushell (0.117.0) code over its cases. Mutations
  fail: wrapping under a live wrapper (1 unit and 5 wrap tests),
  arguments ignored, a deleted program ignored.

**Rejected**
- Earlier: opt-in shell hook scripts (`shell/sshure.sh`, `shell/sshure.fish`)
  that `exec`ed the wrapper, and a login snippet (`shell/sshure-env.sh`)
  that babelfish 1.2.1 translated for fish; replaced because the rule was
  written in several scripts, tested only by running shells, and the fish
  translation changed meanings (a failed command substitution and
  `test -z` on an unset variable). Both scripts are removed.
- Earlier: `sshure session-socket` placed by Home Manager's `sshAuthSock`;
  replaced so one call also decides wrapping. It then stayed for
  nushell alone, printing the socket, and nushell was never wrapped;
  removed when `shell-init nu` took its place (owner's request,
  2026-12-22).
- `exec sshure shell-init` from the startup file, with no `eval` (owner's
  question): the shell's arguments are gone after `exec`, every shell
  left unwrapped would start twice, and a failure closes the terminal.
- Moving the wrap rule into `sshure wrap`: the same costs.
- A separate subcommand for the wrap rule: a process more per
  interactive shell.
- Checking that the wrapper is the parent of the shell's session leader:
  exact, but the shell had to parse `/proc/<pid>/stat` (whose second
  field may hold spaces) in sh and fish; now moot in Rust, the live-pid
  check stays.
- Quiet everywhere (a person at a shell would not learn why); loud
  everywhere (mail from every cron run of a zsh or fish script).

**Open**
- `argv[0]` is not kept (owner's choice; a login shell keeps its login
  status through `-l` instead, "The Home Manager module"), so a shell restricted by
  its name (`rbash`, a link to bash) is started again unrestricted; bash
  applies its restrictions only after the startup files run (bash
  manual, "The Restricted Shell") `[unverified]` for the order.
- A bash login shell runs sshure twice (`.profile`, then `.bashrc` from
  `.bash_profile`); the binary runs wherever the lines are placed
  (every zsh, every fish, bash login shells), unless the session keeps a
  forwarded agent.
- With `shellHook`, `.bashrc` runs `sshure shell-init` before its
  interactive check, so a non-interactive bash that reads `.bashrc` (the
  one sshd starts for `scp`, `rsync` or git over SSH, when bash is built
  to read it there `[unverified]`) runs sshure once too. Its input is not
  a terminal, so it is not wrapped and only `SSH_AUTH_SOCK` is set.
- If the ended wrapper's pid has been given to another process, the pane
  is still skipped `[unverified]`: how soon Linux reuses pids under the
  configured `pid_max`.
- `the_startup_line_leaves_a_shell_given_a_command_alone` failed once in
  about thirty runs with no message; it now prints the exit status and
  the screen, and the harness now reads the program's output to its end
  after the exit, a likely cause `[unverified]: not reproduced`.

## The Home Manager module

Decided: 2026-12-21; last changed: 2026-12-21.

**What**
- The flake has `homeManagerModules.default` (`nix/modules/home-manager.nix`)
  and no NixOS module. Options: `services.sshure.{enable, package,
  backend, shellHook, askpass}`. `backend` is one tagged value
  (`lib.types.attrTag`): `{ program }` or `{ socket }`, as
  `agent::Backend`; default OpenSSH's `ssh-agent`. `shellHook` (default
  off) makes interactive bash, zsh, fish and nushell start inside the wrapper.
- It runs `sshure agent` as a user service (`Restart=on-failure`, wanted
  by `default.target`, `KillMode=mixed`, systemd.kill(5), systemd 262.2:
  SIGTERM to the main process only), installs the package, and writes the
  shells' startup lines as the first sshure line each shell runs (bash
  `.profile` and, with `shellHook`, `.bashrc`; zsh `envExtra`; fish
  `shellInit`; nushell: the front of `config.nu`, ahead of the parts Home Manager writes from `settings`, `configFile` and `extraConfig`), plus a `set-SSH_AUTH_SOCK` one-shot unit that
  runs `dbus-update-activation-environment --systemd SSH_AUTH_SOCK`, so
  programs started by systemd or D-Bus get the socket; mirrored from
  home-manager `modules/misc/ssh-auth-sock.nix` (the flake's pinned
  input).
- Another module that enables `sshAuthSock` (`services.ssh-agent`,
  gpg-agent's SSH support, ssh-tpm-agent, yubikey-agent,
  proton-pass-agent) fails an assertion naming it. With `shellHook` on
  and none of bash, zsh, fish and nushell managed (`programs.<shell>.enable`), the
  module warns (home-manager `modules/programs/bash.nix`,
  `zsh/default.nix`, `fish.nix` write init text only then).
- With `askpass` set, the unit's `SSH_ASKPASS` is a script that reads
  `DISPLAY`, `WAYLAND_DISPLAY` and `XAUTHORITY` from `systemctl --user
  show-environment` on each call and runs the askpass (path quoted with
  `lib.escapeShellArg`), as nixpkgs' `askPasswordWrapper`
  (`nixos/modules/programs/ssh.nix`) does for ssh-agent; it exports only
  when there is something to export, since `export` alone prints the
  environment. With no `askpass`, the unit has
  `UnsetEnvironment=SSH_ASKPASS` (systemd.exec(5), systemd 262.2).
- The module needs Home Manager 26.11 or later, the first release with
  `sshAuthSock.enable` (release-26.05's `modules/misc/ssh-auth-sock.nix`
  has only `sshAuthSock.initialization`; both branches fetched on
  2026-12-21). On an older one evaluation stops with an assertion that
  says so (`options ? sshAuthSock.enable`), since the check for a
  second agent setting `SSH_AUTH_SOCK` reads that option.
- A switch that updates sshure restarts the agent, which ends
  `ssh-agent`, its keys and every wrapped terminal's socket (owner's
  choice, as Home Manager's own `services.ssh-agent` sets no
  `X-SwitchMethod`, home-manager `modules/services/ssh-agent.nix`); the
  guide says to add keys again and reopen terminals.
- Login shells (owner's choice, option C of three): with `shellHook`,
  the line that starts the shell again inside the wrapper is the first
  sshure line each shell runs, before its own startup: zsh `.zshenv`
  (`envExtra`, `mkBefore`), which every zsh reads first; bash `.profile`
  (`profileExtra`, `mkBefore`), which Home Manager's `.bash_profile`
  sources first and in which only the session variables come before it,
  and `.bashrc` for a bash that is not a login shell; fish `shellInit`,
  which config.fish runs before `loginShellInit` and
  `interactiveShellInit`. A login shell starts again as one (`-l`, added
  for one a login program named `-zsh`; `shell_init::Login`), so its
  login files after the line run once, inside the wrapper, with its
  login status (`logout`, logout files, `[[ -o login ]]`). Files the
  shell reads before the line run in both shells: `/etc/zshenv`;
  `/etc/profile` and `/etc/profile.d` for bash (bash manual, "Bash
  Startup Files"); fish's `conf.d` snippets, which fish reads before
  `config.fish` (measured, fish 4.9.3) and where Home Manager puts
  `programs.fish.plugins` (home-manager `modules/programs/fish.nix`,
  pinned input); and `/etc/fish/config.fish`. The earliest file is the
  only place where a login shell's login files run once: from `.zshrc` a
  login zsh has run `.zprofile` already, so it would run it again (with
  `-l`) or lose its login status (without). Cost: every zsh, scripts and
  `zsh -c` too, runs `sshure shell-init`, which only sets
  `SSH_AUTH_SOCK` for them (about 3 ms a run, release build, 50 runs,
  measured 2026-12-21); owner's choice to keep it rather than skip
  non-interactive shells. A login shell on a text
  console (`/dev/tty1` to `/dev/tty63`) is not wrapped
  (`shell_init::on_text_console`): a desktop is started from there,
  and inside the wrapper its programs would ask on a console no longer
  shown. `.profile` is sh, and other login shells read it too: one of
  another shell starts again as itself, with `-l`, which dash, mksh,
  ksh, yash and busybox sh accept (each ran `-l -c 'echo ok'`, from the
  nixpkgs registry entry, 2026-12-21); another sh `[unverified]`. Sources: OpenSSH 10.6p2 `session.c` `do_child` (sshd names a
  login shell `-shell` and sets `SSH_TTY`); Linux 6.18
  `Documentation/admin-guide/devices.txt` (consoles are major 4, minors
  1 to 63; serial ports from 64); home-manager `modules/programs/bash.nix`,
  `zsh/default.nix`, `fish.nix` (pinned input); zsh manual,
  "Startup/Shutdown Files".

**Why**
- sshure is a per-user service and needs nothing from the system, so a
  NixOS module only duplicated the user one (owner's choice).
- The service starts with `default.target`, before the desktop exports
  `DISPLAY`, and the askpass inherits the agent's environment.
- Without `KillMode=mixed`, systemd sent SIGTERM to sshure and the
  backend both, and a backend that ended first made sshure exit with an
  error, recorded as a failure.
- Home Manager's other agents set `SSH_AUTH_SOCK` through `sshAuthSock`,
  whose code runs after `sshure wrap` has set it.

**Evidence**
- `checks.modules` (`nix/checks.nix`) evaluates a Home Manager home with
  sshure on: the unit's `ExecStart` (this package's agent with
  `--backend` OpenSSH's `ssh-agent`), `KillMode=mixed`, `SSH_ASKPASS`
  running the askpass (with `/made up/askpass`, which fails without the
  quoting) or unset, the `set-SSH_AUTH_SOCK` service, the conflict with
  `services.ssh-agent` and with yubikey-agent, each refused with sshure
  on and allowed with it off, the shell lines only with
  `shellHook`, and the warning coming and going. Home Manager throws on
  any failed assertion when its config is read (`modules/default.nix`
  `moduleChecks`), so the check compares sshure on and off.
- Home Manager is a flake input only for that check; it follows the
  flake's nixpkgs.
- `homeWith` turns off Home Manager's nixpkgs release check (home-manager
  `modules/home-environment.nix`, `enableNixpkgsReleaseCheck`) and fixes
  `home.stateVersion`, so a flake update between releases does not
  change the warnings the checks compare. The plain home has none, and
  `shellHook` without a managed shell gives sshure's own warning,
  matched by its text (the check fails when the text changes).
- Check `login-startup` (`nix/check-login-startup.sh`) runs a login
  bash, zsh and fish as a login program starts them (`-bash`, `-zsh`,
  `-fish`), in a pty: each runs its login startup exactly once, inside
  the wrapper (so the shell inside is a login shell); it fails when the
  restart does not add `-l`. `shell_init`'s unit test
  `a_login_shell_starts_again_as_one_except_on_a_text_console` (fails
  without the console rule); `tests/shell_init.rs`
  `a_zsh_named_a_login_shell_is_wrapped_as_one`,
  `a_fish_named_a_login_shell_is_wrapped_as_one`.

**Rejected**
- Not wrapping login shells: an SSH login without a forwarded agent
  would get no prompt (its requests refused, or waiting in an askpass
  window nobody sees).
- Wrapping per host from the client (`RemoteCommand exec sshure wrap --
  zsh -l` with `RequestTTY yes`): per host, and `ssh host cmd` then
  fails (OpenSSH 10.6p2 `ssh.c`, "Cannot execute command-line and
  remote command").
- Earlier: wrapping after a login shell's login startup (end of
  `.zlogin`, fish `interactiveShellInit`, `.bashrc`) and starting it
  again without login status: settings the login files made without
  exporting them were lost, logout files never ran, and `logout` and
  login checks failed; replaced by the above.
- Lig's way (commit fca2eb7, `shell/pre.zsh`): wrapping from `.zshrc`
  and starting a login shell again with `--login`, which runs its
  login files twice, once before the wrapper and once inside.
- Earlier: a NixOS module beside the Home Manager one, sharing options,
  with assertions on the system's agents (`programs.ssh.startAgent`,
  `programs.gnupg.agent.enableSSHSupport`,
  `services.gnome.gcr-ssh-agent.enable`, on by default with GNOME's
  keyring: nixpkgs `nixos/modules/services/desktops/gnome/gcr-ssh-agent.nix`)
  and `askpass` defaulting to `programs.ssh.askPassword`; replaced by the
  Home Manager module alone (above).
- `X-SwitchMethod=keep-old`: it leaves an update unapplied until a
  manual restart.
- Earlier: `SSH_AUTH_SOCK` in `home.sessionVariables`, then in
  `home.sessionVariablesExtra` (home-manager
  `modules/home-environment.nix`, the `hm-session-vars.sh` text), then
  through `sshAuthSock`'s own lines, where another agent failed evaluation
  with "conflicting definition values" (nixpkgs `lib/options.nix`,
  `mergeEqualOption` for `str`);
  replaced because a wrapped shell's startup files pointed it back at the
  agent's own socket, and then by `shell-init` (owner's choice).

**Open**
- The module cannot see the system's agents
  (`programs.ssh.startAgent`, `services.gnome.gcr-ssh-agent`); the guide
  tells NixOS users to turn them off. `askpass` has no default.
- Not done: a NixOS VM test that starts the service (needs KVM, and
  `nix flake check` would fail without it; owner: not needed).

## Build, packaging, CI and release

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- Dev shell (`flake.nix`): rustup, Zig, the `cc` linker, pkg-config and
  the tools the tests run (`nix/package.nix` defines `testTools` once,
  used for `nativeCheckInputs` and, through `passthru.testTools`, by the
  dev shell). `rust-toolchain.toml` pins Rust 1.100.0 with clippy,
  rustfmt, rust-analyzer and rust-src. Commands run as
  `nix develop -c ...`.
- Package (`nix/package.nix`, wired by `flake.nix`; checks in
  `nix/checks.nix`): `rustPlatform.buildRustPackage` with the Rust
  version in `rust-toolchain.toml` through rust-overlay
  (`fromRustupToolchain`, profile `minimal`, with clippy and rustfmt for
  the checks and without rust-src). With rust-src, rustc writes the
  standard library's panic locations compiled into sshure as paths into
  it rather than `/rustc/<hash>` (RFC 3127; rust-lang/rust PR 129687,
  Rust 1.83), and the package kept the whole toolchain (1.3 GiB);
  `disallowedReferences = [ toolchain ]` fails the build if it does
  again. The dev shell's rustup still installs rust-src for
  rust-analyzer. Rejected: `--remap-path-prefix` or
  `remove-references-to` (patch the effect, keep the cause); nixpkgs'
  own `rustPlatform` (not the pinned version).
  libghostty-vt is built by its `vendored` build script from the 1.1.0
  release tarball and the Zig packages published beside it
  (`libghostty-vt-1.1.0-deps.tar.gz`), fetched by Nix and handed over as
  `GHOSTTY_SOURCE_DIR` (a writable copy) and `GHOSTTY_ZIG_SYSTEM_DIR`, so
  the build downloads nothing; the version is named once
  (`ghosttyVersion`). The zig setup hook's phases are off (`dontUseZig*`).
  `aws-lc` is a build input because nixpkgs builds `aws-lc-sys` (pulled in
  by the `vendored` feature's HTTPS client, unused here) against the
  system library. `installPhase` installs `target/<target>/release/sshure`
  alone. Building runs the test suite in the sandbox. Its source is only
  what the build and tests read (`lib.fileset`: `Cargo.toml`,
  `Cargo.lock`, `src`, `tests`, `nix/startup-lines.json`), so an edit
  to the docs or the Nix files rebuilds nothing (owner's choice).
- `nix flake check` runs every check in `nix/checks.nix`, each described
  there once; the other docs point there.
- CI (`.github/workflows/ci.yml`) runs `nix flake check
  --print-build-logs` on x86_64 and aarch64 Linux, on pushes and pull
  requests that touch a path it lists (each file a check reads among
  them); `push` and `pull_request` share one path
  list through a YAML anchor (GitHub changelog, 2025-09-18, "Actions: YAML
  anchors and non-public workflow templates"; actionlint 1.7.12 accepts
  it). Its checkout keeps no token.
- Release (`.github/workflows/release.yml`), following the owner's other
  repositories: on a published release, check the tag against
  `Cargo.toml`, build with cargo on Ubuntu 22.04 for x86_64 and aarch64
  with a smoke test, and attach `sshure-vX.Y.Z-<arch>-linux.tar.gz` with
  its `.sha256`. Zig 0.17.1 comes from `mlugg/setup-zig` (libghostty-vt
  1.1.0 needs Zig 0.17: `build.zig.zon`, `src/build/zig.zig`). The build
  job is read-only with `persist-credentials: false` and hands its
  tarballs to a `publish` job, which alone can write and runs no build.
- Every action is pinned by commit with its tag in a comment
  (`actions/checkout` v7.0.1, `mlugg/setup-zig` v2.2.1,
  `cachix/install-nix-action` v31.11.1, `actions/upload-artifact` v7.0.2,
  `actions/download-artifact` v8.0.2; looked up with `git ls-remote`);
  `docs/RUNBOOK.md` says how to move a pin.

**Why**
- libghostty-rs at `2ebb50d` does not compile with Rust 1.99.1
  (`crates/libghostty-vt/src/error.rs` line 41 returns an `Infallible` as
  `Error`), which nixpkgs had (nixos-unstable and master, 2026-12-20);
  libghostty-rs's own flake builds with 1.100.0. The owner asked for
  rustup in the dev shell; rustup from nixpkgs runs the toolchains it
  downloads on NixOS (rustc, clippy, rustfmt and rust-analyzer 1.100.0
  ran). A Nix build cannot use rustup; rust-overlay reads the same
  `rust-toolchain.toml`, so both use one version. nixpkgs' libghostty-vt
  (1.0.2) is older than the 1.1.0 the bindings target.
- The default install (nixpkgs `cargo-install-hook.sh`) first copies the
  whole release directory, including the vendored libghostty-vt build;
  it ran out of space on a machine with 2 GB free in the build directory.
- One command is the whole check, the same on a laptop and in CI, and the
  Nix build already runs the integration tests in its sandbox.
- The release is not the Nix package: that links the Nix store's glibc
  (`ldd` shows `libgcc_s` and `libc` from `/nix/store`; libghostty-vt is
  static). It runs no tests: Ubuntu 22.04's OpenSSH 8.9 cannot make the
  ML-DSA keys they use; CI runs them with the flake's OpenSSH.
- `actions/checkout` keeps the token in the git config unless
  `persist-credentials: false` (v7.0.1 `action.yml`, default true), and a
  build runs every dependency's build script; a moved tag would run other
  code where release assets can be written.

**Evidence**
- `nix build .#default` runs the unit and integration tests in the
  sandbox; the source tarball's sha256 matches the one pinned in
  libghostty-vt-sys `build.rs` (`e6bc7f12…`). The binary is statically
  linked against libghostty-vt and dynamically against glibc and libgcc
  only.
- `checks.fmt` fails on a misformatted file; `ghostty-version` was
  checked both ways; `zig-version` failed with the pin set to 0.17.0.
  The workflows were checked with `actionlint`.

**Rejected**
- nixpkgs' rustc (too old); rust-overlay in the dev shell (the owner
  chose rustup; the package uses it).
- crane (one more input for no gain); linking nixpkgs' libghostty-vt
  without `vendored` (version mismatch); letting the build script
  download (no network in the sandbox).
- Separate CI steps for `cargo test` and `cargo clippy` outside Nix: a
  second way to set up the toolchain, Zig and libghostty-vt.

**Open**
- The toolchain lives in `~/.rustup` (about 750 MB) outside Nix. A cold
  build compiles libghostty-vt with Zig (about 1.5 to 3.5 min).
- libghostty-vt 1.1.0's build reads its version from git in its source
  directory and panics when HEAD carries a tag other than its own
  (`src/build/Config.zig`, "tagged releases must be in vX.Y.Z format
  matching build.zig"). The build script unpacks that source under the
  target directory, so a build inside this repository at a release tag
  fails (the first v0.1.0 release run did). The release workflow builds
  with `CARGO_TARGET_DIR` under `RUNNER_TEMP`, outside the checkout;
  a local build at a tag needs the same. The Nix build has no `.git`.

## Lints

Decided: 2026-12-22.

**What**
- `Cargo.toml` `[lints.clippy]` turns on `clippy::pedantic` as warnings
  (`cargo clippy -- -D warnings` makes them errors), less the lints
  below, and two lints from `clippy::nursery` by name:
  `redundant_clone` and `needless_pass_by_ref_mut`.
- A finding that is wrong at one place is kept with
  `#[expect(lint, reason = "…")]` there, not `allow`: clippy then
  reports the suppression once it is no longer needed.

**Why**
- The pedantic lints that stay found real things: arguments taken by
  value and never consumed, unchecked casts, `filter_map(..).next()`.
- Left out, each for its reason:
  - `doc_markdown`: wants backticks around words in prose, such as
    names of programs.
  - `missing_errors_doc`, `missing_panics_doc`, `must_use_candidate`:
    the library is the binary's, read with its code, and has no other
    users.
  - `similar_names`, `items_after_statements`: style the code uses on
    purpose (`rows`/`cols`; a helper next to its one use).
  - `wildcard_imports`: the tests' `use super::*`.
  - `unnecessary_debug_formatting`: `{:?}` on a path quotes it and
    escapes control characters, which a message printed to a terminal
    needs.

**Rejected**
- All of `clippy::nursery`: clippy calls the group unfinished. Of its
  153 findings 93 were `use_self` and 20 `redundant_pub_crate`, which
  argues against the `pub(crate)` the code uses on purpose.
- `significant_drop_tightening`: both its findings in `src/` were wrong.
  `SpareDescriptor::refuse_one` holds the lock across `accept` and the
  reopen, so the spare is given up and opened again under one lock; the
  terminal reader holds stdin's lock for its thread's life.

## Docs for users and developers

Decided: 2026-12-21; last changed: 2026-12-22.

**What**
- `README.md` is the front page (owner's request, after the layout of
  mature open-source projects): what sshure does and why, the prompt, a
  few features, install, basic use, what it does not protect against,
  and links. The flake URL is `github:yuxqiu/sshure` (owner's answer).
- `docs/guide.md`: the Home Manager options, other SSH agents, which
  terminals show prompts (`shellHook`, opting out, wrapping by hand),
  where other requests are asked, and the limits a user meets.
- `docs/manual-setup.md`: setup without Nix, the shell lines by hand.
  `docs/DEVELOPMENT.md`: building, testing, layout, and "Smaller limits"
  (shell integration marks, tmux answering `CSI c`, `ssh-add -c`).
  `docs/RUNBOOK.md`: commands for checks by hand, the package and
  releases. This file: why.
- The docs list shells and commands once and point to the entry that
  lists them, rather than copying lists that then drift.

**Why**
- The README had too much detail for users: setup details, where
  desktop apps and forwarded agents are asked, and the options read as
  reference docs, not a front page (owner).

## How the tests are built

Decided: 2026-12-20; last changed: 2026-12-21.

**What**
- The code is a library (`src/lib.rs`); `src/main.rs` is only the command
  line. Integration tests use the library for what the subcommands share
  rather than restating it; `AGENTS.md` ("Layout") lists the modules
  they use. Integration tests that check the request wire format
  keep raw writes and reads.
- `sshure wrap` runs under a test pty read back through a libghostty-vt
  terminal that answers queries as a real one does (an `OnPtyWrite`
  handler). `Wrapped::wait_for_exit` (`tests/common/mod.rs`) takes in the
  wrapper's output while it waits, so the test terminal answers then
  too, shows the screen if the wait times out, and ends with
  `Screen::read_to_end` (output until the reader sees the pty's end,
  within `DEADLINE`). Every wait has the 10 s `DEADLINE`, polled every
  10 ms (`POLL`, a check interval on which no result depends). The
  wrapper runs against a stand-in agent (`common::StandInAgent`) or a
  real `sshure agent`.
- `sshure agent` runs in front of a real `ssh-agent` with throwaway keys
  made by `ssh-keygen` (`tests/common/agents.rs`: `dir_with_key`,
  `ssh_add` with the whole argument list, `sign_request`,
  `Agents::public_key_blob`, `Agents::fingerprint_of`,
  `Agents::backend_socket`; the fixture waits for `ssh-agent`'s
  `SSH_AUTH_SOCK=` line, as the agent does, since the socket file exists
  before `listen`). Signing uses `ssh-keygen -Y sign`.
- The state a prompt must leave unchanged is the tests' own list
  (`OBSERVED_EXTRAS`, `Screen::state`), without character sets, which
  are checked by what they print. Requests in unit tests come from one
  made-up request (`terminal_protocol::tests::made_up_request`); agent
  tests exchange messages through `agent_exchange` with named message
  numbers.
- Hand-run checks: `tests/full_screen_program.rs` (a real full-screen
  program at 120x40 with the caller's environment, minus
  `SSH_CONNECTION`) and `tests/claude_code.rs` (Claude Code signing
  through the prompt; `docs/RUNBOOK.md`, "Check signing from Claude
  Code").
- Test-only code lives in `#[cfg(test)] mod tests`, shared across modules
  as `pub(in crate::...)` from the owning tests module.

**Why**
- AGENTS.md: integration tests drive the real thing. A terminal that only
  answered while the test read the screen left fish 4.9.3 holding `exit`
  past the deadline: fish asks for the cursor position and device
  attributes at each new prompt and holds typed keys until the answer
  (`src/reader/reader.rs`, `NewPrompt` query; `src/input/decode.rs`,
  `enqueue_event`); `the_startup_line_wraps_fish_once` failed in about one
  run of three (5 failures in 12 runs; 25 passes after the fix).
- `catch_up` takes only what the reader thread already has, so output
  written just before the exit could still be on its way.

**Evidence**
- `removing_every_key_is_asked_once_and_refusing_keeps_them` failed in
  the Nix sandbox when the second prompt came up before the shell's
  output it waited for (the prompt holds the program's output, by
  design), and could take the first prompt, not yet taken down, for the
  second; it now waits for the logged refusal and for the first prompt
  to be gone before pressing Enter (10 and 5 passing runs).
- One unexplained timeout of that test after the key-list change (passed
  in 8 runs alone and 10 runs of the agent tests) `[unverified]: cause`.

**Rejected**
- Sharing the full-screen check's pty setup with `Wrapped::start`: it
  runs at a fixed size with the caller's environment, unlike the others.
- Sharing `only_child` in `tests/agent.rs` with `agent::caller`, which is
  private to the agent and not shared protocol.

**Open**
- The Claude Code checks use the owner's Claude account, so they are
  re-run by the owner (HANDOFF).
- The `RLIMIT_NPROC` test is skipped as root.

## Code structure

Decided: 2026-12-20; last changed: 2026-12-22.

**What**
- Decisions are plain functions without I/O, tested directly; the I/O
  layers stay thin (AGENTS.md). Hold only state that cannot be derived; a
  choice is one enum. Owner's ask: fewer states, general readable APIs
  rather than one per case.
- "An answer, or the caller hung up first" is one type,
  `poll::Awaited<T>`: what `await_answer` saw (`()`), the askpass's
  output (`Vec<u8>`), and how asking a person ended (`Verdict`); owner's
  choice.
- Wrapper: `Session<C>` is generic over the reply handle; each open
  request keeps its client (`OpenRequest::client`), and
  `Effect::Reply(C, Verdict)` carries it; the id (`RequestId`) stays for
  `client_gone`, and session tests use the id as the handle. `Session`
  holds `DueReplies` and lends it to `TerminalInput`; the alternate
  screen's state is `AlternateScreen { Free, NotFree }`. The wrapper's
  threads are `src/wrap/threads.rs` (pty reader `PtyReader`, the writer
  to the program, `write_to_program`, terminal reader, program exit, and
  the signal thread, which reads the terminal's
  new size and sends it with `Event::Resized`); `mod.rs` keeps setup and
  the event loop. Serving and the ending wait handle events through one
  exhaustive `handle` match over `(Event, Phase)`, which does no I/O: it
  returns the effects, or how the wrapper ends, and the loops carry them
  out (a request refused while ending is an `Effect::Reply` too).
  `Phase` is `Serving | Ending { reason }`. The prompt's layout is not
  kept: `Session::layout` lays the request out at the model's size when
  needed, as every resize redraws the prompt. A prompt's paused state is
  one `Paused { waiting, held_output, resized }`. The queries and due replies are
  `wrap/replies.rs`; key routing is `wrap/keys.rs`, and cutting a read
  into pieces `wrap/keys/pieces.rs`. The prompt's look, its notice and
  its drawing are `wrap/prompt.rs`, its layout for a screen size
  `wrap/prompt/layout.rs`, and measuring, cutting and wrapping its text
  `wrap/prompt/text.rs`. Where a program's
  requests go is `wrap/program_agent.rs`. The crate has four `unsafe`
  blocks, each with its `SAFETY` comment: `wrap::master_fd` borrows the
  pty master's descriptor for as long as the master is borrowed; the
  `TIOCGDEV` call in `wrapped_terminal::terminal_device`, which the
  wrapper and `shell-init` share; `SO_PEERCRED` in `agent::peer`; and
  the backend's `pre_exec` in `agent::backend`.
- `/proc/<pid>/cmdline` is split one way, `proc::arguments` (an empty
  argument is kept), for the "Asked by" chain (`caller::argv`) and for
  the shell `shell-init` starts again, so `bash -l ''` is left alone
  rather than wrapped as `bash -l`. Test:
  `arguments_are_split_at_null_bytes_and_empty_ones_kept`.
- `terminal_protocol::send_request` takes a `ConfirmRequest` and
  `ShownRequest` is not serializable, so the request is sent as the agent
  read it and the wrapper makes it shown text once
  (`a_sent_request_is_read_as_shown_text_once`). `ShownRequest` derefs to
  `ConfirmRequest`, so the types alone do not stop the agent sending a
  shown request: `a_terminal_gets_each_argument_escaped_once` does.
- The variables `sshure wrap` gives its program, wrapped or not, are one
  pure function, `wrap::program_env` (`SSH_AUTH_SOCK`, set or removed,
  and always `SSHURE_WRAPPER_PID`, which `shell-init` reads), applied to
  the pty's command and to the unwrapped `exec` alike. Test:
  `the_program_gets_the_agent_and_the_wrappers_process`.
- A process's ancestry, whether a wrapper started it, and whether a
  `/proc` read failed because the process is gone live in `proc`, so
  the agent (which terminal asks) and `shell-init` (which shell is
  wrapped) share one rule. `proc::ancestry` returns an `Ancestry`: the
  pids and where the walk stopped (`WalkEnd::Top` or `Unread`), and
  `Ancestry::started_by` answers `StartedBy::Wrapper`, `Other` or
  `CannotTell`; each caller decides with a `match` what a walk that left
  parents out means. `shell_init::wrap_command` returns a
  `WrapDecision` (`Leave`, `Restart`, `CannotTell`); `wrap_line` turns
  `CannotTell` into the message.
- `SessionEnv::session_socket` stays beside `session_socket_or_no_agent`:
  folding it in would trade a function that cannot fail for an
  `expect`.
- Agent: `ClientSocket`, `Caller`, `Action<K>`, `agent::listening`, and
  `agent::message` and its tests private to the agent. `key_type::find`
  says whether a key is a certificate as `KeyForm { Plain, Certificate }`.
- `terminal_protocol` keeps the transport (registering, passing request
  streams, the request's reading and writing) and re-exports the request
  vocabulary, which is `terminal_protocol/request.rs`.
- Small enums replace bools in key routing: `Routes` (`Nowhere`,
  `HeldOnly`, `ToProgram`) and one `Option<Carried>` for the bytes held
  from the read before.

**Why**
- The map from request id to stream in the I/O layer, kept in step with
  the session by an `expect`, and pass-through methods on `TerminalInput`
  were state held twice. A new event handled in one loop and forgotten in
  the other could not be caught.

**Evidence**
- The suite passes with expectations unchanged after each change.
  Mutations fail: waiting requests not refused at the end (1 test), a
  reply handle dropped unanswered (7), the ending wait not counting off
  replies (3), a prompt clearing tab stops (23), a late reply sent to the
  program (4), a sent piece sent again (3), no size guard on Yes (1).
  `a_resize_with_a_prompt_up_lays_it_out_again_and_reaches_the_program`
  fails without the pty resize or without the session's; the `wrap`
  unit tests `an_ending_wrapper_refuses_a_request_for_its_reason` and
  `an_ending_wrapper_stops_waiting_when_the_terminal_is_gone` fail when
  the ending phase drops a request or ignores its end.

**Rejected**
- Splitting `wrap/prompt.rs` into style and chain modules: the layout
  moved to `prompt/layout.rs` instead (thermos review, 2026-12-22), which
  brought the file under 1000 lines; the chain rows share the layout's
  widths and stay with it.
- Keeping the prompt's layout (`session::View`) as a cache: nothing
  measured needed it; the layout runs again only when Yes is typed.
- `RequestId` as a newtype; a helper for writing every refusal (now
  `terminal_protocol::answer`); returning `Result` instead of closures where a
  single caller decides.
- Keeping `ProgramAgent` in `Wrapped` instead of `channel:
  Option<UnixStream>` (review round 87): the `Option` is the
  registration itself, and the one match on it both starts the thread
  that receives requests and chooses `Prompts`, so the two cannot part.

## Review rounds

Decided: 2026-12-20; last changed: 2026-12-21.

- 107 review rounds (thermos, each in a fresh session) found 522
  issues, each checked in the code before it was fixed or recorded.
  Rounds 1 to 84 had entries of their own ("Fixes from review round 1"
  to "84", and "Review round 42"), which were folded into the subjects
  above, which keep every current rule, source,
  test, rejected alternative and open item they recorded. Which round
  found what is not kept here; `docs/SESSION_LOG.md` records each
  session.
- Later rounds add to the subject entries (a rule, its evidence, a
  rejected alternative or an open item) rather than writing new
  per-round entries.
