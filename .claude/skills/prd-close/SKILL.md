---
name: prd-close
description: Close a PRD that is already implemented or no longer needed
user-invocable: true
---

# PRD Close

Close a PRD that needs no more work here, with a comment that says why. Closing it is closing its issue: no commit, no branch, no PR.

**Use it when** earlier work or another project already does what the PRD asks, or when the PRD is superseded, a duplicate, deferred or out of scope.

**Do not use it when** you have just implemented the PRD (`/pr-create` with `Closes #<n>` closes it on merge), or while work on it is in progress or uncommitted.

Usage: `/prd-close [<n>] ["<reason>"]`, for example `/prd-close 20 "Already implemented by PRs #<a> and #<b>"`.

## Step 1: Establish the PRD and the reason

Take both from the arguments, the conversation or the branch name, and ask for what is missing. For a PRD that is already implemented you also need the evidence: the PRs, commits or project that did it.

## Step 2: Read it and confirm

Run `bash .claude/skills/prd-start/prd-source.sh <n>`, then read the body and the collaborator comments ([`issue-prd.md`](../prd-start/issue-prd.md#comments)). `SOURCE=none` means the issue is not a PRD to work on, and `REASON=` says why. If it is still open, Step 3 can close it as an ordinary issue, but tell the user so.

Check the reason against what the PRD asks for, requirement by requirement when it is "already implemented". Then show the user the PRD's title, what it asked for, the reason and the evidence, and ask before closing. A run that is told not to wait (`/prd-full`, a dispatched unit) goes on without the answer.

## Step 3: Close it

1. **Post the closing comment** as [`issue-prd.md`](../prd-start/issue-prd.md#comments) says. It starts `### PRD closed — YYYY-MM-DD` and carries:
   - why the PRD is being closed;
   - **already implemented**: a table of requirement and where it is implemented, and a list of what was not implemented and why that is acceptable;
   - **no longer needed, deferred or duplicate**: what changed, and what replaces it or covers the need.
2. **Close the issue with the matching reason:**

   ```bash
   gh issue close <n> --reason completed          # already implemented
   gh issue close <n> --reason "not planned"      # no longer needed, or deferred
   gh issue close <n> --duplicate-of <other>      # duplicate
   ```
3. **Leave the body as it is.** It is the PRD as it stood when it closed.
