---
name: pr-create
description: Take committed work from a branch to a verified pull request — push, open the PR, settle CI and the automated review, answer and resolve every finding, and hand off. Never merges and never arms auto-merge. Use when work on a branch is finished and needs to become a reviewed PR, whether or not a PRD started it.
user-invocable: true
---

# Create a pull request and drive it to verified

This skill takes committed work on a branch to a PR that is green, reviewed and ready to merge. It does not merge and never arms auto-merge (CLAUDE.md rule 8): an approved PR is merged through [`merge-pr`](../merge-pr/SKILL.md), by an agent whose task says to merge or by a person. If a finding needs a decision you cannot make, say so on its thread.

The history and measurements behind these steps are in [`docs/develop/merge-procedure-history.md`](../../../docs/develop/merge-procedure-history.md).

## Fix what you found in this PR

**Before you hand the PR off, go through every problem you found while working and every issue you filed, and fix each one in this PR.** Only three exceptions leave one out:

1. the fix needs a decision from the maintainer;
2. the fix breaks compatibility between versions (CLAUDE.md rule 12);
3. it is unrelated to the change **and** big enough to need its own review. CLAUDE.md rule 18's out-of-scope daemon change is this exception.

"It widens the PR", "it was optional" and "the task said to file it" are not exceptions. A red test follows CLAUDE.md rule 6 instead, which is stricter (step 1).

**Before you fix a problem that is unrelated to the change, make the work on it visible to other agents**, so that nobody fixes it twice. A problem this PR introduced needs neither step.

1. **Search the open issues and open PRs for it**, by the symptom and by the file or function at fault:

   ```sh
   gh issue list --state open --limit 200 --search '<words>' --json number,title,labels,assignees
   gh pr list --state open --limit 200 --search '<words>' --json number,title,headRefName
   ```

   A result count equal to the limit may be truncated: raise the limit or narrow the words and search again. If an issue for it is claimed (it carries `in-progress`) or an open PR already fixes it, leave it to them and name the problem, that PR and its issue in the PR body and in your report. An issue this unit already holds the claim on is yours.
2. **Otherwise claim its issue, then fix it here.** Use the open issue the search found, or file one, and claim it as [`issue-claim`](../issue-claim/SKILL.md#claim)'s "Claim" section says, read-back included. Fix the problem in this PR, with `Closes #<n>` in the PR body. If you end up not fixing it here, release the claim as that skill's "Release" section says.

For each problem you leave out under an exception, name it, its issue and which exception applies, in the PR body and in your report. An issue you filed and then fixed here gets `Closes #<n>`.

## 1. Before the PR

- **Run `cargo xtask affected-checks --run`** (CLAUDE.md rules 2 and 5) rather than piping its printed plan into a shell, which hides a failure of the helper itself. Then run the tests covering what you touched and **name them in the PR body**.
- **A red you met along the way is yours**, whoever caused it and even if it passed on a retry (CLAUDE.md rule 6). Fix it in this PR or quarantine it, and **say in the PR body which, for each one**; if an open PR already fixes a red your change did not cause, name that PR and leave the red to it. [`verify-pr`](../verify-pr/SKILL.md#flakes-and-quarantine) has the mechanics.
- **Changelog fragment**, only when a user can observe the change (CLAUDE.md rule 19): write it with the [`dot-ai-changelog-fragment`](../dot-ai-changelog-fragment/SKILL.md) skill. A semantic contract break gets its `.breaking.md` regardless.
- **User docs:** a user page under `docs/` that the PR touches, and the changelog fragment, follow CLAUDE.md rule 21. Fix one that does not in this PR.
- **Screenshots**, when the PR changes what a user sees in the TUI or the desktop app: capture them now, as [Capture the screenshots](#capture-the-screenshots) says. A change with nothing to see needs no screenshot and no sentence about it.
- **The cross-version contract**, when the change touches the daemon, the protocol, orchestration or hooks: load [`cross-version`](../cross-version/SKILL.md) (CLAUDE.md rule 12). Answer the `PROTOCOL_VERSION`-or-`.breaking.md` question explicitly in the PR body, and link the head's `cross-version` CI run there as the record of the test.
- The working tree is clean and the branch is pushed. Never push to `main`.

### Capture the screenshots

Capture every client that has the feature (CLAUDE.md rule 22), at the branch's head, in **both the light and the dark theme**:

```sh
cargo docs-screenshots --scenario <name> --out <a scratch directory>
```

It writes `<scene>-<client>-light.png` and `<scene>-<client>-dark.png`. Never write them into `docs/img`, which holds only the images of the landing page and `docs/installation.md`. Look at each image before using it, the light ones as closely as the dark ones.

- **The images walk the user's path**, so that a reviewer who has never seen the feature can tell from them alone how to use it: **the entry point** (the button or menu that starts the feature) in its ordinary state; **each new control in use**, with the hover, tooltip or label of an icon-only control visible; and **the result**. A step usually needs its own scenario. Before the set goes in the body, read it as someone with no context would; if it does not say how to reach and use the feature, add the missing step.
- **When no scenario shows a step, add one or extend the nearest**, as [`docs/develop/docs-screenshots.md`](../../../docs/develop/docs-screenshots.md#adding-a-scenario) describes. A scenario is code (`xtask/screenshots/src/scenarios.rs`, `desktop/screenshots/desktop.shot.ts`, `tests/e2e_docs_screenshots.rs`). If your role may not change code, such as **release** in an orchestration, name each missing screen or step to your orchestrator through `work-done` and stop. It routes them to coder and delegates to you again.
- **In an orchestration**, coder normally captures the images into `.dot-agent-deck/pr-screenshots/` during the implementation, and your task names them. Any role may run `cargo docs-screenshots` again to capture the head, since it changes no source file.
- **A screen no scenario can reach** (a real agent's own output, a remote host) gets the TUI's text from the [`run-dot-agent-deck`](../run-dot-agent-deck/SKILL.md) skill in a code block, or a sentence in the body naming the missing screenshot and why. That sentence is not for a scenario nobody has written yet.

## 2. Open it

Run `gh pr create` with a body that says what changed and why, how it was verified (name the tests), and `Closes #<n>`, or `Refs #<n>` for a PR that ships only part of a PRD, which leaves the PRD open.

**Then put the screenshots in the body**, now that the PR has a number:

```sh
.claude/skills/pr-create/pr-screenshots.sh <n> \
  "<scratch>/<scenario>-tui-light.png=<what the TUI frame shows, light theme>" \
  "<scratch>/<scenario>-tui-dark.png=<what the TUI frame shows, dark theme>" \
  "<scratch>/<scenario>-desktop-light.png=<what the desktop frame shows, light theme>" \
  "<scratch>/<scenario>-desktop-dark.png=<what the desktop frame shows, dark theme>"
```

Pass both themes of every image, for the clients that have the feature. The text after `=` becomes the alt text: say what the frame shows, without brackets, `|`, line breaks or tabs, which the script refuses. The images must be real PNG, JPEG, GIF or WebP files, not symlinks. It pushes them to the public, never-merged `pr-screenshots` branch and prints a Markdown line per image and a light/dark table per pair. Replace any `ALT TEXT NEEDED` it prints; a missing light or dark half is named on stderr. The branch is on `origin` unless `PR_SCREENSHOTS_REMOTE` names another remote; when that remote is not a GitHub URL, `PR_SCREENSHOTS_REPO=<owner>/<name>` names the repository for the printed URLs, not for the push. Put them in a `## Screenshots` section in the order a user meets them, each pair under a caption that names the client, what the user did to get there, and what the frame shows:

```markdown
**Desktop:** ticked four cards' checkboxes, and the selection bar appears.

| Light | Dark |
| --- | --- |
| ![…light…](…/<scene>-desktop-light.png) | ![…dark…](…/<scene>-desktop-dark.png) |
```

Update the body with `gh pr edit <n> --body-file <file>`. When a later push changes what the screen shows, capture and upload again and replace the lines.

**Request the agent review last**, and only when your task asks for it: after CI and the review apps have settled, the fixes are pushed, and step 4's two checks come back empty. A push of new commits voids an approval. [`merge-pr`](../merge-pr/SKILL.md#step-1-request-the-agent-review) has the command and how to read the verdict. No maintainer review needs requesting (CLAUDE.md rule 8).

## 3. Settle CI and the automated review

Wait for CI with `gh pr checks <n>`, and for the automated review apps with:

```sh
.claude/skills/pr-create/wait-reviews.sh <n>
```

It waits, within a bound per app, for every app in `reviewers.json` beside it to finish reviewing the PR's **current head**, and ends with `REVIEWS=complete` or `REVIEWS=incomplete`. A push that brings no Qodo finding takes about 15 minutes. For an app that reviews every push, the bound starts with the script and again when the head moves. For one that reviews only when the PR opens, it counts from the PR's creation, so a push buys no new wait and a late run can report `TIMED_OUT=` at once. Do not watch for an app's signal yourself: Qodo creates no check-run and names a head before it has finished reviewing it. To add, drop or replace a reviewer, edit `reviewers.json`.

- **`REVIEWS=incomplete`:** proceed, and say in your report which review was not obtained (`TIMED_OUT=`). An app that is out of quota or uninstalled produces nothing at all, so waiting longer does not help.
- **`ERROR=`** (exit 2): treat it as no review obtained, and report the error.

**A check that goes red here falls under step 1's rule too.** One that fails in CI and passes on `gh run rerun` is a flaky test you have met: fix or quarantine it in this PR, and add the red and what you did about it to the PR body.

**A green check-run is not the review.** Read the findings in both places:

```sh
gh api repos/{owner}/{repo}/pulls/<n>/comments --paginate   # inline; keep --paginate, replies count toward the page
.claude/skills/pr-create/unanswered-findings.sh <n>         # Qodo's comment for the head, and Greptile's summary
```

Qodo's **informational** tier exists only in its "Code Review by Qodo" issue comment, with no thread to answer in. Those items are findings like any other: a bot finding with no reply and no fix has been the commonest reason for the agent reviewer's `REQUEST_CHANGES`.

The script only reads. It prints `ANSWERED=` or `UNANSWERED=<app> <n> <severity>: <title>` per finding and ends with `UNANSWERED_COUNT=` and `FINDINGS=answered|unanswered`. Three other lines need action:

- `NO_REVIEW=<app>`: there was no review of the head to read. Run `wait-reviews.sh` first, and report a review you did not get.
- `OLDER_REVIEW=Qodo <sha>`: the findings are those of an earlier commit's review. That covers the head only when `wait-reviews.sh` printed `DONE=Qodo` for this head; otherwise treat it as `NO_REVIEW=Qodo`.
- `UNPARSED=<app>`: the script has no reader for that app, so read its findings by hand.

A finding counts as **answered** only when one of these holds:

- **fixed:** Qodo marks the item `✓ Resolved` and the commit it names changes the file the finding cites. A mark without that does not count, nor does `✗ Dismissed`, `⊘ Outdated` or a reason that says "no match". Until Qodo marks a fix you pushed, reply; when the fix is in another file than the one cited, reply saying where.
- **thread:** a person resolved the item's review thread or replied in it. A bot account does not count, so a thread Qodo resolved by itself does not either.
- **comment:** a PR comment from a person quotes the item's **title**, or the finding's UUID from its "View" link. Do not quote its number, which Qodo changes on every review.

## 4. Answer and resolve every finding

Fix each finding, or reply saying why not. Answer a finding that has a thread in its thread. Answer the summary items that have none in one PR comment (`gh pr comment <n> --body-file <file>`) that quotes each title and says what you did about it.

Then **resolve the thread.** An unresolved thread blocks the merge button, and the agent reviewer skips a PR that carries one, so it blocks the approval too.

```sh
# unresolved thread ids; keep --paginate, because `first:100` counts resolved threads too
gh api graphql --paginate \
  -f query='query($o:String!,$r:String!,$n:Int!,$endCursor:String){repository(owner:$o,name:$r){
    pullRequest(number:$n){reviewThreads(first:100,after:$endCursor){
      pageInfo{hasNextPage endCursor} nodes{id isResolved path}}}}}' \
  -f o=<owner> -f r=<repo> -F n=<pr> \
  --jq '.data.repository.pullRequest.reviewThreads.nodes[] | select(.isResolved==false) | .id' \
  && echo "threads: read" || echo "threads: UNKNOWN, the read failed"

gh api graphql -f query='mutation($t:ID!){resolveReviewThread(input:{threadId:$t}){thread{isResolved}}}' -f t=<id>
```

Run the query again after resolving and confirm it prints only `threads: read`. `UNKNOWN` is not zero threads: run it again. Resolve only what you addressed: leave a thread open when you are waiting on the commenter, or when they still need an answer there.

**After your last push, run `wait-reviews.sh <n>` again** and repeat this step for anything new. Qodo re-reviews every push, a merge-only one included; Greptile reviews only when the PR opens.

**Before requesting the agent review or handing off, two checks come back empty, both run after that final `wait-reviews.sh`:** `unanswered-findings.sh <n>` ends with `FINDINGS=answered`, and the unresolved-thread query prints only `threads: read`. On a large PR Qodo trims its comment ("Comment size exceeded") and the script sees only what is left; say so in your report when that happens.

## 5. Hand off

Run [`merge-pr`](../merge-pr/SKILL.md#the-issues-filed-from-this-work)'s check of the issues filed from this work, and finish what it sends back. Then report and stop:

- the PR URL and the check status;
- what you left out, and which exception applies to each;
- each finding and what you did about it, with the final `UNANSWERED_COUNT=` and the unresolved-thread count;
- each red you met, and whether it was fixed or quarantined;
- which automated reviews were obtained.

When your task says to take the PR to merged, go on with [`merge-pr`](../merge-pr/SKILL.md#review-fix-and-merge-your-own-pr); otherwise stop at the PR. [`docs/develop/governance.md`](../../../docs/develop/governance.md) has the ruleset, the bypass actors and the emergency override.
