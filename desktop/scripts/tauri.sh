#!/bin/sh
# Run the Tauri CLI: `pnpm tauri …` comes through here.
#
# Issue #3104 — the CLI's native module links liblzma since 2.13.1, and the node
# of a devbox shell is Nix's, which does not search the system's library
# directories, so there the CLI stopped with "Cannot find native binding".
# Only when that is what happens, this puts liblzma on the library path, from
# the nixpkgs revision tauri-deps/flake.lock pins. That directory holds no
# other library, which matters because the builds the CLI starts inherit the
# path (tauri-deps/flake.nix says what a wider one breaks, issue #771).

set -eu

if [ "$(uname -s)" = Linux ] && ! probe=$(tauri --version 2>&1); then
  case "$probe" in
    *liblzma.so.5*)
      if command -v nix >/dev/null 2>&1 && command -v jq >/dev/null 2>&1; then
        lock=$(dirname "$0")/../../tauri-deps/flake.lock
        rev=$(jq -r '.nodes.nixpkgs.locked.rev' "$lock")
        echo "tauri: resolving liblzma from nixpkgs $rev for the Tauri CLI" >&2
        lzma=$(nix --extra-experimental-features 'nix-command flakes' build --no-link --print-out-paths \
          "github:NixOS/nixpkgs/$rev#xz.out")
        LD_LIBRARY_PATH=$lzma/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
        export LD_LIBRARY_PATH
      fi
      ;;
  esac
fi

exec tauri "$@"
