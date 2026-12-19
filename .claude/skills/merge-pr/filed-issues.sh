#!/usr/bin/env bash
#
# Print the issues filed while a pull request was being worked on, so whoever
# is about to merge it, or to offer it for a merge, can check that each one is
# a valid exception to pr-create's "Fix what you found in this PR". Read-only.
#
# Usage: filed-issues.sh <pr-number>
#
# Run it from inside the repository checkout: `gh` resolves {owner}/{repo} from
# the git remote. It prints one KEY=value record per line:
#
#   SINCE=<UTC time>     when the branch began: the oldest commit of the base
#                        branch that the PR's commits build on, or the PR's
#                        oldest commit when that is earlier
#   WORK=#<n> ...        the PR and the issues it works on: the ones it closes,
#                        the ones its title names, the ones its body says
#                        "Refs" for, and the number in a dispatch or PRD branch
#   FILED=#<n> <open|closed> <in-body|not-in-body> by <login>: <title>
#   FILED_COUNT=<count>
#
# An issue is FILED when it was created at or after SINCE, the PR does not
# close it, and either the PR names it (title, body, commit messages, comments,
# reviews, review threads) or it names one of WORK (body or comments, from
# GitHub's own cross-reference events). in-body says whether the PR's body names
# it, which is where pr-create wants the reason.
#
# It finds links, not causes: an unrelated issue that happens to mention the
# same work is listed too. It cannot see an issue that names neither the PR nor
# its issue and is not named by the PR, an issue in another repository, an issue
# filed before SINCE (a rebase moves SINCE forward), or a problem nobody filed.
#
# Exit status is 0 whenever FILED_COUNT= was printed, and 2 with ERROR= on bad
# usage or a GitHub read that failed.
#
# It must run under Bash 3.2, which macOS ships. Tests:
# xtask/linkage-check/src/filed_issues.rs.

set -uo pipefail

die() { echo "ERROR=$*"; exit 2; }

[ $# -eq 1 ] || die "usage: filed-issues.sh <pr-number>"
pr="$1"
printf '%s\n' "$pr" | grep -qE '^[0-9]+$' || die "not a pull request number: $pr"
command -v jq >/dev/null || die "jq not found"
command -v gh >/dev/null || die "gh not found"

tmp=$(mktemp -d) || die "mktemp failed"
trap 'rm -rf "$tmp"' EXIT

# list <endpoint> <name>: every page of a list endpoint, as one array.
list() {
  gh api "repos/{owner}/{repo}/$1" --paginate >"$tmp/$2.raw" 2>/dev/null &&
    jq -s 'add // []' "$tmp/$2.raw" >"$tmp/$2.json" 2>/dev/null ||
    die "cannot read $1"
}

gh pr view "$pr" --json url,title,body,headRefName,baseRefOid,headRefOid,closingIssuesReferences >"$tmp/pr.json" 2>/dev/null ||
  die "cannot read pull request #$pr"
slug=$(jq -re '.url | capture("github\\.com/(?<slug>[^/]+/[^/]+)/pull/").slug' "$tmp/pr.json" 2>/dev/null) ||
  die "cannot tell the repository from pull request #$pr's url"
range=$(jq -re '"\(.baseRefOid)...\(.headRefOid)"' "$tmp/pr.json" 2>/dev/null) ||
  die "cannot read pull request #$pr's commits"
# Not pulls/<n>/commits, which stops at 250 however it is paginated.
gh api "repos/{owner}/{repo}/compare/$range?per_page=100" --paginate >"$tmp/commits.raw" 2>/dev/null &&
  jq -se 'if (map(.commits | length) | add) == .[0].total_commits then map(.commits[]) else error("truncated") end' \
    "$tmp/commits.raw" >"$tmp/commits.json" 2>/dev/null ||
  die "cannot read pull request #$pr's commits"
list "issues/$pr/comments" comments
list "pulls/$pr/comments" threads
list "pulls/$pr/reviews" reviews

since=$(jq -re '
  [.[].sha] as $own
  | [ .[] | .commit.author.date, .commit.committer.date ] as $dates
  | [ .[].parents[].sha | select(. as $p | $own | index($p) | not) ] | unique
  | { bases: ., oldest: ($dates | min) }
  | "\(.oldest) \(.bases | join(" "))"' "$tmp/commits.json" 2>/dev/null) ||
  die "cannot read pull request #$pr's commits"
bases=${since#* }
since=${since%% *}
[ "$since" != null ] || die "pull request #$pr has no commits"
for sha in $bases; do
  at=$(gh api "repos/{owner}/{repo}/commits/$sha" --jq .commit.committer.date 2>/dev/null) && [ -n "$at" ] ||
    die "cannot read commit $sha"
  # Both are UTC in one fixed format, so the string order is the time order.
  if [[ "$at" < "$since" ]]; then since=$at; fi
done

jq -r --argjson pr "$pr" '
  def numbers: [ scan("#([0-9]+)\\b") | .[0] | tonumber ];
  [ $pr ]
  + [ .closingIssuesReferences[].number ]
  + (.title | numbers)
  + [ (.body // "") | scan("\\brefs:?\\s+#([0-9]+)\\b"; "i") | .[0] | tonumber ]
  + [ .headRefName | scan("^(?:agent/dispatch-(?:issue|prd)|feature/prd)-([0-9]+)(?:-|$)") | .[0] | tonumber ]
  | unique | .[]' "$tmp/pr.json" >"$tmp/work" 2>/dev/null ||
  die "cannot tell which issues pull request #$pr works on"

: >"$tmp/linking"
while IFS= read -r n; do
  list "issues/$n/timeline" timeline
  # An issue of another repository can carry the number of one here.
  jq -r --arg slug "$slug" '.[] | select(.event == "cross-referenced") | .source.issue
    | select(.repository.full_name // "" | ascii_downcase == ($slug | ascii_downcase)) | .number' \
    "$tmp/timeline.json" >>"$tmp/linking" 2>/dev/null || die "cannot read issue #$n's references"
done <"$tmp/work"

# `since` filters on the last update, which is never before the creation.
list "issues?state=all&per_page=100&since=$since" issues

echo "SINCE=$since"
echo "WORK=$(sed 's/^/#/' "$tmp/work" | paste -s -d ' ' -)"
jq -r --arg since "$since" --arg slug "$slug" \
  --slurpfile pr "$tmp/pr.json" --slurpfile commits "$tmp/commits.json" \
  --slurpfile comments "$tmp/comments.json" --slurpfile threads "$tmp/threads.json" \
  --slurpfile reviews "$tmp/reviews.json" --slurpfile linking "$tmp/linking" '
  # Issue numbers of this repository in a text: #n, owner/repo#n or an issue url.
  def named:
      (. // "") | gsub("https?://github\\.com/\($slug)/issues/"; " #"; "i") | gsub("\($slug)#"; " #"; "i")
      | [ scan("(?<![\\w/&-])#([0-9]+)\\b") | .[0] | tonumber ];
  ($pr[0].body | named) as $body
  | ( $body + ($pr[0].title | named) + [ $commits[0][].commit.message | named[] ]
      + [ ($comments[0] + $threads[0] + $reviews[0])[].body | named[] ] + $linking ) as $linked
  | [ $pr[0].closingIssuesReferences[].number ] as $closes
  | [ .[]
      | select(.pull_request == null and .created_at >= $since)
      | select(.number as $n | ($linked | index($n)) and ($closes | index($n) | not)) ]
  | unique_by(.number)
  | ( .[] | "FILED=#\(.number) \(.state) \(if .number as $n | $body | index($n) then "in-body" else "not-in-body" end) by \(.user.login // "ghost"): \(.title | gsub("[[:cntrl:]]"; " "))" ),
    "FILED_COUNT=\(length)"' "$tmp/issues.json" || die "cannot decide which issues were filed"
