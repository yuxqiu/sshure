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
- It appears over whatever is on screen, even full-screen programs, and
  leaves the screen as it was.
- Only keys you type answer it, never pasted text or program output.

sshure runs on Linux 5.3 or later.

## Install with Nix

You need Home Manager 26.11 or later.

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
[the manual setup](docs/manual-setup.md). Shells started to run a
command, such as `bash -c` or `nix develop`, are left alone.

**By hand:** set your terminal's command, and tmux's, to wrap your shell:

```sh
sshure wrap -- zsh
```

```
set -g default-command "sshure wrap -- zsh"
```

If a terminal can't be wrapped, or sshure isn't running, `sshure wrap`
says so and starts your shell anyway, without prompts.

**Outside terminals:** programs such as a desktop Git client are asked
about in the `askpass` window.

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

## Limitations

- sshure stops programs that use your SSH agent the normal way. It does
  not stop a program running as you that sets out to get around it, for
  example by talking to `ssh-agent` directly or by typing into your
  terminal (as `tmux send-keys` can).
- Long-lived connections (`ssh` with `ControlPersist`) and a tmux server
  keep asking in the terminal they were started from, and are refused
  once it is closed.
- If you have scrolled back and your terminal doesn't jump to new output,
  a prompt can appear out of view, and a `y` typed for something else
  would answer it.
- In terminals without 24-bit colour, a program can change the colours
  to hide the prompt.
- Some things on screen may not survive a prompt: images (kitty graphics,
  sixel) and double-width rows can need a redraw, and terminals that draw
  East Asian ambiguous-width characters double width draw the frame too
  wide.

## More

- [Setting it up without Nix](docs/manual-setup.md)
- [Development](docs/DEVELOPMENT.md): building, testing, and design
  decisions.

## License

MIT, see [LICENSE](LICENSE).
