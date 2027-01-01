#!/usr/bin/env bash
# May this release be published? Issue #2878.
#
# `release.yml` uploads every asset to a DRAFT release: the CLI binaries and
# `checksums.txt` from `finalize`, the desktop packages and their manifests from
# `desktop-publish`, and `attest` records provenance for all of them. Nothing
# reads a draft: the upgrade offer in the TUI and the desktop app skips drafts
# (`src/version.rs`), `releases/latest` never answers with one, and the
# Homebrew formula and the docs site are published only after this script
# says yes. So the release becomes visible to every client and to `brew` at
# one moment, and only once it is complete.
#
# Before that moment, v0.52.4 was published without its macOS `.dmg` (GitHub
# gave the bundle no runner), and the desktop app on a Mac offered the upgrade
# and failed on a `404 Not Found`.
#
# It answers PUBLISH only when every asset the release is meant to carry is
# listed on it, and every asset listed on it has a provenance attestation in
# this repository. The one exception is a desktop platform a person named in
# `leave_out`: its packages may be missing, and the release body then says so
# at the top. Without `leave_out`, a missing asset leaves the release a draft.
#
# The images and the chart of a cluster deck (PRD #2662) are not assets but
# packages on ghcr.io. They are held to the same rule: each readable by somebody
# with no account, the chart installing exactly these images, each attested.
# `leave_out` does not cover them.
#
# What "attested" means here is narrower than what a user's
# `gh attestation verify --signer-workflow` checks: an attestation exists in
# this repository for the asset's digest. It is a completeness check, not a
# verification of who signed.
#
# Usage:  scripts/release-publish-gate.sh <version> [<leave-out>]
#           <version>    X.Y.Z, no leading `v`
#           <leave-out>  desktop platforms to publish without, separated by
#                        commas or spaces: desktop-macos-arm64,
#                        desktop-linux-amd64
#         scripts/release-publish-gate.sh --expected [<leave-out>]
#           prints the asset names the release must carry, one per line, and
#           exits 0. The workflow tests compare this list with release.yml.
#
# Env:    GH_TOKEN (contents: read and attestations: read), GITHUB_REPOSITORY
#         (default vfarcic/dot-agent-deck), EVENT_NAME and LEFT_OUT_BY (the
#         triggering event and actor; a non-empty <leave-out> is refused unless
#         a person dispatched the run), RUN_URL (linked from the release body),
#         BODY_OUT (where to write the release body to publish with; required
#         unless --expected), and RELEASE_IMAGES_CHECK (the command that reads
#         the images and the chart back; scripts/release-images.sh check).
#
# Prints what it checked, then one line, `PUBLISH v<version>` or
# `REFUSE <reason>`. Exit 0 PUBLISH, 1 REFUSE, 2 the release or an asset's
# attestation could not be read (treat as REFUSE).

set -euo pipefail
export LC_ALL=C

# What a release carries. The CLI matrix in release.yml's `build` job, the
# collector it packages on its Linux legs, and finalize's manifest. Keep in
# step with release.yml: `release_publish_gate` in xtask/linkage-check fails
# when the two disagree.
CLI_ASSETS="dot-agent-deck-linux-amd64 dot-agent-deck-linux-arm64 dot-agent-deck-darwin-amd64 dot-agent-deck-darwin-arm64 dot-agent-deck-collector-linux-amd64 dot-agent-deck-collector-linux-arm64 checksums.txt"
# Each desktop platform, as `<platform>=<package>`: the `.dmg` that
# `desktop-sign` makes from the bundle matrix's macOS leg and the `.deb` from
# its Linux leg. `desktop-publish` also uploads a byte-identical copy of each
# under its name from before issue #2833 (`dot-agent-deck-desktop-alpha-*`),
# which `desktop_assets` adds, until issue #2834 ends that overlap.
DESKTOP_PACKAGES="desktop-macos-arm64=dot-agent-deck-desktop-macos-arm64.dmg desktop-linux-amd64=dot-agent-deck-desktop-linux-amd64.deb"
# The manifests `desktop-publish` writes whenever it publishes a package.
DESKTOP_MANIFESTS="checksums-desktop.txt checksums-desktop-alpha.txt"

# This script runs on Linux runners, but its tests also run on macOS, whose
# /bin/bash is 3.2 (issue #2921): so no associative arrays, no expansion of an
# array that may be empty without the `${a[@]+…}` guard (`set -u` calls it
# unbound there), and no `refuse` inside `( … )`, whose `exit` would leave only
# the subshell where a Bash 3.2 build does not let `set -e` act on it.
refuse() {
  echo "REFUSE $*"
  exit 1
}

# The arguments joined by commas.
commas() {
  local IFS=,
  printf '%s' "$*"
}

package_of() {
  local entry
  for entry in $DESKTOP_PACKAGES; do
    if [ "${entry%%=*}" = "$1" ]; then
      printf '%s' "${entry#*=}"
      return 0
    fi
  done
  return 1
}

desktop_assets() {
  local package
  package="$(package_of "$1")"
  printf '%s\n%s\n' "$package" "dot-agent-deck-desktop-alpha-${package#dot-agent-deck-desktop-}"
}

describe_platform() {
  case "$1" in
    desktop-macos-arm64) printf 'the desktop app for macOS on Apple silicon' ;;
    desktop-linux-amd64) printf 'the desktop app for Linux on x86_64' ;;
  esac
}

# The platforms named in $1, validated and deduplicated, one per line.
parse_leave_out() {
  local token seen=" "
  for token in ${1//,/ }; do
    package_of "$token" >/dev/null || refuse "unknown platform '$(printf '%q' "$token")' in leave_out; the platforms are: $(for e in $DESKTOP_PACKAGES; do printf '%s ' "${e%%=*}"; done | sed 's/ $//')"
    case "$seen" in *" $token "*) continue ;; esac
    seen="$seen$token "
    echo "$token"
  done
}

left_out_contains() {
  grep -qxF "$1" <<<"$left_out"
}

expected_assets() {
  local entry platform any_desktop=0
  tr ' ' '\n' <<<"$CLI_ASSETS"
  for entry in $DESKTOP_PACKAGES; do
    platform="${entry%%=*}"
    left_out_contains "$platform" && continue
    desktop_assets "$platform"
    any_desktop=1
  done
  if [ "$any_desktop" -eq 1 ]; then
    tr ' ' '\n' <<<"$DESKTOP_MANIFESTS"
  fi
}

# `refuse` inside the command substitution would print into the variable, so
# the verdict is echoed from here.
read_leave_out() {
  left_out="$(parse_leave_out "$1")" || { printf '%s\n' "$left_out"; exit 1; }
}

if [ "${1:-}" = "--expected" ]; then
  read_leave_out "${2:-}"
  expected_assets
  exit 0
fi

version="${1:?usage: release-publish-gate.sh <version> [<leave-out>]}"
# The tag is interpolated into URLs and the release body: hold it to the
# characters a SemVer version is made of before using it anywhere. release.yml's
# `prepare` applies the full grammar; this only keeps the value inert.
[[ "$version" =~ ^[0123456789]+[.][0123456789]+[.][0123456789]+([-+][0123456789A-Za-z.+-]+)?$ ]] \
  || refuse "version '$(printf '%q' "$version")' is not X.Y.Z"
tag="v$version"
read_leave_out "${2:-}"
repo="${GITHUB_REPOSITORY:-vfarcic/dot-agent-deck}"
: "${BODY_OUT:?BODY_OUT names the file to write the release body to}"

# Leaving a platform out is a person's decision (CLAUDE.md rule 18): only a run
# somebody dispatched may do it, and never one a bot started. An agent working
# with the maintainer's own token passes this check; the rule that it does not
# set leave_out is written for it, not enforced here.
by="${LEFT_OUT_BY:-}"
if [ -n "$left_out" ]; then
  [ "${EVENT_NAME:-}" = "workflow_dispatch" ] \
    || refuse "leave_out is set on a '${EVENT_NAME:-unknown}' run; only a run a person dispatches may publish without a platform"
  [[ "$by" =~ ^[A-Za-z0-9][A-Za-z0-9-]*$ ]] \
    || refuse "leave_out is set by '$(printf '%q' "$by")', which is not a person's GitHub login"
fi
run_url="${RUN_URL:-}"
[[ "$run_url" =~ ^https://github[.]com/[A-Za-z0-9._/-]+$ ]] || run_url=""

releases="$(gh api --paginate "repos/$repo/releases?per_page=100")" \
  || { echo "REFUSE could not list the releases of $repo"; exit 2; }
release="$(jq -s --arg t "$tag" '[.[][] | select(.tag_name == $t)]' <<<"$releases")" \
  || { echo "REFUSE could not read the releases of $repo"; exit 2; }
case "$(jq length <<<"$release")" in
  0) refuse "$repo has no release, draft or published, for $tag" ;;
  1) release="$(jq '.[0]' <<<"$release")" ;;
  *) refuse "$repo has more than one release for $tag; delete the extra draft by hand" ;;
esac
draft="$(jq -r '.draft' <<<"$release")"
echo "release $tag: draft=$draft"

present="$(jq -r '.assets[].name' <<<"$release" | sort -u)"
missing=()
while IFS= read -r name; do
  grep -qxF "$name" <<<"$present" || missing+=("$name")
done < <(expected_assets)
if [ "${#missing[@]}" -gt 0 ]; then
  refuse "$tag lacks $(commas "${missing[@]}"). It stays a draft until a rerun uploads them, or until a person publishes it without that platform (release-publish.yml's leave_out)"
fi

# The check's last line on stderr is its reason.
packages="$("${RELEASE_IMAGES_CHECK:-$(dirname "$0")/release-images.sh}" check "$version" 2>"$BODY_OUT.images")" || {
  why="$(tail -n 1 "$BODY_OUT.images")"
  rm -f "$BODY_OUT.images"
  refuse "$tag's images or chart are not ready: $why. Rerun release.yml's images job; for a private package, a person makes it public first (docs/develop/release-process.md)"
}
rm -f "$BODY_OUT.images"
printf '%s\n' "$packages"

# Every asset on the release, whether expected or not, carries provenance: the
# release body says so of every asset (desktop-publish's note), and a file that
# reached the release some other way is exactly the one to stop on.
# The digests already looked up, each `<digest> ` in one string or the other.
attested_yes=" "
attested_no=" "
unattested=()
while IFS=$'\x1f' read -r name digest; do
  if [[ ! "$digest" =~ ^sha256:[0123456789abcdef]{64}$ ]]; then
    unattested+=("$name (no digest)")
    continue
  fi
  case "$attested_yes$attested_no" in
    *" $digest "*) ;;
    *)
      count="$(gh api "repos/$repo/attestations/$digest" --jq '.attestations | length' 2>/dev/null)" || count=0
      if [[ "$count" =~ ^[0123456789]+$ ]] && [ "$count" -gt 0 ]; then
        attested_yes="$attested_yes$digest "
      else
        attested_no="$attested_no$digest "
      fi
      ;;
  esac
  case "$attested_yes" in *" $digest "*) ;; *) unattested+=("$name") ;; esac
done < <(
  jq -r '.assets[] | [.name, (.digest // "")] | join("\u001f")' <<<"$release"
  tr ' ' '\037' <<<"$packages"
)
if [ "${#unattested[@]}" -gt 0 ]; then
  refuse "no provenance attestation found for $(commas "${unattested[@]}"); rerun release.yml's attest job, or its images job for an image or the chart"
fi

# The platforms left out that are in fact missing: those are what the release
# body names. One a person named that is on the release anyway is published
# like any other and not called missing.
not_carried=()
while IFS= read -r platform; do
  [ -n "$platform" ] || continue
  whole=1
  while IFS= read -r name; do
    grep -qxF "$name" <<<"$present" || whole=0
  done < <(desktop_assets "$platform")
  if [ "$whole" -eq 1 ]; then
    echo "::warning::leave_out names $platform, but its packages are on the release; publishing them, and the release body does not call them missing."
  else
    not_carried+=("$platform")
  fi
done <<<"$left_out"

# The body to publish with: the current one, without an earlier run's
# left-out block, and with this run's block at the top when a platform is not
# carried. Markers on lines of their own, like desktop-publish's note.
START="<!-- left-out -->"
END="<!-- /left-out -->"
# An opening marker with no closing one after it is refused rather than
# guessed at: skipping to the end would publish the notes cut short there.
jq -r '.body // ""' <<<"$release" \
  | awk -v s="$START" -v e="$END" '
      END { if (skip) exit 3 }
      $0 == s { skip = 1; next }
      skip && $0 == e { skip = 0; dropblank = 1; next }
      skip { next }
      dropblank && $0 == "" { next }
      { dropblank = 0 }
      # Blank lines are held until a line follows them, so trailing ones are
      # dropped: `jq -r` adds a newline, and each rerun would add another.
      $0 == "" { blanks++; next }
      { while (blanks > 0) { print ""; blanks-- } print }
    ' > "$BODY_OUT.rest" \
  || refuse "the release body has a '$START' line with no '$END' line after it; fix the body by hand so no notes are lost"
{
  if [ "${#not_carried[@]}" -gt 0 ]; then
    list=""
    for platform in "${not_carried[@]}"; do
      item="$(describe_platform "$platform") (\`$(package_of "$platform")\`)"
      if [ -z "$list" ]; then list="$item"; else list="$list, and $item"; fi
    done
    who="@$by"
    [ -n "$run_url" ] && who="$who ([the run]($run_url))"
    if [ "${#not_carried[@]}" -eq 1 ]; then
      could="It could not be built, and $who published the release without it. The desktop app on that platform"
    else
      could="They could not be built, and $who published the release without them. The desktop app on those platforms"
    fi
    printf '%s\n' "$START"
    printf '> **Not in this release:** %s. %s cannot upgrade to this release: keep it, and the DOT Deck it connects to, on the version you have until a later release carries it.\n' "$list" "$could"
    printf '%s\n\n' "$END"
  fi
  cat "$BODY_OUT.rest"
} > "$BODY_OUT"
rm -f "$BODY_OUT.rest"

for platform in ${not_carried[@]+"${not_carried[@]}"}; do
  echo "published without $platform, left out by $by"
done
echo "PUBLISH $tag"
