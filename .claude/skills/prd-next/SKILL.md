---
name: prd-next
description: Analyze existing PRD to identify and recommend the single highest-priority task to work on next
user-invocable: true
---

# PRD Next

Recommend the one task of a PRD to work on next, and work out its design once the user agrees.

## Step 1: Find and read the PRD

Find the PRD as [`prd-start`](../prd-start/SKILL.md) Steps 0, 1 and 1b say, and stop on `SOURCE=none`. Unless this conversation already covers it, read the body and the collaborator comments, which hold the progress and the decisions so far.

## Step 2: Establish what is left

Skip this when the conversation already shows where the PRD stands. Otherwise compare the unfinished milestones (`[ ]`; `[~]` is deferred, `[!]` is blocked) with the code and the tests, and look for work that is half done. A checkbox is a claim to verify.

## Step 3: Recommend one task

Prefer the task that unblocks the most other work or settles the largest uncertainty, and whose dependencies are done. Present only that one, with:

- why it comes first, and what it unlocks;
- what is already in place that makes it ready;
- how you will know it is done.

Ask whether to work on it, and wait for the answer.

## Step 4: Design

Once the user agrees, go through the approach with them: what is built or changed, how it connects to the existing code, how it is tested, and which decisions are still open.

**Agreeing to the task is not a request to implement it.** The user implements it, unless they ask you to. `/prd-full` is such a request: there you implement the task in the same turn.

## Step 5: Once the task is implemented, stop

**Do not update the PRD yourself**, neither its body nor its comments. Say that the task is implemented and that `/prd-update-progress` records the progress and commits the work, then stop.
