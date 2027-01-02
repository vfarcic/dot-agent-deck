#!/usr/bin/env bash
# Make the split again on any commit: redo.sh <clone> <commit> [<commits of the part by hand, oldest first>]. Compiles nothing, about two minutes.
# <clone> is a checkout with a clean tree that has both commits. The last ones are found in its history when left out. Leaves the script's commit and those on a new branch `crate-split-<short sha>`.
set -euo pipefail
# The checkout below can take this folder away, so run from a copy.
if [ -z "${SPLIT_COPY:-}" ]; then
  c=$(mktemp -d); cp "$(dirname "$0")"/split-ui.py "$(dirname "$0")"/redo.sh "$c"; rc=0
  SPLIT_COPY=1 bash "$c/redo.sh" "$@" || rc=$?
  rm -r "$c"; exit $rc
fi
P=$(cd "$(dirname "$0")" && pwd); cd "$1"; on=$(git rev-parse "$2^{commit}"); hand=("${@:3}"); [ ${#hand[@]} != 0 ] || mapfile -t hand < <(git log --reverse --format=%H --grep='^build: split the library in two crates, part by hand')
mapfile -t hand < <(git rev-parse "${hand[@]/%/^{commit\}}")
[ -z "$(git status --porcelain)" ] || { echo "the tree is not clean"; exit 1; }
git checkout -q -b "crate-split-$(git rev-parse --short "$on")" "$on"
python3 "$P/split-ui.py"
git add -A; git commit -q -C "${hand[0]}^"          # the message names the commit it was first made on
git commit -q --amend -m "$(git log -1 --format=%B | sed "s/on [0-9a-f]\{9\}\./on $(git rev-parse --short=9 "$on")./")"
git cherry-pick "${hand[@]}" || { echo "Resolve these by hand, then: git cherry-pick --continue"; git diff --name-only --diff-filter=U; exit 1; }
cargo fmt; [ -z "$(git status --porcelain)" ] || git commit -qa --amend --no-edit
python3 "$P/split-ui.py" --check
