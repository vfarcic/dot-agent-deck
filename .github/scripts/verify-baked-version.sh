#!/usr/bin/env bash
# Issues #250 and #2798: check that a built binary carries the release version
# that was injected into its build as DAD_VERSION.
#
# Usage: verify-baked-version.sh <binary> <version> <commit>
#
# <commit> is the full sha of the checkout the binary was built from
# (`git rev-parse HEAD` on the host; the cross container mounts that checkout).
#
# Run by `.github/actions/cross-build`, which both `release.yml`'s aarch64 leg
# and `aarch64-crossbuild-check.yml` use, so the presubmit check runs the same
# assertion the release does rather than a copy that could drift from it. Since
# PRD #164 also run by `.github/actions/windows-release-build`, which
# `release.yml`'s Windows legs and `ci.yml`'s `build-windows-release` use.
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
# `build.rs` composes DAD_BUILD_ID from the version it resolved and the commit
# it was built from, `<version>-g<short-sha>[-dirty]` (release builds inject no
# DAD_BUILD_ID), and `env!("DAD_BUILD_ID")` is in rodata too (measured:
# `semver0.52.2-g1db3548dot-agent-deck-desktop`). So the check looks for the
# literal `<version>-g<first 7 hex of the commit>`. A short sha is at least 7
# characters and a prefix of the full one, so that needle is in every build id
# of this version at this commit. A fallback version does not produce it:
# `0.52.2-rc.1-g1db3548` and `0.52.20-g1db3548` do not contain
# `0.52.2-g1db3548`, and a prerelease named like the suffix (`0.52.2-gdeadbee`,
# `0.52.2-unknown`) is followed by the real `-g<sha>`, not by this commit's
# sha in its place. Matching the suffix's shape instead of its value passed
# those two (Qodo and Greptile on PR #2842).
#
# The left side stays unbounded, because the byte before the build id belongs to
# whatever literal precedes it; a fallback that slips past needs a previous tag
# ending in the expected version, such as `12.0.0` for `2.0.0`.
#
# `<version>-unknown`, the id of a build with no git metadata, is refused even
# when the version is right: it ties the binary to no commit. The cross
# container has git (the v0.52.2 artifact carries `-g1db3548`); if a cross image
# ever lacks it, this fails loudly in `aarch64-crossbuild-check.yml` first.
#
# The alternative is running the artifact's `--version` under an emulator and
# comparing exactly. That puts qemu and an aarch64 sysroot into the publishing
# path to answer a question the bytes already answer, so it is not done here.
#
# A build that injects DAD_BUILD_ID itself would carry whatever id it was given;
# such a caller has to extend this check rather than rely on it.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "::error::usage: verify-baked-version.sh <binary> <version> <commit>"
  exit 2
fi
bin=$1
version=$2
commit=$3

# An empty needle would make `grep -F` match anything, so the vacuous pass is
# rejected explicitly rather than relying on the caller to have made it
# impossible.
if [ -z "$version" ]; then
  echo "::error::the version to verify is empty, so ${bin} cannot be checked against it."
  exit 1
fi
# A full sha, so its first 7 characters are a prefix of every short sha git
# could have printed for it inside the container.
if ! printf '%s' "$commit" | LC_ALL=C grep -q -x -E '[0-9a-f]{40}([0-9a-f]{24})?'; then
  echo "::error::the commit to verify against (${commit}) is not a full git sha, so ${bin}'s build id cannot be checked against it."
  exit 1
fi
# Checked separately so a build that produced no binary reports that, rather
# than being blamed on the injection below.
if [ ! -f "$bin" ]; then
  echo "::error::expected a binary at ${bin}, but it does not exist."
  exit 1
fi
build_id="${version}-g${commit:0:7}"
if grep -a -q -F -- "$build_id" "$bin"; then
  echo "OK: ${bin} reports ${version} (build id ${build_id}…)"
  exit 0
fi
if grep -a -q -F -- "$version" "$bin"; then
  echo "::error::${bin} contains ${version}, but not the build id ${build_id}… it would carry if it had been built as ${version} from this commit. It was built as another version that contains this one, such as a prerelease of it that \`git describe\` returned, so DAD_VERSION did not reach the build script (issues #250 and #2826); or its build id is \`${version}-unknown\` because the build environment had no git metadata."
else
  echo "::error::${bin} does not contain the injected version (${version}). DAD_VERSION did not reach the build script, so this binary reports a different version than the one it was built as (issue #250)."
fi
exit 1
