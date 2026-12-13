---
name: prd-close
description: Close a PRD that is already implemented or no longer needed
user-invocable: true
---

# Close PRD

Close a PRD that is already implemented (in previous work or external projects) or is no longer needed. This workflow records why and closes the GitHub issue.

**Where the PRD lives.** A PRD is its GitHub issue (issue #1591), and closing it is closing the issue with a closing comment: **no file move and no commit**. `bash .claude/skills/prd-start/prd-source.sh <n>` says whether the issue is a PRD, and [`../prd-start/issue-prd.md`](../prd-start/issue-prd.md) has the issue conventions.

## When to Use This Command

**Use `/prd-close` when:**
- ✅ PRD functionality is already implemented in a separate project or previous work
- ✅ PRD is no longer relevant (superseded, requirements changed, out of scope)
- ✅ PRD requirements are satisfied by existing functionality
- ✅ No new code implementation is needed in this repository

**DO NOT use `/prd-close` when:**
- ❌ You just finished implementing the PRD (use `/pr-create` instead)
- ❌ PRD has active implementation work in progress
- ❌ There are uncommitted code changes that need to be part of a PR

## Usage

```bash
# Interactive mode - will prompt for PRD number and closure reason
/prd-close

# With PRD number
/prd-close 20

# With PRD number and reason
/prd-close 20 "Already implemented by PRs #<a> and #<b>"
```

**Note**: If any `gh` command fails with "command not found", inform the user that GitHub CLI is required and provide the installation link: https://cli.github.com/

## Workflow Steps

### Step 1: Identify PRD and Reason

**If PRD number not provided:**
- Check conversation context for recent PRD discussion
- Check git branch for PRD indicators (e.g., `feature/prd-X`)
- If unclear, prompt user for PRD number

**Closure Reason Categories:**
- **Already Implemented**: Functionality exists in external project or previous work
- **No Longer Needed**: Requirements changed, out of scope, or superseded
- **Duplicate**: Another PRD covers the same functionality
- **Deferred**: Moved to future version or different project

**Required Information:**
- PRD number
- Closure reason (brief description)
- Implementation reference (if already implemented): link to repo, PR, or documentation

### Step 2: Read and Validate PRD

Locate it with `bash .claude/skills/prd-start/prd-source.sh [number]`, then read it: the issue body and its collaborator comments for `SOURCE=issue`. For `SOURCE=none` the issue carries no PRD; closing it is then an ordinary issue close, which this skill can still do through Step 3, but say so to the user.

**Validation checks:**
- [ ] PRD exists and is readable (its issue)
- [ ] Confirm with user that this PRD should be closed
- [ ] Verify closure reason makes sense given PRD content
- [ ] Ask user for implementation evidence (if "already implemented")

**Present PRD summary to user:**
```markdown
## PRD #X: [Title]
**Status**: [Current Status]
**Created**: [Date]

**Summary**: [Brief description of what PRD requested]

**Proposed Action**: Close as [reason]
**Implementation Reference**: [If applicable]

Proceed with closure? (yes/no)
```

### Step 3: Close It

No branch and no commit.

1. **Post the closure comment.** Write it to `.dot-agent-deck/prd-[number]-comment.md` with your file-writing tool and post it with `gh issue comment [number] --body-file .dot-agent-deck/prd-[number]-comment.md` ([`../prd-start/issue-prd.md`](../prd-start/issue-prd.md), "Comments"). The template:

   ```markdown
   ### PRD closed — [YYYY-MM-DD]

   [Detailed explanation of why PRD is being closed]

   ### [If "Already Implemented"]
   **Implementation Details**

   This PRD requested [functionality]. **All core requirements are satisfied** by [implementation reference].

   | Requirement | Implementation | Status |
   |-------------|----------------|--------|
   | [Requirement 1] | [Where implemented] | ✅ Complete |
   | [Requirement 2] | [Where implemented] | ✅ Complete |

   **Implementation Reference**: [Link to project/repo/PR]

   [If there are gaps]
   **Not Implemented** (deferred or out of scope):
   - [Feature X] - [Why not needed or deferred]

   ### [If "No Longer Needed"]
   **Reason for Closure**

   [Explain why requirements changed, what superseded this, or why it's out of scope]

   **Alternative Approach**: [If applicable]
   [What replaced this PRD or how needs are met differently]

   **PRD**: this issue's body
   ```
2. **Close the issue with the reason that matches**:
   ```bash
   gh issue close [number] --reason completed          # Already Implemented
   gh issue close [number] --reason "not planned"      # No Longer Needed / Deferred
   gh issue close [number] --duplicate-of [other]      # Duplicate
   ```
3. Leave the body as it is. It is the PRD as it stood when it closed, and the closing comment says why.

## Example Scenarios

### Example 1: Already Implemented by Earlier Work

```bash
/prd-close 20 "Implemented by PRs #<a> and #<b>"
```

**Closure Comment:**
```markdown
## ✅ PRD #20 Closed - Already Implemented

This PRD requested exporting a session's history so it can be shared or archived.
**All core requirements are already implemented** by work that shipped under other
issues, in PRs #<a> and #<b>.

| Requirement | Implementation | Status |
|-------------|----------------|--------|
| Export a session's history | PR #<a> | ✅ Complete |
| Choose the export format | PR #<a> | ✅ Complete |
| Export from the desktop app | PR #<b> | ✅ Complete |

**Not Implemented** (deferred, may be a future PRD):
- Scheduled automatic exports
```

### Example 2: Duplicate PRD

```bash
/prd-close 45 "Duplicate of PRD #44"
```

**Closure Comment:**
```markdown
## 🔄 PRD #45 Closed - Duplicate

This PRD covers the same functionality as PRD #44. Consolidating all work
under PRD #44 to avoid fragmentation.

**Action**: Continue work on PRD #44 instead.
```

### Example 3: No Longer Needed

```bash
/prd-close 12 "Requirements changed, out of scope"
```

**Closure Comment:**
```markdown
## ⏸️ PRD #12 Closed - No Longer Needed

After discussion, this approach no longer aligns with project direction.
Requirements have evolved and this PRD is out of scope.

**Alternative Approach**: Using [different solution/approach] instead.
```

## Success Criteria

✅ **Closure comment posted** on the issue
✅ **GitHub issue closed** with the matching reason
✅ **Nothing committed**

## Notes

- **No PR**: closing a PRD is two `gh` calls and touches nothing in the repository
- **Comprehensive documentation**: Ensure issue comment clearly explains closure reason
- **Implementation references**: Link to external projects, repos, or PRs where functionality exists
- **Gap acknowledgment**: Be honest about what's implemented vs. what's missing

