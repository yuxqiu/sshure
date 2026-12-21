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
   added and the prompts in open terminals.

   To keep a backend you run yourself, use
   `--backend-socket <its socket>` in place of `--backend`.

3. Point your programs at sshure: in your shell's profile, put
   `export SSH_AUTH_SOCK="$(sshure session-socket)"` (fish:
   `set -gx SSH_AUTH_SOCK (sshure session-socket)`). The command prints
   `$XDG_RUNTIME_DIR/sshure/agent.sock`, but keeps a wrapped terminal's
   own socket, which `sshure wrap` set before the shell read its profile,
   and an agent forwarded into an SSH session (`ssh -A`).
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

4. Start your terminals inside `sshure wrap`, as the README describes,
   or have your shell do it: source `shell/sshure.sh` (bash, zsh) or
   `shell/sshure.fish` from this repository early in your shell's
   interactive setup, with `@sshure@` replaced by the binary's path.
   `sshure wrap` wraps a terminal when its input and output are the same
   terminal, with a size of at least one row and one column, and
   `XDG_RUNTIME_DIR` is set to an absolute path. Otherwise (as under
   `su -` or on a serial console), or without `sshure agent` running, it
   warns and runs the shell without prompts.
