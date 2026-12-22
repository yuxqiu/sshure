# sshure guide

## Home Manager options

All options live under `services.sshure`.

| Option | Default | What it does |
|---|---|---|
| `enable` | `false` | Run sshure. |
| `shellHook` | `false` | Start your bash, zsh, fish and nushell shells inside `sshure wrap`, so every terminal shows prompts. |
| `askpass` | none | The desktop program that asks about requests from outside your terminals. Without one, those requests are refused. |
| `backend` | OpenSSH's `ssh-agent` | The agent that holds your keys: `{ program = "..."; }` to start one, or `{ socket = "/path"; }` to use one that is already running. |
| `package` | this flake's | The sshure package. |

sshure runs as a user service, with `ssh-agent` behind it holding the
keys, and your sessions get it as their `SSH_AUTH_SOCK`.

When sshure is updated, Home Manager restarts it, as it does its own
`ssh-agent`. Add your keys again afterwards. Open terminals keep
working: they ask again once the new sshure is running.

### Other SSH agents

Every SSH agent sets `SSH_AUTH_SOCK`, so only one can be in charge. The
module refuses to build alongside Home Manager's own agents
(`services.ssh-agent`, GnuPG's SSH support and so on). System agents are
up to you; on NixOS, turn off `programs.ssh.startAgent` and GNOME's
`services.gnome.gcr-ssh-agent`.

## Which terminals show prompts

A terminal shows prompts when its shell runs inside `sshure wrap`.

With `shellHook = true;`, this happens on its own in every terminal and
tmux pane, for the shells Home Manager manages (`programs.zsh.enable =
true;` and so on). For a shell you configure yourself, see
[the manual setup](manual-setup.md).

Some shells are left alone:

- Shells started to run a command, such as `bash -c` or `nix develop`.
- The login shell on a text console (Ctrl+Alt+F3, say). A desktop you
  start from there would otherwise ask on a console you can't see. Type
  `zsh` (or your shell) there if you want prompts on the console.
- Shells that a terminal showing prompts started, even on a terminal of
  their own (a program like Lig, or a terminal window you open from it
  with `alacritty &`). Programs in such a window are asked in the
  terminal you opened it from. To give the window its own prompts, open
  it from your desktop, or with `setsid -f alacritty`.
- Shells you opt out: set `SSHURE_NO_WRAP=1` before the shell starts
  (`SSHURE_NO_WRAP=1 zsh`). For every pane of a tmux server, put
  `set-environment -g SSHURE_NO_WRAP 1` in your tmux configuration.
  Programs in such a shell are asked in the askpass window instead.

Without `shellHook`, put the lines from step 4 of
[the manual setup](manual-setup.md) at the top of your shell's startup
files. They follow the rules above.

If the terminal can't be wrapped, or sshure isn't running, `sshure wrap`
says so and starts your shell anyway, without prompts.

## Where requests are asked

- **In the terminal** a program was started from.
- **In its tmux pane.** See the limitations below for panes that aren't
  on screen, and for GNU screen.
- **In the askpass window** for everything a terminal's shell didn't
  start: desktop apps such as a Git client, editors that detach from the
  terminal (`code .`), background services, programs in Toolbox or
  Distrobox containers, long-lived connections (`ssh` with
  `ControlPersist`), and programs still running after you closed their
  terminal. Without a desktop, these requests are refused.
- **On your own machine, over `ssh -A`.** When you log in with a
  forwarded agent, your shell keeps using it, and the machine you came
  from asks. The prompt there names the remote host by its key, as "a
  program on the host with key …", since sshure can't see which program
  on that host asked.

## Known limitations

- tmux and GNU screen:
  - A request from a tmux pane that isn't on screen (another window, a
    detached session) waits until you go to that pane.
  - GNU screen started from a terminal (`screen`) runs inside that
    terminal's sshure, so its windows don't get prompts of their own.
    While attached, the terminal asks over screen; after you detach,
    requests from its windows go to the askpass window. Start the
    session detached (`screen -dmS work`, then `screen -r work`) to give
    each window its own prompts.
- If you've scrolled back, a prompt can appear below what you're looking
  at; check before pressing `y`.
- After a prompt over a full-screen program, images (kitty graphics,
  sixel) and double-width lines may need a redraw; Ctrl-L does it in
  most programs.
- Terminals set to draw East Asian ambiguous-width characters double
  width draw the prompt's frame too wide.
- On terminals without a spare screen to draw on, such as the Linux text
  console, a prompt clears the text that was there before sshure
  started.
- Over a connection so slow that your terminal takes more than 10
  seconds to reply, a program that exits right after it starts can leave
  text like `^[[?1049;2$y` at your next shell prompt. Press Ctrl-C to
  clear it.
