# Why the pull request and merge skills say what they say

The skills that open, verify and merge pull requests state their rules without the stories behind them. The stories, dates and measurements are here, for a maintainer weighing whether a rule still earns its place. The rules themselves are in [`pr-create`](../../.claude/skills/pr-create/SKILL.md), [`merge-pr`](../../.claude/skills/merge-pr/SKILL.md), [`land-prs`](../../.claude/skills/land-prs/SKILL.md) and [`verify-pr`](../../.claude/skills/verify-pr/SKILL.md). Three other pages hold the rest: [`automated-review.md`](automated-review.md) has the review apps and the agent reviewer, [`dependency-policy.md`](dependency-policy.md#the-land-prs-step-3-incidents-2026-09-26-and-27) the incidents behind the merge order, and [`e2e-lanes.md`](e2e-lanes.md#a-red-you-meet-is-yours) those behind owning a red.

## Units that merge their own PR

`merge-pr`'s "Review, fix and merge your own PR" lived in `issue-queue` as "Bug-fix units review, fix and merge their own PR" until issue #3041 moved it. `issue-queue` keeps the old heading as a pointer, because running units and standing tasks cite it by name.

- **2026-10-03:** the maintainer chose that bug-fix units take their PR to merged, so that later units start from a base that already holds the earlier fixes. PR #1505's `ci.yml` change merged that way the same day, which is why a stop for sensitive files was added.
- **2026-11-09 (issue #2095):** twelve of the maintainer's messages to eleven units waiting at their PR were the procedure typed out by hand ("resolve the conflicts, run the approval workflow and, if it's green, merge it"). Hence the rule that "merge" or "go ahead" means the whole procedure.
- **2026-11-28:** widened to every issue that is not a feature. The product-decision clause about replacing a retiring hosted model dates from the same day: #2538's replacement cost five times as much and took twice as long, and the maintainer chose differently once the trade was in front of them.
- **2026-12-13 (issue #2793):** sensitive paths and the review-and-merge skills no longer stop a non-feature PR. The skills had stopped for a person since Qodo's finding on PR #2582, and PR #2788 waited there on a four-line change to `src/daemon_protocol.rs`. The maintainer chose this knowing that the agent reviewer's approval and the required checks now decide whether a non-feature change to the CI workflows or to these skills merges, with no person reading it first. The report's list of sensitive files is what reaches the maintainer afterwards.
- **2026-12-28 (issue #3059):** `unit-task` and `cross-version` joined the review-and-merge skills, because rules from listed skills had moved into the first and the second decides what counts as a compatibility break. The same decision made a break found after a go-ahead stop the merge: the text had said both that a go-ahead lets a feature merge and that a unit stops when its work turns out to need a break.
- **The review queue (issue #2506):** `pr-review-batch.yml` once cancelled a waiting request when a newer one arrived. `queue: max` made it hold up to 100 in order. A per-PR run took 5 to 15 minutes in late November 2026, and a sweep up to 35.

## Watching `main` after a merge

- `build-macos` failed where Linux passed in about 3% of runs (545 runs, 2026-10-06 to 10-21), and the real defects among them reached `main` because nothing ran macOS before the merge.
- The backstop and the ownership mark come from issue #2897. The alert they replaced fired as soon as a run failed, so it also reported reds that cleared on their own within the hour.
- The overlap check comes from issue #1610. In practice the overlap is often `tests/CATALOG.md`. A merge queue would do the same job, but GitHub rejects the `merge_queue` rule on a user-owned repository (#1088).

## Issues, findings and screenshots

- **Making a fix visible (issue #2978):** a fix inside a PR about something else is hard to find, so another agent that meets the same problem may fix it again.
- **A resolved mark is not a fix (issue #2980):** on PR #2919 Qodo marked a security finding resolved by a commit that never touched the cited file.
- **Unanswered summary items (issue #2081):** a bot finding with no reply and no fix, often one of Qodo's summary items, was the commonest reason in the agent reviewer's `REQUEST_CHANGES` verdicts.
- **Screenshots (issues #2438 and #2514, PR #2491):** the PR's first image had no Select button, because the scenario it reused never switched selection on, so nothing showed how to select a card. Its new per-card action was a bare icon with no hover. Its first `/pr-create` ran in the release role, which wrote "None attached" for a desktop feature with new dialogs. Both themes are asked for because a change that reads well in one can be unreadable in the other.

## Landing a batch

- **`git merge -X theirs`** half-applied a fix on 2026-09-26 and left an unused variable behind.
- **A call site another PR made stale:** #1335's two-argument call took `None` for the parameter #1341 added. #1346's bare `return;` became `AppliedEvent::Rejected` once #1347 gave the function a return value, because #1347 defines `Rejected` as "nothing on any card moved".
- **The admin merge of a stale change request** was worked out on #1252, whose blocker was about two changelog fragments that a release had since consumed.

## Verifying a PR

- **Held CI runs:** on #334, `CI` and `Docs` sat at `action_required` on every head commit for two days, so a Linux-only local run was the only verification of a PR that was reported as green.
- **The secret on a same-repository branch:** `verify-pr` once said that nothing here holds a secret worth a pre-merge run. That was false, because the agent reviewer's `ANTHROPIC_API_KEY` is a repository secret. It also once said that a `pull_request` run takes its workflow definitions from the default branch, which is true of `pull_request_target` and `workflow_run` instead.
- **Forged records (issue #521):** the three scripts emit through `emit` in `stream.sh`, so that a contributor's title or path cannot forge a `KEY=` line. `verify_pr_stream.rs` in `xtask/linkage-check` fails if one of them stops doing so.
- **The worktree is not a control:** on #352, `tabstrip_003` failed in the PR's worktree and in a clean `origin/main` worktree, and was reported as a defect on `main`. The test matched its sentinel inside the wrapped command line the shell echoed, and where that line wrapped depended on the length of the checkout's path. The real bug behind it, `watch` buffering a command's output, was already filed as #367.
- **Reds that nobody owned (#908):** on 2026-09-05, 16 of 21 open PRs were red on `e2e-deterministic`, and `orchestration_remit_001` alone failed on 11 of them. Its group had been serialised, which treated the symptom; the fix, #837, made the tests wait for the confirmation they raced. A revert that removed two `#[spec]` tests and left their catalog entries behind once turned `main` red as well.
- **`git branch -d` refuses squash-merged branches:** on 2026-09-14 it would have refused all 13 correctly merged dispatch branches.
