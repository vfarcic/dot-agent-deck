#!/usr/bin/env bash
#
# Exit 0 when the installed Codex CLI is at least MIN_CODEX_VERSION; otherwise
# say how to upgrade it and exit 1.
#
# The devbox `codex-big` script runs this before starting Codex, and
# bootstrap.sh beside it runs it to decide whether an installed Codex needs
# upgrading. Codex is installed with npm outside devbox, so nothing else pins
# its version. The minimum lives here only, so the two callers cannot drift.
# It sits in scripts/box/ because inmotion.sh ships only that directory to a
# remote box, and bootstrap.sh must find it there too.
#
# 0.166.0 because `codex-big` passes `--disable omit_skill_descriptions`, and
# Codex exits with "Unknown feature flag" on a flag it does not know: 0.165.0's
# source has no such flag and 0.166.0's does (issue #3059). It also covers the
# model: with a ChatGPT sign-in, gpt-6.1-sol was refused by 0.156.1 and accepted
# by 0.160.0 (measured 2026-10-02, PR #1485).
set -euo pipefail

MIN_CODEX_VERSION=0.166.0

installed=$(codex --version 2>/dev/null | awk '{print $NF}') || true
if [ -z "$installed" ]; then
  echo "Codex is not installed. Install it with: npm install -g @openai/codex@latest" >&2
  exit 1
fi

lowest=$(printf '%s\n%s\n' "$MIN_CODEX_VERSION" "$installed" | sort -V | head -n 1)
if [ "$lowest" != "$MIN_CODEX_VERSION" ]; then
  echo "Codex $installed is older than $MIN_CODEX_VERSION, which this repo's codex-big script needs." >&2
  echo "Upgrade it with: npm install -g @openai/codex@latest (prefix with sudo if Codex is installed system-wide)" >&2
  exit 1
fi
