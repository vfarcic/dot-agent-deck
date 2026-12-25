---
name: pr-create
description: Take committed work from a branch to a verified pull request — push, open the PR, settle CI and the automated review, answer and resolve every finding, and hand off. Never merges and never arms auto-merge. Use when work on a branch is finished and needs to become a reviewed PR, whether or not a PRD started it.
user-invocable: true
---

# Create a pull request and drive it to verified

Owns one arc: **committed work on a branch → a PR that is green, reviewed, and ready for someone to merge.**

Out of scope on purpose:

- **Merging.** Nothing here merges or arms auto-merge; it hands off. [CLAUDE.md rule 8](../../../CLAUDE.md): nobody merges their own unapproved PR, and agents never arm auto-merge. An approved PR is merged through [`merge-pr`](../merge-pr/SKILL.md) by an agent whose task says to merge, or by a person.
- **Closing the issue.** `Closes #<n>` in the PR body does it on merge.
- **Implementation.** If a finding needs a code change, make it; if it needs a decision you cannot make, say so on the thread.

This file is **project-local and owned by this repository** — it was forked out of the `dot-ai` mirror precisely so corrections survive (CLAUDE.md rule 13). Edit it freely.

## Fix what you found in this PR

**Before you hand the PR off, go through every problem you found while working and every issue you filed, and fix each one in this PR.** Only three exceptions leave one out:

1. the fix needs a decision from the maintainer;
2. the fix breaks compatibility between versions (CLAUDE.md rule 12);
3. it is unrelated to the change **and** big enough to need its own review. CLAUDE.md rule 18's out-of-scope daemon change is this exception, not a fourth one.

**Before you fix a problem that is unrelated to the change, make the work on it visible to other agents** (issue #2978). A fix inside a PR about something else is hard to find, so another agent that meets the same problem may fix it again. A problem this PR introduced, one that is not on `main`, needs neither step.

1. **Search the open issues and open PRs for it**, by the symptom and by the file or function at fault: `gh issue list --state open --limit 200 --search '<words>' --json number,title,labels,assignees` and `gh pr list --state open --limit 200 --search '<words>' --json number,title,headRefName`. A result count equal to the limit may be truncated: raise the limit or narrow the words, and search again before you conclude nobody has it. If an issue for it is claimed (it carries `in-progress`) or an open PR already fixes it, leave it to them, and name the problem, that PR and its issue, whichever exist, in the PR body and in your report. That is not a fourth exception: the problem is already being fixed. An issue this unit already holds the claim on is yours, not theirs.
2. **Otherwise claim its issue, then fix it here.** Use the open issue the search found, or file one if there is none, and claim it as [`issue-claim`](../issue-claim/SKILL.md#claim)'s "Claim" section says, read-back included. Then fix the problem in this PR, with `Closes #<n>` in the PR body. The issue stays open and claimed until the PR merges, which is when another agent could start the same work. If you end up not fixing it here, release the claim as that skill's "Release" section says.

For each problem you leave out under an exception, name it, its issue and which exception applies, in the PR body and in your report. An issue you filed and then fixed here gets `Closes #<n>` in the PR body. "It widens the PR", "it was optional" and "the task said to file it" are not exceptions. A red test follows CLAUDE.md rule 6 instead, which is stricter (step 1).

## 1. Before the PR

- **Run `cargo xtask affected-checks --run`** ([CLAUDE.md](../../../CLAUDE.md) rules 2 and 5, which say what it selects) — prefer it to piping the printed plan into a shell, which reports success when the helper itself fails to build or run. Then run the tests covering what you touched and **name them in the PR body** (CLAUDE.md rule 5 says how to find them).
- **A red you met along the way is yours**, whoever caused it and even if it passed on a retry: after the isolation rerun, fix it in this PR or quarantine it, both as [CLAUDE.md rule 6](../../../CLAUDE.md) says, and **say in the PR body which, for each one**. Rerunning it until green and mentioning it is neither; `.claude/skills/verify-pr/SKILL.md` Phase 5 has the mechanics. Before fixing a red your change did not cause, check whether an open PR already fixes it (`gh pr list --search '<test name>'`); if one does, name that PR in the body and leave the red to it ([why both halves](../../../docs/develop/e2e-lanes.md#a-red-you-meet-is-yours)).
- **Changelog fragment**, only when a user can observe the change ([CLAUDE.md rule 19](../../../CLAUDE.md)); a semantic contract break gets its `.breaking.md` regardless (rule 12). Write it with the [`dot-ai-changelog-fragment`](../dot-ai-changelog-fragment/SKILL.md) skill; the types are in `pyproject.toml`. Release notes are built from these, not from PR labels.
- **User docs** (CLAUDE.md rule 21): a user page under `docs/` the PR touches, and the changelog fragment, say what the user does, sees and configures; implementation detail and issue history go to `docs/develop/` or nowhere, fixed in this PR.
- **Screenshots of a user-visible change** (issue #2438): when the PR changes what a user sees in the TUI or the desktop app, capture it now, so the body can show it (step 2). Take the images of every client that has the feature (CLAUDE.md rule 22), at the branch's head, **in both the light and the dark theme** (PR #2491): `cargo docs-screenshots --scenario <name> --out <a scratch directory>` writes both by default, named `<scene>-<client>-light.png` and `<scene>-<client>-dark.png`. A screenshot in one theme only is not enough: a change that reads well in one theme can be unreadable in the other, and the reviewer needs to see both. Never write them into `docs/img`: the agent-facing docs carry no screenshots, and the images committed there are the ones the landing page and `docs/installation.md` use. Look at each image before using it, the light ones as closely as the dark ones. A change with nothing to see (daemon internals, CI, tests, docs text) needs no screenshot and no sentence about it.
  - **The images walk the user's path, not only the end state** (issue #2514). A reviewer who has never seen the feature should be able to tell from the images alone how to use it. So the set shows: **the entry point** (the button or menu that starts the feature) in its ordinary state, before it is used; **each new control in use**, and an icon-only control in one image with its hover, tooltip or label visible; and **the result**. A step usually needs its own scenario. Each image's caption (step 2) says in one line what the user did to reach that frame, not only what the frame shows. PR #2491 is the case this answers: its first image had no Select button, because the scenario it reused never switched selection on, so nothing showed how to select a card, and its new per-card action was one bare icon with no hover and no scene where an agent offers it.
  - **Check the set before it goes in the body:** read it as someone with no context would, by a vision pass or by you as the author, and ask whether it says how to reach and use the feature. If it does not, the missing image is a missing step: add it.
  - **When no scenario shows a step, add one or extend the nearest**, as [`docs/develop/docs-screenshots.md`](../../../docs/develop/docs-screenshots.md#adding-a-scenario) describes; the scenario stays for the next PR that touches that screen. **A scenario is code** (`xtask/screenshots/src/scenarios.rs`, `desktop/screenshots/desktop.shot.ts`, `tests/e2e_docs_screenshots.rs`), so where you may not change code, as in an orchestration's **release** role, do not add it, and do not settle for the missing-screenshot sentence below either: report back to your orchestrator through `work-done`, naming each screen or step no scenario shows, and stop. The orchestrator routes it to coder and delegates to you again once the images exist. In an orchestration, coder normally adds the scenarios and captures the images into `.dot-agent-deck/pr-screenshots/` during the implementation (the orchestrator template's step 2 in `.dot-agent-deck.toml`), and the task you were given names them; running `cargo docs-screenshots` again to capture the head is fine in any role, because it changes no source file, only build output and the directory you give it. PR #2491's first `/pr-create` ran in release and wrote "None attached" for a desktop feature with new dialogs.
  - **A screen no scenario can reach** (a real agent's own output, a remote host) gets the TUI's text from the [`run-dot-agent-deck`](../run-dot-agent-deck/SKILL.md) skill in a code block, or a sentence in the body naming the screenshot that is missing and why. That sentence is for those screens, not for a scenario nobody has written yet.
- **CLAUDE.md rule 12** if the change touches the daemon, protocol, orchestration or hooks: answer the `PROTOCOL_VERSION`-vs-`.breaking.md` question explicitly in the PR body, including the cross-version manual test. The `cross-version` CI job runs that test for any PR that changes the binary (`docs/develop/cross-version-harness.md`, "In CI"): once it passes on the head, link its run in the PR body as the record. When it reports a `PROTOCOL_VERSION` move instead, record that refusal as the outcome. Run `cargo xver` yourself only to diagnose a red job, or for a pairing the job does not set up. A `.breaking.md` fragment also needs its `CONTRACT_BREAKS` entry in `src/daemon_protocol.rs` (issue #801) — `xtask/linkage-check` fails the build without it.
- Working tree clean, branch pushed. Never push to `main` — it is protected and returns `GH013`.

## 2. Open it

`gh pr create`, with a body that says what changed and why, how it was verified (name the tests), and `Closes #<n>` — or `Refs #<n>` for a PR that ships only part of a PRD, which leaves the PRD open (the orchestrator template's step 5 in `.dot-agent-deck.toml` has the rule).

**Then put the screenshots from step 1 in the body**, now that the PR has a number:

```sh
.claude/skills/pr-create/pr-screenshots.sh <n> \
  "<scratch>/<scenario>-tui-light.png=<what the TUI frame shows, light theme>" \
  "<scratch>/<scenario>-tui-dark.png=<what the TUI frame shows, dark theme>" \
  "<scratch>/<scenario>-desktop-light.png=<what the desktop frame shows, light theme>" \
  "<scratch>/<scenario>-desktop-dark.png=<what the desktop frame shows, dark theme>"
```

Pass both themes of every image, and only the images of the clients that have the feature: a TUI-only screen is one `-tui-light.png` and one `-tui-dark.png`, a desktop-only one is one `-desktop-light.png` and one `-desktop-dark.png`. The text after `=` becomes the image's alt text, so write what the frame shows (the screen, its state, the thing that changed), not the file name; an image passed without it prints with an `ALT TEXT NEEDED` placeholder to replace. The script refuses a symlink and any file whose content is not a PNG, JPEG, GIF or WebP image, refuses alt text holding brackets, `|`, a line break (CR or LF), a tab or any other control character, and refuses a repository (from `PR_SCREENSHOTS_REPO` or the remote's URL) that is not exactly one GitHub `<owner>/<name>`, all before anything is pushed; it then pushes the images to the `pr-screenshots` branch of the repository `origin` points at (never merged), and prints one Markdown image line per file, then each light/dark pair as a two-column table (it names on stderr any image passed without its other half). Put them in a `## Screenshots` section, in the order a user meets them (step 1's entry point, controls in use, result): for each image, a caption (the `**TUI:**` or `**Desktop:**` label for the client it shows, what the user did to get there, and what the frame shows), and under it the pair side by side in that table:

```markdown
**Desktop:** ticked four cards' checkboxes, and the selection bar appears.

| Light | Dark |
| --- | --- |
| ![…light…](…/<scene>-desktop-light.png) | ![…dark…](…/<scene>-desktop-dark.png) |
```

Then update the body with `gh pr edit <n> --body-file <file>`. When a later push changes what the screen shows, capture and upload again and replace the lines; a body showing an older state than the head is wrong.

No maintainer review needs requesting: the approval a PR needs is the agent reviewer's (CLAUDE.md rule 8). Requesting the agent review, when your task asks for it, with `gh workflow run pr-review-batch.yml -f pr_number=<n> -f dry_run=false`, or again after a dismissal, comes **last**, after CI and the automated review have settled, you have pushed the fixes, and every finding is answered (step 4's two checks). `dismiss_stale_reviews_on_push` voids an approval when you push new commits (for `gh pr update-branch`, see [`merge-pr`](../merge-pr/SKILL.md#the-overlap-check-before-a-merge)), so asking early buys a guaranteed second round trip.

## 3. Settle CI and the automated review

Wait for CI with `gh pr checks <n>`, and for the automated review apps with:

```sh
.claude/skills/pr-create/wait-reviews.sh <n>
```

It waits for every app listed in `reviewers.json` beside it to finish reviewing the PR's **current head**, prints `DONE=` or `TIMED_OUT=` per app, and ends with `REVIEWS=complete` or `REVIEWS=incomplete`. The apps signal "done" differently, which is why the skills do not describe the signals themselves: Qodo creates no check-run, and its review comment names a new head minutes before it has finished reviewing it, so the script also waits for that head's inline findings or for the comment to settle (a push that brings no Qodo finding waits about 15 minutes), and after a push that leaves the diff unchanged, such as a rebase, it accepts Qodo's summary comment naming the head (issue #3000); Greptile reviews only when the PR opens, and posts its summary comment when it finishes. Adding, dropping or replacing a reviewer is an edit to `reviewers.json`, not to this file (issue #1256; `docs/develop/governance.md`, "The automated reviewer", has the measurements).

**The wait is bounded, per app.** An app that is out of quota, uninstalled, or broken produces **nothing at all** — no comment, no check-run, no failed state — so "wait until it appears" never terminates. The script stops at each app's `timeout_minutes`: for an app that reviews every push, counted from when the script starts and again whenever the head moves; for one that reviews only when the PR opens, counted from the PR's creation, so a push never buys it another wait. On `REVIEWS=incomplete`, **proceed and say explicitly in your report which review was not obtained** — that is a result. `ERROR=` (exit 2) means the script could not read the registry or the PR, or could not confirm the head before deciding: treat it as no review obtained, and report the error. Do not hang, and do not report the gate as passed.

**A check that goes red here falls under the same rule as one met locally** (step 1): a test that fails in CI and then passes on `gh run rerun` is a flaky test you have now met, so it gets a fix or a quarantine in this PR, not just the green rerun. The PR body was written before this wait, so add the red and its exit to it (`gh pr edit <n> --body-file <file>`) once you have taken one — the body, not only your report, is what step 1 asks to carry it.

**A green check-run is not the review.** The findings live only in the inline comments:

```sh
gh api repos/{owner}/{repo}/pulls/<n>/comments --paginate
```

Keep `--paginate` — replies count toward the page, so a busy PR silently truncates the findings you are about to certify as read. The review object carries none of them, and a `COMMENTED` review with a passing check can still carry real defects.

**The inline threads are not every finding.** Qodo's "Code Review by Qodo" issue comment lists its findings at the head as numbered items, and its **informational** tier exists only there (`inline_comments_severity_threshold = 2`), with no thread to answer in; Greptile's summary comment lists its findings too. Those items are findings like any other: the agent reviewer reads them, and a bot finding with no reply and no fix was the commonest reason for its `REQUEST_CHANGES` ([`governance.md`](../../../docs/develop/governance.md#the-automated-reviewer) has the count). So list them with:

```sh
.claude/skills/pr-create/unanswered-findings.sh <n>
```

It reads Qodo's comment for the head and Greptile's summary, prints `ANSWERED=` or `UNANSWERED=<app> <n> <severity>: <title>` per finding, and ends with `UNANSWERED_COUNT=` and `FINDINGS=answered|unanswered`. It only reads; it posts and resolves nothing. `NO_REVIEW=<app>` means there was no review of the head to read (run `wait-reviews.sh` first, and report the review you did not get); `OLDER_REVIEW=Qodo <sha>` means only Qodo's summary comment names the head, and the findings listed are those of its last code review, of `<sha>` (that review covers the head only when `wait-reviews.sh` printed `DONE=Qodo` for this head; otherwise the head has not been reviewed, so treat it as `NO_REVIEW=Qodo`); `UNPARSED=<app>` means `reviewers.json` lists an app the script has no reader for, so read that app's findings by hand.

A finding counts as **answered** when one of these holds, and nothing else counts:

- **fixed** — Qodo marks the item `✓ Resolved` and the resolving commit it names changes the file the finding cites. Qodo's mark alone does not count, because it can be wrong (issue #2980: on PR #2919 it marked a security finding resolved by a commit that never touched the cited file), and a resolution whose own reason says "no match" never counts. Nor does `✗ Dismissed` or `⊘ Outdated`, which name no commit. A fix commit you pushed is not enough on its own: Qodo re-reviews it, and until it marks the item, reply. When the fix is in another file than the one cited, reply saying where.
- **thread** — the item's review thread was resolved by a person, or has a reply from a person (not a bot account). A thread Qodo resolved itself, with no such reply, does not count. Greptile's summary links its thread; Qodo's medium and above have one.
- **comment** — a PR comment from a person quotes the item's **title** (or its Qodo finding id, the UUID in its "View" link). Quote the title, not the number: Qodo renumbers its items on every review, titles stay.

## 4. Answer and resolve every finding

For each one: fix it, or reply saying why not. A finding with a thread is answered in its thread; **a summary item without one — Qodo's informational tier — is answered in one PR comment** (`gh pr comment <n> --body-file <file>`) that quotes each item's title and says what you did about it. Then **resolve the thread.**

Resolving is not bookkeeping — it is half the job, and skipping it blocks the merge twice over:

- `required_review_thread_resolution` is on, so an unresolved thread blocks the **merge button**;
- the agent PR reviewer skips any PR carrying one, so it also blocks the **approval** that merge needs.

[`governance.md`](../../../docs/develop/governance.md#the-evidence-behind-claudemd-rule-8) has the PRs that sat on an unresolved thread.

```sh
# unresolved thread ids — PAGINATED. `first:100` is a page, not the total, and
# resolved threads stay in the connection, so a second unpaginated call returns
# the same first 100 and silently hides the rest.
gh api graphql --paginate \
  -f query='query($o:String!,$r:String!,$n:Int!,$endCursor:String){repository(owner:$o,name:$r){
    pullRequest(number:$n){reviewThreads(first:100,after:$endCursor){
      pageInfo{hasNextPage endCursor} nodes{id isResolved path}}}}}' \
  -f o=<owner> -f r=<repo> -F n=<pr> \
  --jq '.data.repository.pullRequest.reviewThreads.nodes[] | select(.isResolved==false) | .id'

gh api graphql -f query='mutation($t:ID!){resolveReviewThread(input:{threadId:$t}){thread{isResolved}}}' -f t=<id>
```

Re-run the query after resolving and confirm it returns nothing. "I resolved the ones I saw" is not the same claim as "none is unresolved".

Resolve only what you actually addressed. Leave a thread open when you are waiting on the commenter, or when they asked something they still need answered there — a thread closed over unaddressed feedback is worse than one left open.

Push fixes **before** requesting review (step 2). Greptile does not re-review — `greptile.json` sets `triggerOnUpdates: false` — but Qodo re-reviews on **every push** (`.pr_agent.toml`), a merge-only one included. So **after your last push, run `wait-reviews.sh <n>` again** and repeat this step for anything new it raised; a finding raised on your final push and left unanswered is still an unresolved thread blocking the merge. The script judges the new head, so a Qodo review of an earlier push does not count. Its **medium and above** findings arrive at the same endpoint as Greptile's and are answered and resolved the same way; its **informational** tier exists only in its "Code Review by Qodo" issue comment, and is answered by a PR comment as above.

**Before requesting review, both checks come back empty, run after the final `wait-reviews.sh`:** `unanswered-findings.sh <n>` ends with `FINDINGS=answered` (`UNANSWERED_COUNT=0`), and the unresolved-thread query above returns nothing. Taken before Qodo's review of your last push lands, either check certifies a head nobody has reviewed yet. On a large PR Qodo trims its comment ("Comment size exceeded", `docs/develop/governance.md`), so the script sees only the items the comment still carries; say so in your report when that happens.

## 5. Hand off

Run [`merge-pr`](../merge-pr/SKILL.md#the-issues-filed-from-this-work)'s check of the issues filed from this work, and finish what it sends back. Then report and stop: PR URL, check status, what you left out and which exception applies to each ("Fix what you found in this PR", above), each finding and what you did about it (with `unanswered-findings.sh`'s final `UNANSWERED_COUNT=` and the unresolved-thread count, both taken after the last `wait-reviews.sh`), each red you met and whether it was fixed or quarantined, and whether an automated review was obtained at all.

When your task says to take the PR to merged, do it through [`/merge-pr`](../merge-pr/SKILL.md) once it is approved, never by arming auto-merge ("Out of scope", above); otherwise stop at the PR.

## Reference

- `docs/develop/governance.md` — the ruleset, bypass actors, who may merge, the emergency override.
- CLAUDE.md rules 2, 5, 6, 8, 12, 13.
