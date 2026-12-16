#!/usr/bin/env bash
# A cache of the .debs an `apt-get install` downloads, kept SAFE to restore:
# a cached file reaches apt only when its SHA-256 is the one Ubuntu's signed
# index carries for that package and version. Used by ci.yml's
# `desktop-browser` (issue #1864, where this was first written inline) and by
# `.github/actions/apt-install` (issue #2718), which every job that installs the
# desktop crate's build set goes through.
#
# Usage:
#   apt-debs-cache.sh restore <dir>   hand apt the verified .debs in <dir>
#   apt-debs-cache.sh collect <dir>   rebuild <dir> from what this run installed
#
# `restore` refreshes the index first, every time, so the one it checks against
# is the one apt has just fetched and verified with Ubuntu's archive key, and so
# the caller has a fresh index for the install that follows.
# `apt-update-ubuntu.sh` does it, and sets the image's other sources aside.
#
# Why the check is needed: apt does NOT verify a .deb that is already in its
# archive directory. It checks the size and hands the file to dpkg. In an
# `ubuntu:24.04` container a same-size tampered .deb went straight to
# "Preparing to unpack", with no "Hash Sum mismatch", and failed only because
# zstd's own checksum caught random corruption; a crafted .deb would pass that
# check. So `restore` copies into the archive directory only the files whose
# hash the signed index lists, and drops every other one. apt fetches a dropped
# package from the mirror again, so a bad cache entry costs time and nothing
# else, and the trust root is the same as an uncached install's.
#
# The file name is `<package>_<version>_<arch>.deb` with an epoch's `:` written
# as `%3a`, which `apt-cache show <package>=<version>` takes back. Only the
# hashes of index records for the file name's architecture count, so a record
# for another architecture cannot vouch for a file (Qodo on #2723). A record's
# architecture there is its `Architecture-Variant:` when it has one, else its
# `Architecture:`: an `ubuntu-26.04` runner enables the `amd64v3` variant, whose
# records read `Architecture: amd64` and `Architecture-Variant: amd64v3` and
# whose files are named `<package>_<version>_amd64v3.deb` (checked in an
# `ubuntu:26.04` container with the variant enabled). A file the index does not
# list, or lists with another hash, is dropped.
#
# `collect` keeps only the .debs whose version is the one installed now, so a
# package nothing installs any more, a version Ubuntu has replaced or a dropped
# file is not saved again.
#
# APT_DEBS_ARCHIVES overrides apt's archive directory, for xtask/linkage-check's
# apt_debs_cache tests only.
set -euo pipefail

if [ "$#" -ne 2 ] || { [ "$1" != restore ] && [ "$1" != collect ]; }; then
  echo "usage: $0 restore|collect <dir>" >&2
  exit 2
fi
mode=$1
dir=$2
archives=${APT_DEBS_ARCHIVES:-/var/cache/apt/archives}
shopt -s nullglob

if [ "$mode" = restore ]; then
  "$(dirname "${BASH_SOURCE[0]}")/apt-update-ubuntu.sh"
  debs=("$dir"/*.deb)
  if [ "${#debs[@]}" -eq 0 ]; then
    echo "No cached .debs: apt fetches every one from the mirror."
    exit 0
  fi
  kept=0
  dropped=0
  for deb in "${debs[@]}"; do
    IFS=_ read -r pkg ver arch <<< "$(basename "$deb" .deb)"
    signed=$(apt-cache show "$pkg=${ver//%3a/:}" 2>/dev/null | awk -v want="$arch" '
      function emit() { if ((v != "" ? v : a) == want && h != "") print h; a = ""; v = ""; h = "" }
      /^Architecture: / { a = $2 }
      /^Architecture-Variant: / { v = $2 }
      /^SHA256: / { h = $2 }
      /^$/ { emit() }
      END { emit() }' || true)
    if [ -n "$signed" ] && grep -qxF "$(sha256sum "$deb" | cut -d' ' -f1)" <<< "$signed"; then
      sudo cp "$deb" "$archives/"
      kept=$((kept + 1))
    else
      echo "Dropped $(basename "$deb"): no entry in the signed index carries its SHA-256."
      dropped=$((dropped + 1))
    fi
  done
  echo "Handed apt $kept cached .debs; dropped $dropped."
  exit 0
fi

rm -rf "$dir"
mkdir -p "$dir"
for deb in "$archives"/*.deb; do
  IFS=_ read -r pkg ver _ <<< "$(basename "$deb" .deb)"
  if [ "$(dpkg-query -W -f='${Version}' "$pkg" 2>/dev/null || true)" = "${ver//%3a/:}" ]; then
    cp "$deb" "$dir/"
  fi
done
echo "Collected $(find "$dir" -name '*.deb' | wc -l) .debs, $(du -sh "$dir" | cut -f1)."
