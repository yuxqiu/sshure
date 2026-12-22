# sshure

sshure asks "are you sshure?" before anything uses one of your SSH keys.

With an AI agent or a script running in your terminal, any program you
start can quietly use your SSH agent: push to a repository, log in to a
server, sign a commit. sshure sits in front of `ssh-agent` and asks you
first, in the terminal the request came from:

```
 ╭─ sshure ─────────────────────────────────────────────────────────────────╮
 │                                                                          │
 │  Allow use of SSH key?                                                   │
 │                                                                          │
 │  Key       demo@laptop  ED25519                                          │
 │            SHA256:3f9aQm1x0pVd2Lr8u7Kc41eZbN6yTqWj5sHgFo0c41e            │
 │                                                                          │
 │  Asked by  git push origin main                                          │
 │            └─ ssh git@example.org "git-receive-pack 'demo/project.git'"  │
 │                                                                          │
 │                        [y] Allow      [n] Refuse                         │
 │                                                                          │
 ╰──────────────────────────────────────────────────────────────────────────╯
```

- Press `y` to allow or `n` to refuse.
- The prompt shows the key and the commands that asked for it.
- It appears over whatever you are doing, even full-screen programs like
  vim, on an otherwise blank screen, so nothing a program prints can sit
  beside it and mislead you. Once you answer, your screen comes back as
  it was.
- Only keys you type answer it, never pasted text or program output.

sshure runs on Linux 5.3 or later.

## Install with Nix

Requires Home Manager 26.11 or newer.

1. Add sshure to your flake's inputs:

   ```nix
   inputs.sshure.url = "github:yuxqiu/sshure";
   ```

2. Turn it on in Home Manager:

   ```nix
   imports = [ sshure.homeManagerModules.default ];
   services.sshure = {
     enable = true;
     shellHook = true;   # prompts in every terminal (see below)
   };
   ```

3. Switch, then log out and back in once.

sshure runs as a user service with OpenSSH's `ssh-agent` behind it, and
your sessions use it as their SSH agent.

**Turn off other SSH agents**, since they also set `SSH_AUTH_SOCK`. The
module refuses to build alongside Home Manager's own (`services.ssh-agent`,
GnuPG's SSH support, ...). Turn off system ones yourself, for example
`programs.ssh.startAgent` or GNOME's `services.gnome.gcr-ssh-agent` on
NixOS.

**After an update** to sshure, Home Manager restarts it, as it does its
own `ssh-agent`: add your keys again and reopen your terminals.

### Options

All under `services.sshure`:

| Option | Default | What it does |
|---|---|---|
| `enable` | `false` | Run sshure. |
| `shellHook` | `false` | Start your bash, zsh and fish shells inside `sshure wrap`. |
| `askpass` | none | A desktop window that asks about programs outside your terminals. Without one, their requests are refused. |
| `backend` | OpenSSH's `ssh-agent` | The agent that holds your keys: `{ program = "..."; }` to start one, or `{ socket = "/path"; }` to use one already running. |
| `package` | this flake's | The sshure package. |

## Get the prompt in your terminals

Prompts appear in terminals whose shell runs inside `sshure wrap`.

**Automatically:** set `shellHook = true;`. It covers every terminal and
tmux pane, for the shells Home Manager manages (`programs.zsh.enable =
true;` and so on). For a shell you configure yourself, see
[the manual setup](docs/manual-setup.md). Shells started just to run a
command, such as `bash -c` or `nix develop`, are not wrapped. Neither is
the shell you get when you log in on a text console (Ctrl+Alt+F3, say),
so a desktop you start from there doesn't ask on a console you can't
see; type `zsh` (or your shell) there to get prompts.

To keep a shell from being wrapped, set `SSHURE_NO_WRAP=1` before it
starts (`SSHURE_NO_WRAP=1 zsh`); for every pane of a tmux server, put
`set-environment -g SSHURE_NO_WRAP 1` in your tmux configuration. Its
programs are then asked in the `askpass` window, and without a desktop
their requests are refused.

**By hand:** set your terminal's command, and tmux's, to wrap your shell:

```sh
sshure wrap -- zsh
```

```
set -g default-command "sshure wrap -- zsh"
```

If a terminal can't be wrapped, or sshure isn't running, `sshure wrap`
says so and starts your shell anyway, without prompts.

**Outside terminals:** programs that a terminal's shell did not start are
asked about in the `askpass` window: a desktop Git client, an editor
started with `code .` (it detaches from the terminal), a background
service, and a program still running after you closed its terminal.

**Over `ssh -A`:** when you log in with a forwarded agent, your shell
keeps using it, so the machine you came from does the asking. That
prompt shows "a program on the host with key …" under "Asked by", with
the remote host's key fingerprint, since sshure can't see which program
there asked.

## Use

Add keys with `ssh-add` and use `ssh` and `git` as usual. You don't need
`ssh-add -c`: sshure already asks every time.

sshure also asks before keys are removed (`ssh-add -d`, `ssh-add -D`) and
before the agent is locked. To see what was refused and why:

```sh
journalctl --user -u sshure
```

### Where prompts appear

- A program you start in a terminal is asked in that terminal.
- Each tmux or screen pane asks in that pane. A program in a pane that
  is not on screen (another window, a detached session) waits for its
  answer until you look at that pane.
- Everything else is asked in the `askpass` window: apps started from
  your desktop, programs that detach from the terminal that started them
  (`code .`, a daemon), programs in Toolbox or Distrobox containers (or another
  container you gave the agent's socket), and long-lived connections
  (`ssh` with `ControlPersist`). Without a desktop, their requests are
  refused.

## Limitations

- sshure stops programs that use your SSH agent the normal way. It does
  not stop a program running as you that sets out to get around it, for
  example by talking to `ssh-agent` directly or by typing into your
  terminal (as `tmux send-keys` can).
- If you've scrolled back, a prompt can appear below what you're looking
  at; check before pressing `y`.
- In terminals without 24-bit colour, a program can change the colours
  to hide the prompt.
- After a prompt over a full-screen program, images (kitty graphics,
  sixel) and double-width lines can need a redraw (Ctrl-L in most
  programs). Terminals that draw East Asian ambiguous-width characters
  double width draw the frame too wide.
- On terminals that don't report a spare screen (such as the Linux text
  console), a prompt clears the text that was on screen before sshure
  started.
- Over a connection so slow that your terminal takes more than 10 seconds
  to reply, a program that exits right after starting can leave text like
  `^[[?1049;2$y` at your next shell prompt. Press Ctrl-C to clear it.

## More

- [Setting it up without Nix](docs/manual-setup.md)
- [Development](docs/DEVELOPMENT.md): building, testing, and design
  decisions.

## License

MIT, see [LICENSE](LICENSE).
