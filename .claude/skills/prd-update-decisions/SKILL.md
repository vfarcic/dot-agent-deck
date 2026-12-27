---
name: prd-update-decisions
description: Update PRD based on design decisions and strategic changes made during conversations
user-invocable: true
---

# PRD Update Decisions

Record in the PRD's issue the decisions made in this conversation that change its requirements, scope or approach, including those no code reflects yet. This needs no commit.

## Step 1: Find the PRD

Find it as [`prd-start`](../prd-start/SKILL.md) Steps 0, 1 and 1b say. On `SOURCE=none`, say why, suggest `/prd-create <n>` and stop. Read the body and the collaborator comments.

## Step 2: Collect the decisions

Go through the conversation for anything the user settled that differs from the PRD or that the PRD leaves open: scope added, deferred or dropped, a requirement or a workflow changed, a technical approach chosen, a risk accepted. An idea that was only discussed is not a decision. Show the user the decisions and the sections each one changes before you write.

## Step 3: Record each one in two places, in this order

[`issue-prd.md`](../prd-start/issue-prd.md) has the commands for both.

1. **The record, as a comment.** Post one `### PRD decision — YYYY-MM-DD` comment per decision, with:
   - **Decision**: what was decided;
   - **Rationale**: why;
   - **Impact**: what it changes in the requirements, scope, approach or risks, including names the user sees and constraints the PRD enforces;
   - **Owner**: who made or approved it.
2. **The plan, in the body.** Add the decision's one-line summary to `## Decisions`, linking the comment. Then change **every** section the decision affects, so that none still requires what it removed: Problem and Solution, Scope, Success Criteria, Milestones (add, change, reorder, defer with `[~]` or remove), Risks and Dependencies.

A decision about code only goes in its comment. The body changes when the decision changes what the user gets or a constraint the PRD enforces ([`issue-prd.md`](../prd-start/issue-prd.md#the-body)).
