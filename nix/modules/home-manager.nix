# Home Manager: `sshure agent` as a user service, and `SSH_AUTH_SOCK`
# pointing at it in the session.
{ defaultPackage }:
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.sshure;
  sshure = lib.getExe cfg.package;
  # The line a shell's startup file runs (`sshure shell-init`): it sets
  # SSH_AUTH_SOCK, and with `wrap` first starts an interactive shell again
  # inside `sshure wrap`, given the shell's own process id (../startup-line.nix,
  # whose lines the integration tests run too). fish's is an `eval` of a
  # command substitution: piped into `source`, an `exec` would start the
  # wrapper with the pipe as its standard input.
  startupLine = import ../startup-line.nix { inherit lib; };
  init = shell: wrap: startupLine { inherit sshure shell wrap; };
  # The service starts before the desktop session exists, so the askpass
  # takes the display from systemd's user environment, where the session
  # puts it, each time it runs (as nixpkgs' `askPasswordWrapper` in
  # nixos/modules/programs/ssh.nix does for ssh-agent).
  askpassWithDisplay = pkgs.writeShellScript "sshure-askpass" ''
    if display=$(${lib.getExe' pkgs.systemd "systemctl"} --user show-environment \
      | ${lib.getExe pkgs.gnugrep} -E '^(DISPLAY|WAYLAND_DISPLAY|XAUTHORITY)='); then
      eval export $display
    fi
    exec ${lib.escapeShellArg cfg.askpass} "$@"
  '';
in
{
  options.services.sshure = {
    enable = lib.mkEnableOption "sshure, an SSH agent that asks before every use of a key";

    package = lib.mkOption {
      type = lib.types.package;
      default = defaultPackage pkgs;
      defaultText = lib.literalMD "sshure built from this configuration's `pkgs`";
      description = "The sshure package.";
    };

    backend = lib.mkOption {
      type = lib.types.attrTag {
        program = lib.mkOption {
          type = lib.types.str;
          description = ''
            A backend agent for sshure to start, run as
            `<program> -D -a <socket>`, as OpenSSH's `ssh-agent` takes it.
          '';
        };
        socket = lib.mkOption {
          type = lib.types.str;
          description = "The socket of a backend agent that is already running.";
        };
      };
      default.program = lib.getExe' pkgs.openssh "ssh-agent";
      defaultText = lib.literalExpression ''{ program = lib.getExe' pkgs.openssh "ssh-agent"; }'';
      description = "The agent that holds the keys and signs, behind sshure.";
    };

    shellHook = lib.mkEnableOption ''
      starting interactive bash, zsh and fish shells inside `sshure wrap`,
      so every terminal (and tmux pane) shows the prompts without setting
      its command. A shell a running `sshure wrap` started already (even on
      a pty of its own), or that was started with a command or an rcfile,
      is left as it is. It goes into the startup files of the shells Home
      Manager manages (`programs.bash`, `programs.zsh`, `programs.fish`); a
      shell set up outside Home Manager runs `sshure shell-init` itself
      (docs/manual-setup.md)'';

    askpass = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = ''
        The program that asks in a desktop window (`SSH_ASKPASS`) about
        requests from programs outside wrapped terminals. With none, those
        requests are refused. It gets the desktop's display from systemd's
        user environment.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    # SSH_AUTH_SOCK where and when Home Manager's own option for agents
    # sets it (home-manager `modules/misc/ssh-auth-sock.nix`, `sshAuthSock`):
    # early in every shell's startup, and in systemd's and D-Bus's
    # activation environment. sshure's rule keeps a forwarded agent and a
    # wrapped terminal's own socket, so it needs none of that module's
    # guards. Another module that sets SSH_AUTH_SOCK through it
    # (services.ssh-agent, gpg-agent's SSH support, ...) is refused below.
    #
    # With `shellHook`, the line is the first sshure line each shell runs,
    # and starts an interactive shell again inside the wrapper before its
    # own startup (`sshure shell-init`: a login shell starts again as one,
    # so its own login files run once, inside the wrapper, while system
    # files and fish's conf.d, read before the line, run in both shells;
    # one on a text console is left alone). The shell inside runs the line again, which
    # then only sets SSH_AUTH_SOCK.
    programs = {
      # .profile, which bash's login shells read first through
      # .bash_profile (home-manager `modules/programs/bash.nix`:
      # `.bash_profile` sources .profile, then .bashrc; `profileExtra`
      # follows only the session variables in .profile). Other shells'
      # login shells read it too, and some display managers: the line is
      # sh, and a login shell of another shell starts again as itself.
      bash.profileExtra = lib.mkBefore (init "sh" cfg.shellHook);
      # .bashrc, read by every interactive bash before its interactive
      # setup (`bashrcExtra` precedes the `$-` check): it wraps a bash
      # that is not a login shell, which reads no .profile.
      bash.bashrcExtra = lib.mkIf cfg.shellHook (lib.mkBefore (init "bash" true));
      # .zshenv, which every zsh reads first (zsh manual,
      # "Startup/Shutdown Files"; home-manager
      # `modules/programs/zsh/default.nix` writes `envExtra` there).
      zsh.envExtra = lib.mkBefore (init "zsh" cfg.shellHook);
      # config.fish runs `shellInit` before `loginShellInit` and
      # `interactiveShellInit` (home-manager `modules/programs/fish.nix`).
      fish.shellInit = lib.mkBefore (init "fish" cfg.shellHook);
    };
    # config.nu, which nushell reads when it is interactive, after env.nu
    # (nushell book, "Configuration"). Home Manager writes config.nu's text
    # from parts in order: `environmentVariables`, completions,
    # `settings`, `configFile`, `extraConfig`, aliases (home-manager
    # `modules/programs/nushell.nix`), so the line goes before them all
    # rather than into `extraConfig`.
    home.file = lib.mkIf config.programs.nushell.enable {
      "${config.programs.nushell.configDir}/config.nu".text = lib.mkBefore (init "nu" cfg.shellHook);
    };
    systemd.user.services.set-SSH_AUTH_SOCK = {
      Unit = {
        Description = "Sets SSH_AUTH_SOCK in the D-BUS daemon and systemd";
        Before = [ "sshure.service" ];
      };
      Service = {
        Type = "oneshot";
        ExecStart = pkgs.writeShellScript "set-SSH_AUTH_SOCK" ''
          ${init "sh" false}
          ${pkgs.dbus}/bin/dbus-update-activation-environment --systemd SSH_AUTH_SOCK
        '';
      };
      Install.WantedBy = [
        "default.target"
        "sshure.service"
      ];
    };
    assertions = [
      {
        # The check below needs it, and it is absent before Home Manager
        # 26.11.
        assertion = options ? sshAuthSock.enable;
        message = "services.sshure needs Home Manager 26.11 or later (the sshAuthSock.enable option).";
      }
      {
        assertion = !(config.sshAuthSock.enable or false);
        message = "services.sshure sets SSH_AUTH_SOCK, but another module does too (sshAuthSock.enable, set by services.ssh-agent, gpg-agent's SSH support and the like); turn that agent off.";
      }
    ];
    # Home Manager writes a shell's startup file only when it manages the
    # shell (home-manager `modules/programs/bash.nix`, `zsh/default.nix`,
    # `fish.nix`, `nushell.nix`: their config is under `mkIf cfg.enable`;
    # this module's nushell line is too).
    warnings =
      lib.optional
        (
          cfg.shellHook
          && !(
            config.programs.bash.enable
            || config.programs.zsh.enable
            || config.programs.fish.enable
            || config.programs.nushell.enable
          )
        )
        "services.sshure.shellHook is on, but Home Manager manages none of bash, zsh, fish and nushell (programs.<shell>.enable), so no shell starts the wrapper; enable yours, or run `sshure shell-init` from your own startup file.";
    home.packages = [ cfg.package ];
    systemd.user.services.sshure = {
      Unit.Description = "sshure SSH agent";
      Service = {
        ExecStart = lib.escapeShellArgs (
          [
            sshure
            "agent"
          ]
          ++ (
            if cfg.backend ? socket then
              [
                "--backend-socket"
                cfg.backend.socket
              ]
            else
              [
                "--backend"
                cfg.backend.program
              ]
          )
        );
        Restart = "on-failure";
        # Stopping signals sshure alone, which takes its backend with it;
        # signalled too, a backend that ended first would make sshure end
        # with an error (systemd.kill(5), systemd 262.2).
        KillMode = "mixed";
      }
      // (
        if cfg.askpass != null then
          { Environment = "SSH_ASKPASS=${askpassWithDisplay}"; }
        else
          # None asks, even with SSH_ASKPASS in the manager's environment
          # (systemd.exec(5), systemd 262.2).
          { UnsetEnvironment = "SSH_ASKPASS"; }
      );
      Install.WantedBy = [ "default.target" ];
    };
  };
}
