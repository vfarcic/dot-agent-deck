#!/usr/bin/env bash
#
# The release-profile library test tier (issue #2134): the deck's own unit
# tests built with `--release`, so a test or a code path that holds only in a
# debug build is found before a release ships it. CI runs it as the advisory
# `release-lib` job (ci.yml); docs/develop/release-lib-tier.md has why it exists,
# why it is advisory and which tests it leaves to the debug tiers.
#
# Both packages are named: without `-p` cargo runs the root package's tests alone,
# and most of the library's are in core (`src/Cargo.toml`).
#
# Usage: scripts/test-release-lib.sh [extra nextest args…]
#
# `--test inbox_adapter_floor` is there for the bin. `--lib` alone does not build
# `target/release/dot-agent-deck`, which the lib tests that spawn a
# Wrapper-strategy agent (Codex) run as `dot-agent-deck wrap`; without it they
# use whatever `dot-agent-deck` `$PATH` names, which on a runner is nothing (five
# of them then fail: the stand-in agent exits at once) and on a developer's
# machine is the installed deck. Cargo builds the package's bins for any
# integration test, and this one is a single test, of that bin.
#
# One command, not a `cargo build --bin` first (issue #3075): dev-dependencies
# add a tokio feature, so a bin built without them compiles the deck's library
# and part of its dependencies a second time.
#
# `OTEL_SDK_DISABLED` as the `test-fast` alias sets it (.cargo/config.toml).
set -euo pipefail

exec cargo nextest run --release -p dot-agent-deck -p dot-agent-deck-core --lib --test inbox_adapter_floor --config "env.OTEL_SDK_DISABLED='true'" "$@"
