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
# What it matches (issue #2826): the build id, not the bare version. Rust
# string literals carry no terminator, so rodata packs the version flush against
# its neighbours (measured in the v0.52.2 aarch64 artifact:
# `confirmed0.52.2RestartDaemon`), and a bare substring match cannot tell
# `0.52.2` from `0.52.2-rc.1` or `0.52.20`. When the injection is lost,
# `build.rs` falls back to `git describe`, and on a `workflow_dispatch` release
# from `main` that is the previous tag, which can be a prerelease of the very
# version being released: such a binary contains `X.Y.Z` and used to pass.
#
# `build.rs` composes DAD_BUILD_ID from the version it resolved, as
# `<version>-g<short-sha>[-dirty]` or `<version>-unknown` (release builds inject
# no DAD_BUILD_ID), and `env!("DAD_BUILD_ID")` is in rodata too (measured:
# `semver0.52.2-g1db3548dot-agent-deck-desktop`). Requiring the expected version
# to be followed by `-g` and seven hex digits, or by `-unknown`, bounds it on the
# right: `0.52.2-rc.1-g…` and `0.52.20-g…` do not contain `0.52.2-g` followed by
# a hex sha. The left side stays unbounded, because the byte before the build id
# belongs to whatever literal precedes it; a fallback that slips past that needs
# a previous tag ending in the expected version, such as `12.0.0` for `2.0.0`.
#
# The alternative is running the artifact's `--version` under an emulator and
# comparing exactly. That puts qemu and an aarch64 sysroot into the publishing
# path to answer a question the bytes already answer, so it is not done here.
#
# A build that injects DAD_BUILD_ID itself would carry whatever id it was given;
# such a caller has to extend this check rather than rely on it.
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
# The version as an ERE literal: SemVer allows `.` and `+`, both special.
escaped=$(printf '%s' "$version" | sed 's/[][\\.^$*+?(){}|]/\\&/g')
# LC_ALL=C so the bracket expression means ASCII bytes, not locale collation,
# over a file that is not text.
if LC_ALL=C grep -a -q -E -- "${escaped}-(g[0-9a-f]{7}|unknown)" "$bin"; then
  echo "OK: ${bin} reports ${version}"
  exit 0
fi
if grep -a -q -F -- "$version" "$bin"; then
  echo "::error::${bin} contains ${version} only as part of a different string: its build id is not \`${version}-g<sha>\` or \`${version}-unknown\`, so it was built as another version that contains this one, such as a prerelease of it that \`git describe\` returned. DAD_VERSION did not reach the build script inside the cross container (issues #250 and #2826)."
else
  echo "::error::${bin} does not contain the injected version (${version}). DAD_VERSION did not reach the build script inside the cross container, so this binary reports a different version than the one it was built as (issue #250)."
fi
exit 1
