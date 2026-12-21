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
  # Two agents define the string `sshAuthSock.initialization.bash`
  # differently, which throws when it is read (nixpkgs `lib/options.nix`,
  # `mergeEqualOption`, "conflicting definition values"): another agent
  # fails with sshure on and evaluates with it off.
  evaluates =
    config: (builtins.tryEval (builtins.seq config.sshAuthSock.initialization.bash true)).success;
  withOtherAgent = sshureOn: {
    services.yubikey-agent.enable = true;
    services.sshure.enable = lib.mkForce sshureOn;
  };
  homeChecked =
    assert !evaluates (homeWith (withOtherAgent true));
    assert evaluates (homeWith (withOtherAgent false));
    # SSH_AUTH_SOCK reaches systemd and D-Bus too.
    assert home.systemd.user.services ? set-SSH_AUTH_SOCK;
    assert lib.hasInfix "/bin/sshure wrap --"
      (homeWith {
        services.sshure.shellHook = true;
      }).programs.zsh.initContent;
    assert !lib.hasInfix "/bin/sshure wrap --" home.programs.zsh.initContent;
    assert
      (homeWith {
        services.sshure.shellHook = true;
      }).warnings != [ ];
    assert
      (homeWith {
        services.sshure.shellHook = true;
        programs.zsh.enable = true;
      }).warnings == [ ];
    home;
in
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
    cd ${../.}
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

  # The startup code Home Manager writes for sshure sets SSH_AUTH_SOCK
  # right in bash, fish and nushell, with this package's `sshure
  # session-socket`.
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
        nuCode = pkgs.writeText "nushell-config.nu" homeChecked.programs.nushell.extraConfig;
      }
      ''
        sh ${./check-session-socket.sh} "$bashCode" "$fishCode" "$nuCode"
        touch $out
      '';

  # The Home Manager module makes a user service that runs this package's
  # agent in front of OpenSSH's ssh-agent, with an askpass that finds the
  # desktop's display, points SSH_AUTH_SOCK at it, and conflicts with another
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
