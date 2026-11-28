{
  description = "tesbridge - Android Auto head unit served through the Tesla Android web frontend";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs { inherit system; };

        # The Pi runs 64-bit Raspberry Pi OS. Cross-compiling rather than
        # emulating keeps the build a few minutes rather than an hour, and
        # nixpkgs' binary cache already carries the toolchain.
        crossPkgs = import nixpkgs {
          inherit system;
          crossSystem = { config = "aarch64-unknown-linux-gnu"; };
        };

        # aws-lc-rs (via rustls) builds C with cmake and generates bindings with
        # bindgen, so clang/libclang have to be on PATH and discoverable.
        # android-auto generates its protocol types at build time and shells out
        # to protoc. bluetooth-rust talks to BlueZ over D-Bus.
        #
        # Taken from whichever package set is being built for, so that a cross
        # shell gets a cargo that knows the aarch64 target rather than the
        # native-only one.
        buildToolsFor = p: with p; [
          cargo
          rustc
          pkg-config
          cmake
          protobuf
        ];

        nativeDeps = buildToolsFor pkgs ++ (with pkgs; [
          clang
          llvmPackages.libclang
          clippy
          rustfmt
          rust-analyzer
        ]);

        runtimeDepsFor = p: with p; [
          dbus
          bluez
        ];

        runtimeDeps = runtimeDepsFor pkgs;
      in
      {
        devShells.default = pkgs.mkShell {
          packages = nativeDeps ++ runtimeDeps ++ [ pkgs.nodejs ];

          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
          BINDGEN_EXTRA_CLANG_ARGS = "-I${pkgs.llvmPackages.libclang.lib}/lib/clang/${pkgs.llvmPackages.libclang.version}/include";
          RUST_BACKTRACE = "1";

          shellHook = ''
            echo "tesbridge dev shell - cargo run -- --config tesbridge.toml"
          '';
        };

        # A shell that builds for the Pi, used by `pi/stage.sh`.
        #
        # This is a shell rather than a package because the manifest currently
        # patches android-auto to a checkout outside this tree, which a
        # `buildRustPackage` cannot see. Once that patch goes away, the package
        # above cross-builds on its own with
        # `nix build .#packages.aarch64-linux.default`.
        devShells.cross-aarch64 = crossPkgs.mkShell {
          # Just what compiles and links: clippy and rustfmt are a native-shell
          # concern, and asking for them here means building them for a
          # toolchain that will never run them.
          nativeBuildInputs = buildToolsFor crossPkgs;
          # Only D-Bus, not the whole of `runtimeDeps`: BlueZ is a daemon the Pi
          # already has, nothing here links against it, and cross-building it
          # would drag in glib for no gain.
          buildInputs = [ crossPkgs.dbus ];

          # Deliberately no clang and no LIBCLANG_PATH. aws-lc-sys runs bindgen
          # whenever it can find libclang and otherwise uses the bindings it
          # ships for this target, and finding it here is the worse outcome:
          # loading it drags in a librt from a different glibc than the one the
          # build script is already running against, and dlopen fails on
          # `__pointer_chk_guard, version GLIBC_PRIVATE`. The pre-generated
          # bindings are for exactly this triple.
          CARGO_BUILD_TARGET = "aarch64-unknown-linux-gnu";
          # cargo links with plain `cc` unless told otherwise, which here is the
          # native compiler and its native ld - and that ld rejects the first
          # aarch64-specific flag rustc passes it, `--fix-cortex-a53-843419`.
          CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER =
            "${crossPkgs.stdenv.cc.targetPrefix}cc";
          PKG_CONFIG_ALLOW_CROSS = "1";
          RUST_BACKTRACE = "1";

          shellHook = ''
            echo "tesbridge cross shell - cargo build --release for aarch64"
          '';
        };

        # The two git dependencies need their source hashes pinned here. If
        # either revision ever changes, `nix build` prints the new hash.
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "tesbridge";
          version = "0.1.0";
          src = self;

          cargoLock = {
            lockFile = ./Cargo.lock;
            outputHashes = {
              "android-auto-0.3.8" = "sha256-+3Kdy8jO0Q9zDkJ5De7FSuJB8F+jZ4j97YBt3VhXvXo=";
              "rustls-webpki-0.103.9" = "sha256-qt02q2QUwu09pqWs9BbZk6gY7eklX8NxETXTChyGEfY=";
            };
          };

          nativeBuildInputs = with pkgs; [
            pkg-config
            cmake
            clang
            protobuf
          ];
          buildInputs = runtimeDeps;

          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";

          # nixpkgs' cargo setup hook exports AWS_LC_SYS_USE_SYSTEM=1, which makes
          # aws-lc-sys refuse to build unless it finds a system AWS-LC. nixpkgs
          # ships aws-lc 5.x while aws-lc-sys 0.47 expects its own vendored
          # tree, so point it back at that - the crate carries the C sources and
          # pre-generated assembly, and cmake/clang above are all it needs.
          preBuild = ''
            unset AWS_LC_SYS_USE_SYSTEM
          '';

          postInstall = ''
            mkdir -p $out/share/tesbridge
            cp -r $src/web $out/share/tesbridge/web
          '';

          meta = with pkgs.lib; {
            description = "Android Auto head unit served through the Tesla Android web frontend";
            license = licenses.gpl3Plus;
            platforms = platforms.linux;
          };
        };
      }
    );
}
