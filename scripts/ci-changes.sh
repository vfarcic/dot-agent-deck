#!/usr/bin/env bash
# Which parts of CI a change needs: the `changes` job in
# `.github/workflows/ci.yml` calls this.
#
# Usage: scripts/ci-changes.sh <event> <author> [<list>] < changed-paths
#   <event>   pull_request, push, merge_group or workflow_dispatch
#   <author>  the pull request's author login; empty for anything else
#   <list>    "complete" when stdin is known to be the whole list, so that an
#             empty one means no file changed
#   stdin     the changed paths, one per line: the files a PR view lists, those a
#             push brought, or on a manual run those the branch changed. Without
#             "complete", empty stdin means "unknown", which selects everything.
#
# Prints `key=value` lines:
#   devbox_only  a Renovate PR touching only devbox.json/devbox.lock: the Rust
#                jobs and the nix job are skipped
#   flake_only   a Renovate PR touching only flake.nix/flake.lock: the Rust jobs
#                are skipped, nix runs
#   binary       the change feeds the binary or the cross-version harness, so
#                `cross-version` runs (a PR only; a manual run always does)
#   mobile       the change feeds the mobile app, so `mobile` runs (not on a
#                merge_group check)
#   phone_net    the change feeds the phone's network process, so
#                `phone-confinement-macos` runs (a PR only; every other event
#                always does)
set -euo pipefail

event=${1:?usage: ci-changes.sh <event> <author> < changed-paths}
author=${2-}
list=${3-}
files=$(cat)

devbox_only=false
flake_only=false
if [ "$event" = pull_request ] && [ "$author" = "renovate[bot]" ] && [ -n "$files" ]; then
  devbox_only=true
  flake_only=true
  while IFS= read -r f; do
    case "$f" in
      devbox.json | devbox.lock) flake_only=false ;;
      flake.nix | flake.lock) devbox_only=false ;;
      *)
        echo "'$f' is outside devbox and outside the flake -> full CI" >&2
        devbox_only=false
        flake_only=false
        break
        ;;
    esac
  done <<< "$files"
fi

binary=false
case "$event" in
  workflow_dispatch)
    binary=true
    ;;
  pull_request)
    if [ -z "$files" ]; then
      echo "no files reported -> treating everything as changed" >&2
      binary=true
    fi
    while IFS= read -r f; do
      case "$f" in
        src/* | crates/* | services/* | build.rs | build_version_resolve.rs | Cargo.toml | Cargo.lock | \
          .cargo/* | scripts/link-gate.sh | scripts/build-gate.sh | scripts/rustc-gate.sh | \
          rust-toolchain | rust-toolchain.toml | vendor/* | xtask/cross-version/*)
          binary=true
          ;;
      esac
    done <<< "$files"
    ;;
esac

mobile=false
if [ "$event" != merge_group ]; then
  if [ -z "$files" ] && [ "$list" != complete ]; then
    mobile=true
  fi
  while IFS= read -r f; do
    case "$f" in
      mobile/* | crates/phone-contract/* | crates/phone-client/* | \
        assets/brand/logo.svg | desktop/scripts/tauri.sh | .cargo/* | \
        scripts/rustc-gate.sh | .github/workflows/mobile.yml)
        mobile=true
        ;;
    esac
  done <<< "$files"
fi

phone_net=false
if [ "$event" != pull_request ] || [ -z "$files" ]; then
  phone_net=true
fi
while IFS= read -r f; do
  case "$f" in
    crates/phone-net/* | crates/phone-client/* | crates/phone-contract/* | \
      services/phone-relay/* | vendor/* | xtask/spec/* | Cargo.toml | Cargo.lock | .cargo/* | \
      scripts/rustc-gate.sh)
      phone_net=true
      ;;
  esac
done <<< "$files"

echo "devbox_only=$devbox_only"
echo "flake_only=$flake_only"
echo "binary=$binary"
echo "mobile=$mobile"
echo "phone_net=$phone_net"
