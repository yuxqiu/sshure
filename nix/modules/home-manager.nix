# Home Manager: `sshure agent` as a user service, and `SSH_AUTH_SOCK`
# pointing at it in the session. Needs Home Manager 26.11 or later, the
# first release with `sshAuthSock.enable` (release-26.05's
# `modules/misc/ssh-auth-sock.nix` has only `sshAuthSock.initialization`).
{ defaultPackage }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.sshure;
  sshure = lib.getExe cfg.package;
  # A shell hook (`shell/`) for this package, run as early as the shell's
  # interactive setup allows, so the setup runs once, inside the wrapper.
  hook =
    file:
    lib.mkBefore (
      builtins.replaceStrings [ "@sshure@" ] [ sshure ] (builtins.readFile (../../shell + "/${file}"))
    );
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
      defaultText = lib.literalMD "the sshure flake's package";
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
      its command. A shell whose terminal is wrapped already, or that was
      started with a command or an rcfile, is left as it is. It goes into
      the startup files of the shells Home Manager manages
      (`programs.bash`, `programs.zsh`, `programs.fish`); a shell set up
      outside Home Manager sources `shell/sshure.sh` or `shell/sshure.fish`
      itself'';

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
    # SSH_AUTH_SOCK as Home Manager's agents set it: in the shells' startup
    # files, skipped for a forwarded agent, and in systemd's and D-Bus's
    # activation environment (home-manager `modules/misc/ssh-auth-sock.nix`).
    # `sshure session-socket` keeps a wrapped terminal's own socket, which
    # the startup files run inside `sshure wrap` would otherwise replace.
    # Another agent that sets these too (services.ssh-agent, gpg-agent's
    # SSH support, ...) is a conflicting definition of the same options.
    sshAuthSock = {
      enable = true;
      initialization = {
        bash = ''export SSH_AUTH_SOCK="$(${sshure} session-socket)"'';
        fish = "set -gx SSH_AUTH_SOCK (${sshure} session-socket)";
        nushell = "$env.SSH_AUTH_SOCK = (^${sshure} session-socket)";
      };
      systemd.socketProviderUnit = "sshure.service";
    };
    # Home Manager writes a shell's startup file only when it manages the
    # shell (home-manager `modules/programs/bash.nix`, `zsh/default.nix`,
    # `fish.nix`: their config is under `mkIf cfg.enable`).
    warnings =
      lib.optional
        (
          cfg.shellHook
          && !(config.programs.bash.enable || config.programs.zsh.enable || config.programs.fish.enable)
        )
        "services.sshure.shellHook is on, but Home Manager manages none of bash, zsh and fish (programs.<shell>.enable), so no shell starts the wrapper; enable yours, or source sshure's shell hook from your own startup file.";
    home.packages = [ cfg.package ];
    programs = lib.mkIf cfg.shellHook {
      bash.initExtra = hook "sshure.sh";
      zsh.initContent = hook "sshure.sh";
      fish.interactiveShellInit = hook "sshure.fish";
    };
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
