---
name: prd-full
description: Run a PRD end-to-end autonomously — start, iterate until done, create a PR, and wait for its CI + bot reviews to settle before reporting. Stops before merge for manual validation.
user-invocable: true
---

# PRD Full

Run one PRD from start to a settled pull request without pausing, and stop before the merge.

**Arguments:** `{{prdNumber}}`, and `{{mode}}`, which is `branch` or `worktree`. If either is missing or `{{mode}}` is anything else, abort and ask for valid values. Do not detect them.

## Do not pause

Do not wait for the user at any point in the skills below. Where one says to ask, to wait for confirmation or to stop, go on with the answer or the next step it proposes. This does not cover a destructive action that would need confirmation anyway, or the stops in step 2.

## Flow

1. **Isolate.** For `worktree`, run `/worktree-prd` for PRD #{{prdNumber}} and work in the path it reports. For `branch`, create the branch `feature/prd-{{prdNumber}}-<feature-name>`. Skip this step when the task says you are already isolated.
2. **Start.** Run `/prd-start {{prdNumber}}` without its branch creation. These outcomes end this run, and you report each one:
   - **The issue is not a PRD** (`SOURCE=none`), or **someone else has claimed it**.
   - **Relevance closes the PRD** as fully landed or obsolete. Report the closure and its evidence, and open no PR.
   - **Fit finds a product decision.** Post the `Decision needed` comment, add the label and report, as that section says, and implement nothing. The branch and the worktree stay. Once the user has answered, `/prd-full` runs again from there and skips step 1, which would refuse to create them twice.
3. **Iterate**, without clearing the conversation: run `/prd-next` and implement the task it recommends in the same turn, then run `/prd-update-progress`. Repeat until every milestone is done.
4. **Open the PR** with `/pr-create` and `Closes #{{prdNumber}}` in its body. Once it has returned the PR, post a final `### PRD progress` comment saying that every milestone is done and naming the PR. The merge closes the issue, so do not close it yourself.
5. **Let the PR settle.** `/pr-create` waits for CI and the automated reviews, answers the findings and resolves the threads, and its wait is bounded. A worker you delegate it to does all of that before reporting back, so never tell it to stop at PR creation.
6. **Report and stop.**
   - **Checks green, findings answered and resolved:** report the PR URL, the branch, that result and any review that was not obtained.
   - **A failing check or an open finding:** report it, fix it, push and wait again. Do not end the run while the PR is red or has an unresolved thread, which blocks both the merge and the approval.

   Do not merge, and do not remove the branch or the worktree. The user validates and merges.
