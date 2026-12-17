#!/usr/bin/env bash
# Issue #2855 — `apt-get update` for a CI job that installs Ubuntu packages,
# without the third-party sources the runner image configures.
#
# Usage: apt-update-ubuntu.sh
#
# Why: GitHub's ubuntu images ship sources such as packages.microsoft.com beside
# Ubuntu's own, and `apt-get update` exits 100 when any one of them answers 403.
# On 2026-12-15 that failed `e2e (3)` before it ran a test (run 49672569468),
# for packages that all come from Ubuntu.
#
# The other files in sources.list.d are renamed to `*.disabled`, which apt does
# not read, rather than left out of this one call with `-o Dir::Etc::…`:
# Playwright's `install --with-deps` runs an `apt-get update` of its own later
# in `desktop-browser`, and that one has to skip them too. The runner is a
# throwaway VM, so nothing puts them back. A job that needs a package from one
# of them has to add that source after this runs.
#
# Ubuntu's source stays, so an `apt-get update` that fails on it still fails the
# job. Without an `ubuntu.sources` file nothing is renamed: that could leave apt
# with no source at all, and an update of nothing succeeds.
#
# APT_SOURCES_PARTS overrides apt's sources.list.d, for xtask/linkage-check's
# apt_debs_cache tests only.
set -euo pipefail

parts=${APT_SOURCES_PARTS:-/etc/apt/sources.list.d}
shopt -s nullglob

if [ -f "$parts/ubuntu.sources" ]; then
  for source in "$parts"/*.list "$parts"/*.sources; do
    if [ "$source" != "$parts/ubuntu.sources" ]; then
      sudo mv "$source" "$source.disabled"
      echo "Set aside apt source $(basename "$source"): this job installs from Ubuntu's."
    fi
  done
else
  echo "::warning::No $parts/ubuntu.sources on this image, so every apt source stays enabled and one that is down can fail this job (issue #2855)."
fi

sudo apt-get update -qq
