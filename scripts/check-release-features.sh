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
    --release) ;;
    *) args+=("$arg") ;;
  esac
done

# `${args[@]+…}`: the bash of macOS takes an empty list for an unset one.
# Without colours, which CI asks cargo for.
tree=$(cargo tree --color never --edges "$edges" --prefix none --format '{p} [{f}]' ${args[@]+"${args[@]}"})

# Whether any line of `$tree` fits the options. A search that fails is an end
# and not a "no".
any_line() {
  local status=0
  grep "$@" <<<"$tree" || status=$?
  if [ "$status" -gt 1 ]; then
    echo "::error::the search through cargo's answer failed: $*" >&2
    exit "$status"
  fi
  return "$status"
}

# `name v1.2.3 (where it is from) [its,features] (*)`, or nothing between the
# packages that were asked for. In any other form the controls could be missed.
known='^([A-Za-z0-9_-]+ v[0-9][^ ]*( \(.*\))? \[[A-Za-z0-9_+./,-]*\]( \(\*\))?)?$'
if ! any_line -qE '^[A-Za-z0-9_-]+ v[0-9]'; then
  echo "::error::cargo named no package for: $*"
  exit 1
fi
if any_line -vE "$known"; then
  echo "::error::cargo answered in a form that this script does not know, for: $*"
  exit 1
fi
if any_line -E '^dot-agent-deck-phone-net .*\[([^]]*,)?test-controls(,[^]]*)?\]'; then
  echo "::error::this build would contain the test controls of the phone's sandbox: $*"
  exit 1
fi
echo "No test controls in: cargo build $*"
