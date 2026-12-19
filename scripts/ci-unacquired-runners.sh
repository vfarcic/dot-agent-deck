#!/usr/bin/env bash
# Did one attempt of a CI or Release run fail only because GitHub never gave a
# job a runner?
#
# On 2026-11-16 GitHub's hosted macOS arm64 pool ran short. In four `ci.yml`
# runs (three `main` pushes and a dispatch), `build-macos-tests` and
# `build-macos-clippy` jobs (one `build-macos` job since issue #2848) sat queued for exactly 15 minutes and were then
# cancelled with the annotation "The job was not acquired by Runner of type
# hosted even after multiple attempts". Their aggregate `build-macos` went red,
# `main` read red and paged the maintainer, and the agent reviewer
# skipped a pull request whose dispatched run carried the red check. Not one
# line of the change had been tested. A plain `gh run rerun --failed` turned each
# of those runs green once runners were free.
#
# This script tells that case apart from every other red, so that
# `.github/workflows/rerun-unacquired.yml` can rerun it. It answers
# UNACQUIRED_ONLY only when ALL of these hold for the attempt's completed jobs:
#
#   * at least one job is cancelled, never had a runner, and carries GitHub's
#     "not acquired" annotation;
#   * every other job that did not pass or skip is one of the aggregates below,
#     which fail whenever a job they need fails and run no code of their own.
#
# For a Release run (issue #2878) the second rule is different, because
# release.yml has no aggregate jobs but does have jobs that fail when a job
# they need never ran: `desktop-sign` has no app to sign when the bundle
# matrix's macOS leg got no runner, and the `publish` gate refuses a draft that
# lacks an asset. So a failed job also counts when a job it needs, directly or
# through others (RELEASE_NEEDS below), never got a runner: `gh run rerun
# --failed` reruns it anyway, as a dependent of that job. v0.52.4's run
# 50098338984 had that shape twice: `desktop-sign` failed in attempts 1 and 2
# beside an unacquired macOS bundle leg.
#
# Any other failed or cancelled job (a test that failed, a job cancelled after
# a runner took it, a timeout) makes it answer OTHER, so a red is never rerun
# away unless a job it depends on also got no runner, and then the rerun runs
# it again rather than hiding it. If GitHub rewords the annotation, the answer becomes OTHER for
# these runs too: the failure mode is the old behaviour (a red run, a rerun by
# hand), never a hidden red.
#
# Jobs still in progress are ignored.
#
# Usage:  scripts/ci-unacquired-runners.sh <run-id> <attempt> [<workflow>]
#         <workflow> is the run's workflow name, `CI` (the default) or
#         `Release`.
#         Prints one line, `UNACQUIRED_ONLY <jobs>` or `OTHER <jobs>`; for a
#         Release run the first may end `(downstream: <jobs>)`, naming the
#         failed jobs that count by the needs rule.
#         Exit 0 UNACQUIRED_ONLY, 1 OTHER, 2 the jobs or an annotation could
#         not be read (treat as OTHER: no rerun).
#
# Env:    GH_TOKEN (actions: read and checks: read), GITHUB_REPOSITORY
#         (default vfarcic/dot-agent-deck)

set -euo pipefail

# The aggregate jobs in ci.yml: each one only reads `needs` and fails when one
# of them did not pass. Keep in step with ci.yml. `build-windows` and
# `build-macos` are not: each builds and tests, so its red is a real one.
AGGREGATES='["build","e2e-deterministic"]'

# Each job of release.yml and the jobs it lists in `needs:`. Keep in step with
# release.yml: `release_needs_match_the_workflow` in xtask/linkage-check fails
# when they differ. A job missing here never counts by the needs rule, which is
# the safe direction: its red stays OTHER.
RELEASE_NEEDS='{"prepare":[],"build":["prepare"],"finalize":["prepare","build"],"desktop-bundle":["prepare"],"desktop-sign":["desktop-bundle"],"desktop-publish":["prepare","finalize","desktop-bundle","desktop-sign"],"attest":["prepare","finalize","desktop-publish"],"publish":["prepare","finalize","desktop-publish","attest"]}'

# GitHub's annotation on a job it gave up queueing.
NOT_ACQUIRED='was not acquired by Runner'

run="${1:?usage: ci-unacquired-runners.sh <run-id> <attempt> [<workflow>]}"
attempt="${2:?usage: ci-unacquired-runners.sh <run-id> <attempt> [<workflow>]}"
workflow="${3:-CI}"
[[ "$run" =~ ^[0-9]+$ && "$attempt" =~ ^[0-9]+$ ]] || { echo "OTHER run id and attempt must be numbers"; exit 2; }
case "$workflow" in
  CI) ;;
  Release) AGGREGATES='[]' ;;
  *) echo "OTHER no rule for workflow '$workflow'"; exit 2 ;;
esac
repo="${GITHUB_REPOSITORY:-vfarcic/dot-agent-deck}"

jobs="$(gh api --paginate "repos/$repo/actions/runs/$run/attempts/$attempt/jobs?per_page=100" --jq '.jobs[]' | jq -s .)" \
  || { echo "OTHER could not read the jobs of run $run attempt $attempt"; exit 2; }

# The completed jobs that neither passed nor skipped, minus the aggregates.
bad="$(jq -c --argjson agg "$AGGREGATES" '
  [ .[] | select(.status == "completed")
        | select(.conclusion != "success" and .conclusion != "skipped" and .conclusion != "neutral")
        | select(.name as $n | $agg | index($n) | not) ]' <<<"$jobs")"

if [ "$(jq length <<<"$bad")" -eq 0 ]; then
  echo "OTHER no failed job other than an aggregate"
  exit 1
fi

unacquired=()
other=()
# Separated by US (0x1f), not a tab: bash folds runs of a whitespace IFS, so the
# empty runner name of exactly the job this looks for would vanish.
while IFS=$'\x1f' read -r name conclusion runner check_url; do
  if [ "$conclusion" = cancelled ] && [ -z "$runner" ]; then
    notes="$(gh api --paginate "${check_url}/annotations" --jq '.[].message')" \
      || { echo "OTHER could not read the annotations of $name"; exit 2; }
    if grep -qF "$NOT_ACQUIRED" <<<"$notes"; then
      unacquired+=("$name")
      continue
    fi
  fi
  other+=("$name=$conclusion")
done < <(jq -r '.[] | [.name, .conclusion, (.runner_name // ""), .check_run_url] | join("\u001f")' <<<"$bad")

# Release only: the failed jobs that need, directly or through others, a job
# that got no runner. A job's name in the API is its id, followed for a matrix
# leg by ` (<values>)` and for a called workflow's job by ` / <job>`.
downstream=()
if [ "$workflow" = Release ] && [ "${#unacquired[@]}" -gt 0 ] && [ "${#other[@]}" -gt 0 ]; then
  base() { local n="${1%% (*}"; printf '%s' "${n%% / *}"; }
  unacquired_ids="$(for name in "${unacquired[@]}"; do base "$name"; echo; done | jq -R . | jq -sc .)"
  still=()
  for entry in "${other[@]}"; do
    name="${entry%=*}"
    if jq -e -n --argjson needs "$RELEASE_NEEDS" --argjson gone "$unacquired_ids" --arg job "$(base "$name")" '
         def up($j): ($needs[$j] // []) as $d | $d + ([$d[] | up(.)] | add // []);
         any(up($job)[]; . as $u | $gone | index($u))' >/dev/null; then
      downstream+=("$name")
    else
      still+=("$entry")
    fi
  done
  # `still` may be empty, and before bash 4.4 (macOS's /bin/bash is 3.2, and
  # xtask-linkage-check runs this script there) `"${still[@]}"` of an empty
  # array is an unbound variable under `set -u`.
  other=(${still[@]+"${still[@]}"})
fi

if [ "${#other[@]}" -eq 0 ]; then
  if [ "${#downstream[@]}" -gt 0 ]; then
    ( IFS=,; echo "UNACQUIRED_ONLY ${unacquired[*]} (downstream: ${downstream[*]})" )
  else
    ( IFS=,; echo "UNACQUIRED_ONLY ${unacquired[*]}" )
  fi
  exit 0
fi
( IFS=,; echo "OTHER ${other[*]}" )
exit 1
