---
name: worktree-prd
description: Create a git worktree for PRD work with a descriptive branch name. Infers PRD from context or asks user.
user-invocable: true
---

# Create a Git Worktree for a PRD

## Step 1: Identify the PRD

Take the number from the conversation ("PRD 353", "PRD #353", "prd-353"). If it is not there, ask the user.

## Step 2: Create the worktree

Run this from the repository root. Pass a title only to override the issue's own title, which otherwise names the branch:

```bash
bash .claude/skills/worktree-prd/create.sh <n> ["<title>"]
```

The script fetches `origin` and creates the branch `prd-<n>-<slug>` from `origin/<default branch>`, in the sibling directory `../<repo>-prd-<n>-<slug>`. It does not move the local `main`.

## Step 3: Copy the local settings

`.claude/settings.local.json` is not tracked, so copy it if it exists, and skip this silently if it does not:

```bash
cp .claude/settings.local.json <worktree_path>/.claude/settings.local.json
```

## Step 4: Report the result

- **`SUCCESS=true`**: report `BRANCH_NAME` and `WORKTREE_PATH`, and suggest `cd <worktree_path>`. If `PRD_SOURCE=none`, also say that the issue is not a PRD to work on yet, so `/prd-start` will stop at its Step 1b until `/prd-create <n>` writes one.
- **`ERROR=true`**: show the errors and ask the user how to proceed.
