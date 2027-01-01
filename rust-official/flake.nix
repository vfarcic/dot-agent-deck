{
  description = "The official Rust toolchain (rustc, cargo, clippy, rustfmt) for the devbox shell";

  # WHY NOT THE NIXPKGS PACKAGES (issue #3123). nixpkgs builds rustc from source
  # without the post-link optimisation (BOLT) the official release binaries
  # carry. At the same version the official build needed about a third less CPU
  # time for a full compile of the main crate; docs/develop/rust-toolchain.md
  # has the numbers. It is also the toolchain CI
  # installs through dtolnay/rust-toolchain, so the two sides now run the same
  # compiler build and not only the same version.
  #
  # WHY NOT rust-overlay OR fenix. Each would be one more repository to trust
  # and to keep locked, for what is here five archives per system: this fetches
  # them from static.rust-lang.org, the host rustup itself downloads from, and
  # pins each by its SHA-256.
  #
  # TO CHANGE THE VERSION: edit `rustVersion`, then run
  # `scripts/update-rust-hashes.sh`. Renovate edits the line and cannot run the
  # script, so `scripts/check-pin-lockstep.sh` fails while the two disagree.
  #
  # KEEP EVERY INPUT OF THE TOOLCHAIN IN THIS FILE. devbox decides from a local
  # flake's `flake.nix` alone whether a shell is up to date (`Package.Hash` in
  # devbox 0.23.1), so a checkout would stay on its old toolchain after a change
  # to another file here. That is why the hashes are below and not in a JSON
  # file, and why nixpkgs is named by revision and not by branch.

  # Used for the unpacking and for patching the ELF interpreter and run path,
  # not for any Rust. The same revision as `tauri-deps/flake.lock`, so a shell
  # fetches one nixpkgs for both. Its glibc must not be OLDER than the one the
  # shell's `cc` links against: rustc loads proc macros built by that `cc`.
  # `scripts/devbox-check-rust.sh` compiles and loads one to prove it.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88";

  outputs = { self, nixpkgs }:
    let
      # Renovate reads this line with a regex (renovate.json), so keep its shape.
      rustVersion = "1.100.1";

      # Written by scripts/update-rust-hashes.sh; do not edit by hand.
      # BEGIN PINS
      pins = {
        version = "1.100.1";
        date = "2026-11-27";
        x86_64-unknown-linux-gnu = {
          rustc = "e8e8f0a79da23a7526aea34f2da59e96ea8f51e4ef5e5a3831f71f41e63a495e";
          rust-std = "27c6ff8ce7d6a968dc98c74e0c214a92a1e7b61d7c2b027189040bc649a4bdc1";
          cargo = "f0a81f7ea2e3238e85fadb3b9f5bc03111ed368697a04dd350567f6ed836d638";
          clippy = "b52b5e99cefde12a46f861c39f335a4fc441e5c56bddf1f4884536ebf29a6fd7";
          rustfmt = "26c96dbf9253c9be9c340233d91ca9e385095335fd8a97a2698373e188620461";
        };
        aarch64-unknown-linux-gnu = {
          rustc = "1c195c642704e29d908f784e4df6b3fd90bc792f8ac8a1b222b1dfa36c8f9e40";
          rust-std = "0d3133492cb063e54073458f05dc59d7ec05a944f6942f47854b6aef74b6ec26";
          cargo = "c1996df187de68a3b637a211424ad17988c78eed483199067333081f38989ee9";
          clippy = "36a39a923464d01444ec50b61704abbeefff2f226ad1b0b12e3081f6852aad9c";
          rustfmt = "c6a64e6b7fd254fb1aa30c64dc41df583f55a3366f42831b1a2d3103701eeea4";
        };
        aarch64-apple-darwin = {
          rustc = "48a4996564c1abca4cc127fb6c4a074fa3f30a5a4e28541352410507dd994201";
          rust-std = "8095a1b29a4ea8cc9233515a47aacc7708c2ff79a5b9b914242ce4dff1627b84";
          cargo = "cac3f5071773bce283547d7077c6503762d416f30eaf6cfdb0fca7664bd1887f";
          clippy = "0eb73a6b5b7c6cbf44da39f0da017b23442a500b4ba565ea880af48df10bde82";
          rustfmt = "714c9d5f41eaaaf4b436b0880eec137a19daf98966514eeba435fdb040ea18e1";
        };
      };
      # END PINS

      components = [ "rustc" "rust-std" "cargo" "clippy" "rustfmt" ];

      # The systems tauri-deps/flake.nix supports, which is what the devbox
      # shell supports; that file says why x86_64-darwin is absent.
      targets = {
        x86_64-linux = "x86_64-unknown-linux-gnu";
        aarch64-linux = "aarch64-unknown-linux-gnu";
        aarch64-darwin = "aarch64-apple-darwin";
      };
    in
    {
      packages = nixpkgs.lib.mapAttrs
        (system: target:
          let
            pkgs = nixpkgs.legacyPackages.${system};
            inherit (pkgs) lib stdenv;

            archives = map
              (component: pkgs.fetchurl {
                url = "https://static.rust-lang.org/dist/${pins.date}/${component}-${rustVersion}-${target}.tar.xz";
                sha256 = pins.${target}.${component};
              })
              components;
          in
          rec {
            rust-toolchain =
              if pins.version != rustVersion then
                throw "rust-official/flake.nix holds the hashes of Rust ${pins.version}, but its rustVersion is ${rustVersion}. Run scripts/update-rust-hashes.sh and commit the result."
              else
                stdenv.mkDerivation {
                  pname = "rust-official";
                  version = rustVersion;

                  srcs = archives;
                  sourceRoot = ".";

                  nativeBuildInputs = lib.optional stdenv.hostPlatform.isLinux pkgs.autoPatchelfHook;
                  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
                    stdenv.cc.cc.lib
                    pkgs.zlib
                  ];

                  dontConfigure = true;
                  dontBuild = true;
                  # Stripping removes the metadata section from rlibs, and on
                  # macOS it would invalidate the binaries' signatures.
                  dontStrip = true;

                  # One prefix for all of them: cargo-clippy finds clippy-driver
                  # beside itself, and both find librustc_driver in ../lib.
                  installPhase = ''
                    runHook preInstall
                    for installer in */install.sh; do
                      bash "$installer" --prefix="$out" --disable-ldconfig
                    done
                    runHook postInstall
                  '';

                  meta = {
                    description = "Official Rust ${rustVersion} release binaries";
                    homepage = "https://www.rust-lang.org/";
                    license = with lib.licenses; [ mit asl20 ];
                    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
                    mainProgram = "rustc";
                    platforms = [ system ];
                  };
                };

            default = rust-toolchain;
          })
        targets;
    };
}
