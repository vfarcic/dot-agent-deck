#!/usr/bin/env bash
#
# Assert that the devbox shell's Rust toolchain is the one rust-official/
# supplies, and that what it builds runs (issue #3123).
#
# Usage: devbox run -- bash scripts/devbox-check-rust.sh
#        (scripts/devbox-smoke.sh calls it; CI's `devbox` job runs that.)
#
# `rustc --version` cannot tell: nixpkgs' rustc and a rustup one print the same
# version number. So this checks where each tool comes from, and with it the
# things that can go wrong with release binaries used inside a Nix environment:
#
#   - a tool is taken from elsewhere on PATH, `~/.cargo/bin` included, or from
#     an earlier build of the flake, which can have the same Rust version;
#   - rustc cannot load a proc macro, because the glibc it runs on is older than
#     the one the shell's `cc` links against;
#   - a binary links against a library in /nix/store and cannot find it at run
#     time, which is what rustc's bundled lld produces here and why
#     scripts/link-gate.sh removes rustc's request for it.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

fail() {
  {
    echo "FAIL: $1"
    echo
    echo "MOST LIKELY CAUSE: a stale devbox environment. Leave every nested devbox"
    echo "shell, run \`devbox install\`, then enter a fresh \`devbox shell\`."
  } >&2
  exit 1
}

want="$(sed -nE 's/^[[:space:]]*rustVersion = "([0-9.]+)";.*/\1/p' "$root/rust-official/flake.nix")"
sysroot="$(rustc --print sysroot)" || fail "rustc does not run (the error is above)"
# The store path and not only the version in its name: a change of the nixpkgs
# revision or of the packaging gives a new path at the same Rust version.
# A flake reference is a URL, so every byte of the path that means something in
# one is percent-encoded: a checkout may have a space in its path.
url=""
for ((i = 0; i < ${#root}; i++)); do
  c="${root:i:1}"
  case "$c" in
    [A-Za-z0-9/._~-]) url+="$c" ;;
    *) url+="$(printf '%s' "$c" | od -An -v -tx1 | tr -d '\n' | tr ' ' '%')" ;;
  esac
done
current="$(nix --extra-experimental-features 'nix-command flakes' eval --raw --no-write-lock-file \
  "path:$url/rust-official#rust-toolchain.outPath")" ||
  fail "could not evaluate rust-official/flake.nix (the error is above)"
[ "$sysroot" = "$current" ] ||
  fail "rustc's sysroot is $sysroot, but rust-official/flake.nix now gives $current"
for tool in rustc rustdoc cargo cargo-clippy clippy-driver cargo-fmt rustfmt; do
  path="$(command -v "$tool" || true)"
  [ -n "$path" ] || fail "no $tool on PATH"
  path="$(readlink -f "$path")"
  [ "$path" = "$sysroot/bin/$tool" ] || fail "$tool is $path, not $sysroot/bin/$tool"
done
printf '  %-26s %s\n' "rust $want" "$sysroot"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

cat > answer.rs <<'RS'
extern crate proc_macro;
#[proc_macro]
pub fn answer(_: proc_macro::TokenStream) -> proc_macro::TokenStream {
    "42".parse().unwrap()
}
RS
args=(--edition 2024)
if [ "$(uname -s)" = Linux ]; then
  # A library that exists only in the store: libxdo is one of tauri-deps'.
  args+=(-L "native=$(pkg-config --variable=libdir libxdo)")
  # The linker cargo uses, which .cargo/config.toml sets for this target alone.
  # On arm64 Linux cargo and this probe both use rustc's default, plain `cc`.
  [ "$(uname -m)" != x86_64 ] || args+=(-C "linker=$root/scripts/link-gate.sh")
  cat > probe.rs <<'RS'
#[link(name = "xdo")]
unsafe extern "C" {
    fn xdo_version() -> *const std::ffi::c_char;
}
fn main() {
    assert!(!unsafe { xdo_version() }.is_null());
    println!("{}", answer::answer!());
}
RS
else
  echo 'fn main() { println!("{}", answer::answer!()); }' > probe.rs
fi

rustc "${args[@]}" --crate-type proc-macro answer.rs || fail "rustc could not build a proc macro"
macro="$(ls libanswer.*)"
rustc "${args[@]}" --extern "answer=$macro" probe.rs ||
  fail "rustc could not load a proc macro it built, or link a program"
[ "$(./probe)" = 42 ] || fail "a program rustc built does not run"
echo "  a proc macro loads and a program runs"

if [ "$(uname -s)" = Linux ]; then
  # The probe above needs no recent glibc symbol, so compare the versions too.
  glibc_of() {
    "$(readelf -l "$1" | sed -nE 's/.*program interpreter: (.*)\]/\1/p')" --version |
      sed -nE '1s/.*version ([0-9]+\.[0-9]+).*/\1/p'
  }
  # A failure in here leaves the value empty, for the message below to report.
  ours="$(glibc_of "$sysroot/bin/rustc")" || true
  shells="$(glibc_of ./probe)" || true
  [ -n "$ours" ] && [ -n "$shells" ] || fail "could not read the glibc versions ('$ours', '$shells')"
  [ "$(printf '%s\n%s\n' "$ours" "$shells" | sort -V | tail -n 1)" = "$ours" ] ||
    fail "rustc runs on glibc $ours but the shell links against $shells; name a newer nixpkgs revision in rust-official/flake.nix"
  echo "  glibc $ours for rustc, $shells for what it links"
fi
