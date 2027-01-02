#!/usr/bin/env bash
#
# The linker seam of the build gate (issue #863).
#
# `.cargo/config.toml` points `target.x86_64-unknown-linux-gnu.linker` here, so
# rustc runs this instead of `cc` for every link on Linux. It takes one slot
# from the machine-wide `link` pool (see `scripts/build-gate.sh`) and then execs
# the real linker driver with rustc's argv untouched.
#
# WHY THE LINKER, AND NOT THE WHOLE BUILD. Issue #863's storm was measured as
# 22 concurrent linkers, `dm-0` at 100%, and `ld invoked oom-killer`; the CPU
# was idle. Linking is where a Rust workspace's I/O and memory actually go —
# this workspace links ~100 test binaries, each of which statically pulls the
# whole dependency graph's debug info — while compilation is CPU-bound and
# cheap to run wide. Gating whole `cargo` invocations would have bounded the
# storm too, but by serialising builds that mostly are not linking: a second
# agent would wait out a ten-minute compile to reach a link it could have run
# immediately. Gating links bounds the resource that ran out and leaves
# compilation unbounded.
#
# What that costs a SINGLE build is not established. The measurements behind
# this were taken on a box with two other agents building unbounded throughout,
# and their load varied about fivefold between runs, so wall-clock time never
# separated from them; a rebuild that is nothing but links is in any case the
# worst case for a bound on links. What did reproduce is the footprint: 60
# concurrent linker processes holding 8.3-8.6 GB ungated, against 24 holding
# 3.8-4.1 GB at six slots, twice each. See docs/develop/build-gate.md.
#
# WHY NOT CARGO'S OWN KNOBS. `-j` / `build.jobs` bound one invocation; the
# problem is the total across invocations that do not know about each other.
# rustc has no link-job limit of its own, and there is no jobserver shared
# between unrelated cargo processes, so the limit has to be built.
#
# DEGRADATION. If the gate script is missing or not executable — a partial
# checkout, a `noexec` mount — this execs the real linker directly rather than
# failing the link. Everything past that point degrades inside
# `build-gate.sh`, which never fails a command it was asked to run.
#
# ESCAPE HATCHES.
#   DAD_LINK_JOBS=0   run every link ungated (the kill switch)
#   DAD_LINK_JOBS=N   use N link slots instead of the computed default
#   DAD_LINKER=clang  use a different linker driver (this config entry
#                     overrides whatever `linker` a personal
#                     `~/.cargo/config.toml` sets, so this puts it back).
#                     Also suppresses the mold injection below.
#   DAD_NO_MOLD=1     keep the default linker even where mold is installed,
#                     for bisecting a suspected linker difference. Only the
#                     exact value `1` opts out. To link with rustc's bundled
#                     rust-lld in a devbox shell, set DAD_LINKER=cc instead.
#
# The canonical table is docs/develop/build-gate.md's "Escape hatches"; keep
# the two in step.
set -u

linker="${DAD_LINKER:-cc}"

# MOLD (issue #906). This workspace links ~130 test binaries, each statically
# pulling the whole dependency graph's debug info, and issue #863 measured that
# as an I/O and memory bound with the CPU idle. mold links the same objects with
# far less I/O and time, though each link holds more memory than GNU ld, not
# less (docs/develop/build-gate.md has the numbers).
#
# PREPENDED, so a `-fuse-ld` passed through `-C link-arg` wins.
#
# rustc's OWN request for its bundled rust-lld is the exception, and is removed
# (issue #3123). An official toolchain (1.90 or later) passes
# `-B<sysroot>/…/gcc-ld -fuse-ld=lld`, which would win over the prepended flag.
# In a devbox shell, which has that toolchain, this is not about speed: the
# bundled lld bypasses Nix's `ld` wrapper, the thing that gives a binary its run
# path into /nix/store, so the desktop binaries link and then cannot start
# ("cannot open shared object file"). mold in that shell is wrapped, and so is
# the GNU ld that DAD_NO_MOLD=1 falls back to there. Nothing is removed when the
# argv holds a second `-fuse-ld`, which is somebody's own `-C link-arg`.
# Where there is neither mold nor a Nix `cc`, as in CI, nothing is removed and
# rust-lld links.
#
# DETECTED HERE RATHER THAN SET IN RUSTFLAGS, and the difference is a failure
# mode, not a preference. `-C link-arg=-fuse-ld=mold` in `.cargo/config.toml`
# would hard-fail every build outside a devbox shell with `cannot find -fuse-ld=mold`,
# including a plain `cargo build` on a contributor's machine. Detecting it means
# a host without mold keeps its previous linker and builds exactly as before,
# which is the same contract every other rung of this script already honours:
# degrade to working, never fail for a reason the gate invented.
#
# DAD_NO_MOLD=1 opts out, for bisecting a suspected linker difference.
use_mold=0
if [ "${DAD_NO_MOLD:-}" != "1" ] && command -v mold >/dev/null 2>&1; then
    use_mold=1
fi

if [ -z "${DAD_LINKER:-}" ]; then
    if [ "$use_mold" = 1 ] || [ -n "${NIX_CC:-}" ]; then
        bundled_lld=0
        fuse_flags=0
        for arg in "$@"; do
            case "$arg" in
                -B*/gcc-ld) bundled_lld=1 ;;
                -fuse-ld=*) fuse_flags=$((fuse_flags + 1)) ;;
            esac
        done
        # A second -fuse-ld is somebody's own choice and may need that -B.
        if [ "$bundled_lld" = 1 ] && [ "$fuse_flags" = 1 ]; then
            args=()
            for arg in "$@"; do
                case "$arg" in
                    -B*/gcc-ld | -fuse-ld=lld) ;;
                    *) args+=("$arg") ;;
                esac
            done
            set -- ${args[@]+"${args[@]}"}
        fi
    fi
    [ "$use_mold" = 1 ] && set -- -fuse-ld=mold "$@"
fi

here="$(dirname -- "$0")"
gate="$here/build-gate.sh"
[ -x "$gate" ] || exec "$linker" "$@"

# The default is derived from the machine rather than pinned to the 16-core box
# this was measured on. Memory is the binding constraint — the failure was an
# OOM, and each linker on this workspace holds hundreds of MB — so the budget
# is one slot per 4 GiB of RAM, never more slots than there are cores (past
# that the box cannot run them anyway) and never fewer than one (a zero would
# read as "disabled"). On the 27 GiB / 16-core box in the report that is 6,
# against the 22 concurrent linkers measured during the incident. On a 4-core /
# 16 GiB CI runner it resolves to 4, against cargo's own default `-j 4`, so the
# gate should be inert there — arithmetic on a runner spec, not a measurement.
jobs="${DAD_LINK_JOBS:-}"
if [ -z "$jobs" ]; then
    ncpu="$(nproc 2>/dev/null || echo 1)"
    memkb="$(awk '/^MemTotal:/{print $2; exit}' /proc/meminfo 2>/dev/null || echo 0)"
    jobs=$(( memkb / 4194304 ))
    [ "$jobs" -lt 1 ] && jobs=1
    [ "$jobs" -gt "$ncpu" ] && jobs="$ncpu"
fi

exec "$gate" --pool link --jobs "$jobs" -- "$linker" "$@"
