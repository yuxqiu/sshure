{
  pkgs,
  sshure,
  # The Rust in rust-toolchain.toml (flake.nix).
  toolchain,
  # A Home Manager home with sshure on, given a module to add (flake.nix).
  homeWith,
}:
let
  inherit (pkgs) lib;
  home = homeWith { };
  # A home with nushell on, and `extra` added; and its config.nu.
  nuHomeWith = extra: homeWith (lib.recursiveUpdate { programs.nushell.enable = true; } extra);
  nuConfig = home: home.home.file."${home.programs.nushell.configDir}/config.nu".text;
  # Another agent that sets SSH_AUTH_SOCK fails the module's assertion with
  # sshure on, and passes with it off. Home Manager's `config` throws on a
  # failed assertion when any of it is read.
  refused = config: !(builtins.tryEval (builtins.seq config.home.username true)).success;
  withOtherAgent = agent: sshureOn: {
    services.${agent}.enable = true;
    services.sshure.enable = lib.mkForce sshureOn;
  };
  # The startup lines docs/manual-setup.md shows are the module's, made
  # by the same function, with `sshure` on PATH.
  startupLine = import ./startup-line.nix { inherit lib; };
  manualSetup = builtins.readFile ../docs/manual-setup.md;
  # Each line on its own, as the manual indents them in a list.
  shownInManual =
    args:
    lib.all (line: lib.hasInfix line manualSetup) (
      lib.splitString "\n" (startupLine ({ sshure = "sshure"; } // args))
    );
  manualLinesChecked = lib.all shownInManual (
    lib.cartesianProduct {
      shell = [
        "bash"
        "fish"
        "nu"
      ];
      wrap = [
        false
        true
      ];
    }
  );
  homeChecked =
    assert manualLinesChecked;
    assert refused (homeWith (withOtherAgent "yubikey-agent" true));
    assert !refused (homeWith (withOtherAgent "yubikey-agent" false));
    assert refused (homeWith (withOtherAgent "ssh-agent" true));
    assert !refused (homeWith (withOtherAgent "ssh-agent" false));
    assert !refused home;
    # SSH_AUTH_SOCK reaches systemd and D-Bus too.
    assert home.systemd.user.services ? set-SSH_AUTH_SOCK;
    # Only `shellHook` wraps, from the first startup file each shell reads.
    assert
      let
        hooked = nuHomeWith { services.sshure.shellHook = true; };
        lines = shells: [
          shells.programs.bash.profileExtra
          shells.programs.zsh.envExtra
          shells.programs.fish.shellInit
          (nuConfig shells)
        ];
      in
      lib.all (lib.hasInfix " --wrap ") (lines hooked ++ [ hooked.programs.bash.bashrcExtra ])
      && !lib.any (lib.hasInfix " --wrap ") (lines (nuHomeWith { }) ++ [ home.programs.bash.bashrcExtra ]);
    # nushell starts again inside the wrapper before the person's own
    # config.nu runs.
    assert
      let
        # Each part of config.nu Home Manager writes names "made-up".
        before = lib.head (
          lib.splitString "made-up" (
            nuConfig (nuHomeWith {
              services.sshure.shellHook = true;
              programs.nushell = {
                environmentVariables.MADE_UP = "made-up";
                settings.made-up = true;
                configFile.text = "print made-up";
                extraConfig = "print made-up";
                shellAliases.made-up = "ls";
              };
            })
          )
        );
      in
      lib.hasInfix " --wrap " before;
    assert home.warnings == [ ];
    assert lib.any (lib.hasPrefix "services.sshure.shellHook is on, but Home Manager manages none")
      (homeWith {
        services.sshure.shellHook = true;
      }).warnings;
    assert
      (homeWith {
        services.sshure.shellHook = true;
        programs.zsh.enable = true;
      }).warnings == [ ];
    assert (nuHomeWith { services.sshure.shellHook = true; }).warnings == [ ];
    home;
in
# Every check `nix flake check` and CI run, each described here once; other
# docs point here rather than list them.
{
  # Building the package runs the test suite.
  default = sshure;

  # The package's build with Clippy in place of the build, warnings
  # denied.
  clippy = sshure.overrideAttrs {
    pname = "sshure-clippy";
    buildPhase = ''
      runHook preBuild
      cargo clippy --offline --all-targets -- -D warnings
      runHook postBuild
    '';
    doCheck = false;
    installPhase = "touch $out";
  };

  # rustfmt follows `mod` declarations from each crate root.
  fmt = pkgs.runCommand "sshure-fmt" { nativeBuildInputs = [ toolchain ]; } ''
    cd ${sshure.src}
    rustfmt --check --edition 2024 src/lib.rs src/main.rs tests/*.rs
    touch $out
  '';

  # The libghostty-vt release nix/package.nix fetches is the one the locked
  # bindings name in libghostty-vt-sys build.rs. With another release the
  # build would compile the bindings against the wrong source, since
  # GHOSTTY_SOURCE_DIR bypasses the build script's own download and sha256
  # check.
  ghostty-version =
    pkgs.runCommand "sshure-ghostty-version"
      {
        vendoredCrates = sshure.cargoDeps;
        fetched = sshure.ghosttyVersion;
      }
      ''
        shopt -s nullglob
        buildScripts=("$vendoredCrates"/libghostty-vt-sys-*/build.rs)
        if [ "''${#buildScripts[@]}" -ne 1 ]; then
          echo "expected one libghostty-vt-sys build.rs in $vendoredCrates, found ''${#buildScripts[@]}" >&2
          exit 1
        fi
        locked=$(sed -n 's/^const GHOSTTY_VERSION: &str = "\(.*\)";$/\1/p' "''${buildScripts[0]}")
        if [ -z "$locked" ]; then
          echo "no GHOSTTY_VERSION line in ''${buildScripts[0]}" >&2
          exit 1
        fi
        if [ "$locked" != "$fetched" ]; then
          echo "libghostty-vt-sys in Cargo.lock builds libghostty-vt $locked, but nix/package.nix fetches $fetched." >&2
          echo "Set ghosttyVersion in nix/package.nix to $locked and update both fetchzip hashes there." >&2
          exit 1
        fi
        touch $out
      '';

  # The release workflow's Zig is the Zig the flake builds and tests with:
  # setup-zig's `version:` in .github/workflows/release.yml is the one
  # `version:` line there.
  zig-version =
    pkgs.runCommand "sshure-zig-version"
      {
        workflow = ../.github/workflows/release.yml;
        flakeZig = pkgs.zig.version;
      }
      ''
        pinned=$(sed -n 's/^ *version: *\([^ ]*\) *$/\1/p' "$workflow")
        if [ "$(printf '%s\n' "$pinned" | wc -l)" -ne 1 ] || [ -z "$pinned" ]; then
          echo "expected one version: line in $workflow, found: '$pinned'" >&2
          exit 1
        fi
        if [ "$pinned" != "$flakeZig" ]; then
          echo "release.yml builds with Zig $pinned, but the flake's nixpkgs provides Zig $flakeZig." >&2
          echo "Set setup-zig's version in .github/workflows/release.yml to $flakeZig." >&2
          exit 1
        fi
        touch $out
      '';

  # With `shellHook`, a login bash, zsh and fish started as a login program
  # starts them run their login startup once, inside the wrapper (each
  # prints `login:` and its wrapper's process there, then ends).
  login-startup =
    let
      loginLine = ''echo "login:$SSHURE_WRAPPER_PID."'';
      hooked = homeWith {
        services.sshure.shellHook = true;
        programs.bash = {
          enable = true;
          profileExtra = loginLine;
          bashrcExtra = lib.mkAfter ''if [ -n "$SSHURE_WRAPPER_PID" ]; then exit; fi'';
        };
        programs.zsh = {
          enable = true;
          # .zlogin, the last file a login zsh reads.
          loginExtra = ''
            ${loginLine}
            if [[ -n $SSHURE_WRAPPER_PID ]]; then exit; fi
          '';
        };
        programs.fish = {
          enable = true;
          loginShellInit = loginLine;
          # `exit` in config.fish only ends the file (fish's `exit` doc).
          interactiveShellInit = lib.mkAfter ''
            if set -q SSHURE_WRAPPER_PID; kill -HUP $fish_pid; end
          '';
        };
      };
    in
    pkgs.runCommand "sshure-login-startup"
      {
        nativeBuildInputs = [
          pkgs.util-linux
          pkgs.bash
          pkgs.zsh
          pkgs.fish
          pkgs.coreutils
        ];
      }
      ''
        sh ${./check-login-startup.sh} ${hooked.home-files}
        touch $out
      '';

  # The startup code Home Manager writes for sshure sets SSH_AUTH_SOCK
  # right in bash, fish and nushell, with this package's `sshure
  # shell-init`.
  session-socket =
    pkgs.runCommand "sshure-session-socket"
      {
        nativeBuildInputs = [
          pkgs.bash
          pkgs.fish
          pkgs.nushell
        ];
        bashCode = pkgs.writeText "bash-profile" homeChecked.programs.bash.profileExtra;
        fishCode = pkgs.writeText "fish-shell-init" homeChecked.programs.fish.shellInit;
        nuCode = pkgs.writeText "nushell-config.nu" (nuConfig (nuHomeWith { }));
      }
      ''
        sh ${./check-session-socket.sh} "$bashCode" "$fishCode" "$nuCode"
        touch $out
      '';

  # The Home Manager module makes a user service that runs this package's
  # agent in front of OpenSSH's ssh-agent, with an askpass that finds the
  # desktop's display, points SSH_AUTH_SOCK at it, and refuses another
  # agent that sets SSH_AUTH_SOCK (the asserts above, checked when this is
  # evaluated).
  modules =
    pkgs.runCommand "sshure-modules"
      {
        unit = homeChecked.xdg.configFile."systemd/user/sshure.service".source;
        expected = "ExecStart=${lib.getExe sshure} agent --backend ${lib.getExe' pkgs.openssh "ssh-agent"}";
        askpassUnit =
          (homeWith { services.sshure.askpass = "/made up/askpass"; })
          .xdg.configFile."systemd/user/sshure.service".source;
      }
      ''
        has_line() {
          if ! grep -qxF "$2" "$1"; then
            echo "$1 has no line $2:" >&2
            cat "$1" >&2
            exit 1
          fi
        }
        has_line "$unit" "$expected"
        has_line "$unit" "KillMode=mixed"
        # Without an askpass, none is inherited either.
        has_line "$unit" "UnsetEnvironment=SSH_ASKPASS"
        # SSH_ASKPASS is a script that runs the askpass named, quoted.
        script=$(grep -o 'SSH_ASKPASS=[^" ]*' "$askpassUnit" | cut -d= -f2)
        if ! grep -qxF "exec '/made up/askpass' \"\$@\"" "$script"; then
          echo "$askpassUnit: SSH_ASKPASS=$script does not run '/made up/askpass'" >&2
          cat "$askpassUnit" >&2
          exit 1
        fi
        touch $out
      '';
}
