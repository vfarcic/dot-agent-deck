#!/usr/bin/env bash
set -euo pipefail

# Read-only git: `git status` may otherwise rewrite a checkout's index to
# refresh it, and that write would make an idle worktree look touched to
# `--recent`, which reads the index's modification time.
export GIT_OPTIONAL_LOCKS=0

# Detect what a working session leaves behind on this box, so the tag-release
# skill (or anyone asking to "clean up the box") can prune it: what is finished
# without asking, the rest only once the user confirms it:
#
# - worktrees and local/remote branches whose work has already been merged;
# - worktrees on unmerged branches that no open PR uses (abandoned candidates);
# - other registered worktrees at a detached HEAD (`/verify-pr`'s `-pr-<n>-base`);
# - tool caches beside the main checkout (`<repo>-land`, `<repo>-xver-*`);
# - stray sibling directories (`<repo>-*`, `dad-*`) that are neither a
#   registered worktree nor a known tool cache;
# - processes owned by this user whose cwd was deleted or lies inside one of the
#   directories above;
# - unrecognised top-level entries in the sibling root, $HOME and ~/Downloads
#   (~/Downloads only off macOS, where reading it can wait on a privacy prompt).
#
# Nothing a live deck unit works in (`dot-agent-deck roles --json`) and no
# branch an open PR or a unit uses is ever listed as a candidate.
#
# This script is detection-only: it never removes a worktree, deletes a branch or
# directory, or signals a process. It does run `git fetch --prune` to refresh
# remote-tracking refs, which only updates local bookkeeping and never modifies
# the remote. The e2e harness's temp roots are not scanned here: the skill runs
# `cargo xtask clean-e2e-tmp`, which already vets those by owning PID and age.

# --- Processes owned by this user, and their working directories ---
#
# Read from `/proc/<pid>/cwd`, which exists on Linux only. Where it cannot be
# read the script says `PROC_CHECK=unavailable` and labels every directory
# `processes: could not check`, rather than printing `none` for a check that
# never ran. `CLEANUP_PROC_ROOT` points the scan elsewhere; the tests use it to
# take that degraded path on a Linux host.
proc_root="${CLEANUP_PROC_ROOT:-/proc}"
proc_check="unavailable"
procs=$'\n'   # lines of "<pid><TAB><cwd>", cwd as the kernel reports it
if readlink "${proc_root}/$$/cwd" >/dev/null 2>&1; then
  proc_check="ok"
  for p in "${proc_root}"/[0-9]*; do
    # `-O`: owned by our effective uid. Another user's cwd is unreadable anyway,
    # and none of their processes is ours to offer.
    [ -O "$p" ] || continue
    pid="${p##*/}"
    [ "$pid" = "$$" ] && continue
    cwd=$(readlink "${p}/cwd" 2>/dev/null) || continue
    procs="${procs}${pid}"$'\t'"${cwd}"$'\n'
  done
fi

# proc_start <pid> — the process's start time in clock ticks since boot
# (`/proc/<pid>/stat` field 22). Printed beside each pid so the kill step can
# tell the process it listed from a later one given the same pid. The comm in
# field 2 may contain spaces and parentheses, so fields are counted after the
# LAST ") ": field 3 is then $1 and field 22 is $20.
proc_start() {
  awk '{ sub(/.*\) /, ""); print $20 }' "${proc_root}/$1/stat" 2>/dev/null || true
}

# proc_cmd <pid> — the command line, space-joined and cut short for display.
# NUL, newline and tab all become spaces: an argument can carry a newline (a
# `bash -c` script, say), and one left in would split a single entry across
# lines and forge the ones after it.
proc_cmd() {
  tr '\0\n\t' '   ' 2>/dev/null < "${proc_root}/$1/cmdline" | sed 's/ *$//' | cut -c1-120 || true
}

# is_daemon <pid> — a `dot-agent-deck … daemon …` process. Never offered for a
# kill, whatever its cwd: stopping a daemon stops every agent it manages
# (CLAUDE.md rule 12's teardown step and rule 15). Matching any argv element
# rather than argv[0] alone also catches a daemon started through an
# interpreter or wrapper.
is_daemon() {
  local a saw=false
  while IFS= read -r -d '' a; do
    if $saw && [ "$a" = "daemon" ]; then return 0; fi
    case "${a##*/}" in dot-agent-deck*) saw=true ;; esac
  done 2>/dev/null < "${proc_root}/$1/cmdline" || true
  return 1
}

# holders <dir> — pids whose cwd is <dir> or below it, one per line. A cwd the
# kernel marks ` (deleted)` is not inside any directory that still exists.
holders() {
  local d="$1" pid cwd
  while IFS=$'\t' read -r pid cwd; do
    [ -z "$pid" ] && continue
    case "$cwd" in *" (deleted)") continue ;; esac
    case "$cwd" in "$d"|"$d"/*) echo "$pid" ;; esac
  done <<< "$procs"
}

# --- `--holders <path>`: the pre-removal check ---
#
# The lists below come from one snapshot of /proc, and a process can enter a
# directory after it. So the skill runs this immediately before removing a
# directory: it re-reads /proc, prints any process of this user whose cwd is
# <path> or below, and exits 0 only when /proc was readable and none is there —
# 1 when something holds it, 2 when the check could not run.
if [ "${1:-}" = "--holders" ]; then
  target="${2:?usage: cleanup.sh --holders <path>}"
  echo "PROC_CHECK=${proc_check}"
  [ "$proc_check" = "ok" ] || exit 2
  c=$(cd "$target" 2>/dev/null && pwd -P) || c="$target"
  found=$(holders "$c")
  [ -z "$found" ] && exit 0
  echo "HOLDERS:"
  while IFS= read -r pid; do
    [ -z "$pid" ] && continue
    echo "  ${pid}|start=$(proc_start "$pid")|$(readlink "${proc_root}/${pid}/cwd" 2>/dev/null)|$(proc_cmd "$pid")"
  done <<< "$found"
  exit 1
fi

# is_build_dir <dir> — a cargo build directory (`target/`, `target-audit7/`, any
# `--target-dir`): cargo writes CACHEDIR.TAG and .rustc_info.json at its top.
# Its content is build output, never work, wherever it sits and whatever git
# thinks of it (untracked or ignored). A CACHEDIR.TAG counts only when it
# opens with the signature the Cache Directory Tagging spec fixes, so a file
# that merely carries the name does not turn a folder into build output.
is_build_dir() {
  [ -f "$1/.rustc_info.json" ] && return 0
  [ -f "$1/CACHEDIR.TAG" ] || return 1
  [ "$(head -c 43 "$1/CACHEDIR.TAG" 2>/dev/null || true)" = "Signature: 8a477f597d28d172789f06886806bc55" ]
}

# --- `--build-dirs <worktree>`: untracked cargo build dirs to clear first ---
#
# `git worktree remove` without `--force` refuses a worktree holding untracked
# files, and a second build directory (`target-audit7/`) is untracked unless
# its name happens to be ignored. Prints `BUILD_DIR: <absolute path>` for each
# untracked top-level entry that is a cargo build dir, so the skill can remove
# those before `git worktree remove`. Exit 0, or 2 when `git status` failed.
if [ "${1:-}" = "--build-dirs" ]; then
  target="${2:?usage: cleanup.sh --build-dirs <worktree>}"
  unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY \
        GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE
  # `-z`: paths unquoted, so a name git would quote is still read as itself.
  # The `OK` record, which no status record can be (each opens with `XY `),
  # arrives only when `git status` succeeded.
  ok=false; dirs=""
  while IFS= read -r -d '' l; do
    if [ "$l" = "OK" ]; then ok=true; continue; fi
    case "$l" in
      '?? '*/) e="${l#?? }"; e="${e%/}"
        if is_build_dir "${target}/${e}"; then dirs="${dirs}BUILD_DIR: ${target}/${e}"$'\n'; fi ;;
      '?? '*) ;;
      [RC]?' '*|?[RC]' '*) IFS= read -r -d '' _ || true ;;
    esac
  done < <(git -C "$target" status --porcelain -z --untracked-files=normal 2>/dev/null && printf 'OK\0')
  if ! $ok; then echo "BUILD_DIRS_CHECK=failed"; exit 2; fi
  echo "BUILD_DIRS_CHECK=ok"
  printf '%s' "$dirs"
  exit 0
fi

# --- `--ignored <worktree>`: ignored content that is not build output ---
#
# `git worktree remove` without `--force` refuses a worktree with modified or
# untracked files, but not one holding IGNORED files, so the skill removes a
# finished worktree only after this check. It lists what git ignores there,
# drops what the repository's own tooling regenerates, and prints each other
# entry as `KEEP: <path>`. Exit 0 when nothing is left, 1 when something is,
# 2 when it could not tell. The verdict is the exit code, never the output, so
# no file name can pass for it. A directory holding no tracked file is listed
# whole (`--directory`), so an exempt path inside one is kept with it: the
# check errs toward asking.
#
# Exempt: any cargo build dir (CACHEDIR.TAG or .rustc_info.json at its top),
# `target/`, `node_modules/` and `__pycache__/` at any depth, `.devbox/`,
# `desktop/src-tauri/gen/`, `site/build/`, and of `.dot-agent-deck/` only what
# the deck itself writes into a dispatched worktree (its `.gitignore`, the task
# and report files, delivered inbox messages). Test recordings are exempt only
# when nothing below `.dot-agent-deck/recordings` changed in the last 7 days,
# the window the e2e harness itself protects a failed run's recording for.
if [ "${1:-}" = "--ignored" ]; then
  target="${2:?usage: cleanup.sh --ignored <worktree>}"
  # The ambient location variables would point git at another checkout's index.
  unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY \
        GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE
  if ! out=$(git -C "$target" ls-files --others --ignored --exclude-standard --directory 2>/dev/null); then
    echo "IGNORED_CHECK=failed"; exit 2
  fi
  old_recordings=false
  rec="${target}/.dot-agent-deck/recordings"
  if [ ! -e "$rec" ]; then
    old_recordings=true
  elif fresh=$(find "$rec" -mtime -7 -print -quit 2>/dev/null); then
    [ -z "$fresh" ] && old_recordings=true
  else
    echo "IGNORED_CHECK=failed"; exit 2
  fi
  kept=""
  while IFS= read -r e; do
    [ -z "$e" ] && continue
    case "$e" in */) if is_build_dir "${target}/${e%/}"; then continue; fi ;; esac
    case "$e" in
      target/*|*/target/*|node_modules/*|*/node_modules/*|__pycache__/*|*/__pycache__/*) continue ;;
      .devbox/*|desktop/src-tauri/gen/*|site/build/*) continue ;;
      .dot-agent-deck/.gitignore|.dot-agent-deck/dispatch-task-*|.dot-agent-deck/dispatch-report-*|.dot-agent-deck/inbox-message-*)
        case "${e#.dot-agent-deck/}" in */*) ;; *) continue ;; esac ;;
      .dot-agent-deck/recordings/*) if $old_recordings; then continue; fi ;;
    esac
    kept="${kept}KEEP: ${e}"$'\n'
  done <<< "$out"
  echo "IGNORED_CHECK=ok"
  [ -z "$kept" ] && exit 0
  printf '%s' "$kept"
  exit 1
fi

# --- `--recent <path> [<mark>]`: anything below <path> changed recently ---
#
# The age gate for an `xver` cache and a stray before they go without asking.
# It does not stop at filesystem boundaries, because `rm -rf` does not either.
# Exit 0 when nothing below <path> (itself included) was modified in the last
# 24 hours, 1 naming the first recent path found, 2 when the scan failed.
# With <mark>, a file the skill touched when it asked the user, "recent"
# means changed after <mark> instead: what changed while the question was
# open, which the user's answer did not cover. Both the modification and the
# inode change time count, so a copy that rewrites a file and restores its
# old modification time is still seen.
if [ "${1:-}" = "--recent" ]; then
  target="${2:?usage: cleanup.sh --recent <path> [<mark>]}"
  age=(-mmin -1440)
  if [ -n "${3:-}" ]; then
    [ -f "$3" ] || { echo "RECENT_CHECK=failed"; echo "RECENT_ERROR: mark file ${3} is missing"; exit 2; }
    age=( \( -newer "$3" -o -cnewer "$3" \) )
  fi
  # A linked worktree keeps its index and HEAD in the main repository's
  # `.git/worktrees/<name>/`, outside <path>: staging a file or committing
  # there changes nothing below <path>, so that directory is checked too.
  extra=()
  if [ -f "${target}/.git" ]; then
    gd=$(sed -n 's/^gitdir: //p' "${target}/.git" 2>/dev/null | head -n 1)
    case "$gd" in "") ;; /*) ;; *) gd="${target}/${gd}" ;; esac
    if [ -n "$gd" ]; then
      # Resolved, so `find` walks the directory even when the path is a symlink.
      # `cd -P`: physical, so a `..` after a symlink is not undone textually;
      # the trailing `x` keeps a name ending in a line break intact.
      gd=$(cd -P -- "$gd" 2>/dev/null && pwd -P && echo x) \
        || { echo "RECENT_CHECK=failed"; echo "RECENT_ERROR: cannot resolve the worktree's git directory ${gd}"; exit 2; }
      gd="${gd%$'\n'x}"
      extra=("$gd")
    fi
  fi
  # `${extra[@]+…}`: an empty array is "unbound" to `set -u` in bash 3.2.
  # A starting point holding a line break cannot be told apart in line-based
  # output, so it is refused rather than half-checked.
  for sp in "$target" ${extra[@]+"${extra[@]}"}; do
    case "$sp" in *$'\n'*)
      echo "RECENT_CHECK=failed"; echo "RECENT_ERROR: a path to scan holds a line break"; exit 2 ;;
    esac
  done
  # stdout and stderr in one stream, so find's own error (naming what it
  # could not read) is printed with the failure; no temp file is written,
  # since one could land inside the tree being scanned. `-print` is find's own
  # action, so a hit cannot go missing the way a failing `-exec` would. On
  # success any output at all is a hit; only a failure is sorted into hits
  # and errors, by whether a line begins with a starting point.
  rc=0
  res=$(find "$target" ${extra[@]+"${extra[@]}"} "${age[@]}" -print -quit 2>&1) || rc=$?
  hit=""
  if [ "$rc" -ne 0 ]; then
    e=""
    while IFS= read -r l; do
      case "$l" in "$target"|"$target"/*) continue ;; esac
      if [ "${#extra[@]}" -gt 0 ]; then
        case "$l" in "${extra[0]}"|"${extra[0]}"/*) continue ;; esac
      fi
      e="$l"; break
    done <<< "$res"
    echo "RECENT_CHECK=failed"
    echo "RECENT_ERROR: ${e:-find exited ${rc}}"
    exit 2
  fi
  hit="${res%%$'\n'*}"
  echo "RECENT_CHECK=ok"
  [ -z "$hit" ] && exit 0
  echo "RECENT: ${hit}"
  exit 1
fi

# --- Determine the default branch ---
default_branch="main"
if ref=$(git symbolic-ref --quiet refs/remotes/origin/HEAD 2>/dev/null); then
  default_branch="${ref#refs/remotes/origin/}"
fi

# --- Refresh remote-tracking refs (drops refs for branches deleted upstream) ---
git fetch --prune --quiet origin 2>/dev/null || true

current_branch=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo "")
current_worktree=$(git rev-parse --show-toplevel 2>/dev/null || echo "")

# --- Gather PR state ---
#
# Merge detection is per-COMMIT, not per-branch-name. A name alone proves
# nothing: Renovate reuses one branch name across many PRs, so a merged
# `renovate/foo` PR leaves that name looking "merged" long after the branch has
# been recreated at a new, unmerged tip for the next open PR. Judging by name
# there offers a live PR's branch up for deletion.
#
# Held as newline-delimited strings rather than `declare -A` associative arrays,
# which are bash 4. macOS ships /bin/bash 3.2.57, where `declare -A` does not go
# quietly unsupported: the assignment degrades to an ordinary INDEXED one, the
# subscript is evaluated arithmetically, and `set -u` kills the script on that
# line with a message naming a variable that appears nowhere in it. The same
# defect was fixed in `scripts/assemble-changelog.sh` and `verify-pr/scan.sh`
# (issues #521, #582); this file was the one instance knowingly left behind,
# because it was a `dot-ai-` synced mirror and a fix would have been reverted
# by the next sync. Issue #1089 forked it, so the reason expired and the fix
# lands here.
#
# A newline is the one delimiter that is safe: git refuses a ref name containing
# one, so no branch name can forge a record boundary.
merged_pairs=$'\n'   # lines of "<branch name> <head sha> <PR number>" for merged PRs
open_names=$'\n'     # lines of "<branch name>" with an open PR, never candidates
open_nums=$'\n'      # lines of "<PR number>" of every open PR

# Both queries name origin's repository explicitly: left to itself, gh picks
# a repository from GH_REPO or a configured default, which can be another one.
#
# GH_CHECK=ok only when BOTH queries succeeded. Without the open list nothing
# can tell a live PR's branch from a finished one, so `is_merged` then offers
# nothing at all (fail closed) rather than falling back to ancestry, which would
# offer a branch whose open PR is still level with the default branch.
gh_check="unavailable"
origin_url=$(git remote get-url origin 2>/dev/null || true)
if [ -n "$origin_url" ] && command -v gh >/dev/null 2>&1 \
   && merged_raw=$(gh pr list -R "$origin_url" --state merged --limit 200 \
        --json headRefName,headRefOid,isCrossRepository,number \
        --jq '.[] | select(.isCrossRepository | not) | [.headRefName, .headRefOid, (.number | tostring)] | @tsv' 2>/dev/null) \
   && open_raw=$(gh pr list -R "$origin_url" --state open --limit 1000 \
        --json headRefName,number --jq '.[] | [.headRefName, (.number | tostring)] | @tsv' 2>/dev/null) \
   && [ "$(printf '%s\n' "$open_raw" | grep -c .)" -lt 1000 ]; then
  # A full page of 1000 open PRs may be a truncated one, and an open PR the
  # list missed would lose its protection, so that counts as unavailable.
  gh_check="ok"
  # Head SHAs of merged same-repo PRs. Covers squash & rebase merges, where the
  # branch's commits never land verbatim on the default branch and so are
  # invisible to an ancestry test. Cross-repo (fork) PRs are excluded: their
  # head names describe branches in the fork, not ours, so a merged fork PR for
  # `fix/thing` says nothing about our own `fix/thing`.
  while IFS=$'\t' read -r name sha num; do
    if [ -z "$name" ] || [ -z "$sha" ]; then continue; fi
    merged_pairs="${merged_pairs}${name} ${sha} ${num:-0}"$'\n'
  done <<< "$merged_raw"

  # Any open PR protects its head branch. Deleting the branch closes the PR, so
  # this is the guard that matters most. Fork PRs are deliberately INCLUDED
  # here: matching a fork's head name against ours can only over-protect (we
  # keep a branch we might have pruned), which is the safe direction to err.
  # The limit is higher than the merged query's on purpose: truncating merged
  # PRs just leaves a branch unoffered, but truncating OPEN ones would offer a
  # live PR's branch for deletion. `/verify-pr` checks an open PR out as
  # `pr-<n>-verify` when it cannot use the head name, so that name is
  # protected too, and the PR's number guards its detached `-pr-<n>-base`.
  while IFS=$'\t' read -r b num; do
    if [ -z "$b" ]; then continue; fi
    open_names="${open_names}${b}"$'\n'
    if [ -n "${num:-}" ]; then
      open_names="${open_names}pr-${num}-verify"$'\n'
      open_nums="${open_nums}${num}"$'\n'
    fi
  done <<< "$open_raw"
fi

# is_merged <branch-name> <ref-to-its-tip>
# Resolves the ref's OWN tip, so a local branch and its same-named remote are
# judged independently -- `origin/foo` may carry unmerged commits that local
# `foo` does not. On success the vetted tip is left in `vetted_tip`, which the
# caller records beside the branch so the delete step can confirm the branch has
# not moved since (see the skill's cleanup step).
# pr_head_local <sha> <PR number> — 0 once the merged PR's head commit is in
# this repository, fetching `refs/pull/<n>/head` when it is not (its branch is
# usually deleted after the merge, and a `gh pr update-branch` merge commit was
# never fetched here at all). Only FETCH_HEAD changes; no ref is written.
pr_head_local() {
  git cat-file -e "${1}^{commit}" 2>/dev/null && return 0
  [ "${2:-0}" != "0" ] || return 1
  git fetch --quiet origin "refs/pull/${2}/head" 2>/dev/null || return 1
  git cat-file -e "${1}^{commit}" 2>/dev/null
}

# clean_merge <commit> <parent1> <parent2> — 0 when <commit> is exactly what
# git's own merge of its two parents produces: no conflict was resolved by
# hand and nothing was added while merging. Anything else (a conflict, an
# octopus, an edit in the merge, a git without `merge-tree --write-tree`)
# answers 1, so the merge counts as work.
clean_merge() {
  local c="$1" t
  [ "$#" -eq 3 ] || return 1
  t=$(git merge-tree --write-tree "$2" "$3" 2>/dev/null) || return 1
  [ "${t%%$'\n'*}" = "$(git rev-parse --verify --quiet "${c}^{tree}" 2>/dev/null)" ]
}

# residue <tip> <exclude…> — the commits reachable from <tip> and from none of
# <exclude…> (rev-list arguments, after an implied --not), minus MERGE commits
# that have a parent on the default branch and are clean merges: merging
# `main` into a branch adds nothing that is not already on `main` or on the
# branch. A merge that resolved a conflict or carries an edit of its own stays
# in, since that resolution exists nowhere else. One line per remaining
# commit; exit 1 when git could not answer.
residue() {
  local tip="$1" list c parents p keep
  shift
  list=$(git rev-list --parents "$tip" --not "refs/remotes/origin/${default_branch}" "$@" 2>/dev/null) || return 1
  while read -r c parents; do
    [ -z "$c" ] && continue
    keep=true
    case "$parents" in
      *" "*)
        for p in $parents; do
          if git merge-base --is-ancestor "$p" "refs/remotes/origin/${default_branch}" 2>/dev/null; then
            # shellcheck disable=SC2086 # the parents are SHAs, split on purpose
            if clean_merge "$c" $parents; then keep=false; fi
            break
          fi
        done ;;
    esac
    if $keep; then echo "$c"; fi
  done <<< "$list"
}

vetted_tip=""
is_merged() {
  local name="$1" ref="$2" tip mname msha mnum left
  vetted_tip=""
  # Fail closed on either check: without the open PRs nothing tells a live
  # PR's branch from a finished one, and without the deck's units nothing
  # tells a unit's brand-new branch, still level with the default, from a
  # merged one.
  [ "$gh_check" = "ok" ] || return 1
  [ "$deck_check" = "ok" ] || return 1
  case "$open_names" in
    *$'\n'"$name"$'\n'*) return 1 ;;
  esac
  tip=$(git rev-parse --verify --quiet "$ref") || return 1
  if [ -z "$tip" ]; then return 1; fi
  # Real merge or fast-forward: the tip is already reachable from the default.
  if git merge-base --is-ancestor "$tip" "refs/remotes/origin/${default_branch}" 2>/dev/null; then
    vetted_tip="$tip"
    return 0
  fi
  # Squash/rebase merge: everything the tip carries must be in what a merged PR
  # of that branch carried — the tip is the PR's head, an earlier commit of it
  # (the remote branch was deleted, or `gh pr update-branch` added a merge
  # commit this checkout never fetched), or that plus local merges of the
  # default branch. `/verify-pr`'s `pr-<n>-verify` branch is matched to PR <n>.
  # A recreated or advanced branch carries a commit the PR did not, and is not
  # merged.
  while IFS=' ' read -r mname msha mnum; do
    [ -z "$mname" ] && continue
    if [ "$mname" = "$name" ] || [ "pr-${mnum}-verify" = "$name" ]; then
      if [ "$msha" = "$tip" ]; then vetted_tip="$tip"; return 0; fi
      pr_head_local "$msha" "$mnum" || continue
      if left=$(residue "$tip" "$msha") && [ -z "$left" ]; then
        vetted_tip="$tip"; return 0
      fi
    fi
  done <<< "$merged_pairs"
  return 1
}


# --- Directory facts: size, newest modification, git state ---

# The walks below one directory that `dir_size` and `dir_modified` make are
# bounded, so one huge folder (a macOS `~/Library`, a cache of millions of
# files) cannot hold those two measurements up: past `CLEANUP_DIR_TIMEOUT`
# seconds (default 60) the walk is abandoned and the field says it was not
# measured. Other walks are not bounded, `git_label`'s search for nested
# checkouts among them. A stock Mac has no `timeout` and runs Bash 3.2, so the
# bound is a poll in plain Bash.
dir_timeout="${CLEANUP_DIR_TIMEOUT:-60}"
not_measured="? (not measured within ${dir_timeout}s)"

# A private scratch directory for the walks' answers. A walk cannot write into
# the caller's `$(…)`: one stuck in the kernel would hold that pipe open, and
# the caller with it. Each walk gets its own file, so an abandoned walk that
# writes late writes into nothing anyone reads. When none can be made, sizes
# read `?` and ages fall back to the directory's own mtime; nothing else needs it.
bound_dir=""
if bound_dir=$(mktemp -d "${TMPDIR:-/tmp}/cleanup-sh.XXXXXX" 2>/dev/null) \
   && bound_dir=$(cd "$bound_dir" && pwd -P); then
  trap 'rm -rf "$bound_dir"' EXIT
else
  bound_dir=""
fi
bound_file() { [ -n "$bound_dir" ] && mktemp "$bound_dir/m.XXXXXX" 2>/dev/null; }

# finished <pid> — 0 once background job <pid> has ended; 1 when it is still
# running after $dir_timeout seconds, and then it is sent TERM and NOT waited
# for, so a walk that cannot take the signal (blocked in a filesystem call)
# does not stall the detector either. The poll runs in this shell, so there is
# no separate timer process to leave behind. The pid is signalled only while
# `kill -0` has just found it alive; the shell reaps a finished job on its own,
# so the window in which its pid could be reissued is that one poll.
finished() {
  local pid="$1" start=$SECONDS nap=0.02
  while kill -0 "$pid" 2>/dev/null; do
    if [ $((SECONDS - start)) -gt "$dir_timeout" ]; then
      kill -TERM "$pid" 2>/dev/null || true
      return 1
    fi
    sleep "$nap"
    case "$nap" in 0.02) nap=0.1 ;; 0.1) nap=0.5 ;; esac
  done
  wait "$pid" 2>/dev/null || true
  return 0
}

# `du` exits non-zero when one file below is unreadable but still prints the
# total, so its status is ignored and only an empty answer reads as unknown.
dir_size() {
  local f s
  f=$(bound_file) || { echo "?"; return; }
  du -sh "$1" > "$f" 2>/dev/null &
  if ! finished $!; then echo "$not_measured"; return; fi
  s=$(cut -f1 < "$f" 2>/dev/null || true)
  rm -f "$f"
  echo "${s:-?}"
}

# The newest modification anywhere below <dir>, which says far more about
# whether something still uses it than the directory's own mtime does. GNU
# `find -printf` where it exists; otherwise the directory's own mtime, labelled.
# The newest is kept as the walk streams, so its answer is one line whatever
# the tree's size, and the scratch directory is pruned so the walk never counts
# this script's own writes. `$!` of a pipeline is its last process, `awk`; once
# that is stopped, `find` dies at its next write.
dir_modified() {
  local f t
  if f=$(bound_file); then
    find "$1" -xdev -path "$bound_dir" -prune -o -printf '%TY-%Tm-%Td %TH:%TM\n' 2>/dev/null \
      | LC_ALL=C awk '$0 > m { m = $0 } END { if (m != "") print m }' > "$f" 2>/dev/null &
    if ! finished $!; then echo "$not_measured"; return; fi
    t=$(cat "$f" 2>/dev/null || true)
    rm -f "$f"
    if [ -n "$t" ]; then echo "$t"; return; fi
  fi
  t=$(date -r "$1" '+%Y-%m-%d %H:%M' 2>/dev/null || echo "?")
  echo "${t} (directory mtime)"
}

# git in another checkout, with the ambient location variables cleared so a
# GIT_DIR inherited from a hook or `rebase --exec` cannot redirect it.
dgit() {
  local d="$1"; shift
  (
    unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY \
          GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE
    git -C "$d" "$@"
  )
}

# merged_heads_local — the merged PRs' head SHAs this repository holds, once.
merged_heads_cache=""
merged_heads_done=false
merged_heads_local() {
  local m s num
  if ! $merged_heads_done; then
    while IFS=' ' read -r m s num; do
      [ -z "$s" ] && continue
      if git cat-file -e "${s}^{commit}" 2>/dev/null; then merged_heads_cache="${merged_heads_cache} ${s}"; fi
    done <<< "$merged_pairs"
    merged_heads_done=true
  fi
  printf '%s' "$merged_heads_cache"
}

# unpushed <dir> <sha> — empty when <sha> is on a remote or is a merged PR's
# head; otherwise a label that NAMES the commits removal would lose. Asked of
# this repository first (a worktree or a clone of it usually shares the object),
# then of <dir>'s own repository. When neither can answer, it says so instead of
# guessing in either direction.
unpushed() {
  local d="$1" sha="$2" n list where
  if git cat-file -e "${sha}^{commit}" 2>/dev/null; then
    [ -n "$(git for-each-ref --count=1 --contains "$sha" refs/remotes 2>/dev/null)" ] && return 0
    case "$merged_pairs" in *" ${sha} "*) return 0 ;; esac
    # Commits a merged PR carried, and merges of the default branch, are not
    # lost with the directory: a `/verify-pr` checkout of a merged PR holds
    # exactly those. Only what is left counts.
    if left=$(residue "$sha" --remotes $(merged_heads_local)); then
      [ -z "$left" ] && return 0
      n=$(printf '%s\n' "$left" | wc -l | tr -d ' ')
      list=$(printf '%s\n' "$left" | head -n 3 | while read -r c; do git log -1 --format='%h %s' "$c" 2>/dev/null; done | paste -s -d ';' - || true)
    else
      n="?"
      list=$(git log --format='%h %s' -n 3 "$sha" --not --remotes 2>/dev/null | paste -s -d ';' - || true)
    fi
    where="this repository"
  elif [ -n "$(dgit "$d" for-each-ref --count=1 refs/remotes 2>/dev/null)" ]; then
    n=$(dgit "$d" rev-list --count "$sha" --not --remotes 2>/dev/null || echo "?")
    [ "$n" = "0" ] && return 0
    list=$(dgit "$d" log --format='%h %s' -n 3 "$sha" --not --remotes 2>/dev/null | paste -s -d ';' - || true)
    where="its own repository"
  else
    echo "COULD NOT VERIFY ${sha:0:12}: unknown to this repository and no remote-tracking refs in the directory"
    return 0
  fi
  echo "UNPUSHED ${n} commit(s) per ${where}: ${list}"
}

# git_label_one <dir> — what removing <dir> would lose from git's point of view.
# A linked worktree's branches live in the shared repository and survive the
# directory, so only a detached HEAD is checked there; a standalone clone keeps
# its refs inside the directory, so HEAD and every local branch, tag and stash
# entry is checked.
git_label_one() {
  local d="$1" head br="" tips="" t u out="" dirty="" tags="" ntags=0 ref obj name
  # Status first: a repository with no commit yet can still hold staged and
  # untracked files, and those are exactly what removal would lose.
  # A status that fails (a corrupt or unreadable index) is not a clean one.
  # `--untracked-files=normal` overrides a `status.showUntrackedFiles=no` in the
  # checkout's config, which would otherwise hide untracked work. `-z` keeps
  # paths unquoted, so a directory git would quote is still seen as one; the
  # `OK` record, which no status record can be (each opens with `XY `),
  # arrives only when `git status` succeeded.
  #
  # A cargo build dir is build output, not uncommitted work. What is left is
  # counted, so a removal's report can say what went with it. `normal` mode
  # shows a wholly untracked directory as one entry, so its files are counted
  # with `ls-files`; one that answers 0 there still counts as one.
  local l e k nmod=0 nunt=0 st_ok=false
  while IFS= read -r -d '' l; do
    if [ "$l" = "OK" ]; then st_ok=true; continue; fi
    case "$l" in
      '?? '*/)
        e="${l#?? }"
        if is_build_dir "${d}/${e%/}"; then continue; fi
        k=$(dgit "$d" ls-files --others --exclude-standard -z -- ":(literal)${e}" 2>/dev/null | tr -cd '\0' | wc -c | tr -d ' ' || true)
        [ "${k:-0}" -gt 0 ] 2>/dev/null || k=1
        nunt=$((nunt + k)) ;;
      '?? '*) nunt=$((nunt + 1)) ;;
      # A rename or copy is followed by its source path as a field of its own.
      [RC]?' '*|?[RC]' '*) nmod=$((nmod + 1)); IFS= read -r -d '' _ || true ;;
      ?*) nmod=$((nmod + 1)) ;;
    esac
  done < <(dgit "$d" status --porcelain -z --untracked-files=normal 2>/dev/null && printf 'OK\0')
  if ! $st_ok; then
    dirty="; COULD NOT VERIFY uncommitted changes (git status failed)"
  elif [ $((nmod + nunt)) -gt 0 ]; then
    dirty="; UNCOMMITTED CHANGES: ${nmod} modified or staged, ${nunt} untracked"
  fi
  if ! head=$(dgit "$d" rev-parse --verify --quiet HEAD 2>/dev/null); then
    echo "git: no commits${dirty}"; return
  fi
  if br=$(dgit "$d" symbolic-ref --quiet --short HEAD 2>/dev/null); then
    case "$open_names" in
      *$'\n'"$br"$'\n'*) dirty="${dirty}; OPEN PR on branch ${br}" ;;
    esac
  fi
  if [ -f "$d/.git" ]; then
    if [ -n "$br" ]; then
      echo "git: on branch ${br}, which outlives the directory${dirty}"; return
    fi
    tips="$head"
  else
    # Tags and the stash too: a commit reachable only from a local tag or a
    # stash entry lives in this directory and nowhere else. Annotated tags are
    # peeled to the commit they name.
    tips="$head"$'\n'"$(dgit "$d" for-each-ref \
      --format='%(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end)' \
      refs/heads refs/tags refs/stash 2>/dev/null || true)"
    # A tag is lost with the clone even when its commit is pushed, so a local
    # tag is also checked BY NAME: it is safe only when this repository has a
    # tag of that name naming the same object (for an annotated tag, the same
    # tag object, so its message survives too). This repository's tags are the
    # ones fetched from its remote, so a tag the remote has but this checkout
    # never fetched is named too — the safe direction.
    while IFS=' ' read -r ref obj; do
      [ -z "$ref" ] && continue
      name="${ref#refs/tags/}"
      [ "$(git rev-parse --quiet --verify "refs/tags/${name}" 2>/dev/null || true)" = "$obj" ] && continue
      ntags=$((ntags + 1))
      if [ "$ntags" -le 5 ]; then tags="${tags:+${tags}, }${name}"; fi
    done <<< "$(dgit "$d" for-each-ref --format='%(refname) %(objectname)' refs/tags 2>/dev/null || true)"
    if [ "$ntags" -gt 5 ]; then tags="${tags} and $((ntags - 5)) more"; fi
  fi
  while IFS= read -r t; do
    [ -z "$t" ] && continue
    u=$(unpushed "$d" "$t")
    if [ -n "$u" ]; then
      case "$out" in *"$u"*) ;; *) out="${out:+${out}; }${u}" ;; esac
    fi
  done <<< "$(printf '%s\n' "$tips" | sort -u)"
  if [ -n "$tags" ]; then
    out="${out:+${out}; }LOCAL TAGS not in this repository: ${tags}"
    echo "git: ${out}${dirty}"; return
  fi
  echo "git: ${out:-every commit is on a remote or in a merged PR}${dirty}"
}

# git_label <dir> — git_label_one for a checkout. For a directory that is not
# one, the checkouts NESTED inside it, because removing the directory removes
# them too: a `cargo xver` run sandbox holds a standalone repository under
# `project/`, and a scratch directory can hold clones. Nested checkouts with
# nothing to lose are counted; any with unpushed, unverifiable or uncommitted
# work is named. The walk has no depth limit — `du` and `dir_modified` walk the
# whole tree anyway — but at most 20 checkouts are examined, since each costs
# several git calls and a cargo home can hold hundreds of git checkouts. Past
# that the label says COULD NOT VERIFY rather than vouching for the rest.
git_label() {
  local d="$1" g sub l clean=0 found="" gits n=0 more=false
  if [ -e "$d/.git" ]; then git_label_one "$d"; return; fi
  gits=$(find "$d" -xdev -mindepth 2 -name .git -prune -print 2>/dev/null | head -n 21 || true)
  while IFS= read -r g; do
    [ -z "$g" ] && continue
    n=$((n + 1))
    if [ "$n" -gt 20 ]; then more=true; break; fi
    sub="${g%/.git}"
    l=$(git_label_one "$sub")
    case "$l" in
      *UNPUSHED*|*"COULD NOT VERIFY"*|*UNCOMMITTED*|*"LOCAL TAGS"*|*"OPEN PR"*)
        found="${found}; nested ${sub#"$d"/}: ${l#git: }" ;;
      *) clean=$((clean + 1)) ;;
    esac
  done <<< "$gits"
  l="git: not a checkout"
  if [ "$clean" -gt 0 ]; then l="${l}; ${clean} nested checkout(s) with nothing to lose"; fi
  if $more; then
    l="${l}; COULD NOT VERIFY nested checkouts past the first 20 examined"
  fi
  echo "${l}${found}"
}

# --- Candidate directories, each vetted for live processes ---
#
# A directory that a live process has its cwd inside is NEVER offered. It goes
# to HELD_DIRS naming the holders, and its non-daemon holders go to PROCESSES.
# Killing a holder does not make the directory removable on this run's word:
# re-run the script, and remove only what a fresh run offers.
held_out=()
proc_pids=$'\n'   # pids already queued for PROCESSES, to print each once

queue_proc() {
  case "$proc_pids" in *$'\n'"$1"$'\n'*) return ;; esac
  proc_pids="${proc_pids}$1"$'\n'
}

# vet <dir> <kind> — 0 when <dir> may be offered; otherwise records it as held.
# Sets `proc_label` for the caller's output line.
proc_label=""
vet() {
  local d="$1" kind="$2" c pids pid who=""
  if [ "$proc_check" != "ok" ]; then proc_label="processes: could not check"; return 0; fi
  # The kernel reports a canonical cwd; git may have recorded the worktree
  # through a symlink.
  c=$(canon "$d" || true)
  pids=$(holders "${c:-$d}")
  if [ -z "$pids" ]; then proc_label="processes: none"; return 0; fi
  while IFS= read -r pid; do
    [ -z "$pid" ] && continue
    if is_daemon "$pid"; then
      who="${who:+${who}, }pid ${pid} (dot-agent-deck daemon, never offered for a kill)"
    else
      who="${who:+${who}, }pid ${pid} ($(proc_cmd "$pid"))"
      queue_proc "$pid"
    fi
  done <<< "$pids"
  held_out+=("${d}|${kind}|held by ${who}")
  return 1
}

canon() { (cd "$1" 2>/dev/null && pwd -P); }

# odd_path <path> — 0 when the path holds a `|` or a line break, which this
# script's `|`-separated, one-entry-per-line output cannot carry without
# ambiguity. Such a path is never a candidate: hold_odd lists it as held, with
# those characters shown as `?`, for a person to deal with by hand.
odd_path() { case "$1" in *"|"*|*$'\n'*) return 0 ;; esac; return 1; }
hold_odd() {
  held_out+=("$(printf '%s' "$1" | tr '|\n' '??')|$2|held: its path holds a '|' or a line break (shown as ?), which this list cannot print unambiguously; deal with it by hand")
}

# --- Folders the deck is running a unit or agent in ---
#
# A directory a live deck agent works in is NEVER offered, whatever git says of
# it: a unit dispatched a minute ago sits on a branch still level with `main`,
# which ancestry alone reads as merged. Read from `dot-agent-deck roles --json`,
# the live agents and their folders. DECK_CHECK=unavailable when the CLI is
# missing or fails, or when its answer cannot be read with certainty; the
# skill then removes nothing without asking.
#
# The folders are read without a JSON parser, so the read is checked rather
# than trusted: the answer must be an array, every `"folder"` key must yield a
# value, and a value that is empty (a live agent with no folder protects
# nothing) or holds a backslash (a JSON escape, which a plain read would
# misdecode) makes the whole check unavailable.
#
# An orchestration member is reported with its orchestration's folder, not its
# own pane's, so a worker running in another worktree is guarded there by its
# process: `vet` and the skill's `--holders` gate see its cwd in /proc.
deck_check="unavailable"
unit_folders=$'\n'
if deck_bin=$(command -v dot-agent-deck 2>/dev/null) \
   && roles_json=$("$deck_bin" roles --json 2>/dev/null); then
  deck_check="ok"
  case "$(printf '%s' "$roles_json" | tr -d ' \t\r\n' | head -c 1)" in "[") ;; *) deck_check="unavailable" ;; esac
  folders=$(printf '%s' "$roles_json" | grep -o '"folder": *"[^"]*"' | sed 's/^"folder": *"//; s/"$//' || true)
  nkeys=$( { printf '%s' "$roles_json" | grep -o '"folder":' || true; } | wc -l | tr -d ' ')
  nvals=$(printf '%s' "$folders" | grep -c '' || true)
  [ "$nkeys" = "${nvals:-0}" ] || deck_check="unavailable"
  while IFS= read -r f; do
    [ "$nkeys" = "0" ] && break
    case "$f" in ""|*\\*) deck_check="unavailable"; continue ;; esac
    c=$(canon "$f" || true)
    unit_folders="${unit_folders}${c:-$f}"$'\n'
  done <<< "$folders"
fi

# deck_unit <dir> — 0 when a live deck agent's folder is <dir> or below it.
deck_unit() {
  local c
  c=$(canon "$1" || true); c="${c:-$1}"
  case "$unit_folders" in *$'\n'"$c"$'\n'*|*$'\n'"$c"/*) return 0 ;; esac
  return 1
}

# --- Registered worktrees ---
#
# Merged-branch worktrees keep the original rule (never the current worktree,
# never the default branch). The default-branch exclusion is NOT redundant with
# the local-branch loop below, which has always had its own. Without it this
# loop offers the MAIN CHECKOUT for removal whenever the script is run from a
# linked worktree: the main tree sits on `main`, `main`'s tip is by definition an
# ancestor of `origin/main`, and the only other guard here is "not the worktree I
# am standing in". Measured on this repo while forking the skill (issue #1089) —
# a run from a dispatch worktree printed
# `WORKTREES: /home/vfarcic/code/dot-agent-deck|main`. `git worktree remove`
# refuses a main working tree, so the blast radius was a confusing failure rather
# than a deletion; but the skill removes this list's entries without asking, and
# a list that routinely contains the main checkout fails that removal on every
# run and buries real refusals under it. It also made the skill's own "cleanup.sh already excludes the
# default branch" a false claim.
#
# The default-branch test alone still let the main checkout through when it sat
# on a merged FEATURE branch — the shape this box was in on 2026-10-02, its main
# checkout on `chore/gpt-6.1-sol`. The first porcelain record is always the main
# working tree, so it is now excluded by position as well as by branch.
worktrees_out=()
abandoned_out=()
detached_out=()
caches_out=()
registered=$'\n'   # canonical paths of every registered worktree
main_worktree=""
wt_path=""
wt_head=""
# `-z`: NUL-terminated, so a path holding a line break stays one record.
while IFS= read -r -d '' line; do
  case "$line" in
    "worktree "*)
      wt_path="${line#worktree }"
      [ -z "$main_worktree" ] && main_worktree="$wt_path"
      c=$(canon "$wt_path" || true)
      [ -n "$c" ] && registered="${registered}${c}"$'\n'
      ;;
    "HEAD "*) wt_head="${line#HEAD }" ;;
    "branch refs/heads/"*)
      br="${line#branch refs/heads/}"
      if [ "$wt_path" = "$current_worktree" ] || [ "$wt_path" = "$main_worktree" ] \
         || [ "$br" = "$default_branch" ]; then
        :
      elif odd_path "$wt_path"; then
        open_names="${open_names}${br}"$'\n'
        hold_odd "$wt_path" worktree
      elif deck_unit "$wt_path"; then
        # Its branch is the unit's too: protected like an open PR's.
        open_names="${open_names}${br}"$'\n'
        held_out+=("${wt_path}|worktree|held by a live deck unit")
      elif is_merged "$br" "refs/heads/${br}"; then
        if vet "$wt_path" "worktree"; then worktrees_out+=("${wt_path}|${br}"); fi
      elif [ "$gh_check" = "ok" ] && [ "$deck_check" = "ok" ] && [ -d "$wt_path" ]; then
        # Not merged. Listed only when no open PR uses the branch; removing
        # the worktree keeps the branch, so what it loses is uncommitted work.
        case "$open_names" in
          *$'\n'"$br"$'\n'*) ;;
          *)
            if vet "$wt_path" "abandoned-worktree"; then
              abandoned_out+=("${wt_path}|${br}|size=$(dir_size "$wt_path")|modified=$(dir_modified "$wt_path")|${proc_label}|$(git_label "$wt_path")")
            fi ;;
        esac
      fi
      ;;
    "detached")
      if [ "$wt_path" != "$current_worktree" ] && [ "$wt_path" != "$main_worktree" ] \
         && [ -d "$wt_path" ]; then
        if odd_path "$wt_path"; then hold_odd "$wt_path" detached-worktree; continue; fi
        if deck_unit "$wt_path"; then
          held_out+=("${wt_path}|detached-worktree|held by a live deck unit")
          continue
        fi
        # `/verify-pr --baseline`'s merge-base checkout belongs to its PR's
        # review, which is still going while the PR is open.
        # setup.sh names it after the checkout it ran from, which need not be
        # the main one, so any `*-pr-<n>-base` is matched.
        case "${wt_path##*/}" in
          *-pr-*-base)
            n="${wt_path##*/}"; n="${n##*-pr-}"; n="${n%-base}"
            case "$open_nums" in
              *$'\n'"$n"$'\n'*)
                held_out+=("${wt_path}|detached-worktree|held: baseline of open PR #${n}")
                continue ;;
            esac ;;
        esac
        case "${wt_path##*/}" in
          *-land)
            # `/land-prs` keeps this detached worktree for resolving conflicts.
            if vet "$wt_path" "tool-cache land-worktree"; then
              caches_out+=("${wt_path}|land-worktree|size=$(dir_size "$wt_path")|modified=$(dir_modified "$wt_path")|${proc_label}|$(git_label "$wt_path")")
            fi
            ;;
          *)
            if vet "$wt_path" "detached-worktree"; then
              detached_out+=("${wt_path}|HEAD ${wt_head:0:12}|size=$(dir_size "$wt_path")|modified=$(dir_modified "$wt_path")|${proc_label}|$(git_label "$wt_path")")
            fi
            ;;
        esac
      fi
      ;;
    "") wt_path=""; wt_head="" ;;
  esac
done < <(git worktree list --porcelain -z 2>/dev/null || true)

# --- Local branches that are merged (never current / default) ---
# A branch checked out in another worktree is still listed here; it is only
# deletable once its worktree is removed, hence the worktree-first ordering in
# the skill's cleanup step.
#
# Every branch offered here or below has a tip that is on the default branch or
# carries nothing beyond a merged PR's commits and merges of the default branch
# — `is_merged`'s only ways to succeed — so none carries the UNPUSHED label the
# directory lists can.
local_out=()
while IFS= read -r b; do
  [ -z "$b" ] && continue
  [ "$b" = "$default_branch" ] && continue
  [ "$b" = "$current_branch" ] && continue
  if is_merged "$b" "refs/heads/${b}"; then local_out+=("${b} ${vetted_tip}"); fi
done < <(git branch --format='%(refname:short)' 2>/dev/null || true)

# --- Remote branches that are merged (never default) ---
remote_out=()
while IFS= read -r b; do
  b="${b#origin/}"
  [ -z "$b" ] && continue
  [ "$b" = "HEAD" ] && continue
  [ "$b" = "$default_branch" ] && continue
  if is_merged "$b" "refs/remotes/origin/${b}"; then remote_out+=("${b} ${vetted_tip}"); fi
done < <(git branch -r --format='%(refname:short)' 2>/dev/null | grep '^origin/' || true)

# --- Sibling directories: tool caches and strays ---
#
# Scanned beside the MAIN checkout, where CLAUDE.md rule 14's `../<repo>-<suffix>` scheme
# puts worktrees and where the tools below put their caches, matching only
# `<repo>-*` and `dad-*` so an unrelated project next door is never listed.
# Registered worktrees are left to the loop above. Symlinks are skipped: a
# removal would act on the link or, worse, on what it points at.
#
# Known caches are recreated on demand, at the cost of a cold build:
# - `<repo>-xver-*` — `cargo xver`'s build clone, target dirs, cargo home,
#   release downloads and run sandboxes (docs/develop/cross-version-harness.md).
#   Plain directories, not worktrees: `-xver-src` is a standalone clone.
# - `<repo>-land` — `/land-prs`'s worktree, handled above because it is a
#   registered (detached) worktree. One that is no longer registered is a stray.
strays_out=()
sibling_root=""
repo_name=""
if [ -n "$main_worktree" ] && sibling_root=$(canon "${main_worktree}/.."); then
  repo_name="${main_worktree##*/}"
  main_canon=$(canon "$main_worktree" || true)
  current_canon=$(canon "$current_worktree" || true)
  for d in "${sibling_root}/${repo_name}"-* "${sibling_root}"/dad-*; do
    [ -d "$d" ] || continue
    [ -L "$d" ] && continue
    d=$(canon "$d") || continue
    [ "$d" = "$main_canon" ] && continue
    [ "$d" = "$current_canon" ] && continue
    case "$registered" in *$'\n'"$d"$'\n'*) continue ;; esac
    if odd_path "$d"; then hold_odd "$d" directory; continue; fi
    if deck_unit "$d"; then
      held_out+=("${d}|directory|held by a live deck unit")
      continue
    fi
    case "${d##*/}" in
      "${repo_name}"-xver-*)
        if vet "$d" "tool-cache xver"; then
          caches_out+=("${d}|xver|size=$(dir_size "$d")|modified=$(dir_modified "$d")|${proc_label}|$(git_label "$d")")
        fi
        ;;
      *)
        if vet "$d" "stray"; then
          strays_out+=("${d}|size=$(dir_size "$d")|modified=$(dir_modified "$d")|${proc_label}|$(git_label "$d")")
        fi
        ;;
    esac
  done
fi

# --- Unrecognised entries in the sibling root, $HOME and ~/Downloads ---
#
# Listed for ONE batch decision and never removed by the skill on its own:
# nothing tells what they are. Recognised, and so left out: hidden entries,
# symlinks, any git checkout (a project), this repository's own siblings
# (handled above), the sibling root itself or anything containing it, and
# $HOME's standard folders. An entry a live deck unit works in or a process
# holds is never offered: it goes to HELD_DIRS like any other directory.
# At most 40 per place, with a count of the rest.
unrecognised_out=()
unrec_more=""
# On macOS, listing `~/Downloads` from a process the user has not granted
# access waits on a privacy prompt with no timeout (#2754), so it is not read
# there, whichever scan would reach it, and `DOWNLOADS_CHECK=unavailable` says
# so rather than implying it was empty. `uname` is looked up on PATH, which is
# how the tests take this path.
downloads_check="ok"
if [ "$(uname -s 2>/dev/null || true)" = "Darwin" ]; then downloads_check="unavailable"; fi
home_canon=""
if [ -n "${HOME:-}" ]; then home_canon=$(canon "$HOME" || true); fi
# Where ~/Downloads resolves to, which differs from ${home_canon}/Downloads
# when it is a symlink. Resolving it changes into it without listing it.
downloads_canon=""
if [ -n "$home_canon" ]; then downloads_canon=$(canon "$HOME/Downloads" || true); fi
scan_unrecognised() { # <dir> <kind>
  local root="$1" kind="$2" e base c rc n=0 over=0
  [ -d "$root" ] || return 0
  rc=$(canon "$root" || true)
  # The filesystem root is never scanned: what sits there is the system's.
  [ "$rc" = "/" ] && return 0
  if [ "$downloads_check" != "ok" ] && [ -n "$home_canon" ]; then
    case "$rc" in "${home_canon}/Downloads"|"${downloads_canon:-${home_canon}/Downloads}") return 0 ;; esac
  fi
  # A sibling root that is $HOME itself gets $HOME's skips too.
  if [ -n "$home_canon" ] && [ "$rc" = "$home_canon" ]; then kind="home"; fi
  for e in "$root"/*; do
    [ -e "$e" ] || continue
    [ -L "$e" ] && continue
    base="${e##*/}"
    if [ "$rc" = "$sibling_root" ]; then
      case "$base" in "$repo_name"|"$repo_name"-*|dad-*) continue ;; esac
    fi
    # $HOME's standard folders, Linux's and macOS's alike, are skipped before
    # anything looks inside them: on macOS `Library` alone can take `du` over
    # an hour, and several of them are behind privacy prompts (#2754).
    if [ "$kind" = "home" ]; then
      case "$base" in
        Desktop|Documents|Downloads|Music|Pictures|Public|Templates|Videos|snap) continue ;;
        Library|Movies|Applications) continue ;;
      esac
    fi
    [ -e "$e/.git" ] && continue
    # Wherever it is scanned, an entry that is or contains the sibling root
    # holds this repository and its worktrees.
    if [ -n "$sibling_root" ] && [ -d "$e" ]; then
      c=$(canon "$e" || true)
      case "$sibling_root" in "$c"|"$c"/*) continue ;; esac
    fi
    # On Darwin, likewise an entry that is or contains where ~/Downloads
    # resolves, which it does elsewhere when ~/Downloads is a link.
    if [ "$downloads_check" != "ok" ] && [ -n "$downloads_canon" ] && [ -d "$e" ]; then
      c=$(canon "$e" || true)
      case "$downloads_canon" in "$c"|"$c"/*) continue ;; esac
    fi
    if odd_path "$e"; then hold_odd "$e" unrecognised; continue; fi
    if [ -d "$e" ]; then
      if deck_unit "$e"; then held_out+=("${e}|unrecognised|held by a live deck unit"); continue; fi
      vet "$e" unrecognised || continue
    fi
    n=$((n + 1))
    if [ "$n" -gt 40 ]; then over=$((over + 1)); continue; fi
    unrecognised_out+=("${e}|size=$(dir_size "$e")|modified=$(dir_modified "$e")")
  done
  if [ "$over" -gt 0 ]; then unrec_more="${unrec_more}${unrec_more:+, }${over} more in ${root}"; fi
}
if [ -n "$sibling_root" ]; then scan_unrecognised "$sibling_root" sibling; fi
# $HOME and ~/Downloads, unless one of them was the sibling root just scanned.
if [ -n "$home_canon" ]; then
  [ "$home_canon" = "$sibling_root" ] || scan_unrecognised "$HOME" home
  if [ "$downloads_check" = "ok" ] && [ "$downloads_canon" != "$sibling_root" ]; then
    scan_unrecognised "$HOME/Downloads" downloads
  fi
fi

# --- Processes whose working directory was deleted ---
#
# A finished unit's `vite preview` outliving the worktree it ran in is the case
# this exists for: nothing else names it, and its cwd no longer resolves.
if [ "$proc_check" = "ok" ]; then
  while IFS=$'\t' read -r pid cwd; do
    [ -z "$pid" ] && continue
    case "$cwd" in *" (deleted)") ;; *) continue ;; esac
    [ -d "${proc_root}/${pid}" ] || continue
    is_daemon "$pid" && continue
    queue_proc "$pid"
  done <<< "$procs"
fi

processes_out=()
while IFS= read -r pid; do
  [ -z "$pid" ] && continue
  [ -d "${proc_root}/${pid}" ] || continue
  cwd=$(readlink "${proc_root}/${pid}/cwd" 2>/dev/null || echo "?")
  processes_out+=("${pid}|start=$(proc_start "$pid")|${cwd}|$(proc_cmd "$pid")")
done <<< "$proc_pids"

# --- Output structured summary ---
#
# Each branch is printed as `<name> <sha>`, where the SHA is the tip this script
# actually vetted. That is not decoration: it is what lets the delete step verify
# a squash-merged branch, which `git branch -d` cannot (it tests ancestry, and a
# squash merge never puts the branch's commits on the default branch). The skill
# compares the branch's current tip against this value before deleting it.
#
# Directory and process lines are `|`-separated, with free text (git labels,
# command lines) in the LAST field so a `|` inside it cannot shift the others.
echo "DEFAULT_BRANCH=${default_branch}"
echo "PROC_CHECK=${proc_check}"
echo "GH_CHECK=${gh_check}"
echo "DECK_CHECK=${deck_check}"
echo "DOWNLOADS_CHECK=${downloads_check}"
[ -n "$sibling_root" ] && echo "SIBLING_ROOT=${sibling_root}"

total=$(( ${#worktrees_out[@]} + ${#local_out[@]} + ${#remote_out[@]} + ${#detached_out[@]} \
        + ${#caches_out[@]} + ${#strays_out[@]} + ${#held_out[@]} + ${#processes_out[@]} \
        + ${#abandoned_out[@]} + ${#unrecognised_out[@]} ))
if [ "$total" -eq 0 ]; then
  echo "NOTHING_TO_CLEAN=true"
  exit 0
fi
echo "NOTHING_TO_CLEAN=false"

print_list() { # <header> <items...>
  local h="$1" x; shift
  echo "${h}:"
  # `if`, not `[ -n ] &&`: a function whose last command is a false `&&` test
  # returns 1, and `set -e` then kills the script on an empty final list.
  for x in "$@"; do
    if [ -n "$x" ]; then echo "  ${x}"; fi
  done
}

print_list WORKTREES "${worktrees_out[@]:-}"
print_list ABANDONED_WORKTREES "${abandoned_out[@]:-}"
print_list LOCAL_BRANCHES "${local_out[@]:-}"
print_list REMOTE_BRANCHES "${remote_out[@]:-}"
print_list DETACHED_WORKTREES "${detached_out[@]:-}"
print_list TOOL_CACHES "${caches_out[@]:-}"
print_list STRAY_DIRS "${strays_out[@]:-}"
print_list HELD_DIRS "${held_out[@]:-}"
print_list PROCESSES "${processes_out[@]:-}"
print_list UNRECOGNISED "${unrecognised_out[@]:-}"
if [ -n "$unrec_more" ]; then echo "UNRECOGNISED_MORE=${unrec_more}"; fi

exit 0
