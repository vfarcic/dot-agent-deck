#!/usr/bin/env bash
#
# Print the automated reviewers' findings on a pull request that nobody has
# answered yet (issue #2081). Read-only: it posts, edits and resolves nothing.
#
# Usage: unanswered-findings.sh <pr-number>
#
# Run it from inside the repository checkout, after wait-reviews.sh has
# returned for the current head: `gh` resolves {owner}/{repo} from the git
# remote. It prints one KEY=value record per line:
#
#   HEAD=<sha>                                  the head the verdict is about
#   NO_REVIEW=<name>                            no review by that app to read:
#                                               Qodo's comment does not name the
#                                               head, or Greptile posted no summary
#   OLDER_REVIEW=Qodo <sha>                     Qodo's review comment names <sha>,
#                                               not the head, which only its "PR
#                                               Summary by Qodo" comment names
#                                               (issue #3000); the findings listed
#                                               are that review's. It covers the
#                                               head only when wait-reviews.sh
#                                               printed DONE=Qodo for that head;
#                                               otherwise a review is still due
#   UNPARSED=<name>                             reviewers.json lists an app this
#                                               script has no reader for
#   ANSWERED=<name> <n> <how>: <title>          <how> is fixed, thread or comment
#   UNANSWERED=<name> <n> <severity>: <title>
#   UNANSWERED_COUNT=<count>
#   FINDINGS=answered|unanswered
#
# FINDINGS=answered means every finding read was answered. It does NOT mean a
# review was obtained: read NO_REVIEW=, OLDER_REVIEW= and UNPARSED= for that, since an app
# that never reviewed has no findings to leave unanswered.
#
# Which findings: Qodo's are the numbered items of the "Code Review by Qodo"
# issue comment that names the head commit (or, see OLDER_REVIEW=, of the one
# that names an older commit), above its "Previous reviews"
# section — every tier, its informational one included, which exists only in
# that comment. Greptile's are the numbered items in the "Findings" section of
# its summary comment, up to the next heading; it reviews once, when the PR opens, so that list is its
# review of the head too.
#
# A finding is answered when any one of these holds:
#
#   fixed    Qodo marks it "✓ Resolved" and the resolving commit it names
#            changes the file the finding cites. Qodo's mark alone does not
#            count, because it can be wrong (issue #2980): on PR #2919 it named
#            a commit that never touched the cited file. A resolution whose
#            "Resolution reason" says "no match" is not a fix even when the
#            commit changes the file. An item Qodo struck through as
#            "✗ Dismissed" or "⊘ Outdated" names no commit, so it needs one of
#            the two answers below.
#   thread   the review thread that carries the finding was resolved by a
#            person, or has a reply from a person: an author GitHub reports as
#            a User, so a bot or a deleted account does not count. A thread an
#            app resolved, Qodo included, needs the reply. Greptile's summary
#            links its thread; a Qodo thread is the one Qodo opened whose
#            numbered heading is the finding's title.
#   comment  an issue comment on the PR by a person contains the finding's
#            title (or, for Qodo, its finding id from the "View" link). A title
#            that occurs only inside another finding's longer title does not
#            count for the shorter one. This is the way to answer an
#            informational Qodo item, which has no thread.
#
# Titles are compared after HTML entities, tags, backslashes and backticks are
# stripped, case-insensitively, because the same finding is spelled "Exact PTY
# pin" in Qodo's summary and "Exact pty pin" in its inline comment. Quote the
# title in your reply; numbers change between Qodo's reviews, titles do not.
#
# "fixed" says the commit changed the file, not that the change is right: read
# the fix of a finding that matters.
#
# Exit status is 0 whenever FINDINGS= was printed, and 2 with ERROR= on bad
# usage, a malformed reviewers.json, a GitHub read that failed, or a head
# that moved while the script was reading.
#
# REVIEWERS_FILE overrides the registry path; it exists for the tests in
# xtask/linkage-check/src/review_findings.rs.

set -uo pipefail

die() { echo "ERROR=$*"; exit 2; }

[ $# -eq 1 ] || die "usage: unanswered-findings.sh <pr-number>"
pr="$1"
printf '%s\n' "$pr" | grep -qE '^[0-9]+$' || die "not a pull request number: $pr"

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd) || die "cannot find the script's directory"
registry="${REVIEWERS_FILE:-$here/reviewers.json}"

command -v jq >/dev/null || die "jq not found"
command -v gh >/dev/null || die "gh not found"
[ -r "$registry" ] || die "cannot read $registry"
jq -e '.reviewers | type == "array" and length > 0' "$registry" >/dev/null 2>&1 ||
  die "$registry has no reviewers list"

tmp=$(mktemp -d) || die "mktemp failed"
trap 'rm -rf "$tmp"' EXIT

gh pr view "$pr" --json headRefOid,url >"$tmp/pr.json" 2>/dev/null ||
  die "cannot read pull request #$pr"
head=$(jq -re '.headRefOid' "$tmp/pr.json" 2>/dev/null) || die "pull request #$pr has no head"
slug=$(jq -re '.url | capture("github\\.com/(?<o>[^/]+)/(?<r>[^/]+)/pull/") | "\(.o) \(.r)"' "$tmp/pr.json" 2>/dev/null) ||
  die "cannot tell the repository from pull request #$pr's url"
owner=${slug% *}
repo=${slug#* }

gh api "repos/{owner}/{repo}/issues/$pr/comments" --paginate >"$tmp/comments.raw" 2>/dev/null &&
  jq -s 'add // []' "$tmp/comments.raw" >"$tmp/comments.json" 2>/dev/null ||
  die "cannot read pull request #$pr's comments"

# Every review thread with its comments. Paginated over threads; a thread with
# more than 100 comments has its later ones unread, which can only report a
# finding unanswered that was answered there, never the other way round.
# shellcheck disable=SC2016 # GraphQL variables, not shell ones
gh api graphql --paginate \
  -f query='query($o:String!,$r:String!,$n:Int!,$endCursor:String){repository(owner:$o,name:$r){
    pullRequest(number:$n){reviewThreads(first:100,after:$endCursor){
      pageInfo{hasNextPage endCursor}
      nodes{isResolved resolvedBy{login} comments(first:100){nodes{databaseId url body author{__typename login}}}}}}}}' \
  -f o="$owner" -f r="$repo" -F n="$pr" >"$tmp/threads.raw" 2>/dev/null &&
  jq -s '[.[].data.repository.pullRequest.reviewThreads.nodes[]]' "$tmp/threads.raw" >"$tmp/threads.json" 2>/dev/null ||
  die "cannot read pull request #$pr's review threads"

# A push during the reads above leaves them describing a head the PR no longer
# has, so read the head again and refuse a verdict when it moved. Everything
# after this point works on the files already read, except for the resolving
# commits, whose content cannot change.
gh pr view "$pr" --json headRefOid >"$tmp/pr.after.json" 2>/dev/null ||
  die "cannot read pull request #$pr to confirm its head"
now=$(jq -re '.headRefOid' "$tmp/pr.after.json" 2>/dev/null) ||
  die "cannot read pull request #$pr to confirm its head"
[ "$now" = "$head" ] ||
  die "pull request #$pr moved from $head to $now during the reads; run again"

login_of() { jq -r --arg n "$1" '.reviewers[] | select(.name == $n) | .login' "$registry" | head -1; }

# The newest comment by $1 whose body contains $2 (and $3, when given), written
# to $tmp/$4.body; 1 when there is none.
latest_comment() {
  jq -e -r --arg l "$1" --arg c "$2" --arg h "${3:-}" '
    [ .[] | select(.user.login == $l)
          | select((.body // "") | contains($c))
          | select($h == "" or ((.body // "") | contains($h))) ]
    | sort_by(.updated_at // .created_at) | last | .body // empty' \
    "$tmp/comments.json" >"$tmp/$4.body" 2>/dev/null && [ -s "$tmp/$4.body" ]
}

# Findings, one per line: name <TAB> number <TAB> severity <TAB> title <TAB>
# resolved(yes|no) <TAB> qodo finding id <TAB> greptile thread comment id <TAB>
# resolving commit <TAB> cited file. "resolved" is Qodo's mark, less the
# resolutions whose own reason says "no match".
: >"$tmp/findings.tsv"

read_qodo() {
  local login older
  login=$(login_of Qodo)
  if ! latest_comment "$login" "Code Review by Qodo" "$head" qodo; then
    if latest_comment "$login" "PR Summary by Qodo" "$head" qodo-summary &&
      latest_comment "$login" "Code Review by Qodo" "" qodo &&
      older=$(grep -oE '^<!-- https://github\.com/[^/]+/[^/]+/commit/[0-9a-f]{40} -->' "$tmp/qodo.body" |
        tail -1 | grep -oE '[0-9a-f]{40}'); then
      echo "OLDER_REVIEW=Qodo $older"
    else
      echo "NO_REVIEW=Qodo"
      return
    fi
  fi
  awk '
    function flush() {
      gsub(/<[^>]*>/, "", reason)
      if (tolower(reason) ~ /(^|[^a-z0-9])no[ _-]*match([^a-z]|$)/) resolved = "no"
      if (num != "") print "Qodo\t" num "\t" isev "\t" title "\t" resolved "\t" fid "\t\t" commit "\t" cited
      num = commit = cited = reason = ""
      why = ref = 0
    }
    index($0, "<!-- qodo-previous-reviews:start -->") { flush(); exit }
    index($0, "Code Review by Qodo") { on = 1 }
    !on { next }
    {
      if (match($0, /alt="(Action required|Remediation recommended|Informational)"/)) {
        sev = substr($0, RSTART + 5, RLENGTH - 6)
      }
    }
    /^<summary>  *[0-9]+\.  / {
      flush()
      line = $0
      sub(/^<summary>  */, "", line)
      num = line
      sub(/\..*/, "", num)
      sub(/^[0-9]+\.  */, "", line)
      resolved = index(line, "✓ Resolved") ? "yes" : "no"
      sub(/ *<code>.*$/, "", line)
      sub(/<\/summary>.*$/, "", line)
      gsub(/<\/?s>/, "", line)
      title = line
      isev = sev
      fid = ""
      next
    }
    commit == "" && index($0, "<b>Resolving commit:</b>") && match($0, /\/commit\/[0-9a-f]+/) {
      commit = substr($0, RSTART + 8, RLENGTH - 8)
    }
    index($0, "<summary>Resolution reason</summary>") { why = 1; next }
    why && index($0, "</details>") { why = 0 }
    why { sub(/^> */, ""); reason = reason " " $0 }
    index($0, "<!-- qodo-finding-reference") == 1 { ref = 1 }
    ref && cited == "" && match($0, /↗ .*\[[RL][0-9]/) {
      cited = substr($0, RSTART, RLENGTH)
      sub(/^↗ */, "", cited)
      sub(/\[[RL][0-9]$/, "", cited)
    }
    ref && index($0, "-->") { ref = 0 }
    num != "" && fid == "" && match($0, /app\.qodo\.ai\/findings\/[0-9a-f-]+/) {
      fid = substr($0, RSTART + 21, RLENGTH - 21)
    }
    END { flush() }
  ' "$tmp/qodo.body" >>"$tmp/findings.tsv"
}

read_greptile() {
  local login
  login=$(login_of Greptile)
  if ! latest_comment "$login" "<!-- greptile_summary -->" "" greptile; then
    echo "NO_REVIEW=Greptile"
    return
  fi
  awk '
    # The heading may hold a link after its text (issue #3018).
    /^<h[1-6]>Findings *</ { on = 1; next }
    on && /^<h[1-6]>/ { exit }
    on && /^[0-9]+\. / && index($0, "**") {
      num = $0; sub(/\..*/, "", num)
      sev = ""
      if (match($0, /alt="P[0-9]"/)) sev = substr($0, RSTART + 5, RLENGTH - 6)
      title = $0
      sub(/^[^*]*\*\*/, "", title)
      sub(/\*\*.*$/, "", title)
      tid = ""
      if (match($0, /#discussion_r[0-9]+/)) tid = substr($0, RSTART + 13, RLENGTH - 13)
      print "Greptile\t" num "\t" sev "\t" title "\tno\t\t" tid "\t\t"
    }
  ' "$tmp/greptile.body" >>"$tmp/findings.tsv"
}

echo "HEAD=$head"
for name in $(jq -r '.reviewers[].name' "$registry"); do
  case "$name" in
    Qodo) read_qodo ;;
    Greptile) read_greptile ;;
    *) echo "UNPARSED=$name" ;;
  esac
done

# What each resolving commit changed, as {"<sha>": [paths]}, a renamed file
# under both its names. Read a few at a time: a large PR names dozens.
read_commit() {
  gh api "repos/{owner}/{repo}/commits/$1" --paginate >"$tmp/commit.$1.raw" 2>"$tmp/commit.$1.err" &&
    jq -s --arg c "$1" '{($c): [.[].files[]? | .filename, .previous_filename // empty]}' \
      "$tmp/commit.$1.raw" >"$tmp/commit.$1.json" 2>/dev/null
}
shas=$(awk -F'\t' '$5 == "yes" && $8 != "" { print $8 }' "$tmp/findings.tsv" | sort -u)
running=0
for sha in $shas; do
  read_commit "$sha" &
  running=$((running + 1))
  if [ "$running" -ge 8 ]; then wait; running=0; fi
done
wait
echo '{}' >"$tmp/commit.none.json"
for sha in $shas; do
  [ -s "$tmp/commit.$sha.json" ] && continue
  # A commit GitHub does not have fixed nothing. Any other failure is not a
  # verdict; go by the message, since a 422 is also a request GitHub refused.
  grep -q 'No commit found for SHA' "$tmp/commit.$sha.err" || die "cannot read resolving commit $sha"
  echo '{}' >"$tmp/commit.$sha.json"
done
jq -s 'add' "$tmp"/commit.*.json >"$tmp/changed.json" || die "cannot read the resolving commits"

jq -R -s -r \
  --slurpfile comments "$tmp/comments.json" \
  --slurpfile threads "$tmp/threads.json" \
  --slurpfile changed "$tmp/changed.json" \
  --arg qodo "$(login_of Qodo)" '
  def plain: gsub("<[^>]*>"; "") | gsub("&quot;"; "\"") | gsub("&#x27;|&#39;"; [39] | implode)
           | gsub("&lt;"; "<") | gsub("&gt;"; ">") | gsub("&nbsp;"; " ") | gsub("&amp;"; "&")
           | gsub("[\\\\`]"; "") | gsub("\\s+"; " ") | ltrimstr(" ") | rtrimstr(" ");
  def norm: plain | ascii_downcase;
  def human: . != null and .__typename == "User";
  # Qodo strikes the whole heading through, number included, when it dismisses.
  def heading: (.body // "") | split("\n") | map(select(test("^(<s>)?[0-9]+\\\\?\\. ")))
             | (first // "") | sub("^(<s>)?[0-9]+\\\\?\\. "; "") | sub(" *<code>.*$"; "") | norm;
  # A comment author drops the [bot] suffix and has a type; resolvedBy is always
  # typed User, a bot included, and keeps the suffix.
  def by_person: .login // "" | . != "" and (endswith("[bot]") | not);
  def answered_thread: (.isResolved and (.resolvedBy | by_person)) or ([.comments.nodes[1:][] | select(.author | human)] | length > 0);
  ($comments[0]) as $cs
  | ($threads[0]) as $ts
  | [ split("\n")[] | select(length > 0) | split("\t")
      | { name: .[0], num: .[1], sev: .[2], title: (.[3] | plain), resolved: (.[4] == "yes"),
          fid: .[5], tid: .[6], commit: .[7], cited: (.[8] | plain), key: (.[3] | norm) } ]
  | . as $all
  | map(
      . as $f
      | [ $all[].key | select(. != $f.key and $f.key != "" and contains($f.key)) ] as $longer
      | ( if $f.resolved and $f.cited != "" and ($changed[0][$f.commit] // [] | index([$f.cited]) != null) then "fixed"
          elif ([ $ts[]
                  | select(
                      if $f.tid != "" then (.comments.nodes[0].databaseId | tostring) == $f.tid
                      else ($f.name == "Qodo" and $f.key != ""
                            and (.comments.nodes[0].author.login // "" | sub("\\[bot\\]$"; "")) == ($qodo | sub("\\[bot\\]$"; ""))
                            and (.comments.nodes[0] | heading) == $f.key)
                      end)
                  | select(answered_thread) ] | length > 0) then "thread"
          elif ([ $cs[]
                  | select(.user != null and .user.type == "User")
                  | (.body // "") as $b
                  | (reduce $longer[] as $l ($b | norm; split($l) | join(" | "))) as $text
                  | select(($f.key != "" and ($text | contains($f.key)))
                           or ($f.fid != "" and ($b | contains($f.fid)))) ] | length > 0) then "comment"
          else "" end ) as $how
      | . + { how: $how } )
  | ( .[] | if .how != "" then "ANSWERED=\(.name) \(.num) \(.how): \(.title)"
            else "UNANSWERED=\(.name) \(.num) \(if .sev == "" then "unrated" else .sev end): \(.title)" end ),
    ( [ .[] | select(.how == "") ] | length
      | "UNANSWERED_COUNT=\(.)", "FINDINGS=\(if . == 0 then "answered" else "unanswered" end)" )
' "$tmp/findings.tsv" || die "cannot decide which findings are answered"
