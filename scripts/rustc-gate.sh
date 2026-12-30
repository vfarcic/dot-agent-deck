#!/usr/bin/env bash
#
# The rustc seam of the build gate (issue #2669): a machine-wide limit on how
# many compiles of the main `dot-agent-deck` crate run at once.
#
# `.cargo/config.toml` sets `build.rustc-wrapper` to this script, so cargo runs
#
#     rustc-gate.sh [<workspace wrapper, e.g. clippy-driver>] <rustc> <args...>
#
# for every crate it compiles, however cargo was invoked: `cargo build`, a raw
# `cargo nextest run`, the aliases, `cargo clippy`, an xtask's own cargo,
# rust-analyzer's `cargo check`. Every crate except the main one passes
# straight through with an `exec` and no lock. A compile of the main crate
# (`--crate-name dot_agent_deck`: the library and its test harness) first takes
# one of N slots in a pool shared by every checkout on the machine, then
# `exec`s the compiler with the locked descriptor inherited, so the slot is held
# for exactly as long as that compiler runs.
#
# The binary (`src/main.rs`) carries the same crate name and passes through too
# (issue #3074). It is a thin crate over the library: 0.6 GB and 2-8 s a
# compile, against 3-9 GB and minutes for the others. A gate run compiles it
# four times, so gating it made half of a run's slot requests ones that waited
# out other worktrees' large compiles to do a few seconds of work.
#
# WHY. On 2026-12-05 a 27 GB box ran out of memory with four `rustc` processes
# each compiling this crate at once, 3.7-6.0 GB resident apiece (issue #2669,
# incident #2665). One crate is one `rustc`, so `-j` and `build.jobs` cannot
# lower that peak, and each worktree has its own `target/`, so nothing is
# shared. The link gate (`scripts/link-gate.sh`) bounds linkers, not compiles.
#
# WHY A LOCK THAT DIES WITH ITS HOLDER. The slots are `flock(2)` locks, held by
# an open file description and released by the kernel when the last process
# holding it exits, SIGKILL and OOM-kill included. A killed build can never
# leave a slot held. Linux uses util-linux `flock`; where there is none (macOS
# ships none), `perl`'s `flock` takes the same kind of lock on the same
# descriptor. Nothing ever reads, expires or deletes a slot file.
#
# HOW IT DEGRADES. The gate must never fail a build or hang one for a reason of
# its own, so every problem runs the compile UNGATED instead: no `flock` and no
# `perl`, a lock directory that cannot be made private and ours, a slot path
# that is not a plain file, a slot count that is not a number, and a wait that
# outlives `DAD_RUSTC_GATE_WAIT` (default an hour).
#
# KNOBS (docs/develop/build-gate.md has the table):
#   DAD_RUSTC_JOBS=N        slots; default 2, and 0 or `off` disables the gate.
#                           Unset in CI (`CI` set to anything but false/0) means 0.
#   DAD_RUSTC_WRAPPER=prog  another wrapper to chain (sccache): runs as
#                           `prog <rustc> <args...>` for every crate.
#   DAD_RUSTC_GATE_WAIT=S   seconds to wait for a slot before running ungated.
#   DAD_BUILD_GATE_DIR=dir  base directory of the gates' pools (shared with the
#                           link gate); this gate's pool is `<dir>/rustc`.
set -u

if [ $# -eq 0 ]; then
    echo "rustc-gate.sh: no compiler given; cargo runs this as its rustc-wrapper" >&2
    exit 2
fi

chain="${DAD_RUSTC_WRAPPER:-}"

ungated() {
    if [ -n "$chain" ]; then
        exec "$chain" "$@"
    fi
    exec "$@"
}

# One line for the person or agent watching the build. Written to the stderr of
# our parent (cargo) rather than our own, where it can: cargo captures a
# compiler's stderr, caches it with the crate's diagnostics and REPLAYS it on
# every later no-op build, so a "waiting" line written to our own stderr would
# reappear on every build until the crate next recompiled. Linux exposes the
# parent's stderr as /proc/$PPID/fd/2; elsewhere the line goes to our own
# stderr and carries the time so a replayed copy reads as old.
#
# Only when that stderr is a pipe or a terminal. When it is a REGULAR FILE that
# cargo's caller opened without O_APPEND (`cargo … 2>log`), opening it again
# gives a second offset: the line lands at the end, and cargo's next write, at
# its own older offset, overwrites it. Measured: a three-build demo lost every
# waiting line that way. Our own stderr shares cargo's offset, so for a file
# the line goes there instead.
#
# The write runs in a child under `timeout`, because opening a pipe whose
# readers have all gone blocks, and the gate must never hang a build. (The
# child may inherit a held slot's descriptor; `timeout` bounds that to seconds.)
notice() {
    if [ -n "${PPID:-}" ] \
       && { [ -p "/proc/$PPID/fd/2" ] || [ -c "/proc/$PPID/fd/2" ]; } \
       && command -v timeout >/dev/null 2>&1; then
        if NOTICE_MSG="rustc-gate: $1" NOTICE_TO="/proc/$PPID/fd/2" \
           timeout 5 bash -c \
           '{ if [ -t 1 ]; then printf "\r\033[K"; fi; printf "%s\n" "$NOTICE_MSG"; } >>"$NOTICE_TO"' \
           2>/dev/null; then
            return 0
        fi
    fi
    printf 'rustc-gate: [%s] %s\n' "$(date +%H:%M:%S 2>/dev/null)" "$1" >&2
}

# The slot count. Unset means 2 on a developer machine and 0 in CI: a GitHub
# runner builds one thing at a time, and a gate there could only cost time.
jobs="${DAD_RUSTC_JOBS:-}"
if [ -z "$jobs" ]; then
    case "${CI:-}" in
        "" | false | 0) jobs=2 ;;
        *) jobs=0 ;;
    esac
fi
case "$jobs" in
    0 | off) ungated "$@" ;;
esac

# Only the main crate is gated, and not its binary, which cargo names by its
# source path relative to the workspace root. Cargo passes `--crate-name NAME`
# as two arguments; the `=` form is accepted too.
crate=""
binary=""
prev=""
for a in "$@"; do
    [ "$prev" = "--crate-name" ] && crate="$a"
    case "$a" in
        --crate-name=*) crate="${a#--crate-name=}" ;;
        src/main.rs) binary=1 ;;
    esac
    prev="$a"
done
[ "$crate" = "dot_agent_deck" ] || ungated "$@"
[ -z "$binary" ] || ungated "$@"

case "$jobs" in
    *[!0-9]*)
        notice "DAD_RUSTC_JOBS='$jobs' is not a number; compiling $crate ungated"
        ungated "$@"
        ;;
esac
# Base 10 explicitly: shell arithmetic would read `08` as a bad octal number.
# A count this high bounds nothing; treat it as the "off" it effectively is.
[ "${#jobs}" -gt 4 ] && ungated "$@"
jobs=$((10#$jobs))
[ "$jobs" -eq 0 ] && ungated "$@"
[ "$jobs" -gt 64 ] && ungated "$@"

wait_budget="${DAD_RUSTC_GATE_WAIT:-3600}"
case "$wait_budget" in
    "" | *[!0-9]*) wait_budget=3600 ;;
esac

if command -v flock >/dev/null 2>&1; then
    locker=flock
elif command -v perl >/dev/null 2>&1; then
    locker=perl
else
    ungated "$@"
fi

# A FIXED, disk-backed path shared by every checkout, worktree and clone of the
# user's on the machine, deliberately not derived from `$TMPDIR` (the e2e
# harness relocates it) or `$XDG_RUNTIME_DIR` (per login session): two builds
# that computed two different pools would each look gated and bound nothing.
base="${DAD_BUILD_GATE_DIR:-/var/tmp/dad-build-gate-$(id -u 2>/dev/null || echo 0)}"
pool="$base/rustc"
# Private from creation, and refused unless it is ours: `/var/tmp` is world
# writable and the path is guessable, so another user could create it first.
(umask 077 && mkdir -p "$pool") 2>/dev/null || ungated "$@"
for d in "$base" "$pool"; do
    [ -d "$d" ] && [ -O "$d" ] || ungated "$@"
done
[ -w "$pool" ] || ungated "$@"

# A descriptor number to hold the lock on. It must be one that is not already
# open: cargo hands rustc its jobserver as inherited descriptors, and
# overwriting one of those would break the compile's job accounting.
fd=""
for n in 9 8 7 6 5 4 3; do
    if ! { : >&"$n"; } 2>/dev/null; then
        fd="$n"
        break
    fi
done
[ -n "$fd" ] || ungated "$@"

open_slot() { { eval "exec $fd>>\"\$1\""; } 2>/dev/null; }
close_slot() { eval "exec $fd>&-"; }

# 0 when this process now holds the lock on $fd, 1 when another holder has it,
# anything else when the locker itself failed (then the caller runs ungated).
try_lock() {
    case "$locker" in
        flock) flock -n "$fd" ;;
        perl)
            perl -MFcntl=:flock -e \
                'open(my $f, ">&=", $ARGV[0]) or exit 2; exit(flock($f, LOCK_EX | LOCK_NB) ? 0 : 1)' \
                "$fd"
            ;;
    esac
}

# Who holds the slots, for the waiting line: each holder writes its pid and
# working directory (the worktree it builds) beside its slot.
holders() {
    out=""
    j=0
    while [ "$j" -lt "$jobs" ]; do
        who="pid ? (starting)"
        if [ -f "$pool/slot.$j.who" ] && read -r hpid hdir <"$pool/slot.$j.who" 2>/dev/null; then
            if kill -0 "$hpid" 2>/dev/null; then
                who="pid $hpid in $hdir"
            fi
        fi
        out="${out:+$out; }$who"
        j=$((j + 1))
    done
    printf '%s' "$out"
}

SECONDS=0
announced=""

# `<pool> <start> <end>` for a compile that waited, for a caller that asked
# (`affected-checks --run` sets the variable and reports the total, issue
# #3074). Best effort, like the waiting line.
record_wait() {
    [ -n "${DAD_GATE_WAIT_LOG:-}" ] || return 0
    now="$(date +%s 2>/dev/null)" || return 0
    { printf 'rustc %s %s\n' "$((now - SECONDS))" "$now" >>"$DAD_GATE_WAIT_LOG"; } 2>/dev/null
    return 0
}
offset=$((RANDOM % jobs))
while :; do
    k=0
    while [ "$k" -lt "$jobs" ]; do
        i=$(((offset + k) % jobs))
        slot="$pool/slot.$i"
        # A slot must be a plain file. Opening a FIFO for writing blocks until
        # a reader appears, which would hang every compile on the machine.
        if [ -e "$slot" ] || [ -L "$slot" ]; then
            { [ -f "$slot" ] && [ ! -L "$slot" ]; } || ungated "$@"
        fi
        open_slot "$slot" || ungated "$@"
        try_lock
        rc=$?
        if [ "$rc" -eq 0 ]; then
            # Best effort, and only to a plain file (or none yet): a FIFO here
            # would block this write with the slot held and the compiler not
            # started, the hang the slot-file check above exists to prevent.
            whofile="$slot.who"
            if [ ! -L "$whofile" ] && { [ ! -e "$whofile" ] || [ -f "$whofile" ]; }; then
                printf '%s %s\n' "$$" "$PWD" >"$whofile" 2>/dev/null
            fi
            if [ -n "$announced" ]; then
                record_wait
                notice "got build slot $i for $crate after ${SECONDS}s"
            fi
            if [ -n "$chain" ]; then
                # A chained wrapper may start a long-lived server on first use
                # (sccache does), which would inherit the descriptor and hold
                # the slot for as long as it runs. So it gets the descriptor
                # closed, and this shell holds the slot until it returns.
                eval "\"\$chain\" \"\$@\" $fd>&-"
                exit $?
            fi
            exec "$@"
        fi
        close_slot
        [ "$rc" -eq 1 ] || ungated "$@"
        k=$((k + 1))
    done

    if [ -z "$announced" ]; then
        notice "waiting for a build slot to compile $crate; all $jobs in use ($(holders)). DAD_RUSTC_JOBS sets the count; docs/develop/build-gate.md"
        announced=1
    fi
    if [ "$SECONDS" -ge "$wait_budget" ]; then
        record_wait
        notice "no build slot for $crate after ${SECONDS}s (DAD_RUSTC_GATE_WAIT); compiling ungated"
        ungated "$@"
    fi
    sleep 1
    offset=$((RANDOM % jobs))
done
