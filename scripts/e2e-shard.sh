#!/usr/bin/env bash
# Run one lane-1 shard of the e2e nextest archive: `e2e-shard.sh <shard> <cmd…>`
# runs `<cmd…>` with that shard's selection appended. `<shard>` is `1`-`4` or
# `version`; `<cmd…>` is the `cargo nextest run --archive-file …` invocation.
# `.github/workflows/ci.yml`'s `e2e` matrix calls this.
#
# WHAT A SHARD RUNS (issues #2091, #2108). The archive is
# `cargo nextest archive --workspace --features e2e`, so it holds every test
# binary in the workspace that needs no feature but `e2e`, the library's and the
# non-e2e integration tests' included. Those already run in the fast tier
# (`cargo test-fast`, the `test` job); running them again here was 37% of the
# shards' summed test time.
# So the shards select:
#
#   * every test in a `tests/e2e_*.rs` binary — `binary(/^e2e_/)`;
#   * every test elsewhere in the root package in a module whose name starts
#     with `e2e_only` (the root package is the one with an `e2e` feature) —
#     the tests that exist only in the `e2e` build (`#[cfg(feature = "e2e")]`
#     in `src/` or a non-e2e integration test), which the fast tier never
#     compiles. linkage-check rule 19 (`xtask/linkage-check/src/e2e_shard_selection.rs`)
#     fails the build when such a test sits outside an `e2e_only…` module, and
#     when this file stops naming either selector.
#
# `lifecycle/version/001` runs a nested cold `cargo build` (72-370s in CI) and
# set the floor of whichever partition drew it, so it runs alone in the
# `version` shard and the other four split the rest with `slice:N/4`. Running
# alone, it may use every CPU it is allowed for that build (`DAD_E2E_NESTED_BUILD_JOBS`
# below). Every
# selected test runs in exactly one shard: the four `slice` partitions are
# disjoint and cover the filtered set, and the `version` shard takes the one
# test the other four exclude.
#
# WHY `slice` AND NOT `count` (issue #3079). Both deal the tests out in turn, but
# `count` starts again at shard 1 in each test binary, so shard 1 gets the
# leftover test of every binary whose size is not a multiple of 4. With 181
# binaries that gave shard 1 470 tests and shard 4 327, and the gap grew as
# binaries were added. `slice` deals across all binaries at once, after the
# filter, so the four shards differ by at most one test however many are added.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <1|2|3|4|version> <cargo nextest run …>" >&2
  exit 2
fi
shard=$1
shift

version='test(=version_001_injected_build_env_reaches_the_binary)'
lane1='binary(/^e2e_/) | (package(dot-agent-deck) & test(/(^|::)e2e_only[a-z0-9_]*::/))'

case "$shard" in
  version)
    # The test caps its nested build at half the cores so it cannot starve
    # timed tests running beside it. In this shard it runs alone, so the cap
    # protects nothing and only halves a cold build on a 4-vCPU runner
    # (issue #2109). The variable reaches the test through nextest's
    # environment; tests/e2e_version_injection.rs reads it.
    # `all`, not a count: the test resolves it with Rust's
    # `available_parallelism`, which honours a cgroup CPU quota that
    # `getconf`/`nproc` may not.
    export DAD_E2E_NESTED_BUILD_JOBS=all
    exec "$@" -E "$version"
    ;;
  1 | 2 | 3 | 4)
    exec "$@" --partition "slice:$shard/4" -E "($lane1) & not $version"
    ;;
  *)
    echo "$0: unknown shard '$shard' (expected 1-4 or version)" >&2
    exit 2
    ;;
esac
