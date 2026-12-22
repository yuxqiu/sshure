{
  lib,
  stdenv,
  makeRustPlatform,
  fetchzip,
  zig,
  pkg-config,
  aws-lc,
  less,
  zsh,
  fish,
  nushell,
  openssh,
  util-linux,
  # The Rust in rust-toolchain.toml (flake.nix).
  toolchain,
}:
let
  # What the tests run: `less`, `sh`, the shells `sshure shell-init` is for,
  # `ssh-agent` and `ssh-keygen`, and util-linux's `script`. The dev shell
  # (flake.nix) takes the same.
  testTools = [
    less
    zsh
    fish
    nushell
    openssh
    util-linux
  ];

  rustPlatform = makeRustPlatform {
    cargo = toolchain;
    rustc = toolchain;
  };

  # The libghostty-vt release the bindings in Cargo.lock build
  # (libghostty-vt-sys build.rs: GHOSTTY_VERSION and its sha256), and
  # the Zig packages it needs, published beside it. Unpacked here so the
  # build fetches nothing. checks.ghostty-version (nix/checks.nix) fails
  # when build.rs names another version.
  ghosttyVersion = "1.1.0";
  ghosttyRelease = "https://release.files.ghostty.org/libghostty-vt/${ghosttyVersion}";
  ghosttySource = fetchzip {
    url = "${ghosttyRelease}/libghostty-vt-${ghosttyVersion}.tar.gz";
    hash = "sha256-gPmpCn3p+TerGwXPDBaaISF7LvYbFeAAaZuIkU66eAQ=";
  };
  ghosttyZigPackages = fetchzip {
    url = "${ghosttyRelease}/libghostty-vt-${ghosttyVersion}-deps.tar.gz";
    hash = "sha256-bqi6TjqxfMtLYyStfHeqZBPsapfdJHVT3ILxL7u+kEQ=";
  };
in
rustPlatform.buildRustPackage {
  pname = "sshure";
  version = (lib.importTOML ../Cargo.toml).package.version;
  # Only what the build and the tests read (tests/shell_init.rs reads
  # nix/startup-lines.json), so an edit to the docs or the Nix files
  # rebuilds nothing.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../tests
      ../nix/startup-lines.json
    ];
  };
  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes."libghostty-vt-0.2.1" = "sha256-ffy31O/vKSRGKiUQDlrtdd39SxDXjs51idF+XMtG5sA=";
  };
  # Zig for the libghostty-vt build script only: its setup hook would
  # otherwise run `zig build` in place of the cargo phases.
  nativeBuildInputs = [
    zig
    pkg-config
  ];
  # The `vendored` feature of libghostty-vt-sys brings an HTTPS client
  # (ureq, rustls, aws-lc-sys) for its download, unused here; nixpkgs
  # builds aws-lc-sys against the system AWS-LC.
  buildInputs = [ aws-lc ];
  dontUseZigConfigure = true;
  dontUseZigBuild = true;
  dontUseZigCheck = true;
  dontUseZigInstall = true;
  nativeCheckInputs = testTools;
  # Only the binary is installed. The default install (nixpkgs
  # cargo-install-hook.sh) first copies the whole release directory,
  # vendored libghostty-vt build included, which doubles the space
  # the build needs.
  installPhase = ''
    runHook preInstall
    install -Dm755 -t $out/bin target/${stdenv.hostPlatform.rust.cargoShortTarget}/release/sshure
    runHook postInstall
  '';
  env.GHOSTTY_ZIG_SYSTEM_DIR = ghosttyZigPackages;
  # The installed binary needs only glibc and gcc's runtime; a reference
  # to the toolchain (paths into rust-src, flake.nix `toolchain`) fails
  # the build.
  disallowedReferences = [ toolchain ];
  # Zig writes into the source directory it builds, so it gets a
  # writable copy; and it needs a writable home for its caches.
  preBuild = ''
    export HOME=$TMPDIR
    cp -r ${ghosttySource} $TMPDIR/ghostty-source
    chmod -R u+w $TMPDIR/ghostty-source
    export GHOSTTY_SOURCE_DIR=$TMPDIR/ghostty-source
  '';
  passthru = { inherit ghosttyVersion testTools; };
  meta = {
    description = "An SSH agent that asks \"are you sshure?\" before every use of a key";
    license = lib.licenses.mit;
    mainProgram = "sshure";
    platforms = lib.platforms.linux;
  };
}
