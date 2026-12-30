# Why the review queue and the cleanup skill say what they say

[`pr-review-queue`](../../.claude/skills/pr-review-queue/SKILL.md) and [`code-cleanup`](../../.claude/skills/code-cleanup/SKILL.md) state their rules without the stories behind them. The stories, dates and measurements are here, for a maintainer weighing whether a rule still earns its place. [`dispatcher-mode.md`](dispatcher-mode.md#incidents-behind-the-dispatch-skills-rules) has those behind the other dispatching skills, and [`merge-procedure-history.md`](merge-procedure-history.md) those behind the pull request and merge skills.

## The review queue

### What it selects

- **`CHANGES_REQUESTED` excludes someone else's PR, not only an unresolved thread.** On 2026-08-12, #471 had changes requested, one thread and none unresolved, so a test of threads alone admitted it. #504 had the decision with no thread at all.
- **The runner's own PRs with open feedback are in.** Of 11 PRs open on 2026-08-12 the rule admitted 9. A queue that looked only for PRs to verify would have admitted 3 and hidden six of the runner's own, each with feedback nobody had answered.
- **Bots.** The old text said that a bot's PR should not be excluded while its query excluded it. Issue #3041 made the query match. No bot-authored PR among the 60 closed before 2026-08-12 had carried a review thread, so neither form had mattered yet.
- **Assignees and requested reviewers are only shown.** `CODEOWNERS` requests leave out the author, and GitHub does not let an author review their own PR, so a filter on either would drop the runner's PRs. That is acceptable while a person reads the list and there are two maintainers. If the skill runs unattended, or there are more maintainers, "unassigned" stops meaning "either of us could take it" and the fields have to become part of the rule.
- **The re-check before each dispatch.** In the session the skill came from, one PR closed at listing time was reopened later and two were merged between listing and review. #390's six unresolved threads cleared in an afternoon.

### What a stale base costs

`/verify-pr` fetches the PR and `origin/main` itself, so the reviewed code is current whatever the unit was cut from. The unit's own `CLAUDE.md` and skill copies are not: in the 30 days to 2026-08-30, 24 commits touched `CLAUDE.md` and 13 touched `verify-pr`.

### Whether a unit is alive

- **Modification time lies.** While the skill was being written, its own worktree had 12 live processes inside it and a directory time 703 minutes old. Two other units read as dead that way were both running. #465 and #471 were nearly dispatched twice, and only the operator's memory stopped it.
- **The empty-path guard.** With an empty worktree path the pattern becomes `/*`, which matched 250 processes on one box, so every PR looked claimed.
- **Two spellings of a unit's name** exist, with and without the date. The earlier probe looked only at the first branch it found, so a dead `verify-pr-<n>` could hide a live `verify-pr-<n>-<MMDD>`. It now looks at each.
- **No branch is not "never verified".** With no `verify-pr` branch left, nine checkouts of finished verifications were still on disk.

### The task's permissions

- **Push permission follows authorship** because the queue already knows who wrote the PR. A conditional permission would leave the agent to judge whether the condition holds, and with "never push to someone else's branch" there is nothing to judge.
- **The scope of a push names `cargo fmt`** because a tidy-up is the edit an agent is likeliest to think obviously allowed, and it rewrites the most lines.
- **The gate before a push shows a diff from the PR's proposed head, in the PR's own checkout.** From the wrong worktree the diff is nearly empty, and from the base it shows the whole PR. Either way the user would approve something they had not seen.
- **Say-so is typed in the unit's own pane** because the task files are written right after the user answers "how many", and that answer could be read as consent for the batch.
- **Replies on the runner's own review threads need no say-so** (the maintainer's answer to issue #2114, Q3), because a thread left open blocks both the merge and the agent reviewer. The shape is chosen without asking by the same issue's Q6.
- **`PERMISSIONS` stays in every task** although the rest of the unit's instructions became a section of the skill in issue #3041. It is the boundary between the unit's instructions and text written by a stranger, so it does not depend on the unit reading a second file.
- **Closing references.** #818 tracked a red lane across several families of tests. PR #837 fixed one of them and got it right: it closed #832 and only referred to #818.

### Reports and leftovers

- **No agreed report file.** It was considered and rejected: a file adds a path to agree on, cleanup nobody owns, and a second copy that can disagree with the pane.
- **`worktree reclaim` keeps the worktree of a unit that only verified**, because its branch has no PR. Dispatch branches that did open one are collected once it merges.
- **Finished units are closed without asking** by the maintainer's decision of 2026-12-28 (issue #3059), as issue and cleanup units already were. One still waiting for say-so stays open, because that say-so counts only when typed in its pane.
- **Batch size.** Concurrent e2e suites produce failures of their own: issue #415 measured 6 to 7 of 40 files failing in parallel and none at `-j 1`.

## Code cleanup

### Policy

- **The tests mode stops at the PR** because the maintainer did not yet trust its judgement of coverage (2026-10-04). To change that, edit the mode table and "Finishing" in the skill.
- **The instructions mode merges a `CLAUDE.md` change.** Until the maintainer's decision of 2026-12-13 (issue #2793) a sensitive file stopped it.
- **The instructions mode shortens before it moves** since issue #3041. Before that it only moved evidence out of `CLAUDE.md` (issue #905), while the skills and role prompts grew to about 100,000 and 4,800 words. The same issue added `.dot-agent-deck.toml` to its files and a size limit to each instruction file.
- **The instructions draw favours the files agents load** (the maintainer's decision of 2026-12-28, issue #3059). By size alone about nine draws in ten landed in `docs/develop/`. Counting the other files eight times made it about half; the factor is `LOADED_WEIGHT` in `pick-area.sh`.
- **The frequency guard** exists because a day of several short dispatch runs sent three units after each, over code the last ones had just read.
- **Manifests belong to the code mode** since issue #1819, because that is where a dependency finding is fixed.
- **The `dot-ai-*` skills belong to the instructions mode** because syncing from `dot-ai` has stopped (PRD #1666).

### Tools

- **Copy-paste detection is not wired in.** On 2026-10-22 `jscpd` found three clones in the Rust and TypeScript, 0.09% of the lines.
- **The first false positives** were the `toml` dependency of `xtask/site`, used through a `#[path]`-shared file that cargo-shear 1.14.0 did not follow (1.14.1 does, so PR #3096 removed that entry), and the Playwright and screenshot entry points knip does not find.
- **What a mutation run costs.** On 2026-10-22 one function of `src/osc52.rs` gave 39 mutants, and each of the two runs took about 41 minutes on the dev box. On 2026-10-27 `cargo mutants -j 5` drove the shared box's load to 80, mostly disk wait.
- **False kills on macOS (issue #2183, PR #2287).** Lib tests that launch fresh executables can time out on the first-launch scan. Deleting an arm of `DashboardConfig::get_field` read as caught by seven `hook_binary` and `opencode_manage` tests and by nothing in `config`. The wrapper took 6 to 10 minutes per mutant there because it built every target, and `cargo mutants … -C --lib` about 70 seconds.
