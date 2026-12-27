---
name: prd-update-progress
description: Update PRD progress based on git commits and code changes, enhanced by conversation context
user-invocable: true
---

# PRD Update Progress

Record in the PRD's issue what has been completed, then commit the implementation work. The PRD update itself needs no commit: checkboxes are ticked in the issue body, and the progress note is a comment ([`issue-prd.md`](../prd-start/issue-prd.md)).

## Step 1: Find the PRD

Find it as [`prd-start`](../prd-start/SKILL.md) Steps 0, 1 and 1b say. On `SOURCE=none` there is nothing to update: say why and stop. Read the body and the earlier progress in the collaborator comments.

## Step 2: Establish what was done

Start from this conversation. Where it does not settle the matter, read the commits and the diff of this branch against `origin/main`, and the uncommitted changes.

Then go through **every** unchecked item in the body, not only those you worked on:

- **Mark an item complete only on direct evidence.** A testing item needs a test run, a documentation item needs its examples and links checked, and a success criterion needs its measurement. Code that exists does not prove any of these.
- **Note a divergence**: work the plan does not mention, a requirement that changed, or an approach that differs from a recorded decision.

## Step 3: Confirm with the user

Show the items you propose to tick with the evidence for each, what stays open and why, and the divergences. Say what you could not verify, and do not call the PRD complete while an item is open. Wait for confirmation, and apply only what the user accepts.

## Step 4: Update the issue

1. **Tick the confirmed checkboxes in the body**, as [`issue-prd.md`](../prd-start/issue-prd.md#editing-the-body) says, and leave the rest alone.
2. **Check the names and constraints the body carries**, meaning commands, flags, config keys, keybindings and the constraints the PRD enforces, against the implementation, and correct any that changed.
3. **Post one `### PRD progress — YYYY-MM-DD` comment** with the completed items and their evidence (commits, files, tests named), and what remains.
4. **Record each divergence as a decision**, with its own `### PRD decision` comment and the change to the body, as [`/prd-update-decisions`](../prd-update-decisions/SKILL.md) does.

## Step 5: Commit the implementation work

Skip this when there is nothing to commit.

1. Run `cargo xtask affected-checks --run` (CLAUDE.md rules 2 and 5), and fix whatever it reports. Do not commit while it fails.
2. Stage the files of this work **by path, never `git add .`**, including the files the gates reformatted. Read `git status` and leave out scratch files, `.dot-agent-deck/` notes and other agents' changes.
3. Commit with the PRD in the message: `feat(prd-<n>): <what was implemented>`.

Do not push unless the user asked for it.

## Step 6: Say what comes next

- **Items remain:** suggest clearing the conversation and running `/prd-next`.
- **Every item is done:** suggest clearing the conversation and running `/pr-create` with `Closes #<n>` in the PR body (a PR that ships only part of the PRD says `Refs #<n>`). The merge closes the issue, and nothing else has to be archived.
