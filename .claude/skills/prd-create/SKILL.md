---
name: prd-create
description: Write a new PRD with the user, as a GitHub issue whose body is the PRD. Use when the user wants to plan a feature, asks for a PRD, or names an issue to turn into one. It writes no code and commits nothing; prd-start begins the work on a PRD that exists.
user-invocable: true
---

# PRD Create

Write a PRD with the user, into a GitHub issue. The issue body is the PRD, so nothing is written to the repository: no commit, no branch, no PR. Read [`issue-prd.md`](../prd-start/issue-prd.md) first; it has the body template, what the body may not contain, and how to edit it safely.

## Step 1: Understand the feature

Ask the user what the feature is and which problem it solves. Settle that before you create anything.

## Step 2: Create the issue first, or use the one named

Create the issue right away, so that the discussion has a number and a place to live. The title is `PRD: <feature name>`, and the first body holds the priority, the date and one or two sentences each under `## Problem` and `## Solution`. Write that body to the file below with your file-writing tool first:

```bash
mkdir -p .dot-agent-deck
gh issue create --title "PRD: <feature name>" --label PRD --body-file .dot-agent-deck/prd-new-body.md
```

If the `PRD` label does not exist, create it and retry: `gh label create PRD --description "Product Requirements Document" --color 0052CC`.

**If the user names an existing issue**, typically one with the `PRD` label and only a stub body, keep its number, start the discussion from its current body, and add the `PRD` label if it is missing. **If someone without write access opened it**, do not write the PRD there, because `prd-source.sh` never accepts it: create a new issue and link the original from it.

## Step 3: Work through the sections, writing as you go

Go through the template's sections with the user, and write each one into the body once it is agreed ([`issue-prd.md`](../prd-start/issue-prd.md#editing-the-body)), so that a session that ends early loses nothing. Cover:

- what changes for the user, from start to finish, and which existing features must keep working as they do;
- what is in scope, what is out, and any constraint the PRD exists to enforce;
- which docs change, and how success will be measured and tested;
- dependencies and risks.

Question unclear answers and assumptions instead of writing them down.

**Milestones:** 5 to 10, each a testable outcome that a user or a reviewer could confirm, in an order that delivers value step by step. "Export works from the desktop app" is a milestone; "write a test for function X" is not. Include one for tests, and one for documentation when the feature is user-facing.

**Technical design does not go in the body.** When the user settles a design choice (files, types, an architecture), record it in a `### PRD decision` comment, and any other design note in a `### PRD progress` comment. The body gets only what it changes for the user.

## Step 4: Confirm it reads as a PRD

```bash
bash .claude/skills/prd-start/prd-source.sh <n>
```

It must print `SOURCE=issue`. Otherwise `REASON=` names what is missing. `/prd-queue` applies the same check, so nobody can start a PRD that fails it.

## Step 5: Hand off

Give the user the issue URL and say that nothing needs committing. `/prd-start <n>` starts the work, now or later, and `/prds-get` and `/prd-queue` will find the PRD until then. Do not start it unless they ask.
