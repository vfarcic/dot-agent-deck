#!/usr/bin/env bash
# PRD #3113: the feature `test-controls` of `dot-agent-deck-phone-net` can leave
# out the sandbox of the process that talks to the internet. This asks cargo
# which features a build gets, and fails when that one is among them.
#
# Usage: check-release-features.sh <the arguments of `cargo build`>
#
# Run it with the arguments of the build that follows: features depend on the
# packages, the target and the kinds of target that are built together.
set -euo pipefail

edges=normal,build
args=()
for arg in "$@"; do
  case "$arg" in
    # These build tests too, and with them come the features the tests ask for.
    --all-targets | --tests | --test | --examples | --example | --benches | --bench)
      edges=normal,build,dev
      ;;
    # `cargo tree` has no profile. Features do not depend on it.
    --release | --locked) ;;
    *) args+=("$arg") ;;
  esac
done

# `${args[@]+…}`: the bash of macOS takes an empty list for an unset one.
tree=$(cargo tree --locked --edges "$edges" --prefix none --format '{p} [{f}]' ${args[@]+"${args[@]}"})
if [ -z "$tree" ]; then
  echo "::error::cargo named no package for: $*"
  exit 1
fi
if found=$(grep -E '^dot-agent-deck-phone-net .*\[([^]]*,)?test-controls(,[^]]*)?\]' <<<"$tree"); then
  echo "::error::this build would contain the test controls of the phone's sandbox: $*"
  echo "$found"
  exit 1
fi
echo "No test controls in: cargo build $*"
