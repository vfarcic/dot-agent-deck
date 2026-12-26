#!/usr/bin/env bash
# Checks which test binaries scripts/box/user/dad-box-cleanup.sh deletes and
# which files it keeps, in the layout cargo has used since 1.100 and in the one
# before it:
#
#   bash scripts/box/test-dad-box-cleanup.sh
#
# Every directory the script deletes from (CODE_ROOT, SCRATCH_ROOT) and its log
# point into a temporary directory, so no real worktree or scratchpad is
# touched. Linux only: the script reads the real /proc. Nothing in CI runs
# this; run it after changing the script. Exits non-zero on a failure.
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
U="$HERE/user/dad-box-cleanup.sh"
W=$(mktemp -d) || exit 1
pids=()
trap 'for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done; rm -rf "$W"' EXIT
pass=0 fail=0
H=0123456789abcdef

# big PATH [AGE]: a 21 MB executable (sparse), last written AGE ago.
big() {
  mkdir -p "$(dirname "$1")" && truncate -s 21M "$1" && chmod +x "$1" && touch -d "${2:-7 hours ago}" "$1" \
    || { echo "could not make $1"; exit 1; }
}
# unit PROFILE PACKAGE RECORD: a build unit with cargo's record; prints its out/.
unit() { local u="$1/build/$2/$H"; mkdir -p "$u/fingerprint" "$u/out"; touch "$u/fingerprint/$3"; echo "$u/out"; }
run() { CODE_ROOT="$W/code" SCRATCH_ROOT="$W/scratch" LOG="$W/log" bash "$U"; }
gone() { if [ -e "$2" ]; then fail=$((fail+1)); echo "FAIL [$1]: still there: ${2#"$W"/}"; else pass=$((pass+1)); fi; }
kept() { if [ -e "$2" ]; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL [$1]: deleted: ${2#"$W"/}"; fi; }

idle="$W/code/dot-agent-deck-idle/target/debug"
old_test="$idle/deps/lifecycle-$H";                                   big "$old_test"
new_test="$(unit "$idle" it test-integration-test-it)/it-$H";         big "$new_test"
new_bin="$(unit "$idle" deck bin-dot-agent-deck)/dot_agent_deck";     big "$new_bin"
new_example="$(unit "$idle" ex example-send_event)/send_event-$H";    big "$new_example"
fresh_old="$idle/deps/fresh-$H";                                      big "$fresh_old" '1 hour ago'
fresh_new="$(unit "$idle" fresh test-lib-fresh)/fresh-$H";            big "$fresh_new" '1 hour ago'
out_dir="$(unit "$idle" sys run-build-script-build-script-build)/tool"; big "$out_dir"
script="$(unit "$idle" sys2 build-script-build-script-build)/build_script_build"; big "$script"
macro="$(unit "$idle" macro lib-macro)/libmacro-$H.so";               big "$macro"
nested="$(dirname "$new_test")/sub/it-$H";                            big "$nested"
small="$(unit "$idle" small test-lib-small)/small-$H"
touch "$small"; chmod +x "$small"; touch -d '7 hours ago' "$small"

# Another project's worktree, and a worktree whose target/ is another tree's.
other="$(unit "$W/code/other/target/debug" it test-lib-it)/it-$H";    big "$other"
elsewhere="$(unit "$W/elsewhere/debug" it test-lib-it)/it-$H";        big "$elsewhere"
mkdir -p "$W/code/dot-agent-deck-linked"
ln -s "$W/elsewhere" "$W/code/dot-agent-deck-linked/target"

# A build in progress: a process holds cargo's lock open.
busy="$W/code/dot-agent-deck-busy/target/debug"
busy_new="$(unit "$busy" it test-lib-it)/it-$H";                      big "$busy_new"
busy_old="$busy/deps/it-$H";                                          big "$busy_old"
sleep 60 3> "$busy/.cargo-lock" & pids+=($!)

# A test binary that is running.
running="$(unit "$W/code/dot-agent-deck-running/target/debug" it test-lib-it)/it-$H"
cp "$BASH" "$running"; chmod u+w "$running"; big "$running"; mkfifo "$W/never"
"$running" -c 'exec 3<> "$1"; read -r -t 60 -u 3 _' _ "$W/never" & pids+=($!)
sleep 0.2
[ "$(readlink "/proc/${pids[1]}/exe")" = "$running" ] || { echo "the running stand-in did not start"; exit 1; }

run
gone "a stale test binary, old layout" "$old_test"
gone "a stale test binary, new layout" "$new_test"
gone "a stale plain binary" "$new_bin"
gone "a stale example" "$new_example"
kept "a recent test binary, old layout" "$fresh_old"
kept "a recent test binary, new layout" "$fresh_new"
kept "a file a build script generated" "$out_dir"
kept "a build script's own binary" "$script"
kept "a proc-macro library" "$macro"
kept "a file deeper than out/" "$nested"
kept "a small binary" "$small"
kept "another project's worktree" "$other"
kept "a symlinked target/" "$elsewhere"
kept "a worktree with a build running, new layout" "$busy_new"
kept "a worktree with a build running, old layout" "$busy_old"
kept "a running test binary" "$running"
if grep -q ' stale_bins=4 ' "$W/log"; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL [log]: $(cat "$W/log")"; fi

echo "dad-box-cleanup checks: pass=$pass fail=$fail"
[ "$fail" = 0 ]
