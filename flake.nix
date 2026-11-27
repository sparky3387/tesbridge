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

        # aws-lc-rs (via rustls) builds C with cmake and generates bindings with
        # bindgen, so clang/libclang have to be on PATH and discoverable.
        # android-auto generates its protocol types at build time and shells out
        # to protoc. bluetooth-rust talks to BlueZ over D-Bus.
        nativeDeps = with pkgs; [
          cargo
          rustc
          clippy
          rustfmt
          rust-analyzer
          pkg-config
          cmake
          clang
          llvmPackages.libclang
          protobuf
        ];

        runtimeDeps = with pkgs; [
          dbus
          bluez
        ];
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
