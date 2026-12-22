# Setting up sshure without Nix

1. Get the binary: download `sshure-vX.Y.Z-<arch>-linux.tar.gz` from the
   GitHub releases page and check it with
   `sha256sum -c sshure-vX.Y.Z-<arch>-linux.tar.gz.sha256`. It needs
   glibc 2.35 or newer and OpenSSH's `ssh-agent`.

2. Run `sshure agent` as a systemd user service. It starts `ssh-agent`
   behind it and listens at `$XDG_RUNTIME_DIR/sshure/agent.sock`.

   `~/.config/systemd/user/sshure.service`:

   ```ini
   [Unit]
   Description=sshure SSH agent

   [Service]
   Environment=SSH_ASKPASS=%h/.local/bin/sshure-askpass
   ExecStart=/usr/local/bin/sshure agent --backend /usr/bin/ssh-agent
   Restart=on-failure
   KillMode=mixed

   [Install]
   WantedBy=default.target
   ```

   The service starts before your desktop session, so the askpass window
   takes the display from systemd's user environment each time it opens.
   `~/.local/bin/sshure-askpass` (executable):

   ```sh
   #!/bin/sh
   if display=$(systemctl --user show-environment \
     | grep -E '^(DISPLAY|WAYLAND_DISPLAY|XAUTHORITY)='); then
     eval export $display
   fi
   exec /usr/lib/ssh/ssh-askpass "$@"
   ```

   Most desktop sessions put their display there; if yours does not, add
   `systemctl --user import-environment DISPLAY WAYLAND_DISPLAY` to its
   startup. Without `SSH_ASKPASS`, requests from programs outside wrapped
   terminals are refused.

   `KillMode=mixed` stops sshure alone, which stops `ssh-agent`; a stop
   that signalled both could be recorded as a failure. Adjust the paths,
   then `systemctl --user enable --now sshure`.
   Restarting the service ends `ssh-agent`, and with it the keys you
   added; open terminals ask again once the new agent is running.

   To keep a backend you run yourself, use
   `--backend-socket <its socket>` in place of `--backend`.

3. Point your programs at sshure: early in your shell's startup files
   (bash: `~/.bash_profile` if it exists, else `~/.profile`, since a
   login bash reads only the first of `~/.bash_profile`, `~/.bash_login`
   and `~/.profile` it finds; zsh: `~/.zshenv`; fish: `config.fish`),
   put

   ```sh
   eval "$(sshure shell-init bash)"               # bash; zsh: shell-init zsh
   ```

   ```fish
   eval (sshure shell-init fish | string collect)
   ```

   For nushell, in `config.nu`:

   ```nu
   let sshure_startup = (^sshure shell-init nu | from json)
   if $sshure_startup.exec != null { exec ($sshure_startup.exec | first) ...($sshure_startup.exec | skip 1) } else if $sshure_startup.SSH_AUTH_SOCK == null { hide-env -i SSH_AUTH_SOCK } else { $env.SSH_AUTH_SOCK = $sshure_startup.SSH_AUTH_SOCK }
   ```

   Each sets
   `SSH_AUTH_SOCK` to `$XDG_RUNTIME_DIR/sshure/agent.sock`, but keeps a
   wrapped terminal's own socket, which `sshure wrap` set before the shell
   read its startup files, and an agent forwarded into an SSH session
   (`ssh -A`).
   Turn off any other agent that sets `SSH_AUTH_SOCK` (a desktop
   keyring's SSH agent, GnuPG's SSH support).

   Programs your desktop starts outside a shell (through systemd or
   D-Bus) get the agent's socket from a one-shot service,
   `~/.config/systemd/user/sshure-environment.service`:

   ```ini
   [Unit]
   Description=Give systemd and D-Bus services sshure's socket
   Before=sshure.service

   [Service]
   Type=oneshot
   ExecStart=/usr/bin/dbus-update-activation-environment --systemd SSH_AUTH_SOCK=%t/sshure/agent.sock

   [Install]
   WantedBy=default.target
   ```

   Then `systemctl --user enable --now sshure-environment`. Their
   requests are asked about in the askpass window.

4. Have your shell start inside `sshure wrap`, so its terminal shows
   prompts: use these lines in place of step 3's, as the first lines of
   your startup files, since the shell starts again before the lines
   after them run:

   - bash: first in the login file step 3 names (`~/.bash_profile` or
     `~/.profile`), and first in `~/.bashrc` (for shells that are not
     login shells);
   - zsh: first in `~/.zshenv`;
   - fish: first in `config.fish`;
   - nushell: first in `config.nu`.

   ```sh
   eval "$(sshure shell-init bash --wrap $$)"     # zsh: shell-init zsh
   ```

   ```fish
   eval (sshure shell-init fish --wrap $fish_pid | string collect)
   ```

   ```nu
   let sshure_startup = (^sshure shell-init nu --wrap $nu.pid | from json)
   if $sshure_startup.exec != null { exec ($sshure_startup.exec | first) ...($sshure_startup.exec | skip 1) } else if $sshure_startup.SSH_AUTH_SOCK == null { hide-env -i SSH_AUTH_SOCK } else { $env.SSH_AUTH_SOCK = $sshure_startup.SSH_AUTH_SOCK }
   ```

   It starts the shell again inside `sshure wrap` when it is interactive
   on a terminal that is not wrapped yet, and otherwise sets
   `SSH_AUTH_SOCK` as in step 3. A login shell starts again as a login
   shell, so your login files after the line run once, inside the
   wrapper. What the shell reads before the line runs twice: system
   files such as `/etc/profile`, and fish's `conf.d` snippets; keep
   anything that should run once out of those. A login shell
   on a text console (`/dev/tty1` and so on) is not wrapped: a desktop
   started from there would ask on a console you no longer see. A shell
   started to run a command or an rcfile (`bash -c ...`, `nix develop`)
   is left as it is.
   `sshure wrap` wraps a terminal when its input and output are the same
   terminal, with a size of at least one row and one column, and
   `XDG_RUNTIME_DIR` is an absolute path to a directory only you can
   use (mode 0700), and `TERM` is set and not `dumb`. Otherwise (as under
   `su -` or on a serial console), or without `sshure agent` running, it
   warns and runs the shell without prompts; the shell lines leave a
   `dumb` terminal unwrapped without a warning.
