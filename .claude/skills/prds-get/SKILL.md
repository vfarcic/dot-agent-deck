---
name: prds-get
description: "Fetch all open GitHub issues from this project that have the 'PRD' label"
user-invocable: true
---

# Get All PRDs

List the open PRDs. A PRD is its GitHub issue ([`issue-prd.md`](../prd-start/issue-prd.md)).

1. **Fetch them:**

   ```bash
   gh issue list --label PRD --state open --limit 300 --json number,title,url,labels,assignees,createdAt,updatedAt
   ```

2. **Check whether each one is a PRD yet:** `bash .claude/skills/prd-start/prd-source.sh <n>` prints `SOURCE=issue`, or `SOURCE=none` with a `REASON=`. Keep the `none` rows and show them as "no PRD yet: `/prd-create <n>`", because a stub is still a planned PRD.
3. **Present them grouped by what they change for the user**, each with its number, title, link, creation and update dates, assignees, and whether it carries `in-progress` (claimed) or `decision-needed` (waiting for the user's answer).
4. **Suggest what to do next**: which PRD to start, judged by its dependencies and impact, which ones could run in parallel, and which need the user's attention first.
