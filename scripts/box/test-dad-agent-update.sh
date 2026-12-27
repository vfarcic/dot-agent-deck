#!/usr/bin/env bash
# Checks scripts/box/user/dad-agent-update.sh (issue #2806) against stand-in
# agents, a stand-in npm and a fixture process table, without touching any
# real agent or the registry:
#
#   bash scripts/box/test-dad-agent-update.sh
#
# It also checks bootstrap.sh's OpenCode 2.x pin floor (`oc2_at_pin`). Linux
# only. The busy checks read a fixture process table (DAD_AGENT_UPDATE_PROC),
# except one that starts a real process and reads the real /proc. Nothing in
# CI runs it; run it after changing either script. Exits non-zero on a failure.
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
U="$HERE/user/dad-agent-update.sh"
W=$(mktemp -d); trap 'chmod -R u+w "$W" 2>/dev/null; rm -rf "$W"' EXIT
mkdir -p "$W/tools" "$W/shim"

# Stand-in npm. `view <pkg>[@major] version --json` answers from
# LATEST_<pkg> / LATEST<major>_<pkg> (non-alphanumerics as _), or with an
# E404 error body when VIEW_ERROR_<pkg> is set; `install`
# writes the version into the package.json it would install, or fails when
# FAIL_<pkg> is set; `config get ignore-scripts` answers IGNORE_SCRIPTS.
# A fresh install into a moved-away prefix copies the agent's binary from
# <prefix>.cli.sh, as a postinstall would, unless NO_POSTINSTALL_<pkg> is set.
cat > "$W/tools/npm" <<'NPM'
#!/usr/bin/env bash
key() { echo "$1" | tr -c 'a-zA-Z0-9\n' _; }
case "$1" in
  view)
    spec=$2; major=
    case "$spec" in @*@*|[!@]*@*) pkg=${spec%@*}; major=${spec##*@} ;; *) pkg=$spec ;; esac
    e=VIEW_ERROR_$(key "$pkg")
    [ -n "${!e:-}" ] && { printf '{\n  "error": {\n    "code": "E404",\n    "summary": "Not found"\n  }\n}\n'; exit 1; }
    if [ -n "$major" ]; then v=LATEST${major}_$(key "$pkg"); else v=LATEST_$(key "$pkg"); fi
    [ -n "${!v:-}" ] && printf '"%s"\n' "${!v}"; exit 0 ;;
  config) echo "${IGNORE_SCRIPTS:-false}"; exit 0 ;;
  install)
    shift; g=0; prefix=; spec=
    while [ $# -gt 0 ]; do case "$1" in -g) g=1;; --prefix) prefix=$2; shift;; -*) ;; *) spec=$1;; esac; shift; done
    pkg=${spec%@*}; ver=${spec##*@}
    f=FAIL_$(key "$pkg"); [ -n "${!f:-}" ] && { echo "npm ERR! stand-in failure for $pkg" >&2; exit 1; }
    sl=SLOW_$(key "$pkg"); [ -n "${!sl:-}" ] && sleep "${!sl}"
    if [ $g = 1 ]; then d=$prefix/lib/node_modules/$pkg; else d=$prefix/node_modules/$pkg; fi
    if [ -d "$d" ]; then [ -w "$d" ]; else [ -w "$prefix" ]; fi || { echo "EACCES $d" >&2; exit 1; }
    # Into an empty prefix: the package and, unless NO_POSTINSTALL_<pkg> says
    # a policy held its postinstall back, the binary that postinstall puts there.
    mkdir -p "$d/bin"
    np=NO_POSTINSTALL_$(key "$pkg")
    [ -e "$d/bin/cli.sh" ] || [ -n "${!np:-}" ] || cp "$prefix.cli.sh" "$d/bin/cli.sh"
    printf '{\n\t"name": "%s",\n\t"version": "%s"\n}\n' "$pkg" "$ver" > "$d/package.json"
    rm -f "$d/BROKEN"
    echo "npm install $spec into $prefix" >> "$NPM_CALLS"; exit 0 ;;
esac
exit 1
NPM
chmod +x "$W/tools/npm"

# mkagent NAME PKG MODE(global|local) VERSION: a package whose bin answers
# --version from its package.json (nothing while a BROKEN file is there) and
# otherwise sleeps; prints the bin dir to put on PATH.
mkagent() {
  local name=$1 pkg=$2 mode=$3 ver=$4 prefix=$W/$1 d
  if [ "$mode" = global ]; then d=$prefix/lib/node_modules/$pkg; else d=$prefix/node_modules/$pkg; fi
  mkdir -p "$d/bin" "$prefix/bin"
  printf '{\n  "name": "%s",\n  "version": "%s",\n  "dependencies": { "x": { "version": "9.9.9" } }\n}\n' "$pkg" "$ver" > "$d/package.json"
  cat > "$d/bin/cli.sh" <<CLI
#!/usr/bin/env bash
if [ "\${1:-}" = --version ]; then
  [ -e "$d/BROKEN" ] && exit 1
  [ -e "$d/REPORTS" ] && { cat "$d/REPORTS"; exit 0; }
  sed -En '0,/^[[:space:]]*"version":[[:space:]]*"([^"]+)".*/s//\\1/p' "$d/package.json"; exit 0
fi
sleep "\${1:-60}"
CLI
  chmod +x "$d/bin/cli.sh"
  cp -p "$d/bin/cli.sh" "$prefix.cli.sh"
  ln -sfn "$d/bin/cli.sh" "$prefix/bin/$name"
  echo "$prefix/bin"
}
P1=$(mkagent sa-codex @standin/codex global 0.169.0)
P2=$(mkagent sa-pi @standin/pi global 1.8.0)
P3=$(mkagent sa-oc @standin/cli local 2.2.7)
# A deck telemetry launcher first on PATH, which the updater must look past.
printf '#!/bin/sh\n# Written by dot-agent-deck: stand-in shim\nexit 99\n' > "$W/shim/sa-codex"; chmod +x "$W/shim/sa-codex"
export PATH="$W/shim:$P1:$P2:$P3:$W/tools:/usr/bin:/bin"
export NPM="$W/tools/npm" NPM_CALLS=$W/npm-calls LOG=$W/log
export DAD_AGENT_UPDATE_AGENTS="sa-codex:@standin/codex sa-pi:@standin/pi sa-oc:@standin/cli:hold-major"
export LATEST__standin_codex=0.177.4 LATEST__standin_pi=1.10.0 LATEST2__standin_cli=2.5.1 LATEST__standin_cli=2.5.1
: > "$NPM_CALLS"
OC_PKG="$W/sa-oc/node_modules/@standin/cli"

pass=0 fail=0
check() { if grep -qF -- "$2" <<< "$OUT"; then pass=$((pass+1)); else fail=$((fail+1)); printf 'FAIL [%s]: expected %s in:\n%s\n' "$1" "$2" "$OUT"; fi; }
nocalls() { if [ -s "$NPM_CALLS" ]; then fail=$((fail+1)); echo "FAIL [$1]: npm installed:"; cat "$NPM_CALLS"; else pass=$((pass+1)); fi; : > "$NPM_CALLS"; }
# The busy checks read a fixture process table, so what else runs on the host
# (a real npm install, a real agent) cannot change the result:
#   fake PID EXE COMM CWD ARG...  adds a process; unfake PID removes it.
# One check (running-real) reads the real /proc, with a process started here.
export DAD_AGENT_UPDATE_PROC="$W/proc"; mkdir -p "$W/proc"
fake() {
  local d="$W/proc/$1"; mkdir -p "$d"
  ln -sfn "$2" "$d/exe"; echo "$3" > "$d/comm"; ln -sfn "$4" "$d/cwd"
  shift 4; printf '%s\0' "$@" > "$d/cmdline"
}
unfake() { rm -rf "$W/proc/$1"; }

OUT=$("$U" --dry-run)
check dry "sa-codex: would upgrade 0.169.0 -> 0.177.4"
check dry "sa-pi: would upgrade 1.8.0 -> 1.10.0"
check dry "sa-oc: would upgrade 2.2.7 -> 2.5.1"
check dry "(dry run)"
nocalls dry

# The real /proc: a node-style process started here (an absolute argument
# resolving into the package) is among the pids reported. Membership, not the
# whole list, since the host may run other matching processes.
"$W/sa-pi/bin/sa-pi" 30 & BG=$!
for _ in $(seq 50); do [ -n "$(tr -d '\0' < "/proc/$BG/cmdline" 2>/dev/null)" ] && break; sleep 0.05; done; sleep 0.2
OUT=$(DAD_AGENT_UPDATE_PROC=/proc "$U" --dry-run)
pids=$(sed -n 's/.*sa-pi: 1.8.0 -> 1.10.0 skipped, busy (pid \([0-9,]*\).*/\1/p' <<< "$OUT")
case ",$pids," in *",$BG,"*) pass=$((pass+1)) ;; *) fail=$((fail+1)); printf 'FAIL [running-real]: pid %s not in "%s":\n%s\n' "$BG" "$pids" "$OUT" ;; esac
kill "$BG" 2>/dev/null; wait "$BG" 2>/dev/null
nocalls running-real

# A node-style process in the fixture table: node, with the bin link as argv[1].
fake 101 /usr/bin/node node /tmp node "$W/sa-pi/bin/sa-pi" chat
OUT=$("$U" --dry-run)
check running-node "sa-pi: 1.8.0 -> 1.10.0 skipped, busy (pid 101:"
check running-node "sa-codex: would upgrade"
unfake 101; nocalls running-node

# A native process: its executable inside the package; and one known only by
# its name (another user's, whose exe link cannot be read).
fake 102 "$OC_PKG/bin/opencode.exe" opencode.exe /tmp opencode
OUT=$("$U" --dry-run); check running-native "sa-oc: 2.2.7 -> 2.5.1 skipped, busy (pid 102:"
unfake 102
fake 103 /nonexistent sa-codex /tmp sa-codex
OUT=$("$U" --dry-run); check running-name "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 103:"
unfake 103

# Codex's own app-server daemon (issue #3006): the supervisor and its server,
# run from a release under CODEX_HOME that no npm install touches, are not the
# agent, although both carry its name.
DAEMON="$W/home/.codex/packages/app-server-daemon/releases/0.180.0-x86_64-unknown-linux-musl/bin/codex"
fake 140 "$DAEMON" sa-codex /tmp "$DAEMON" app-server daemon pid-update-loop
fake 141 "$DAEMON" sa-codex /tmp "$DAEMON" app-server --listen unix:// --analytics-default-enabled --managed-daemon
OUT=$("$U" --dry-run); check codex-daemon "sa-codex: would upgrade 0.169.0 -> 0.177.4"
# A real session beside it is still busy, and is the one pid named: the native
# binary in the package, whether interactive or `exec`.
for c in "142|" "143|exec"; do
  fake "${c%%|*}" "$W/sa-codex/lib/node_modules/@standin/codex/bin/codex" sa-codex /tmp codex ${c#*|}
  OUT=$("$U" --dry-run); check codex-daemon-session "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid ${c%%|*}:"
  unfake "${c%%|*}"
done
unfake 140; unfake 141
# Each half of the daemon's mark is needed: its executable without its
# arguments (a session, or a prompt quoting them), its arguments with another
# executable, and its arguments with an executable link that cannot be read.
fake 144 "$DAEMON" sa-codex /tmp codex exec "app-server daemon pid-update-loop --managed-daemon"
OUT=$("$U" --dry-run); check codex-daemon-exe-only "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 144:"
unfake 144
fake 145 /opt/codex sa-codex /tmp codex app-server daemon pid-update-loop
OUT=$("$U" --dry-run); check codex-daemon-args-only "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 145:"
unfake 145
fake 146 x sa-codex /tmp codex app-server --managed-daemon; rm "$W/proc/146/exe"
OUT=$("$U" --dry-run); check codex-daemon-no-exe "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 146:"
unfake 146
# An agent known only by the title it gives itself, run by a readable `node`
# outside its package, is still busy.
fake 147 /usr/bin/node sa-pi /tmp sa-pi
OUT=$("$U" --dry-run); check running-title "sa-pi: 1.8.0 -> 1.10.0 skipped, busy (pid 147:"
unfake 147

# Another install into the same prefix, and bootstrap.sh running.
fake 104 /usr/bin/node node /tmp npm install --prefix "$W/sa-oc" x
OUT=$("$U" --dry-run); check prefix-install "sa-oc: 2.2.7 -> 2.5.1 skipped, busy (pid 104:"
unfake 104
mkdir -p "$W/box/user"; touch "$W/box/user/dad-agent-update.sh"; : > "$W/box/bootstrap.sh"
fake 105 /usr/bin/bash bash "$W/box" bash bootstrap.sh --relay
OUT=$("$U" --dry-run); check bootstrap "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 105:"
unfake 105

# An npm writing a package tree anywhere counts, by its rewritten title, as
# the npm executable, or as node running npm-cli.js; `audit fix` counts and
# plain `audit` does not; a process that only mentions npm does not.
for c in "106|npm install @x/y@1" "107|npm ci" "108|npm prune" "109|npm dedupe" "110|npm audit fix"; do
  fake "${c%%|*}" /usr/bin/node node /tmp "${c#*|}"
  OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid ${c%%|*}:"
  unfake "${c%%|*}"
done
fake 111 /usr/bin/node node /tmp node /usr/lib/node_modules/npm/bin/npm-cli.js --prefix /elsewhere rebuild
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 111:"
unfake 111
fake 112 /usr/bin/npm npm /tmp /usr/bin/npm uninstall left-pad
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 112:"
unfake 112
# The command is npm's first word after its options, not any later word.
fake 116 /usr/bin/npm npm /tmp npm --prefix /x install
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 116:"
unfake 116
# An option of unknown arity before the command: its value is not the command.
fake 132 /usr/bin/npm npm /tmp npm --fetch-retries 5 install @x/y
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 132:"
unfake 132
# ... and one whose value is itself a writer's name is taken as busy.
fake 133 /usr/bin/npm npm /tmp npm --some-flag install view
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 133:"
unfake 133
# `audit fix` after an option of unknown arity is a writer; `audit` alone not.
fake 135 /usr/bin/npm npm /tmp npm --package-lock audit fix
OUT=$("$U" --dry-run); check npm-writer "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 135:"
unfake 135
fake 136 /usr/bin/npm npm /tmp npm --package-lock audit
OUT=$("$U" --dry-run); check not-npm-writer "sa-codex: would upgrade 0.169.0 -> 0.177.4"
unfake 136
fake 113 /usr/bin/node node /tmp "npm audit"
fake 114 /usr/bin/claude claude /tmp claude -p "run npm install in the repo"
fake 115 /usr/bin/node node /tmp npm view @x/y version
fake 117 /usr/bin/node node /tmp "npm view install version"
fake 118 /usr/bin/node node /tmp "npm run update"
fake 119 /usr/bin/npm npm /tmp npm --registry https://registry.example view install
OUT=$("$U" --dry-run); check not-npm-writer "sa-codex: would upgrade 0.169.0 -> 0.177.4"
unfake 113; unfake 114; unfake 115; unfake 117; unfake 118; unfake 119

# A scan whose executable collection fails defers: a native agent known only
# by its executable must not be replaced under it, nor its backup restored.
mkdir -p "$W/failfind"; printf '#!/bin/sh\nexit 1\n' > "$W/failfind/find"; chmod +x "$W/failfind/find"
fake 134 "$W/sa-codex/lib/node_modules/@standin/codex/bin/cli.sh" x /tmp x
OUT=$(PATH="$W/failfind:$PATH" "$U")
check scan-failed "WARNING sa-codex: 0.169.0 -> 0.177.4 skipped, could not scan for running processes"
mv "$W/sa-oc/node_modules" "$W/sa-oc/node_modules.dad-agent-update-prev"
mkdir -p "$W/sa-oc/node_modules/@standin/cli"
OUT=$(PATH="$W/failfind:$PATH" "$U")
check scan-failed "WARNING sa-oc: could not scan for running processes; $W/sa-oc/node_modules.dad-agent-update-prev waits"
[ -d "$W/sa-oc/node_modules.dad-agent-update-prev" ] && [ -d "$W/sa-oc/node_modules/@standin/cli" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [scan-failed]: a tree was touched"; }
rm -rf "$W/sa-oc/node_modules"; mv "$W/sa-oc/node_modules.dad-agent-update-prev" "$W/sa-oc/node_modules"
unfake 134; nocalls scan-failed

# A bare `node` (one argument) earlier in the table does not stop the scan
# from finding a running agent after it.
fake 130 /usr/bin/node node /tmp node
fake 131 /nonexistent sa-codex /tmp sa-codex
OUT=$("$U" --dry-run); check bare-node "sa-codex: 0.169.0 -> 0.177.4 skipped, busy (pid 131:"
unfake 130; unfake 131
nocalls busy

chmod a-w "$W/sa-pi/lib/node_modules"
OUT=$(DAD_AGENT_UPDATE_SUDO=0 "$U" --dry-run)
check read-only "WARNING sa-pi: 1.8.0 -> 1.10.0 skipped, $W/sa-pi/lib/node_modules is not writable"
chmod u+w "$W/sa-pi/lib/node_modules"; nocalls read-only

OUT=$(IGNORE_SCRIPTS=true "$U")
check ignore-scripts "WARNING sa-oc: 2.2.7 -> 2.5.1 skipped, npm's ignore-scripts is set"
nocalls ignore-scripts

OUT=$(FAIL__standin_codex=1 "$U")
check failed "WARNING sa-codex: upgrade 0.169.0 -> 0.177.4 failed or timed out: npm ERR! stand-in failure"
check failed "; now 0.169.0"
check failed "sa-pi: upgraded 1.8.0 -> 1.10.0"
check failed "sa-oc: upgraded 2.2.7 -> 2.5.1"

OUT=$("$U")
check next-run "sa-codex: upgraded 0.169.0 -> 0.177.4"
check next-run "sa-pi: 1.10.0 is current"
check next-run "sa-oc: 2.5.1 is current"

# OpenCode follows the newest release in its major, not npm's latest.
OUT=$(LATEST__standin_cli=3.0.0 LATEST2__standin_cli=2.5.2 "$U" --dry-run)
check hold-major "sa-oc: would upgrade 2.5.1 -> 2.5.2"
OUT=$(LATEST__standin_cli=3.0.0 "$U" --dry-run)
check hold-major "sa-oc: 2.5.1 is current"

# OpenCode's prefix: an install whose postinstall a policy held back, or that
# fails, puts the working release back.
OUT=$(LATEST2__standin_cli=2.5.3 NO_POSTINSTALL__standin_cli=1 "$U")
check restore-policy "WARNING sa-oc: upgrade 2.5.1 -> 2.5.3 installed, but"
check restore-policy "restored 2.5.1"
OUT=$(LATEST2__standin_cli=2.5.3 FAIL__standin_cli=1 "$U")
check restore-failed "WARNING sa-oc: upgrade 2.5.1 -> 2.5.3 failed or timed out"
check restore-failed "restored 2.5.1"
OUT=$("$U" --dry-run); check restored-works "sa-oc: 2.5.1 is current"
[ ! -e "$W/sa-oc/node_modules.dad-agent-update-prev" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [restore]: the moved-aside copy is left behind"; }

# A shared prefix (another package beside OpenCode's) is not replaced.
mkdir -p "$W/sa-oc/node_modules/left-pad"
OUT=$(LATEST2__standin_cli=2.5.3 "$U")
check shared-prefix "WARNING sa-oc: 2.5.1 -> 2.5.3 skipped, $W/sa-oc/node_modules holds packages besides @standin/cli"
[ -d "$W/sa-oc/node_modules/left-pad" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [shared-prefix]: the other package is gone"; }
rm -rf "$W/sa-oc/node_modules/left-pad"

# A run killed mid-upgrade (node_modules moved aside, nothing in its place)
# is repaired by the next run, which then reports the agent current.
mv "$W/sa-oc/node_modules" "$W/sa-oc/node_modules.dad-agent-update-prev"
OUT=$("$U")
check stranded "WARNING sa-oc: restored $W/sa-oc/node_modules, left moved aside by a stopped run"
check stranded "sa-oc: 2.5.1 is current"

# ... but not while another installer is rebuilding that prefix.
mv "$W/sa-oc/node_modules" "$W/sa-oc/node_modules.dad-agent-update-prev"
fake 120 /usr/bin/node node /tmp npm ci --prefix "$W/sa-oc"
OUT=$("$U")
check stranded-busy "sa-oc: $W/sa-oc/node_modules.dad-agent-update-prev left by a stopped run waits, busy (pid 120)"
[ -d "$W/sa-oc/node_modules.dad-agent-update-prev" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [stranded-busy]: the copy was touched"; }
unfake 120
mv "$W/sa-oc/node_modules.dad-agent-update-prev" "$W/sa-oc/node_modules"

# ... nor while an npm runs whose title npm rewrote without its --prefix.
mv "$W/sa-oc/node_modules" "$W/sa-oc/node_modules.dad-agent-update-prev"
mkdir -p "$W/sa-oc/node_modules/@standin/cli"
fake 121 /usr/bin/node node /tmp "npm install @standin/cli@2.4.6"
OUT=$("$U")
check npm-title "sa-oc: $W/sa-oc/node_modules.dad-agent-update-prev left by a stopped run waits, busy (pid 121)"
check npm-title "sa-codex: 0.177.4 is current"
[ -d "$W/sa-oc/node_modules.dad-agent-update-prev" ] && [ -d "$W/sa-oc/node_modules/@standin/cli" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [npm-title]: a tree was touched"; }
unfake 121
rm -rf "$W/sa-oc/node_modules"; mv "$W/sa-oc/node_modules.dad-agent-update-prev" "$W/sa-oc/node_modules"
# An upgrade, too, waits for it.
fake 122 /usr/bin/node node /tmp "npm ci"
OUT=$(LATEST2__standin_cli=2.5.3 "$U" --dry-run)
check npm-title "sa-oc: 2.5.1 -> 2.5.3 skipped, busy (pid 122:"
unfake 122

# A copy left aside beside a working install (reinstalled since) is dropped,
# not restored over it; a half-deleted old tree is never restored.
cp -a "$W/sa-oc/node_modules" "$W/sa-oc/node_modules.dad-agent-update-prev"
printf '{\n  "version": "1.0.0"\n}\n' > "$W/sa-oc/node_modules.dad-agent-update-prev/@standin/cli/package.json"
mkdir -p "$W/sa-oc/node_modules.dad-agent-update-old/fragment"
OUT=$("$U")
check stranded-working "sa-oc: discarded $W/sa-oc/node_modules.dad-agent-update-prev left by a stopped run; the install there works"
check stranded-working "sa-oc: 2.5.1 is current"
[ ! -e "$W/sa-oc/node_modules.dad-agent-update-prev" ] && [ ! -e "$W/sa-oc/node_modules.dad-agent-update-old" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [stranded-working]: leftovers remain"; ls "$W/sa-oc"; }

# A run stopped while installing puts the working copy back.
LATEST2__standin_cli=2.5.3 SLOW__standin_cli=3 "$U" > "$W/stopped.out" 2>&1 & RUN=$!
for _ in $(seq 100); do [ -d "$W/sa-oc/node_modules.dad-agent-update-prev" ] && break; sleep 0.05; done
kill -TERM "$RUN"; wait "$RUN" 2>/dev/null; RC=$?
OUT=$(cat "$W/stopped.out")
# A stop exits 143.
[ "$RC" = 143 ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL [stopped]: exit $RC, not 143"; }
check stopped "WARNING stopped mid-upgrade; restored $W/sa-oc/node_modules"
OUT=$("$U" --dry-run); check stopped "sa-oc: 2.5.1 is current"

# An install whose binary does not answer is not reported current.
touch "$OC_PKG/BROKEN"
OUT=$("$U" --dry-run); check broken "WARNING sa-oc: 2.5.1 is installed but"
rm -f "$OC_PKG/BROKEN"
# Nor is one that reports a different version holding this one as a substring.
echo "opencode v2.5.10" > "$OC_PKG/REPORTS"
OUT=$("$U" --dry-run); check near-miss "WARNING sa-oc: 2.5.1 is installed but \`sa-oc --version\` reports 'opencode v2.5.10'"
rm -f "$OC_PKG/REPORTS"

# A registry error body is not a version: nothing is installed.
: > "$NPM_CALLS"
OUT=$(VIEW_ERROR__standin_pi=1 "$U")
check registry-error "WARNING sa-pi: could not read @standin/pi's newest release from npm; still 1.10.0"
nocalls registry-error

# Semver precedence: an installed prerelease is older than its release.
printf '{\n  "version": "2.5.2-rc.1"\n}\n' > "$OC_PKG/package.json"
OUT=$(LATEST2__standin_cli=2.5.2 "$U" --dry-run); check prerelease "sa-oc: would upgrade 2.5.2-rc.1 -> 2.5.2"
printf '{\n  "version": "2.5.1"\n}\n' > "$OC_PKG/package.json"

OUT=$(cat "$LOG"); check log "sa-codex: upgraded 0.169.0 -> 0.177.4"
OUT=$(DAD_AGENT_UPDATE_AGENTS="sa-none:@x/y" "$U" --dry-run); check missing "sa-none: not installed; skipped"

# bootstrap.sh's floor: the pin or newer within 2.x stays, anything else is replaced.
eval "$(sed -n '/^oc2_at_pin() {/,/^}/p' "$HERE/bootstrap.sh")"
OPENCODE_2_VERSION=2.4.6
for c in ":install" "2.2.7:install" "2.4.6-rc.1:install" "2.4.6:keep" "2.5.1:keep" "2.10.0:keep" "3.0.0:install" "1.19.6:install"; do
  ver=${c%%:*} want=${c##*:}
  oc2_version() { echo "$ver"; }
  if oc2_at_pin; then got=keep; else got=install; fi
  if [ "$got" = "$want" ]; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL [floor]: '$ver' -> $got, want $want"; fi
done

echo "dad-agent-update checks: pass=$pass fail=$fail"
[ "$fail" = 0 ]
