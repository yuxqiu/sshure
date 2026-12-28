{
  description = "sshure: an SSH agent proxy that asks before every use of a key";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    # The Rust in rust-toolchain.toml, for the package build: nixpkgs has an
    # older one (docs/DECISIONS.md, "Build, packaging, CI and
    # release").
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Only for checking the Home Manager module (nix/checks.nix).
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      home-manager,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forEachSystem =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );

      # The Rust version in rust-toolchain.toml, with Clippy and rustfmt for
      # the checks and without rust-src: with rust-src, rustc writes the
      # standard library's panic locations as paths into it, and the
      # package would keep the whole toolchain (RFC 3127; rust-lang/rust
      # PR 129687, Rust 1.83). The dev shell's rustup installs the file's
      # full list, rust-src included, for rust-analyzer.
      toolchain =
        pkgs:
        pkgs.rust-bin.fromRustupToolchain {
          inherit ((builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain) channel;
          profile = "minimal";
          components = [
            "clippy"
            "rustfmt"
          ];
        };

      # sshure built from `pkgs`, so its dependencies come from that package
      # set: this flake's own for `packages`, the user's for the Home Manager
      # module, so their overlays and pinned packages reach it. Only the
      # toolchain needs rust-overlay, which the user's set may lack.
      sshure =
        pkgs:
        pkgs.callPackage ./nix/package.nix {
          toolchain = toolchain (pkgs.extend rust-overlay.overlays.default);
        };
    in
    {
      packages = forEachSystem (pkgs: {
        default = sshure pkgs;
      });

      homeManagerModules.default = import ./nix/modules/home-manager.nix { defaultPackage = sshure; };

      # `nix flake check` runs every check CI runs (nix/checks.nix).
      checks = forEachSystem (
        pkgs:
        import ./nix/checks.nix {
          inherit pkgs;
          sshure = sshure pkgs;
          toolchain = toolchain pkgs;
          # A Home Manager home with sshure on, and `extra` added.
          homeWith =
            extra:
            (home-manager.lib.homeManagerConfiguration {
              inherit pkgs;
              modules = [
                self.homeManagerModules.default
                {
                  home.username = "demo";
                  home.homeDirectory = "/home/demo";
                  # A fixed release, one of those home-manager
                  # `modules/misc/version.nix` accepts, so a flake update
                  # does not change it.
                  home.stateVersion = "26.11";
                  # Home Manager warns when its release and nixpkgs' differ
                  # (home-manager `modules/home-environment.nix`,
                  # `enableNixpkgsReleaseCheck`); the checks compare
                  # warnings, which a flake update between releases would
                  # otherwise change.
                  home.enableNixpkgsReleaseCheck = false;
                  services.sshure.enable = true;
                }
                extra
              ];
            }).config;
        }
      );

      devShells = forEachSystem (pkgs: {
        default = pkgs.mkShell {
          packages = [
            # Installs the toolchain pinned in rust-toolchain.toml.
            pkgs.rustup
            # Builds libghostty-vt from its release tarball (libghostty-vt-sys,
            # `vendored` feature, needs Zig 0.17).
            pkgs.zig
            # The `cc` linker that build scripts need.
            pkgs.gcc
            pkgs.pkg-config
          ]
          # What the tests run, as the package's own check does.
          ++ (sshure pkgs).testTools;
        };
      });
    };
}
