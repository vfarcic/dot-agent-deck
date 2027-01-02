#!/usr/bin/env bash
# Has `main` been red for an hour with nobody fixing it? (issue #2897)
#
# The maintainer's decision of 2026-12-18: a red `main` reaches Telegram in two
# ways only. The agent that owns the red (the one that merged the commit, per
# the `merge-pr` skill) sends one message when it gives up on it, and this
# backstop sends one message when `main` has been red for an hour, its latest
# finished run is still red, and no agent has said it owns the red. That covers
# Renovate's merges, a person's merge, and an owning agent that died. One
# message per red stretch: nothing more until `main` goes green and then red
# again. The immediate "main is RED" alert this replaces fired when a run
# failed, so it also covered reds that cleared on their own within 2, 20 and
# 44 minutes (2026-12-13 to 12-17).
#
# A red stretch is the run of newest finished `ci.yml` push runs on `main`
# whose conclusion is red, back to the newest green one, ordered by when the
# push happened. "Red since" is the earliest moment one of them last finished
# red (a run's `updated_at`), which is how the issue measured the reds it
# cites: 900a4746 on 2026-12-14 failed three attempts from 17:40 and counts as
# red for 44 minutes, from its last attempt at 18:12 to the next green run.
#
# THE MOBILE APP. `ci.yml` starts the mobile jobs only for a push that changes
# the app (PRD #3113), so the merge after one that broke it can be green with
# the app still broken. When the latest finished run is green, this therefore
# looks for the newest run whose mobile jobs failed. Until a later push passes
# them, the app's failed runs are a stretch of their own, and only their commits
# hold its marks: another red in the meantime has its own message.
#
# It starts no job. It costs API calls, and GITHUB_TOKEN has 1,000 an hour for
# all workflows of the repository. So it looks at the newest MOBILE_WINDOW runs,
# reads the jobs of a run once and stops when it has its answer. With no mobile
# red, a check reads the jobs of the red runs among them and nothing else. The
# worst case, every older run a mobile red, is 101 reads, and the check that
# sends the message adds 49 writes to mark the commits: 150 calls. That is 600 an
# hour even if no mark could be written and each check sent the message again.
#
# WHERE MARKS ARE READ for `main` itself. On every commit pushed after the
# newest green finished run, whatever its run's state, not only on the
# stretch's finished runs: a run being rerun drops out of the stretch, and its
# commit's marks must not drop out with it (Greptile on #2899).
#
# HOW AN AGENT OWNS A RED. A commit status with context OWNER_CONTEXT on one of
# those commits, set by the owning agent with `gh api` (the `merge-pr` skill
# has the command):
#
#   pending  the agent is fixing it. It counts for OWNER_LEASE_SECS after the
#            agent last set it, so an owner that died stops counting by
#            itself; the agent sets it again at each step of the fix.
#   failure  the agent gave up and has told the maintainer, with the reason.
#            That message is this stretch's one message, so this sends nothing.
#   success  the agent fixed it. Ignored here: a fixed red is a green run.
#
# HOW THE ONE MESSAGE IS REMEMBERED. It sends first, and only once Telegram
# has confirmed delivery (the `message_id=` line `scripts/notify.sh` writes to
# its log, since that script exits 0 whatever happens) does it set a commit
# status with context SENT_CONTEXT on each of those commits; any of them
# carrying one means the message went out. A send that was skipped or
# rejected marks nothing and exits 1, so the next tick tries again and the
# job reads red meanwhile (Qodo on #2899). A delivered message it could mark
# on no commit exits 1 and will repeat on the next tick, which beats losing
# it; marked on some commits only, it exits 1 too, and those commits already
# answer SENT (Greptile on #2899).
#
# THE OWNER'S CHECK. Marks are read before the age, so an owning agent about
# to give up runs this without --send: SENT or GAVE_UP means this stretch
# already has its message and the agent sends none (the `merge-pr` skill).
#
# Usage:  scripts/main-red-backstop.sh          decide, print, send nothing
#         scripts/main-red-backstop.sh --send   and send when the answer is ALERT
#
#         Prints one line starting with the answer:
#           NONE       no finished run to read
#           GREEN      the latest finished run passed, and the mobile app's jobs
#                      have not failed since they last passed
#           SENT       this stretch's message already went out
#           GAVE_UP    an owning agent gave up and sent its own message
#           OWNED      an agent's pending mark is younger than its lease
#           YOUNG      red for less than RED_FOR_SECS
#           ALERT      the message is due (with --send: sent, then the line
#                      after it says so)
#         Exit 0 for every answer, 1 when --send could not set every marker,
#         2 when the runs, their jobs or a commit's statuses could not be
#         read (nothing is sent: the answer could be SENT).
#
# Env:    GH_TOKEN (actions: read; statuses: write for --send)
#         GITHUB_REPOSITORY  default vfarcic/dot-agent-deck
#         NOW                epoch seconds to judge at, default the clock
#         RED_FOR_SECS       default 3600
#         OWNER_LEASE_SECS   default 7200
#         NOTIFY             the sender, default scripts/notify.sh beside this

set -euo pipefail

OWNER_CONTEXT='main-red/owner'
SENT_CONTEXT='main-red/backstop'

send=false
if [ "${1:-}" = --send ]; then send=true; shift; fi

repo="${GITHUB_REPOSITORY:-vfarcic/dot-agent-deck}"
now="${NOW:-$(date +%s)}"
red_for="${RED_FOR_SECS:-3600}"
lease="${OWNER_LEASE_SECS:-7200}"
notify="${NOTIFY:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/notify.sh}"
for n in "$now" "$red_for" "$lease"; do
  [[ "$n" =~ ^[0-9]+$ ]] || { echo "NONE NOW, RED_FOR_SECS and OWNER_LEASE_SECS must be numbers"; exit 2; }
done

# A run is green when it passed or had nothing to do; any other finished
# conclusion (failure, cancelled, timed_out, startup_failure, ...) leaves
# `main` untested or broken, which is red.
GREEN='["success","skipped","neutral"]'

# How many of the newest runs the mobile check looks at. Each costs at most two
# API calls, one for its jobs and one for its commit's marks.
MOBILE_WINDOW=50

# Reads, eight at a time, how the mobile jobs of the runs on stdin ended, and
# prints "<id> red", "<id> green" or "<id> none" (none started). A line of stdin
# is a run's id and the path of its jobs. The names are the ones GitHub gives
# the jobs of the workflow `ci.yml`'s `mobile` job calls.
mobile_results() {
  # shellcheck disable=SC2016  # expanded by the inner bash
  repo="$repo" GREEN="$GREEN" xargs -P 8 -L 1 bash -c '
    gh api "repos/$repo/actions/$2?per_page=100" --jq "
      [.jobs[] | select(.name | startswith(\"mobile / \")) | .conclusion | select(. != \"skipped\")]
      | \"$1 \" + if length == 0 then \"none\" elif all(. as \$c | $GREEN | index(\$c)) then \"green\" else \"red\" end"
  ' _
}

# Sets `stretch`, the finished runs with an unfixed mobile red, newest first, and
# `shas`, the commits whose marks count for them. A run being rerun is read as
# its attempt before ended: it is not in the stretch, but its commit's marks
# count, and a pass of its mobile jobs still ends an older red. Fails when a
# run's jobs cannot be read.
mobile_stretch() {
  local ids=() paths=() red=() done_=() results="" i id path state r at="" todo open="" marked=""
  stretch='[]'; shas=""
  while read -r id path state r; do
    ids+=("$id"); paths+=("$path"); done_+=("$state"); red+=("$r")
  done < <(jq -r --argjson g "$GREEN" --argjson n "$MOBILE_WINDOW" '
    sort_by(.created_at) | reverse | .[:$n][]
    | if .status == "completed" then "\(.id) runs/\(.id)/jobs finished \(if .conclusion as $c | $g | index($c) then "no" else "red" end)"
      elif .run_attempt > 1 then "\(.id) runs/\(.id)/attempts/\(.run_attempt - 1)/jobs rerun red"
      else empty end' <<<"$runs")

  result_of() { awk -v id="$1" '$1 == id { print $2 }' <<<"$results"; }
  # read_until <answers> <index>...: reads the runs not read yet, in this order
  # and eight at a time, until one of them has one of the answers.
  read_until() {
    local want=$1 batch got j
    shift
    todo=()
    for j in "$@"; do [ -n "$(result_of "${ids[j]}")" ] || todo+=("$j"); done
    while [ "${#todo[@]}" -gt 0 ]; do
      batch="$(for j in "${todo[@]:0:8}"; do echo "${ids[j]} ${paths[j]}"; done)"
      got="$(mobile_results <<<"$batch")" || return 1
      results="$results$got"$'\n'
      if grep -qE " ($want)\$" <<<"$got"; then return 0; fi
      if [ "${#todo[@]}" -le 8 ]; then return 0; fi
      todo=("${todo[@]:8}")
    done
  }

  # The newest mobile red is in a red run, so the green ones can wait.
  local maybe=() newer=() older=()
  for i in "${!ids[@]}"; do if [ "${red[i]}" = red ]; then maybe+=("$i"); fi; done
  [ "${#maybe[@]}" -gt 0 ] || return 0
  read_until 'red|green' "${maybe[@]}" || return 1
  for i in "${maybe[@]}"; do
    case "$(result_of "${ids[i]}")" in
      red) at=$i; break ;;
      green) return 0 ;;
    esac
  done
  [ -n "$at" ] || return 0

  # Has a later run passed them? From the red on, so that after a fix the
  # search ends at the fix.
  for ((i = at - 1; i >= 0; i--)); do newer+=("$i"); done
  if [ "${#newer[@]}" -gt 0 ]; then
    read_until green "${newer[@]}" || return 1
    for i in "${newer[@]}"; do if [ "$(result_of "${ids[i]}")" = green ]; then return 0; fi; done
  fi

  # Where did it start? Back to the pass before it.
  for ((i = at; i < ${#ids[@]}; i++)); do
    if [ "$(result_of "${ids[i]}")" = green ]; then break; fi
    older+=("$i")
  done
  read_until green "${older[@]}" || return 1
  for i in "${older[@]}"; do
    case "$(result_of "${ids[i]}")" in
      green) break ;;
      red)
        marked="$marked ${ids[i]}"
        if [ "${done_[i]}" = finished ]; then open="$open ${ids[i]}"; fi
        ;;
    esac
  done
  stretch="$(jq -c --arg ids "$open" '($ids | split(" ")) as $i | map(select(.id | tostring | IN($i[])))' <<<"$finished")"
  shas="$(jq -r --arg ids "$marked" '($ids | split(" ")) as $i | sort_by(.created_at) | reverse
    | .[] | select(.id | tostring | IN($i[])) | .head_sha' <<<"$runs" | awk '!seen[$0]++')"
}

# The newest 100 push runs on main. A red stretch longer than that is not
# expected; if one happens, its oldest commits fall out of view, and the
# markers on the rest still hold.
runs="$(gh api "repos/$repo/actions/workflows/ci.yml/runs?branch=main&event=push&per_page=100" --jq '.workflow_runs[]' | jq -s .)" \
  || { echo "NONE could not read the CI runs of main"; exit 2; }

finished="$(jq -c '[.[] | select(.status == "completed")] | sort_by(.created_at) | reverse' <<<"$runs")"
if [ "$(jq length <<<"$finished")" -eq 0 ]; then echo "NONE no finished run"; exit 0; fi

what=main
latest="$(jq -c '.[0]' <<<"$finished")"
if jq -e --argjson g "$GREEN" '.conclusion as $c | $g | index($c)' <<<"$latest" >/dev/null; then
  mobile_stretch || { echo "NONE could not read the jobs of main's runs"; exit 2; }
  if [ "$(jq length <<<"$stretch")" -eq 0 ]; then
    echo "GREEN $(jq -r '.html_url' <<<"$latest")"
    exit 0
  fi
  what="the mobile app on main"
  latest="$(jq -c '.[0]' <<<"$stretch")"
else
  stretch="$(jq -c --argjson g "$GREEN" '
    reduce .[] as $r ({done: false, out: []};
      if .done then .
      elif ($r.conclusion as $c | $g | index($c)) then .done = true
      else .out += [$r] end) | .out' <<<"$finished")"

  # The commits whose marks count: every push after the newest green finished
  # run, newest first, in any state.
  green_at="$(jq -r --argjson g "$GREEN" '[.[] | select(.conclusion as $c | $g | index($c))][0].created_at // ""' <<<"$finished")"
  shas="$(jq -r --arg g "$green_at" '[.[] | select(.created_at > $g)] | sort_by(.created_at) | reverse | .[].head_sha' <<<"$runs" | awk '!seen[$0]++')"
fi
owned=""; gave_up=""
for sha in $shas; do
  statuses="$(gh api "repos/$repo/commits/$sha/status?per_page=100" --jq '.statuses[] | [.context, .state, .updated_at, .description] | @tsv')" \
    || { echo "NONE could not read the statuses of $sha"; exit 2; }
  while IFS=$'\t' read -r context state updated description; do
    case "$context" in
      "$SENT_CONTEXT")
        echo "SENT ${sha:0:8}: $description"
        exit 0
        ;;
      "$OWNER_CONTEXT")
        case "$state" in
          failure) gave_up="${sha:0:8}: $description" ;;
          pending)
            age=$(( now - $(jq -r --arg t "$updated" '$t | fromdateiso8601' <<<null) ))
            if [ "$age" -lt "$lease" ]; then owned="${sha:0:8}: $description"; fi
            ;;
        esac
        ;;
    esac
  done <<<"$statuses"
done
if [ -n "$gave_up" ]; then echo "GAVE_UP $gave_up"; exit 0; fi
if [ -n "$owned" ]; then echo "OWNED $owned"; exit 0; fi

# Red since the earliest moment a run of the stretch last finished red. A run
# being rerun is not finished, so it drops out of the stretch until the rerun
# ends, and its clock restarts then: a rerun is somebody acting on the red.
since="$(jq '[.[].updated_at | fromdateiso8601] | min' <<<"$stretch")"

minutes=$(( (now - since) / 60 ))
url="$(jq -r '.html_url' <<<"$latest")"
if [ $(( now - since )) -lt "$red_for" ]; then
  echo "YOUNG red for ${minutes} min $url"
  exit 0
fi

sha="$(jq -r '.head_sha' <<<"$latest")"
title="$(jq -r '.display_title // ""' <<<"$latest" | head -n 1)"
failed="$(gh api "repos/$repo/actions/runs/$(jq -r '.id' <<<"$latest")/jobs?per_page=100" \
  --jq "[.jobs[] | select(.conclusion != null) | select(.conclusion as \$c | $GREEN | index(\$c) | not) | .name] | join(\", \")" 2>/dev/null)" \
  || failed=""
message="$(printf 'dot-agent-deck CI — %s red for %s min, no agent owns it\ncommit: %s %s\nfailed: %s\n%s\n' \
  "$what" "$minutes" "${sha:0:8}" "${title:-(subject unavailable)}" "${failed:-(job names unavailable)}" "$url")"

echo "ALERT red for ${minutes} min, unowned $url"
$send || exit 0

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
NOTIFY_LOG="$log" "$notify" "$message" >/dev/null 2>&1 || true
if ! grep -q 'message_id=' "$log"; then
  echo "NOT_SENT $(grep -o 'send=[a-z]*: [^|]*' "$log" | tail -n 1 || true)"
  exit 1
fi

marked=0; unmarked=""
for s in $shas; do
  if gh api -X POST "repos/$repo/statuses/$s" -f state=success -f context="$SENT_CONTEXT" \
    -f description="Backstop message sent: $what red ${minutes} min, unowned" >/dev/null; then
    marked=$((marked + 1))
  else
    unmarked="$unmarked ${s:0:8}"
  fi
done
echo "sent"
if [ "$marked" -eq 0 ]; then
  echo "UNMARKED could not mark any commit, so the message will repeat on the next tick"
  exit 1
fi
if [ -n "$unmarked" ]; then
  echo "PARTIAL could not mark$unmarked"
  exit 1
fi
