---
name: issue-claim
description: 'Claim, honour and release the `in-progress` label that marks an issue as being worked in this repo. Use whenever you claim an issue (`/issue-queue` and `/prd-queue` before a dispatch, `/prd-start`, `/pr-create` for an unrelated problem), select issues to work, or handle the end of that work: a unit''s report or `ended … without reporting` notice in the dispatcher, a merge (`/merge-pr`), or a pull request closed unmerged. Those skills point here instead of carrying their own copy.'
user-invocable: true
---

# Claim an issue, honour a claim, release it

**A claim is two things: the runner as assignee, and the `in-progress` label.** Other accounts read the assignee. The label is for a second machine running as the same account, which reads "assigned to me" as "available", and nothing else tells it that a unit has started until that unit pushes. So the label excludes an issue whoever it is assigned to (the maintainer's choice of 2026-11-18, #2381; do not push a branch or post a comment to signal a claim instead). Only these skills use the label; the deck does not read it.

## Identity and the label

```bash
ME=$(gh api user --jq .login)
OWNER=$(gh repo view --json owner --jq .owner.login)
REPO=$(gh repo view --json name --jq .name)
```

**Read the label from an issue's `labels`, never with `gh issue list --label in-progress`**: that filter lags and can miss a claim made seconds ago. In a fork that lacks the label, create it once:

```bash
gh label list --repo "$OWNER/$REPO" --search in-progress --json name --jq '.[].name' | grep -qx in-progress \
  || gh label create in-progress --repo "$OWNER/$REPO" --color FBCA04 \
       --description "Claimed: a unit or a person is working this issue. See .claude/skills/issue-claim"
```

## Claim

Read the state right before the write, not from a listing. Write both halves in one edit, then read both back:

```bash
gh issue view <n> --repo "$OWNER/$REPO" --json state,assignees,labels \
  --jq '"\(.state) assignees=\([.assignees[].login]|join(",")) in-progress=\(any(.labels[]; .name=="in-progress"))"'
gh issue edit <n> --repo "$OWNER/$REPO" --add-assignee "$ME" --add-label in-progress
gh issue view <n> --repo "$OWNER/$REPO" --json state,assignees,labels \
  --jq '"\(.state) assignees=\([.assignees[].login]|join(",")) in-progress=\(any(.labels[]; .name=="in-progress"))"'
```

- **First read:** go on only with `OPEN`, `assignees=` empty or exactly `$ME`, and `in-progress=false`. Anything else is a collision: drop the candidate and report it. Never reassign an issue someone else has, and never remove another's label to take an issue over. Note the assignees this read showed, because backing out needs them.
- **Second read:** go on only with `$ME` among the assignees and `in-progress=true`. Exit 0 is not a confirmation. If either is missing, run the edit once more and read again. If it is still missing, back out, report it and do not start the work.
- **Another assignee in the second read** is a collision: back out and report it.

**This narrows the race and does not close it.** Two machines of one account can both read `false`, both write, and both read `true`, so do not treat a claim as a lock.

### Backing out of a claim that did not hold

A collision in the first read needs no backing out: nothing was written, so change nothing on the issue, whatever label it carries. Back out only once this attempt has written the claim, when the second read or a later check before the dispatch rejects it, and remove only what this attempt added:

- **Remove `$ME`** (`gh issue edit <n> --repo "$OWNER/$REPO" --remove-assignee "$ME"`) only when the first read showed no assignee.
- **Remove the label** only when a fresh read shows no other login assigned. The label names no owner, so with someone else there it may be theirs: leave it, and say so in the report.

### A unit whose dispatcher already claimed

A dispatched unit does not claim its issue again. A skill that claims as one of its own steps, such as `/prd-start`, takes the label as its own when the issue is assigned to `$ME` **and** one of these holds:

- the branch is `agent/dispatch-prd-<n>` or `agent/dispatch-issue-<n>`, optionally followed by `-<suffix>`, for this issue, or the task says the issue was claimed for it;
- a person is resuming their own work: the checkout is on `/prd-start`'s `feature/prd-<n>-…` or `/worktree-prd`'s `prd-<n>-…` branch, or the user confirms the claim is theirs.

Otherwise it is someone else's claim: stop and tell the user.

## Select: skip every claimed issue, and report the old ones

The selecting skill's filter carries this line, whoever the issue is assigned to:

```jq
  | select((.labels|map(.name)|index("in-progress"))==null)
```

Then list what it held back. The listing is `"$ISSUES"` in `/issue-queue` and `"$PRDS"` in `/prd-queue`; there, keep only the issues that carry the `PRD` label:

```bash
jq -r '.[] | select((.labels|map(.name)|index("in-progress")))
  | "\(.number)\t\([.assignees[].login]|join(","))\t\(.title)"' "$ISSUES"
```

**A claim assigned to another login is theirs.** Report it as `claimed by <login>`, whatever its age, and do not offer to release it.

**A claim assigned to `$ME` or to nobody is `claimed, possibly stale` when all three hold:**

1. **No open pull request works it**, by the lists from `/issue-queue` steps 3a and 3b.
2. **Nothing is running in its worktree.** Look for a worktree in `git worktree list --porcelain` on `agent/dispatch-(issue|prd)-<n>` (with or without `-<suffix>`), `feature/prd-<n>-…` or `prd-<n>-…` that is some process's working directory. A leftover worktree alone is not live work.

   ```bash
   cwds=$(lsof -a -d cwd -Fn 2>/dev/null) || cwds=""
   if [ -z "$cwds" ]; then echo "UNKNOWN: lsof listed no working directories"
   else printf '%s\n' "$cwds" | sed -n 's/^n//p' \
     | awk -v w='<worktree path>' '$0==w || index($0, w"/")==1' | head -n 1
   fi
   ```

   A path in the output means something is running there. `UNKNOWN` means the probe failed: report the row as `claimed, live work unknown`, not as possibly stale.
3. **The label was added more than 3 days ago**, because work on another machine is invisible to the first two checks until it pushes:

   ```bash
   if dates=$(gh api "repos/$OWNER/$REPO/issues/<n>/events" --paginate \
     --jq '.[] | select(.event=="labeled" and .label.name=="in-progress") | .created_at'); then
     printf '%s\n' "$dates" | tail -n 1
   else echo "UNKNOWN: the events were not read to the end"; fi
   ```

   On `UNKNOWN`, report the row as `claimed, age unknown`. The events come oldest first, so a partial read shows an older date than the real one.

Report each such row with the label's date, the assignees and what the checks found. **The runner decides**; selection never takes a stale claim over and never hides one. If they say to take it, release it, and the next selection picks it up as an ordinary candidate. Report the other claims in one line (`claimed: #n, #m`).

An issue that is assigned but not labelled is an ordinary candidate for its assignee's machines.

## Release

```bash
gh issue edit <n> --repo "$OWNER/$REPO" --remove-label in-progress --remove-assignee "$ME"
gh issue view <n> --repo "$OWNER/$REPO" --json state,assignees,labels \
  --jq '"\(.state) assignees=\([.assignees[].login]|join(",")) in-progress=\(any(.labels[]; .name=="in-progress"))"'
```

Released means `in-progress=false` and no `$ME`. Otherwise run it once more, and report it if it persists. Releasing twice is harmless. Drop both halves, because an issue left assigned stays out of other accounts' queues.

| The work stopped because | Who releases |
| --- | --- |
| a claimed candidate was not dispatched (`dispatch` refused, the issue closed, the runner changed their mind; after a collision, back out instead) | the dispatcher, at once |
| a unit reported, or the deck delivered `Dispatched unit … ended (…) without reporting.` | the dispatcher, on that turn, by the rule below |
| the pull request merged, with `Refs #<n>` or `Closes #<n>` (closing an issue keeps its labels and assignees) | whoever merged it, through [`/merge-pr`](../merge-pr/SKILL.md) |
| the pull request was closed unmerged | whoever closed it, unless the work goes on in another one |

**The dispatcher's rule.** Look the unit's pull requests up by the branch the ledger recorded: `gh pr list --repo "$OWNER/$REPO" --head '<branch>' --state all --json number,state`. A lookup that fails is not "none": keep the claim and look again.

- **An `OPEN` one keeps the claim.**
- **A `MERGED` one releases it**, whether or not the issue is still open.
- **A `CLOSED` one, or none, releases it once you have checked that the work did not move**: `gh pr list --repo "$OWNER/$REPO" --state open --search '<n>' --limit 200 --json number,headRefName,title`. Read each result. Keep the claim, and say so, when one continues this work, when you cannot tell, or when the count equals the limit, because the list may be cut.

Release each issue of a duplicate or coupled pair.

**After a merge**, release these when they still carry `in-progress`, open or closed:

- the issue the head branch was cut for:

  ```bash
  gh pr view <pr> --repo "$OWNER/$REPO" --json headRefName --jq .headRefName \
    | sed -nE 's#^agent/dispatch-(issue|prd)-([0-9]+)(-.*)?$#\2#p'
  ```

  This reads only the first number, because a later one can be a date. A unit that merges its own pull request knows the second issue of a pair from its task.
- each issue the pull request closed: `gh pr view <pr> --repo "$OWNER/$REPO" --json closingIssuesReferences --jq '.closingIssuesReferences[].number'`, when it reads `CLOSED`. This covers the ones claimed for unrelated problems.

**When someone other than the unit merges**, report any other open `#<m>` in the pull request's body that still carries `in-progress` as possibly this unit's claim, and do not release it. A `feature/prd-<n>-…` or `prd-<n>-…` branch yields no number on purpose: a PRD worked by hand spans several pull requests, and its claim outlives each `Refs` merge.
