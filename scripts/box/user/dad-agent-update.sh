#!/usr/bin/env bash
# Agent CLI updater, installed by scripts/box/bootstrap.sh as ~/.local/bin/dad-agent-update.
# Run by hand after a release, when the agents are usually stopped (the
# tag-release skill's last step, issue #2806), so the box's real-agent tests run
# against the releases users get. Why it exists and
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
#   - an agent with any process running, or a prefix another install is
#     changing (bootstrap.sh, install-pinned-opencode.sh, an `npm --prefix`
#     naming it), is skipped and tried again next run: replacing an install
#     under a running agent can break it mid-session (Codex's own app-server
#     daemon does not count: it is a separate install);
#   - an agent already on its newest release is left alone, once its binary
#     answers `--version` with that release; OpenCode follows the newest release
#     in the major it has (the deck's support for a new major comes first);
#   - with npm's ignore-scripts set nothing is installed, since OpenCode's
#     postinstall puts its binary in place;
#   - a root-owned global prefix is installed with `sudo -n npm`, root's own
#     npm, as bootstrap installs it (DAD_AGENT_UPDATE_SUDO=0 skips it instead);
#   - an install gets INSTALL_TIMEOUT (20m) before it is stopped;
#   - OpenCode's own prefix (one holding nothing else) is installed fresh with
#     the working copy moved aside, and put back unless the new binary answers
#     with the new release, or when the run is stopped; a copy a killed run
#     left aside is put back by the next run;
#   - a failed upgrade warns and leaves the agent where it was.
# One line per agent goes to stdout and to $LOG, naming the version moved from
# and to. A failed upgrade is a warning and the run exits 0; a run stopped
# mid-way (TERM, INT, HUP) puts back what it moved aside and exits 143.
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

# One run of this script at a time; installs by bootstrap.sh and
# install-pinned-opencode.sh are detected per agent (busy_pids).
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
# the deck writes (the telemetry shim, whose second line marks it). A link
# that dangles counts: it may point into a node_modules a stopped run left
# moved aside, which update() then restores.
agent_bin() {
  local name=$1 dir c l1 l2
  local IFS=:
  for dir in $PATH; do
    c="${dir:-.}/$name"
    { [ -f "$c" ] && [ -x "$c" ]; } || [ -L "$c" ] || continue
    l1=; l2=
    { IFS= read -r l1 && IFS= read -r l2; } 2>/dev/null < "$c"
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

# Whether version $1 is older than $2, by semver precedence: the X.Y.Z cores
# compare numerically, and a prerelease (X.Y.Z-rc.1) is older than its release,
# which GNU `sort -V` alone gets backwards.
older() {
  local a=$1 b=$2 ac=${1%%-*} bc=${2%%-*}
  [ "$a" = "$b" ] && return 1
  if [ "$ac" = "$bc" ]; then
    case "$a" in *-*) ;; *) return 1 ;; esac
    case "$b" in *-*) ;; *) return 0 ;; esac
    [ "$(printf '%s\n%s\n' "$a" "$b" | sort -V | head -n1)" = "$a" ]
    return
  fi
  [ "$(printf '%s\n%s\n' "$ac" "$bc" | sort -V | head -n1)" = "$ac" ]
}

# Whether argument $1 of process dir $2 names a script that installs agents on
# this box: bootstrap.sh (recognised by the updater beside it) or CI's pinned
# OpenCode installer. A relative path is read against the process's cwd.
installer_arg() {
  local arg=$1 p=$2 abs
  case "$arg" in */bootstrap.sh|bootstrap.sh|*/install-pinned-opencode.sh|install-pinned-opencode.sh) ;; *) return 1 ;; esac
  case "$arg" in /*) abs=$arg ;; *) abs="$(readlink "$p/cwd" 2>/dev/null)/$arg" ;; esac
  case "$abs" in
    */install-pinned-opencode.sh) [ -f "$abs" ] ;;
    *) [ -f "${abs%/*}/user/dad-agent-update.sh" ] ;;
  esac
}

# PIDs of processes that make it unsafe to replace the agent installed in
# package dir $1 under prefix $2, named $3:
#   - a process of the agent: its executable resolves into the package (a
#     native binary), an absolute argument resolves into it (a node script,
#     started through its bin link), or its name is the agent's, unless it is
#     Codex's own background daemon (codex_daemon);
#   - another install into the same prefix: an argument that is the prefix
#     itself (`npm install --prefix <prefix>`, `--prefix=<prefix>`);
#   - bootstrap.sh or scripts/install-pinned-opencode.sh, which install agents
#     without naming a prefix;
#   - any npm that changes a package tree (install, ci, update, uninstall,
#     rebuild, prune, dedupe, link, audit fix) anywhere on the box: npm
#     rewrites its process title to `npm install <specs>` without its flags,
#     so its --prefix cannot be read. Only a process that is npm counts (its
#     rewritten title in argv[0], the npm executable, or node running
#     npm-cli.js), not one that merely mentions npm in an argument.
# Each signal is read on its own, so a process whose executable link cannot be
# read (another user's) is still judged by its name and command line. Erring
# towards "busy" only delays an upgrade to the next run.
# npm commands that write a package tree, with their aliases ("audit fix" is
# checked on its own: plain audit writes nothing).
NPM_WRITERS=' install i in isntall add ci clean-install install-test it install-ci-test cit update up upgrade uninstall un remove rm r unlink rebuild rb prune dedupe ddp link ln '
# Whether word $1 (an index) of the words after it names a writing npm
# command: a writer, or `audit` with `fix` after it.
npm_writer_at() {
  local i=$1 w; shift
  local -a words=("$@")
  w=${words[i]:-}
  case "$NPM_WRITERS" in *" $w "*) return 0 ;; esac
  if [ "$w" = audit ]; then
    for w in "${words[@]:i+1}"; do [ "$w" = fix ] && return 0; done
  fi
  return 1
}

# Whether the argv in "$@" is an npm whose command writes a package tree.
npm_writes() {
  local -a rest=()
  local a0=${1:-} a1=${2:-} w cmd= i maybe=
  if [[ $a0 == *' '* ]]; then
    # npm's rewritten title, all in argv[0]: `npm <command> <args>`, its
    # options already dropped, so the command is the word after npm.
    read -ra rest <<< "$a0"
    [ ${#rest[@]} -gt 1 ] && [ "${rest[0]##*/}" = npm ] || return 1
    cmd=${rest[1]} i=1
  else
    if [ "${a0##*/}" = npm ]; then
      rest=("$@")
    elif [[ ${a0##*/} == node* ]] && [ "${a1##*/}" = npm-cli.js ]; then
      rest=("${@:2}")
    else
      return 1
    fi
    # The raw argv: the command is the first word after npm's leading
    # options. An option known to take a value takes the next word with it;
    # one known to take none does not; any other option may take one, so the
    # word after it is only possibly the command: a writer there counts, and
    # anything else is passed over as the option's value.
    for ((i = 1; i < ${#rest[@]}; i++)); do
      w=${rest[i]}
      case "$w" in
        --prefix|-C|--registry|--userconfig|--globalconfig|--cache|--workspace|-w|--loglevel|--location|--tag|--omit|--include|--before|--script-shell|--node-options)
          i=$((i + 1)); maybe= ;;
        -g|--global|-f|--force|-y|--yes|-s|--silent|-q|--quiet|-d|-dd|-ddd|--verbose|--json|--dry-run|--offline|--prefer-offline|--prefer-online|--ignore-scripts|--legacy-peer-deps|--foreground-scripts|--no-*|--save*|-S|-D|-E|-O|-B|*=*)
          maybe= ;;
        -*) maybe=1 ;;
        *)
          if [ -n "$maybe" ]; then
            npm_writer_at "$i" "${rest[@]}" && return 0
            maybe=
            continue
          fi
          cmd=$w; break ;;
      esac
    done
  fi
  [ -n "$cmd" ] || return 1
  npm_writer_at "$i" "${rest[@]}"
}

# Whether executable $1 with the argv after it is Codex's own app-server
# daemon: its supervisor (`codex app-server daemon pid-update-loop`) or the
# server that runs (`codex app-server ... --managed-daemon`). Codex installs
# and updates it under CODEX_HOME (~/.codex/packages/app-server-daemon), apart
# from the npm package, so replacing that package cannot break it. Both the
# executable's path and the arguments must say so: anything else named codex
# stays busy.
codex_daemon() {
  local exe=$1 a; shift
  case "$exe" in */packages/app-server-daemon/releases/*) ;; *) return 1 ;; esac
  [ "${2:-}" = app-server ] || return 1
  [ "${3:-}" = daemon ] && [ "${4:-}" = pid-update-loop ] && return 0
  for a in "${@:3}"; do [ "$a" = --managed-daemon ] && return 0; done
  return 1
}

# The process table busy_pids reads; a test points it at a fixture.
PROC="${DAD_AGENT_UPDATE_PROC:-/proc}"

busy_pids() {
  local pkg=$1 prefix=$2 name=$3 p pid exe comm arg hit
  local -a argv
  # Every readable executable link in one pass; the rest is read with shell
  # builtins, so a scan of a few hundred processes forks almost nothing.
  local -A exes=()
  while read -r p exe; do exes[${p##*/}]=$exe; done \
    < <(find "$PROC"/[0-9]*/exe -maxdepth 0 -printf '%h %l\n' 2>/dev/null)
  # find exits non-zero whenever one link is unreadable (another user's
  # process), so its status says nothing. A table with executable links and
  # nothing collected from it means the collection itself failed: our own
  # process's link, for one, is always readable. Fail, and the caller defers.
  if [ ${#exes[@]} -eq 0 ]; then
    for p in "$PROC"/[0-9]*; do [ -L "$p/exe" ] && return 1; done
  fi
  for p in "$PROC"/[0-9]*; do
    pid=${p##*/}
    [ "$pid" = "$$" ] && continue
    case "${exes[$pid]:-}" in "$pkg"/*) echo "$pid"; continue ;; esac
    comm=; read -r comm 2>/dev/null < "$p/comm"
    if [ "$comm" = "$name" ]; then
      argv=()
      while IFS= read -r -d '' arg; do argv+=("$arg"); done 2>/dev/null < "$p/cmdline"
      codex_daemon "${exes[$pid]:-}" "${argv[@]}" || { echo "$pid"; continue; }
    fi
    [ -r "$p/cmdline" ] || continue
    argv=() hit=
    while IFS= read -r -d '' arg; do
      argv+=("$arg")
      case "$arg" in
        "$prefix"|"--prefix=$prefix"|"$pkg"/*) hit=1; break ;;
        /*) if [ -L "$arg" ]; then
              case "$(readlink -f -- "$arg" 2>/dev/null)" in "$pkg"/*) hit=1; break ;; esac
            fi ;;
      esac
      installer_arg "$arg" "$p" && { hit=1; break; }
    done 2>/dev/null < "$p/cmdline"
    if [ -n "$hit" ] || { [ ${#argv[@]} -gt 0 ] && npm_writes "${argv[@]}"; }; then echo "$pid"; fi
  done
}

# A semver version: X.Y.Z with an optional prerelease.
SEMVER='[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?'

# busy_pids, sorted and comma-joined into $pids. Fails (and the caller defers)
# when the scan itself fails, so a broken scan never reads as "nothing busy".
busy_list() {
  local raw
  raw=$(busy_pids "$@") || return 1
  pids=$(printf '%s
' "$raw" | sed '/^$/d' | sort -un | paste -sd, -)
}

# The newest release npm offers for $pkg: its `latest` tag, or with a major
# given, the newest release in that major (a range, so no prerelease).
# Nothing when npm fails or answers anything but versions (an error body).
newest() {
  local pkg=$1 major=${2:-} spec=$1 out v best=
  [ -n "$major" ] && spec="$pkg@$major"
  out=$(PATH="$path" "$npm" view "$spec" version --json 2>/dev/null) || return 0
  while IFS= read -r v; do
    [[ $v =~ ^$SEMVER$ ]] || return 0
    if [ -z "$best" ] || older "$best" "$v"; then best=$v; fi
  done < <(printf '%s\n' "$out" | tr -d '[],' | tr -s ' \t' '\n' | sed '/^$/d; s/^"//; s/"$//')
  echo "$best"
}

# Whether the agent at $1 exits 0 from `--version` and reports exactly version
# $2 (not 2.5.10 or 2.5.1-rc.1 for 2.5.1); otherwise prints what it reported.
answers() {
  local out reported
  if out=$(PATH="$path" timeout 60 "$1" --version 2>/dev/null </dev/null); then
    reported=$(printf '%s\n' "$out" | head -n1 | grep -oE "$SEMVER" | head -n1)
    [ "$reported" = "$2" ] && return 0
  fi
  out=$(printf '%s\n' "$out" | head -n1)
  echo "${out:-nothing}"
  return 1
}

# Where a non-global prefix's working node_modules waits during an upgrade:
# a complete tree, moved there by one rename, and the only name ever restored.
MOVED=node_modules.dad-agent-update-prev
# Where a tree goes to be deleted: renamed out of $MOVED first, so a deletion
# cut short leaves a fragment under a name nothing restores.
TRASH=node_modules.dad-agent-update-old
# The prefix whose node_modules is moved aside right now, for the trap.
PENDING=

# Put prefix $1's moved-aside node_modules back in place.
restore_moved() {
  [ -d "$1/$MOVED" ] || return 0
  rm -rf -- "$1/node_modules" && mv -- "$1/$MOVED" "$1/node_modules"
}
# Delete prefix $1's moved-aside node_modules: rename it to $TRASH, then remove.
discard_moved() {
  rm -rf -- "$1/$TRASH"
  [ -d "$1/$MOVED" ] || return 0
  mv -- "$1/$MOVED" "$1/$TRASH" && rm -rf -- "$1/$TRASH"
}
# Stopped mid-upgrade (systemctl stop, Ctrl-C): put the working copy back.
# A stop this cannot catch (SIGKILL, a power cut) is repaired by the next run.
trap 'if [ -n "$PENDING" ]; then restore_moved "$PENDING" && say "WARNING stopped mid-upgrade; restored $PENDING/node_modules"; fi; exit 143' TERM INT HUP

# Whether prefix $1's node_modules holds nothing but package $2 and its
# same-named platform packages (@opencode/cli, @opencode/cli-linux-x64, ...),
# so moving it aside cannot take anything else with it.
holds_only() {
  local nm="$1/node_modules" pkg=$2 scope= base=$2 e f n
  case "$pkg" in @*/*) scope=${pkg%%/*}; base=${pkg#*/} ;; esac
  for e in "$nm"/* "$nm"/.[!.]*; do
    [ -e "$e" ] || [ -L "$e" ] || continue
    n=${e##*/}
    case "$n" in .bin|.package-lock.json) continue ;; esac
    if [ -n "$scope" ] && [ "$n" = "$scope" ]; then
      for f in "$e"/* "$e"/.[!.]*; do
        [ -e "$f" ] || [ -L "$f" ] || continue
        case "${f##*/}" in "$base"|"$base"-*) ;; *) return 1 ;; esac
      done
    elif [ -z "$scope" ] && { [ "$n" = "$base" ] || case "$n" in "$base"-*) true ;; *) false ;; esac; }; then
      :
    else
      return 1
    fi
  done
}

# update NAME PACKAGE [hold-major]
update() {
  local name=$1 pkg=$2 hold=${3:-} bin real prefix pkgdir mode have latest pids said
  local -a cmd
  if ! bin=$(agent_bin "$name"); then
    say "$name: not installed; skipped"
    return
  fi
  real=$(readlink -m -- "$bin")
  # A run killed mid-upgrade left this non-global prefix's node_modules moved
  # aside (this run holds the lock, so no other run of it is mid-install).
  local lp= path="$PATH" said pids
  case "$real" in
    */node_modules/.bin/*) lp=${real%%/node_modules/.bin/*} ;;
    */lib/node_modules/*) ;;
    */node_modules/"$pkg"/*) lp=${real%%/node_modules/"$pkg"/*} ;;
  esac
  if [ -n "$lp" ] && [ -d "$lp/$TRASH" ] && [ "$DRY_RUN" != 1 ]; then
    rm -rf -- "$lp/$TRASH"
  fi
  if [ -n "$lp" ] && [ -d "$lp/$MOVED" ]; then
    # Another installer (bootstrap, install-pinned-opencode) may be rebuilding
    # node_modules right now: touch nothing until it is done.
    if ! busy_list "$lp/node_modules/$pkg" "$lp" "$name"; then
      say "WARNING $name: could not scan for running processes; $lp/$MOVED waits for the next run"
      return
    fi
    if [ -n "$pids" ]; then
      say "$name: $lp/$MOVED left by a stopped run waits, busy (pid $pids); next run tries again"
      return
    fi
    if [ -d "$lp/node_modules" ] && said=$(answers "$bin" "$(pkg_version "$lp/node_modules/$pkg")"); then
      # Something reinstalled it since, and it works: keep that, drop the copy.
      if [ "$DRY_RUN" = 1 ]; then
        say "$name: would discard $lp/$MOVED left by a stopped run; the install there works"
      else
        discard_moved "$lp"
        say "$name: discarded $lp/$MOVED left by a stopped run; the install there works"
      fi
    elif [ "$DRY_RUN" = 1 ]; then
      say "WARNING $name: would restore $lp/node_modules, left moved aside by a stopped run"
    elif restore_moved "$lp"; then
      say "WARNING $name: restored $lp/node_modules, left moved aside by a stopped run"
    else
      say "WARNING $name: could NOT restore $lp/node_modules from $lp/$MOVED"
      return
    fi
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
  local npm=${NPM:-}
  if [ -z "$npm" ]; then
    if [ "$mode" = global ] && [ -x "$prefix/bin/npm" ]; then npm="$prefix/bin/npm"; else npm=npm; fi
  fi
  [ "$npm" = "$prefix/bin/npm" ] && path="$prefix/bin:$PATH"

  latest=$(newest "$pkg" "${hold:+${have%%.*}}")
  if [ -z "$latest" ]; then
    say "WARNING $name: could not read $pkg's newest release from npm; still $have"
    return
  fi
  if ! older "$have" "$latest"; then
    # Up to date on paper; a package whose postinstall puts the platform binary
    # in place (OpenCode) can still be a placeholder, so ask the binary.
    if said=$(answers "$bin" "$have"); then
      say "$name: $have is current"
    else
      say "WARNING $name: $have is installed but \`$name --version\` reports '$said'; reinstall $pkg@$have in $prefix (npm's ignore-scripts may have left its postinstall out)"
    fi
    return
  fi

  if ! busy_list "$pkgdir" "$prefix" "$name"; then
    say "WARNING $name: $have -> $latest skipped, could not scan for running processes; next run tries again"
    return
  fi
  if [ -n "$pids" ]; then
    say "$name: $have -> $latest skipped, busy (pid $pids: the agent running, or an install in progress); next run tries again"
    return
  fi
  local target=$prefix
  local -a run where
  [ "$mode" = global ] && target="$prefix/lib/node_modules"
  if [ "$mode" = global ]; then where=(-g --prefix "$prefix"); else where=(--prefix "$prefix"); fi
  if [ -w "$target" ]; then
    run=("$npm")
    if [ "$mode" = global ]; then
      cmd=("$npm" install -g --prefix "$prefix" --no-fund --no-audit "$pkg@$latest")
    else
      cmd=("$npm" install --prefix "$prefix" --no-save --no-fund --no-audit "$pkg@$latest")
    fi
  elif [ "$mode" = global ] && [ "$SUDO_OK" != 0 ] && sudo -n true 2>/dev/null; then
    # As bootstrap installs it: root's own npm from sudo's secure_path, never
    # an npm, node or PATH the user chose.
    run=(sudo -n npm)
    cmd=(sudo -n npm install -g --prefix "$prefix" --no-fund --no-audit "$pkg@$latest")
  else
    say "WARNING $name: $have -> $latest skipped, $target is not writable and sudo -n is unavailable (or DAD_AGENT_UPDATE_SUDO=0); run: sudo npm install -g --prefix $prefix $pkg@$latest"
    return
  fi

  # A non-global prefix is replaced whole (below), which is safe only when it
  # holds nothing but this agent; a shared one is left for a person.
  if [ "$mode" = local ] && ! holds_only "$prefix" "$pkg"; then
    say "WARNING $name: $have -> $latest skipped, $prefix/node_modules holds packages besides $pkg; upgrade it by hand"
    return
  fi

  # npm's ignore-scripts would leave OpenCode's platform binary out: skip
  # before touching the working install rather than replace it with one that
  # cannot start. Asked of the npm, user and prefix that would install, so a
  # prefix's .npmrc or root's config counts.
  if [ "$(PATH="$path" "${run[@]}" config get ignore-scripts "${where[@]}" 2>/dev/null)" = true ]; then
    say "WARNING $name: $have -> $latest skipped, npm's ignore-scripts is set and the install would leave its postinstall out"
    return
  fi

  if [ "$DRY_RUN" = 1 ]; then
    say "$name: would upgrade $have -> $latest: ${cmd[*]}"
    return
  fi
  # A non-global prefix (OpenCode's) holds only this agent, and its package's
  # postinstall puts the platform binary in place, which an npm policy can
  # hold back however it is spelled. So its working node_modules is moved
  # aside first, the release is installed fresh, and the old one is moved back
  # unless the new binary answers with the new release.
  local prev=
  if [ "$mode" = local ] && [ -d "$prefix/node_modules" ]; then
    prev="$prefix/$MOVED"
    rm -rf -- "$prefix/$TRASH"
    PENDING=$prefix
    if ! mv -- "$prefix/node_modules" "$prev"; then
      PENDING=
      say "WARNING $name: $have -> $latest skipped, could not move $prefix/node_modules aside"
      return
    fi
  fi
  # A hung install (a lifecycle script waiting on something) must not hold the
  # lock forever: give it a deadline, then move on to the next agent.
  local out problem= now
  if ! out=$(PATH="$path" timeout -k 1m "${INSTALL_TIMEOUT:-20m}" "${cmd[@]}" 2>&1); then
    problem="failed or timed out: $(printf '%s' "$out" | tail -n 3 | tr '\n' ' ')"
  else
    now=$(pkg_version "$pkgdir")
    if [ "$now" != "$latest" ]; then
      problem="left ${now:-nothing} installed"
    elif ! said=$(answers "$bin" "$latest"); then
      problem="installed, but \`$name --version\` reports '$said'"
    fi
  fi
  if [ -z "$problem" ]; then
    # Out of the restorable name by one rename before anything is deleted.
    [ -n "$prev" ] && mv -- "$prev" "$prefix/$TRASH"
    PENDING=
    [ -n "$prev" ] && rm -rf -- "$prefix/$TRASH"
    say "$name: upgraded $have -> $latest"
    return
  fi
  if [ -n "$prev" ]; then
    if restore_moved "$prefix"; then
      PENDING=
      say "WARNING $name: upgrade $have -> $latest $problem; restored $have"
    else
      say "WARNING $name: upgrade $have -> $latest $problem; could NOT restore $have from $prev"
    fi
    return
  fi
  say "WARNING $name: upgrade $have -> $latest $problem; now $(pkg_version "$pkgdir")"
}

# NAME:PACKAGE[:hold-major] entries, space-separated; the variable lets a test
# run the script against stand-ins under names no real process carries.
AGENTS="${DAD_AGENT_UPDATE_AGENTS:-codex:@openai/codex pi:@earendil-works/pi-coding-agent opencode:@opencode/cli:hold-major}"
for entry in $AGENTS; do
  IFS=: read -r a_name a_pkg a_hold <<< "$entry"
  update "$a_name" "$a_pkg" "$a_hold"
done
exit 0
