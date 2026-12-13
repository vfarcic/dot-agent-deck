#!/usr/bin/env bash
# Agent CLI updater, installed by scripts/box/bootstrap.sh as ~/.local/bin/dad-agent-update.
# Runs every 4 hours from the dad-agent-update.timer user unit (issue #2806), so the
# box's real-agent tests run against the releases users get. Why it exists and
# what it leaves alone: docs/develop/box-agent-updates.md.
#
#   dad-agent-update             # upgrade what is behind
#   dad-agent-update --dry-run   # say what it would upgrade, change nothing
#
# It upgrades the npm-installed agents that do not update themselves here:
# Codex, Pi and OpenCode 2.x. Claude Code updates itself and is not touched.
# Each one's own update command (`codex update`, `pi update --self`, `opencode
# upgrade`) is an `npm install -g <package>` against whichever npm comes first
# on PATH, whose global prefix on this box is not where the agent lives (the
# devbox npm's is read-only in /nix/store, Pi's is root's /usr/local, and
# OpenCode 2.x is a non-global install under ~/.local/share/dot-agent-deck). So
# this runs that same install itself, pointed at the prefix the agent's binary
# resolves into.
#
# For each agent:
#   - an agent with any process running (its executable or a script argument
#     resolves into its package, or the process is named after it) is skipped
#     and tried again next run: replacing an install under a running agent can
#     break it mid-session;
#   - an agent already on npm's `latest` is left alone; OpenCode is held to the
#     major it has (the deck's support for a new major comes first);
#   - a prefix the user cannot write is installed with `sudo -n`, as bootstrap
#     installs it (DAD_AGENT_UPDATE_SUDO=0 skips it instead);
#   - a failed upgrade warns and leaves the agent where it was.
# One line per agent goes to stdout (the journal) and to $LOG, naming the
# version moved from and to. It always exits 0 once it has run: a failure is a
# warning, never a failed unit.
set -u

DRY_RUN="${DRY_RUN:-0}"
for arg in "$@"; do
  case "$arg" in
    -n|--dry-run) DRY_RUN=1 ;;
    -h|--help) sed -n '2,/^set -u/{/^set -u/d;s/^# \{0,1\}//;p}' "$0"; exit 0 ;;
    *) echo "dad-agent-update: unknown argument: $arg (try --help)" >&2; exit 2 ;;
  esac
done

LOG="${LOG:-$HOME/.local/state/dad-agent-update.log}"
SUDO_OK="${DAD_AGENT_UPDATE_SUDO:-1}"
mkdir -p "$(dirname "$LOG")"

# One run at a time: a manual run while the timer's is going waits for nothing.
exec 9>"$LOG.lock"
flock -n 9 || { echo "dad-agent-update: another run holds $LOG.lock; nothing done"; exit 0; }

say() {
  local line
  line="$(date -Is) $*"
  [ "$DRY_RUN" = 1 ] && line="$line (dry run)"
  echo "$line"
  echo "$line" >> "$LOG"
}

# The agent's own executable on PATH: the first `name` that is not a launcher
# the deck writes (the telemetry shim, whose second line marks it).
agent_bin() {
  local name=$1 dir c l1 l2
  local IFS=:
  for dir in $PATH; do
    c="${dir:-.}/$name"
    [ -f "$c" ] && [ -x "$c" ] || continue
    l1=; l2=
    { IFS= read -r l1 && IFS= read -r l2; } < "$c" 2>/dev/null
    [ "$l1" = '#!/bin/sh' ] && case "$l2" in '# Written by dot-agent-deck:'*) continue ;; esac
    echo "$c"
    return 0
  done
  return 1
}

# The "version" in a package.json, read without jq or node.
pkg_version() {
  sed -En '0,/^[[:space:]]*"version":[[:space:]]*"([^"]+)".*/s//\1/p' "$1/package.json" 2>/dev/null
}

# Whether version $1 is older than $2.
older() {
  [ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | head -n1)" = "$1" ]
}

# PIDs of processes of the agent installed in package dir $1, named $2: a
# process whose executable resolves into the package (a native binary), one
# with an absolute argument that resolves into it (a node script, started
# through its bin link), or one named after the agent. Erring towards "running"
# only delays an upgrade by a day.
running_pids() {
  local pkg=$1 name=$2 p pid exe arg
  for p in /proc/[0-9]*; do
    pid=${p#/proc/}
    [ "$pid" = "$$" ] && continue
    exe=$(readlink "$p/exe" 2>/dev/null) || continue
    case "$exe" in "$pkg"/*) echo "$pid"; continue ;; esac
    [ "$(cat "$p/comm" 2>/dev/null)" = "$name" ] && { echo "$pid"; continue; }
    while IFS= read -r -d '' arg; do
      case "$arg" in
        /*) case "$(readlink -f -- "$arg" 2>/dev/null)" in "$pkg"/*) echo "$pid"; break ;; esac ;;
      esac
    done < "$p/cmdline" 2>/dev/null
  done
}

# update NAME PACKAGE [hold-major]
update() {
  local name=$1 pkg=$2 hold=${3:-} bin real prefix pkgdir mode npm have latest pids
  local -a cmd
  if ! bin=$(agent_bin "$name"); then
    say "$name: not installed; skipped"
    return
  fi
  real=$(readlink -f -- "$bin")
  case "$real" in
    */lib/node_modules/"$pkg"/*) prefix=${real%%/lib/node_modules/"$pkg"/*}; mode=global ;;
    */node_modules/"$pkg"/*)     prefix=${real%%/node_modules/"$pkg"/*};     mode=local ;;
    *) say "$name: $bin is not an npm install of $pkg ($real); skipped"; return ;;
  esac
  if [ "$mode" = global ]; then pkgdir="$prefix/lib/node_modules/$pkg"; else pkgdir="$prefix/node_modules/$pkg"; fi
  have=$(pkg_version "$pkgdir")
  [ -n "$have" ] || { say "WARNING $name: cannot read the installed version from $pkgdir/package.json; skipped"; return; }

  # The npm that installed a global prefix lives in it when that prefix is a
  # Node install of its own (Codex's ~/.local/lib/nodejs); otherwise PATH's.
  npm=${NPM:-}
  if [ -z "$npm" ]; then
    if [ "$mode" = global ] && [ -x "$prefix/bin/npm" ]; then npm="$prefix/bin/npm"; else npm=npm; fi
  fi
  local path="$PATH"
  [ "$npm" = "$prefix/bin/npm" ] && path="$prefix/bin:$PATH"

  if ! latest=$(PATH="$path" "$npm" view "$pkg" version 2>/dev/null) || [ -z "$latest" ]; then
    say "WARNING $name: could not read $pkg's latest release from npm; still $have"
    return
  fi
  if ! older "$have" "$latest"; then
    say "$name: $have is current"
    return
  fi
  if [ -n "$hold" ] && [ "${latest%%.*}" != "${have%%.*}" ]; then
    say "$name: $have is the newest it follows; $latest is a new major, which waits for the deck's support"
    return
  fi

  pids=$(running_pids "$pkgdir" "$name" | sort -un | paste -sd, -)
  if [ -n "$pids" ]; then
    say "$name: $have -> $latest skipped, running as pid $pids; next run tries again"
    return
  fi

  if [ "$mode" = global ]; then
    cmd=("$npm" install -g --prefix "$prefix" --no-fund --no-audit "$pkg@$latest")
  else
    cmd=("$npm" install --prefix "$prefix" --no-save --no-fund --no-audit "$pkg@$latest")
  fi
  local target=$prefix
  [ "$mode" = global ] && target="$prefix/lib/node_modules"
  if [ ! -w "$target" ]; then
    if [ "$SUDO_OK" != 0 ] && sudo -n true 2>/dev/null; then
      cmd=(sudo -n env "PATH=$path" "${cmd[@]}")
    else
      say "WARNING $name: $have -> $latest skipped, $target is not writable and sudo -n is unavailable (or DAD_AGENT_UPDATE_SUDO=0); run: sudo ${cmd[*]}"
      return
    fi
  fi

  if [ "$DRY_RUN" = 1 ]; then
    say "$name: would upgrade $have -> $latest: ${cmd[*]}"
    return
  fi
  local out
  if ! out=$(PATH="$path" "${cmd[@]}" 2>&1); then
    say "WARNING $name: upgrade $have -> $latest failed; now $(pkg_version "$pkgdir"): $(printf '%s' "$out" | tail -n 3 | tr '\n' ' ')"
    return
  fi
  local now reported
  now=$(pkg_version "$pkgdir")
  if [ "$now" != "$latest" ]; then
    say "WARNING $name: upgrade $have -> $latest left $now installed"
    return
  fi
  # A package whose postinstall puts the platform binary in place (OpenCode)
  # is not usable when npm held install scripts back; ask the binary itself.
  reported=$(PATH="$path" timeout 60 "$bin" --version 2>/dev/null </dev/null | head -n1)
  case "$reported" in
    *"$latest"*) say "$name: upgraded $have -> $latest" ;;
    *) say "WARNING $name: upgraded $have -> $latest, but \`$name --version\` reports '${reported:-nothing}' (npm ignore-scripts set? $(PATH="$path" "$npm" config get ignore-scripts 2>/dev/null))" ;;
  esac
}

# NAME:PACKAGE[:hold-major] entries, space-separated; the variable lets a test
# run the script against stand-ins under names no real process carries.
AGENTS="${DAD_AGENT_UPDATE_AGENTS:-codex:@openai/codex pi:@earendil-works/pi-coding-agent opencode:@opencode/cli:hold-major}"
for entry in $AGENTS; do
  IFS=: read -r a_name a_pkg a_hold <<< "$entry"
  update "$a_name" "$a_pkg" "$a_hold"
done
exit 0
