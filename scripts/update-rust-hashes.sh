#!/usr/bin/env bash
#
# Write the archive hashes in rust-official/flake.nix for the version it names.
#
# The flake fetches the official Rust archives by hash. Renovate raises the
# version line and cannot run a script, so this is the step a Rust bump needs
# beside it; scripts/check-pin-lockstep.sh fails until it has been run.
#
# The hashes come from the release's own manifest, which is the file rustup
# reads, over HTTPS from static.rust-lang.org. That server and HTTPS are all that
# vouches for them: the manifest's signature is NOT checked. So the change this
# makes needs a look in review (docs/develop/rust-toolchain.md says at what).
# Nothing is installed. Needs curl and nix-instantiate.
#
# Usage: scripts/update-rust-hashes.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
flake="$root/rust-official/flake.nix"

COMPONENTS=(rustc rust-std cargo clippy rustfmt)
TARGETS=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin)

die() {
  printf 'update-rust-hashes: %s\n' "$*" >&2
  exit 1
}

version="$(sed -nE 's/^[[:space:]]*rustVersion = "([0-9]+\.[0-9]+\.[0-9]+)";.*/\1/p' "$flake")"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "no single rustVersion = \"X.Y.Z\"; line in $flake"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
manifest="$tmp/manifest.toml"
curl -fsSL --proto '=https' -o "$manifest" \
  "https://static.rust-lang.org/dist/channel-rust-$version.toml" ||
  die "could not download the manifest of Rust $version"

date="$(sed -nE 's/^date = "([0-9]{4}-[0-9]{2}-[0-9]{2})"$/\1/p' "$manifest" | head -n 1)"
[ -n "$date" ] || die "the manifest of Rust $version carries no date"

# The xz hash of one component for one target, accepted only together with the
# exact URL the flake will fetch, so a renamed archive fails here.
hash_of() {
  local component="$1" target="$2"
  awk -v url="xz_url = \"https://static.rust-lang.org/dist/$date/$component-$version-$target.tar.xz\"" '
    $0 == url { found = 1; next }
    found && /^xz_hash = "[0-9a-f]+"$/ { gsub(/^xz_hash = "|"$/, ""); print; exit }
    /^\[/ { found = 0 }
  ' "$manifest"
}

{
  printf '      pins = {\n        version = "%s";\n        date = "%s";\n' "$version" "$date"
  for target in "${TARGETS[@]}"; do
    printf '        %s = {\n' "$target"
    for component in "${COMPONENTS[@]}"; do
      hash="$(hash_of "$component" "$target")"
      [[ "$hash" =~ ^[0-9a-f]{64}$ ]] ||
        die "the manifest of Rust $version has no $component for $target"
      printf '          %s = "%s";\n' "$component" "$hash"
    done
    printf '        };\n'
  done
  printf '      };\n'
} > "$tmp/pins"

# Replace the one region between the markers, in that order; anything else
# (a marker missing, twice, or END before BEGIN) leaves the flake as it was. The
# new file is made beside the old one and renamed over it, so an interrupted run
# cannot leave half a flake.
new="$(mktemp "$root/rust-official/.flake.nix.XXXXXX")"
trap 'rm -rf "$tmp" "$new"' EXIT
awk -v pins="$tmp/pins" '
  /^ *# BEGIN PINS$/ {
    if (state != 0) exit 1
    state = 1; print
    while ((getline line < pins) > 0) print line
    next
  }
  /^ *# END PINS$/ { if (state != 1) exit 1; state = 2 }
  state != 1 { print }
  END { if (state != 2) exit 1 }
' "$flake" > "$new" ||
  die "$flake must have one '# BEGIN PINS' line and, after it, one '# END PINS' line; it is unchanged"
nix-instantiate --parse "$new" > /dev/null ||
  die "the result would not be valid Nix; $flake is unchanged"
chmod 644 "$new"
mv "$new" "$flake"
printf 'wrote the hashes of Rust %s (%s) to %s\n' "$version" "$date" "${flake#"$root"/}"
