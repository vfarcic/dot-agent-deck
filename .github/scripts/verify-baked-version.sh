#!/usr/bin/env bash
# Issues #250 and #2798: check that a built binary carries the release version
# that was injected into its build as DAD_VERSION.
#
# Usage: verify-baked-version.sh <binary> <version>
#
# Run by `.github/actions/cross-build`, which both `release.yml`'s aarch64 leg
# and `aarch64-crossbuild-check.yml` use, so the presubmit check runs the same
# assertion the release does rather than a copy that could drift from it.
#
# It runs on the HOST, against the finished artifact, so it cannot be defeated
# by the failure it looks for: if the container stops receiving DAD_VERSION,
# anything that depended on that forwarding (a strictness flag baked into
# `build.rs`, say) would be lost with it. `build.rs` itself keeps falling back
# (env -> git -> placeholder) on purpose, for packagers, Nix, `cargo install
# --git` and dev checkouts, where no version is injected; a caller that knows
# exactly which version it is building is the place to turn that silent
# fallback into a failure.
#
# `env!("DAD_VERSION")` is a &'static str reached at runtime (clap's
# `--version`), so the exact version is in the binary's rodata (measured: 6
# occurrences in a real aarch64 artifact). When the injection is lost the value
# is a different string entirely and the count is 0.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "::error::usage: verify-baked-version.sh <binary> <version>"
  exit 2
fi
bin=$1
version=$2

# An empty needle would make `grep -F` match anything, so the vacuous pass is
# rejected explicitly rather than relying on the caller to have made it
# impossible.
if [ -z "$version" ]; then
  echo "::error::the version to verify is empty, so ${bin} cannot be checked against it."
  exit 1
fi
# Checked separately so a build that produced no binary reports that, rather
# than being blamed on the injection below.
if [ ! -f "$bin" ]; then
  echo "::error::expected a binary at ${bin}, but it does not exist."
  exit 1
fi
if ! grep -a -q -F -- "$version" "$bin"; then
  echo "::error::${bin} does not contain the injected version (${version}). DAD_VERSION did not reach the build script inside the cross container, so this binary reports a different version than the one it was built as (issue #250)."
  exit 1
fi
echo "OK: ${bin} reports ${version}"
