#!/usr/bin/env bash
#
# Issue #648 — the Rust toolchain and cargo-nextest versions are pinned TWICE,
# once for the devbox shell and once in `.github/workflows/` (what CI gets).
# For cargo-nextest and pnpm the devbox half is a `devbox.json` package; for the
# Rust toolchain it is `rustVersion` in `rust-official/flake.nix`, which
# `devbox.json` refers to (issue #3123). `devbox.json`'s `packages` has two
# spellings and this reads both — see `devbox_pins` below, and issue #791 for
# the day devbox rewrote the file from one to the other. Nothing checked that the two agree, and
# on 2026-08-11 they stopped agreeing: `devbox.json` moved to cargo-nextest
# 0.9.143 via an automerged Renovate PR (#510) while `ci.yml` sat on 0.9.140
# for eleven days. `renovate.json`'s own rule had said the quiet part out loud —
# the lockstep "is the whole point of pinning them, and nothing enforces it
# automatically".
#
# This is that enforcement. It compares the two sides and exits non-zero on any
# disagreement, so `cargo test-fast` locally and CI both say so instead of
# nobody saying anything.
#
# Issue #1262 added a third class, pnpm, pinned in `devbox.json` and as
# `pnpm/action-setup`'s `version:` input. The workflow half had been a bare
# major (`version: 12`) while devbox.json pinned 11.22.0, so the two disagreed
# by a whole major and CI took each new 12.x unreviewed; 12.6.0 hung the
# `desktop-browser` job. Its scanner differs from the other two in how it finds
# a site and in what it accepts as readable — see `scan_workflow_pnpm`.
#
# `--pnpm-sites` prints that scanner's raw findings and exits 0 whatever they
# are: one `<file>:<line> <version>` per site and one `!ERR <message>` per
# unreadable one. It exists for `pin_lockstep.rs`, which compares those sites
# against what renovate.json's pnpm regex extracts from the same files.
# `--toolchain-sites` does the same for the Rust toolchain scanner, which
# `pin_lockstep.rs` compares against renovate.json's workflow `rustc` regex
# (issue #1478), and `--nextest-sites` for the cargo-nextest scanner, which it
# compares against renovate.json's cargo-nextest regex (issue #2800).
#
# WHERE IT RUNS
#
#   * `cargo test-fast` — via `xtask/linkage-check/src/pin_lockstep.rs`, which
#     drives this script against the real repository and against synthetic
#     drifted fixtures (so the guard itself is tested rather than assumed).
#     That puts it in the required `build` / `build-macos` / `build-windows`
#     jobs too.
#   * the `devbox` job in `ci.yml`, directly. That job is the ONLY one with no
#     `changes` gate, and a devbox-only Renovate PR skips all four required
#     jobs — GitHub reports a skipped required check as passing — so without
#     this step a drift arriving on the devbox side alone would meet no check
#     at all on the PR that introduced it.
#
# WHAT IT CHECKS, per pin class:
#
#   1. Every workflow site carries a PARSEABLE pin. An unpinned or reformatted
#      site (`toolchain: "1.98.0"`, `tool: cargo-nextest`) is an error, not a
#      silent non-match. That matters because Renovate finds these pins with
#      the same shape of regex: a site this script cannot read is a site
#      Renovate cannot bump, which is the "silent rot" failure mode PR #641
#      named, and it must be loud rather than absent. Symmetrically, a site
#      Renovate CAN read must be read here too, in either YAML spelling: block
#      (`toolchain: 1.98.0`) and flow (`with: { toolchain: 1.98.0 }`) are one
#      mapping, and reading only the first is how issue #710 let a tracked pin
#      drift under a check reporting `ok`.
#   2. At least one site exists on each side, so a rename cannot make the whole
#      check pass vacuously.
#   3. All sites within a side agree with each other (every `toolchain:` line
#      across the workflows; the Rust flake's version and the version its
#      hashes were written for, which Renovate cannot update). The site
#      count is derived, never written down here — it was
#      "seven" in this comment while the files carried nine.
#   4. The two sides agree with each other. This is the lockstep itself.
#
# It deliberately hardcodes NO version. Every value is read off the files, so
# this script never needs touching when a pin moves — only when a new pin class
# starts being duplicated across the two.
#
# Usage: scripts/check-pin-lockstep.sh [--pnpm-sites | --toolchain-sites | --nextest-sites] [REPO_ROOT]
# Exit:  0 = the pins agree, 1 = they do not (details on stderr).

set -euo pipefail

case "${1:-}" in
  -h | --help)
    sed -n '2,/^# Exit:/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  --pnpm-sites)
    pnpm_sites_only=1
    shift
    ;;
  --toolchain-sites)
    toolchain_sites_only=1
    shift
    ;;
  --nextest-sites)
    nextest_sites_only=1
    shift
    ;;
esac

root="${1:-}"
if [ -z "$root" ]; then
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fi

if [ ! -f "$root/devbox.json" ]; then
  printf 'check-pin-lockstep: no devbox.json under %s\n' "$root" >&2
  exit 1
fi

fail=0
err() {
  printf 'DRIFT: %s\n' "$*" >&2
  fail=1
}

# The scanners below run inside `$(...)`, i.e. in SUBSHELLS, so a bare `err`
# call from one of them would set `fail=1` in a process that is about to exit
# and the script would print DRIFT and then `exit 0`. They therefore emit their
# findings as `!ERR <message>` lines on stdout, and `compare` — which runs in
# the main shell — turns those into real `err` calls. `note_scan_errors` and
# `sites_only` are the two halves of that split.
SCAN_ERR='!ERR '

note_scan_errors() {
  local line
  while IFS= read -r line; do
    case "$line" in
      "$SCAN_ERR"*) err "${line#"$SCAN_ERR"}" ;;
    esac
  done < <(printf '%s\n' "$1")
}

sites_only() {
  printf '%s\n' "$1" | grep -v "^$SCAN_ERR" | sed '/^[[:space:]]*$/d' || true
}

SEMVER='^[0-9]+\.[0-9]+\.[0-9]+$'

# The workflow file set is deliberately the same one renovate.json's
# customManagers match (`/^\.github/workflows/[^/]+\.ya?ml$/`): top level only,
# `.yml` or `.yaml`. A pin this script reads but Renovate does not — or the
# reverse — would be a lockstep between the wrong two things.
workflow_files() {
  local f
  for f in "$root"/.github/workflows/*.yml "$root"/.github/workflows/*.yaml; do
    [ -e "$f" ] && printf '%s\n' "$f"
  done
  return 0
}

# The value a pin key carries, given everything on the line AFTER the key —
# e.g. `" 1.97.1 # note"` from block style, or `" 1.98.0 }"` from flow style.
#
# It takes the first TOKEN rather than the rest of the line: leading whitespace
# is dropped and the value ends at the next whitespace, `,` or `}`. That is what
# makes flow style readable, and reading it is the point. YAML spells one
# mapping two ways, and renovate.json's `toolchain:\s*(\d+\.\d+\.\d+)` reads
# both, so `with: { toolchain: 1.98.0 }` is a pin Renovate tracks and bumps.
# Rest-of-line trimming yields `1.98.0 }`, which fails the SEMVER test below —
# so the guard would have called an actively-tracked pin unreadable. A
# flow-style pin is therefore ACCEPTED and compared, not reported: it is
# tracked, so it can drift, and comparing pins that can drift is the whole job
# (issue #710).
#
# Ending at whitespace also subsumes the trailing-comment strip this function
# used to do, because YAML requires whitespace before a `#` comment; `1.97.1#x`
# is one scalar to a YAML parser and is not a version, so failing it is right.
#
# Quotes are deliberately NOT stripped: renovate.json matches a BARE X.Y.Z, so
# `toolchain: "1.97.1"` is a pin Renovate cannot read even though YAML gives it
# the same value. Normalising the quotes away here would hand back a
# valid-looking version and let that site pass — which is the exact silent-rot
# case check 1 above exists to catch, so the quotes have to survive into the
# SEMVER test and fail it. Flow style does not weaken that: `{ toolchain:
# "1.97.1" }` ends at the `}` with its quotes intact and fails just the same.
pin_value() {
  local s="$1"
  s="${s#"${s%%[![:space:]]*}"}"
  s="${s%%[[:space:]]*}"
  s="${s%%,*}"
  s="${s%%\}*}"
  printf '%s' "$s"
}

# The candidate lines for one pin token: `<lineno>:<text>` for every NON-COMMENT
# line of `$2` that contains `$1` anywhere.
#
# Anywhere is the load-bearing word, and it is not a stylistic choice — it is
# what renovate.json does. Its customManagers are unanchored, so they match
# their token wherever it appears on a line. `scan_workflow_toolchain` used to
# anchor at `^[[:space:]]*toolchain:`, i.e. block style only, so a flow-style
# site (`with: { toolchain: 1.98.0 }`) was a real, Renovate-bumped pin that this
# guard could not see: it would drift while the check reported `ok` (issue
# #710). Both scanners share this helper so the two cannot diverge again.
#
# The FULL-LINE COMMENT exclusion is the one deliberate divergence from
# Renovate, and it is why this was not a one-line regex swap. ci.yml's own
# header reads "match on `toolchain:` and `tool: cargo-nextest@` anywhere under
# .github/workflows"; un-anchoring without it makes that line a site, `pin_value`
# yields a backtick, and the guard reports the repository's documentation OF
# THIS CHECK as an unreadable pin — a false positive on the very file the check
# exists for. Renovate ignores that line too, for its own reason (no bare X.Y.Z
# follows the token there), so the exclusion costs nothing as the files stand.
# What it would cost, if someone wrote a literal version into a full-line
# comment, is a pin Renovate bumps and this guard never compares — the harmless
# direction (an upgrade PR nobody asked for, not a drift nobody sees), and the
# same ci.yml header already says in prose not to write versions there.
pin_lines() {
  grep -nE "^[[:space:]]*([^#[:space:]].*)?$1" "$2" || true
}

# Emits "<file>:<line> <version>" per site. `dtolnay/rust-toolchain`'s input.
scan_workflow_toolchain() {
  local f hit lineno value
  while IFS= read -r f; do
    while IFS= read -r hit; do
      lineno="${hit%%:*}"
      value="$(pin_value "${hit#*toolchain:}")"
      # A shell expansion is not a pin. `windows-cross-check` echoes a resolved
      # rustup directory as `toolchain: $WINDOWS_CROSS_CHECK_TOOLCHAIN`, which
      # is diagnostics, not a version — and Renovate's regex skips it for the
      # same reason.
      case "$value" in
        *'$'*) continue ;;
      esac
      if ! printf '%s' "$value" | grep -qE "$SEMVER"; then
        printf '%s%s:%s has an unreadable Rust toolchain pin: %s. The customManager in renovate.json matches a bare X.Y.Z here; anything else silently stops being tracked.\n' \
          "$SCAN_ERR" "${f#"$root"/}" "$lineno" "'$value'"
        continue
      fi
      printf '%s:%s %s\n' "${f#"$root"/}" "$lineno" "$value"
    done < <(pin_lines 'toolchain:' "$f")
  done < <(workflow_files)
}

# Emits "<file>:<line> <version>" per site. `taiki-e/install-action`'s input.
scan_workflow_nextest() {
  local f hit lineno rest token value
  while IFS= read -r f; do
    while IFS= read -r hit; do
      lineno="${hit%%:*}"
      rest="${hit#*:}"
      while IFS= read -r token; do
        value="${token#cargo-nextest}"
        value="${value#@}"
        if [ -z "$value" ]; then
          printf '%s%s:%s names cargo-nextest with no version. Every workflow pin is explicit — never @latest / @nextest.\n' \
            "$SCAN_ERR" "${f#"$root"/}" "$lineno"
          continue
        fi
        if ! printf '%s' "$value" | grep -qE "$SEMVER"; then
          printf '%s%s:%s has an unreadable cargo-nextest pin: %s.\n' \
            "$SCAN_ERR" "${f#"$root"/}" "$lineno" "'$value'"
          continue
        fi
        # The value is a good version, but Renovate only finds it where the
        # tool name follows `tool:` DIRECTLY: its regex is
        # `tool:\s*cargo-nextest@(\d+\.\d+\.\d+)`. `tool: "cargo-nextest@X.Y.Z"`
        # means the same thing to YAML and matches nothing, so the pin stops
        # being tracked with nothing going red — the same silent-rot class as a
        # quoted `toolchain:`, and reported for the same reason.
        if ! printf '%s' "$rest" | grep -qE "tool:[[:space:]]*cargo-nextest@$value"; then
          printf '%s%s:%s has a cargo-nextest pin renovate.json cannot read. Its regex wants `tool:` followed directly by a bare cargo-nextest@X.Y.Z; quoting it silently stops the pin being tracked.\n' \
            "$SCAN_ERR" "${f#"$root"/}" "$lineno"
          continue
        fi
        printf '%s:%s %s\n' "${f#"$root"/}" "$lineno" "$value"
      # `}` is in the excluded set for the same reason `pin_value` stops there:
      # a flow-style `with: {tool: cargo-nextest@0.9.143}` is a pin Renovate
      # reads, and without it the token would come back as `0.9.143}` and be
      # reported unreadable (issue #710). Comment lines are excluded by
      # `pin_lines`, so prose that mentions `tool: cargo-nextest@` — ci.yml's
      # own header does — is not a site.
      done < <(printf '%s' "$rest" | grep -oE "cargo-nextest(@[^[:space:],}\"']*)?" || true)
    done < <(pin_lines 'cargo-nextest' "$f")
  done < <(workflow_files)
}

# Emits "<file>:<line> <version>" per site. `pnpm/action-setup`'s `version:`
# input (issue #1262).
#
# This pin is NOT on one line with a token of its own, which is why it gets an
# awk walk rather than `pin_lines`. `version:` is a key half the actions in the
# world take, so the only thing that makes a given `version:` a pnpm pin is
# that it sits in the same STEP as `uses: pnpm/action-setup@…`. The walk
# therefore finds each such `uses:`, backs up to the `- ` that opens its step,
# and reads the `version:` key of that step's `with:` mapping, looking from
# there to the next line indented no deeper than that dash — so it reads the
# input whichever order the step's keys are written in, and in block
# (`version: 11.22.0`) or flow (`with: { version: 11.22.0 }`) style. A
# `version:` elsewhere in the step (under `env:`, say) is not the input.
#
# Renovate reads this pin with a REGEX, and that decides what counts as
# unreadable here. Until issue #1319 it was read by the github-actions
# known-actions registry (`known-actions/npm.ts`) as depType `uses-with` — a
# YAML parser, so every valid spelling of the step was tracked and this walk
# accepted them all. That lane is now disabled for pnpm, because it sourced
# versions from npm that devbox could not follow yet. The pin is read instead by
# renovate.json's pnpm customManager, from the devbox datasource, and its regex
# matches ONE layout, on consecutive lines, with the version bare:
#
#   - uses: pnpm/action-setup@<ref>
#     with:
#       version: X.Y.Z
#
# So the walk still FINDS a pin in any layout — that is what turns a reformat
# into an error instead of an absence — but it reports every site outside that
# layout: a quoted version, a flow-style `with: { … }`, another input ahead of
# `version:`, keys ahead of `uses:`, a comment on the `with:` line. Each is valid
# YAML that Renovate would silently stop bumping, so its next grouped pnpm PR
# would carry devbox.json's half alone and fail this very check. The one place
# the guard is stricter than the regex is a blank line between those lines,
# which the regex's `\s*` tolerates; stricter only ever fails early.
# `renovate_reads_exactly_the_pnpm_sites_the_guard_finds` in
# `xtask/linkage-check/src/pin_lockstep.rs` runs that regex over the real
# workflows and requires the sites and versions this walk finds, so the two
# cannot drift apart silently. One matching layer of quotes is still stripped
# before the SEMVER test, so a quoted major is reported as inexact rather than
# only as misformatted.
#
# What stays an error is anything that is not an exact X.Y.Z. That is the whole
# of issue #1262: `version: 12` was accepted by the action and floated to every
# 12.x the moment it shipped, and 12.6.0 hung `desktop-browser` with no commit
# here to review or revert. A step with no `version:` at all is an error too.
scan_workflow_pnpm() {
  local f
  while IFS= read -r f; do
    awk -v file="${f#"$root"/}" -v scanerr="$SCAN_ERR" -v q="'" '
      function indent(s) { match(s, /^ */); return RLENGTH }
      function is_comment(s) { return s ~ /^[[:space:]]*(#.*)?$/ }
      # Same token rule as the shell `pin_value` above: drop leading space, end
      # at whitespace, `,` or `}`. Then peel one matching layer of quotes.
      function value_of(s,   v) {
        v = s
        sub(/^[[:space:]]+/, "", v)
        sub(/[[:space:],}].*$/, "", v)
        if (length(v) >= 2 && (v ~ /^".*"$/ || (substr(v, 1, 1) == q && substr(v, length(v), 1) == q)))
          v = substr(v, 2, length(v) - 2)
        return v
      }
      # Each line is kept with any TRAILING comment removed — YAML starts one at
      # a `#` preceded by whitespace — so `run_install: false # was version: 12`
      # is not read as a `version:` input. Indentation is unaffected.
      # Net `{` minus `}` in `s`, counting only braces OUTSIDE quoted scalars,
      # so `package_json_file: "${{ matrix.file }}"` inside a multi-line flow
      # mapping does not look like the mapping closing. The quote state is the
      # global `instr`, reset when a flow mapping opens and carried across its
      # lines, because a quoted scalar may itself span lines.
      function brace_delta(s,   i, c, d) {
        d = 0
        for (i = 1; i <= length(s); i++) {
          c = substr(s, i, 1)
          if (instr != "") {
            if (instr == "\"" && c == "\\") i++
            else if (c == instr) instr = ""
            continue
          }
          if (c == "\"" || c == q) instr = c
          else if (c == "{") d++
          else if (c == "}") d--
        }
        return d
      }
      # `raw` keeps the line as written, for the layout test against
      # the regex in renovate.json, which sees trailing comments too.
      { raw[NR] = $0; l = $0; sub(/[[:space:]]#.*$/, "", l); line[NR] = l }
      END {
        for (i = 1; i <= NR; i++) {
          if (is_comment(line[i])) continue
          # An optional quote before the action: the regex in renovate.json matches
          # `pnpm/action-setup@` anywhere on the line, so
          # `uses: "pnpm/action-setup@…"` is the same tracked step.
          if (line[i] !~ /uses:[[:space:]]*["\047]?pnpm\/action-setup@/) continue

          # The `- ` that opens this step: this line, or the nearest one above
          # it indented LESS than this `uses:` key.
          key_at = indent(line[i])
          start = i
          if (line[i] !~ /^ *- /) {
            for (start = i - 1; start >= 1; start--) {
              if (line[start] ~ /^ *- / && indent(line[start]) < key_at) break
            }
            if (start < 1) start = i
          }
          dash_at = indent(line[start])

          # Only the `with:` mapping of the step is read. A `version:` elsewhere
          # in the step (`env: { version: … }`, say) is not an input of the action,
          # and reading it would let a step with no pin pass as pinned.
          # `with_at` is the column of the `with:` key while inside its block
          # form, or -1; the flow form is read on the `with:` line itself.
          # `in_flow` is set while a flow mapping opened on the `with:` line
          # (`with: {`) continues onto later lines, until its closing brace.
          found = 0
          with_at = -1
          in_flow = 0
          for (j = start; j <= NR; j++) {
            # Applies inside a flow mapping too: YAML indents its continuation
            # lines deeper than the step, so an unbalanced quote or brace can
            # never carry the read into the next step.
            if (j > start && !is_comment(line[j]) && indent(line[j]) <= dash_at) break
            if (is_comment(line[j])) continue
            if (with_at >= 0 && indent(line[j]) <= with_at) with_at = -1
            cand = ""
            if (in_flow) {
              cand = line[j]
              flow_depth += brace_delta(cand)
              if (flow_depth <= 0) in_flow = 0
            } else if (match(line[j], /^ *(- +)?with:/)) {
              after = substr(line[j], RSTART + RLENGTH)
              if (after ~ /^[[:space:]]*$/) {
                with_at = RLENGTH - 5
                continue
              }
              cand = after
              if (after ~ /^[[:space:]]*\{/) {
                instr = ""
                flow_depth = brace_delta(after)
                if (flow_depth > 0) in_flow = 1
              }
            } else if (with_at >= 0) {
              cand = line[j]
            }
            if (cand == "") continue
            if (!match(cand, /(^|[[:space:]{,])version:/)) continue
            found = 1
            rest = substr(cand, RSTART + RLENGTH)
            v = value_of(rest)
            # The SEMVER test written out rather than passed in with `-v`: awk
            # processes escapes in a `-v` value, so `\.` would arrive as `.`
            # and match any character.
            if (v !~ /^[0-9]+\.[0-9]+\.[0-9]+$/) {
              printf "%s%s:%d has a pnpm/action-setup version that is not an exact X.Y.Z: %s%s%s. A major or a range floats to whatever pnpm ships next, with no commit here to review or revert (issue #1262).\n", scanerr, file, j, q, v, q
              continue
            }
            # The layout the pnpm customManager in renovate.json can read (see the
            # comment above this function): `with:` alone on the line after
            # `uses:`, and a bare `version: X.Y.Z` on the line after that.
            if (!(j == i + 2 && raw[i + 1] ~ /^[[:space:]]*with:[[:space:]]*$/ && raw[j] ~ /^[[:space:]]*version:[[:space:]]*[0-9]+\.[0-9]+\.[0-9]+/)) {
              printf "%s%s:%d has a pnpm/action-setup version renovate.json cannot read. Its pnpm customManager is a regex that wants exactly this layout, on consecutive lines: the `uses: pnpm/action-setup@...` line, then `with:` alone, then a bare `version: X.Y.Z`. Any other spelling (a quoted version, a flow-style `with: { ... }`, another input before `version:`, keys ahead of `uses:`, a comment on the `with:` line) is valid YAML that Renovate silently stops bumping, so its next pnpm PR would carry only the devbox.json half (issue #1319).\n", scanerr, file, j
              continue
            }
            printf "%s:%d %s\n", file, j, v
          }
          if (!found) {
            printf "%s%s:%d uses pnpm/action-setup with no version: input. Every workflow pin is explicit.\n", scanerr, file, i
          }
        }
      }
    ' "$f"
  done < <(workflow_files)
}

# Every `<name><TAB><version>` pair in devbox.json's `packages`, in file order.
#
# `packages` HAS TWO SPELLINGS and devbox writes both, which is why this is a
# parser rather than the one-line `grep -oE "\"$name@[^\"]*\""` it used to be.
# The array form (`"rustc@1.97.1"`) is what a file only ever touched by plain
# `devbox add <pkg>` keeps. The object form (`"rustc": "1.97.1"`, or
# `"rustc": {"version": "1.97.1", …}` once a package carries a per-package
# option) is what devbox REWRITES THE WHOLE FILE to the moment any one package
# takes an option — `--disable-plugin` on nodejs (issue #791) converted all 22
# entries in one go. Reading only the array form therefore did not fail on the
# one changed entry; it lost every Rust pin at once and said "devbox.json pins
# no rustc at all" four times over. That is the loud direction, and the "or its
# spelling changed (fix the script)" clause in that message is exactly this fix.
#
# Reading both is also what keeps the lockstep between the right two things.
# Renovate's devbox manager parses `packages` as a union of the array form and a
# record whose values are either a version string or an object carrying one
# (`lib/modules/manager/devbox/schema.ts`), so BOTH spellings are pins Renovate
# tracks and bumps — and a guard that reads only one of them is blind to drift
# in the other, the same shape of hole as reading only block-style YAML (#710).
#
# Scoped to the `packages` block by a brace/bracket walk rather than grepped
# over the whole file, so a `shell.scripts` entry that happens to be named after
# a package (`"cargo": "cargo build"`) cannot be read as that package's pin. The
# walk tracks string state, so a brace inside a value is not a nesting change.
devbox_pins() {
  awk '
    { all = all $0 "\n" }

    # Index of the character one past the value that starts at `start` (the
    # opening `{` or `[`), honouring nesting and quoted strings.
    function close_at(s, start,   i, c, depth, instr) {
      depth = 0
      instr = 0
      for (i = start; i <= length(s); i++) {
        c = substr(s, i, 1)
        if (instr) {
          if (c == "\\") i++
          else if (c == "\"") instr = 0
          continue
        }
        if (c == "\"") { instr = 1; continue }
        if (c == "{" || c == "[") depth++
        else if (c == "}" || c == "]") {
          depth--
          if (depth == 0) return i + 1
        }
      }
      return length(s) + 1
    }

    # The contents of the first quoted token in `s` — the key of an object
    # entry, or the whole `name@version` of an array entry.
    function unquote(s) {
      if (!match(s, /"[^"]*"/)) return ""
      return substr(s, RSTART + 1, RLENGTH - 2)
    }

    # The contents of the LAST quoted token in a matched `… "key": "value"`
    # head. Written as "drop everything through the opening quote of the value"
    # rather than "take everything after the first colon", because a devbox
    # package name may itself contain one — `path:gcloud#google-cloud-sdk` is
    # two of the entries in this repository.
    function tailvalue(s,   t) {
      t = s
      sub(/^[^"]*"[^"]*"[[:space:]]*:[[:space:]]*"/, "", t)
      sub(/"$/, "", t)
      return t
    }

    # The value of a `"version": "X.Y.Z"` key anywhere in `s`, or "".
    function versionof(s,   t) {
      if (!match(s, /"version"[[:space:]]*:[[:space:]]*"[^"]*"/)) return ""
      t = substr(s, RSTART, RLENGTH)
      sub(/^"version"[[:space:]]*:[[:space:]]*"/, "", t)
      sub(/"$/, "", t)
      return t
    }

    function emit_array_entry(tok,   at) {
      at = index(tok, "@")
      # A version-less entry (a `path:` flake ref) is emitted with an EMPTY
      # version rather than dropped: `scan_devbox` only looks up the names it
      # was asked for, and for one of those an empty value has to reach the
      # "not an exact X.Y.Z version" complaint instead of reading as absent.
      if (at > 0) print substr(tok, 1, at - 1) "\t" substr(tok, at + 1)
      else print tok "\t"
    }

    END {
      p = index(all, "\"packages\"")
      if (p == 0) exit
      s = substr(all, p)
      if (!match(s, /^"packages"[[:space:]]*:[[:space:]]*[\[{]/)) exit
      # The match ends ON the opening bracket, so RLENGTH indexes it.
      open_at = RLENGTH
      body = substr(s, open_at, close_at(s, open_at) - open_at)

      # Every branch below is anchored at `^`, so RSTART is 1 and RLENGTH alone
      # says how far to advance. Both are SAVED before anything else runs:
      # `match` is global state in awk, and calling `unquote` between reading
      # RLENGTH and using it silently reinterprets the rest of the file.
      while (length(body) > 0) {
        # `"name": { … }` — a package carrying per-package options.
        if (match(body, /^[][{}[:space:],]*"[^"]*"[[:space:]]*:[[:space:]]*\{/)) {
          head = substr(body, 1, RLENGTH)
          obj_at = RLENGTH
          obj_end = close_at(body, obj_at)
          v = versionof(substr(body, obj_at, obj_end - obj_at))
          # An object with no `version` key is still an entry, and is printed
          # with an EMPTY version: `scan_devbox` reports that as unreadable, and
          # `scan_rust_flake` asks only whether the entry is there.
          print unquote(head) "\t" v
          body = substr(body, obj_end)
          continue
        }
        # `"name": "version"` — the ordinary object entry.
        if (match(body, /^[][{}[:space:],]*"[^"]*"[[:space:]]*:[[:space:]]*"[^"]*"/)) {
          head = substr(body, 1, RLENGTH)
          body = substr(body, RLENGTH + 1)
          print unquote(head) "\t" tailvalue(head)
          continue
        }
        # `"name@version"` — the array entry.
        if (match(body, /^[][{}[:space:],]*"[^"]*"/)) {
          head = substr(body, 1, RLENGTH)
          body = substr(body, RLENGTH + 1)
          emit_array_entry(unquote(head))
          continue
        }
        # Anything else (a bare `true`, a number, an unrecognised shape): step
        # over one character and keep going. Nothing is invented from it, so an
        # unreadable spelling loses its pins loudly rather than inventing one.
        body = substr(body, 2)
      }
    }
  ' "$root/devbox.json"
}

# Emits "devbox.json(<name>) <version>" per named package in devbox.json.
scan_devbox() {
  local name value found pins
  pins="$(devbox_pins)"
  for name in "$@"; do
    found=0
    while IFS= read -r value; do
      found=1
      if ! printf '%s' "$value" | grep -qE "$SEMVER"; then
        printf '%s%s\n' "$SCAN_ERR" "devbox.json pins $name at '$value', which is not an exact X.Y.Z version."
        continue
      fi
      printf 'devbox.json(%s) %s\n' "$name" "$value"
    done < <(printf '%s\n' "$pins" | awk -F'\t' -v n="$name" '$1 == n { print $2 }')
    # A component that VANISHED is not a component that agrees. `compare` only
    # ever sees the versions that were found, so without this a devbox.json
    # which dropped or renamed one package of a class would leave the others agreeing
    # with the workflows and the whole class passing. Check 2 catches that only
    # when EVERY name in the class is gone; this is its per-name half.
    if [ "$found" -eq 0 ]; then
      printf '%s%s\n' "$SCAN_ERR" "devbox.json pins no $name at all. Each package named here is half of a version duplicated into .github/workflows/, so an absent one cannot be in lockstep with anything. If it was removed or renamed deliberately, update this script's caller to match."
    fi
  done
}

# The devbox half of the Rust toolchain (issue #3123): the version
# `rust-official/flake.nix` asks for and the one the hashes in it are for, each
# as "<site> <version>".
#
# Renovate raises the first and cannot run the script that writes the second, so
# a mismatch is what every Renovate Rust PR looks like until somebody runs it.
# Nix would refuse too, but only in a job that builds the shell; this needs
# nothing but the checkout.
#
# It also requires every component for every system. The two lists are written
# out HERE and not read from the flake, because CI's `devbox` job builds the
# shell on x86_64 Linux only: a Mac toolchain without clippy would fail nowhere.
# scripts/update-rust-hashes.sh has the same two lists.
RUST_COMPONENTS=(rustc rust-std cargo clippy rustfmt)
RUST_SYSTEMS=(
  "x86_64-linux x86_64-unknown-linux-gnu"
  "aarch64-linux aarch64-unknown-linux-gnu"
  "aarch64-darwin aarch64-apple-darwin"
)
scan_rust_flake() {
  local flake="rust-official/flake.nix" lock="rust-official/flake.lock"
  local entry="path:rust-official#rust-toolchain" pins name hits version="" hashed=""
  local system target component installs revs code
  # `grep -q` stops reading at its first match. In a pipe, whatever writes to it
  # can then die of SIGPIPE, which `pipefail` turns into "no match", now and
  # then. So no search in this function reads from a pipe.
  pins="$(devbox_pins | cut -f1)"
  if ! grep -qxF "$entry" <<<"$pins"; then
    printf '%s%s\n' "$SCAN_ERR" "devbox.json has no \"$entry\" entry, so the devbox shell does not get the Rust toolchain this check compares."
  fi
  # Beside the official toolchain, a nixpkgs one of these would shadow it or be
  # shadowed by it, at a version nothing here compares.
  for name in rustc cargo clippy rustfmt rustup; do
    if grep -qxF "$name" <<<"$pins"; then
      printf '%s%s\n' "$SCAN_ERR" "devbox.json lists $name beside \"$entry\". The devbox shell takes all of its Rust tools from $flake; remove the package."
    fi
  done

  # The shape renovate.json's customManager reads, and exactly one of it.
  hits="$(grep -nE '^[[:space:]]*rustVersion = "[0-9]+\.[0-9]+\.[0-9]+";' "$root/$flake" 2>/dev/null || true)"
  if [ -z "$hits" ] || [ "$(printf '%s\n' "$hits" | wc -l)" -ne 1 ]; then
    printf '%s%s\n' "$SCAN_ERR" "$flake must have exactly one \`rustVersion = \"X.Y.Z\";\` line. The customManager in renovate.json matches that; anything else silently stops being tracked."
  else
    version="$(printf '%s' "$hits" | cut -d'"' -f2)"
    printf '%s:%s %s\n' "$flake" "${hits%%:*}" "$version"
  fi
  hashed="$(grep -nE '^[[:space:]]*version = "[0-9]+\.[0-9]+\.[0-9]+";$' "$root/$flake" 2>/dev/null || true)"
  if [ -z "$hashed" ] || [ "$(printf '%s\n' "$hashed" | wc -l)" -ne 1 ]; then
    printf '%s%s\n' "$SCAN_ERR" "$flake does not name the one Rust version its hashes are for. Run scripts/update-rust-hashes.sh."
  else
    printf '%s:%s %s\n' "$flake" "${hashed%%:*}" "$(printf '%s' "$hashed" | cut -d'"' -f2)"
    hashed="$(printf '%s' "$hashed" | cut -d'"' -f2)"
    if [ -n "$version" ] && [ "$version" != "$hashed" ]; then
      printf '%s%s\n' "$SCAN_ERR" "$flake holds the hashes of Rust $hashed, but its rustVersion is $version. Run scripts/update-rust-hashes.sh and commit the result."
    fi
  fi

  # "<target> <component>" for every hash, and "install <component>" for every
  # entry of the list the flake installs from.
  installs="$(awk '
    /^[[:space:]]*[a-z0-9_-]+ = \{$/ { target = $1; next }
    /^[[:space:]]*\};$/ { target = ""; next }
    target != "" && /^[[:space:]]*[a-z-]+ = "[0-9a-f]+";$/ && length($3) == 67 { print target, $1 }
    /^[[:space:]]*components = \[.*\];$/ {
      gsub(/.*\[|\].*|"/, ""); n = split($0, c, " ")
      for (i = 1; i <= n; i++) print "install", c[i]
    }
  ' "$root/$flake" 2>/dev/null || true)"
  for component in "${RUST_COMPONENTS[@]}"; do
    if ! grep -qxF "install $component" <<<"$installs"; then
      printf '%s%s\n' "$SCAN_ERR" "$flake does not install $component: its \`components\` list must name it."
    fi
  done
  for target in "${RUST_SYSTEMS[@]}"; do
    system="${target%% *}" target="${target#* }"
    if ! grep -qE "^[[:space:]]*$system = \"$target\";\$" "$root/$flake" 2>/dev/null; then
      printf '%s%s\n' "$SCAN_ERR" "$flake does not supply $system ($target), which the devbox shell supports."
    fi
    for component in "${RUST_COMPONENTS[@]}"; do
      if ! grep -qxF "$target $component" <<<"$installs"; then
        printf '%s%s\n' "$SCAN_ERR" "$flake has no hash of $component for $target. Run scripts/update-rust-hashes.sh and commit the result."
      fi
    done
  done

  # devbox decides from flake.nix alone whether a shell is up to date, so what
  # the toolchain is built from must be named there: nixpkgs by revision, with
  # the lock on the same one, and nothing read from a second file.
  name="$(sed -nE 's/^[[:space:]]*inputs\.nixpkgs\.url = "github:NixOS\/nixpkgs\/([0-9a-f]{40})";$/\1/p' "$root/$flake" 2>/dev/null || true)"
  revs="$(sed -nE 's/^[[:space:]]*"rev": "([0-9a-f]{40})",?$/\1/p' "$root/$lock" 2>/dev/null | sort -u || true)"
  if [ -z "$name" ]; then
    printf '%s%s\n' "$SCAN_ERR" "$flake must name nixpkgs by its full revision. With a branch, a change to $lock alone leaves existing devbox shells on the old toolchain."
  elif [ "$revs" != "$name" ]; then
    printf '%s%s\n' "$SCAN_ERR" "$lock is not at the nixpkgs revision $flake names ($name). Change the revision in flake.nix, then run \`nix flake lock path:rust-official\`."
  fi
  code="$(grep -vE '^[[:space:]]*#' "$root/$flake" 2>/dev/null || true)"
  if grep -qE 'readFile|import|[ (]\./' <<<"$code"; then
    printf '%s%s\n' "$SCAN_ERR" "$flake reads another file. devbox does not notice a change to that file, so existing shells would stay on the old toolchain; keep the value in flake.nix."
  fi
}

# Both sides of one pin class. `$1` is the human name, `$2`/`$3` the collected
# "<site> <version>" lines, `$4` what to call the devbox side when it is not
# devbox.json itself.
compare() {
  local class="$1" devbox_raw="$2" workflow_raw="$3" devbox_name="${4:-devbox.json}"
  local devbox_sites workflow_sites devbox_versions workflow_versions

  note_scan_errors "$devbox_raw"
  note_scan_errors "$workflow_raw"
  devbox_sites="$(sites_only "$devbox_raw")"
  workflow_sites="$(sites_only "$workflow_raw")"

  if [ -z "$devbox_sites" ]; then
    err "$class: $devbox_name pins nothing for this class. Either the pin was removed (drop it from this script) or its spelling changed (fix the script) — passing vacuously is not an option."
    return
  fi
  if [ -z "$workflow_sites" ]; then
    err "$class: no workflow pins this class. .github/workflows/ must pin the same version $devbox_name does; an absent pin means CI floats."
    return
  fi

  devbox_versions="$(printf '%s\n' "$devbox_sites" | awk '{print $2}' | sort -u)"
  workflow_versions="$(printf '%s\n' "$workflow_sites" | awk '{print $2}' | sort -u)"

  if [ "$(printf '%s\n' "$devbox_versions" | wc -l)" -ne 1 ]; then
    err "$class: $devbox_name is internally inconsistent ($(printf '%s' "$devbox_versions" | tr '\n' ' ')):"
    printf '%s\n' "$devbox_sites" | sed 's/^/         /' >&2
    return
  fi
  if [ "$(printf '%s\n' "$workflow_versions" | wc -l)" -ne 1 ]; then
    err "$class: .github/workflows/ is internally inconsistent ($(printf '%s' "$workflow_versions" | tr '\n' ' ')):"
    printf '%s\n' "$workflow_sites" | sed 's/^/         /' >&2
    return
  fi

  if [ "$devbox_versions" != "$workflow_versions" ]; then
    err "$class: $devbox_name pins $devbox_versions, .github/workflows/ pins $workflow_versions. The local gate and CI would run different builds."
    printf '%s\n%s\n' "$devbox_sites" "$workflow_sites" | sed 's/^/         /' >&2
    return
  fi

  printf 'ok: %s pinned at %s on both sides (%s workflow site(s))\n' \
    "$class" "$devbox_versions" "$(printf '%s\n' "$workflow_sites" | wc -l | tr -d ' ')"
}

if [ "${pnpm_sites_only:-0}" -eq 1 ]; then
  scan_workflow_pnpm
  exit 0
fi
if [ "${toolchain_sites_only:-0}" -eq 1 ]; then
  scan_workflow_toolchain
  exit 0
fi
if [ "${nextest_sites_only:-0}" -eq 1 ]; then
  scan_workflow_nextest
  exit 0
fi

# rustc, cargo, clippy and rustfmt come from one flake at one version, as the
# workflows' single `toolchain:` input gives CI all four.
compare "Rust toolchain" \
  "$(scan_rust_flake)" \
  "$(scan_workflow_toolchain)" \
  "rust-official/"

compare "cargo-nextest" \
  "$(scan_devbox cargo-nextest)" \
  "$(scan_workflow_nextest)"

# pnpm is the desktop app's package manager: devbox.json's `pnpm` is what a
# `devbox shell` runs `pnpm install` / `pnpm test` with, and
# `pnpm/action-setup`'s `version:` is what `desktop-web`, `desktop-browser` and
# the release's desktop bundle run them with (issue #1262).
compare "pnpm" \
  "$(scan_devbox pnpm)" \
  "$(scan_workflow_pnpm)"

if [ "$fail" -ne 0 ]; then
  cat >&2 <<'EOF'

The pins of the devbox shell and .github/workflows/ must match exactly: `cargo
test-fast` / `cargo test-e2e` in a devbox shell and `cargo nextest run` in CI
are supposed to be the same claim, and so are `pnpm install` / `pnpm test` in
desktop/, and they are not while these disagree.

Both sides move together in ONE pull request. renovate.json holds the
toolchain-class devbox packages for a human precisely so the two halves can be
landed as one change; see the "Devbox toolchain packages" rule there.
EOF
  exit 1
fi

exit 0
