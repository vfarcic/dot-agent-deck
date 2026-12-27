# The review tooling: the two review apps and the agent reviewer

> **Developer / maintainer reference.** Not published. Read it before you change a review app's configuration (`.pr_agent.toml`, `greptile.json`), how the skills wait for a review (`wait-reviews.sh`, `reviewers.json`), or the agent reviewer (`.github/workflows/pr-review*`, `.github/scripts/pr_review_*.py`, `.github/pr-review-rubric.md`). To get a pull request reviewed, use [`pr-create`](../../.claude/skills/pr-create/SKILL.md) and [`merge-pr`](../../.claude/skills/merge-pr/SKILL.md). What the reviewer's vote means for a merge is in [`governance.md`](governance.md#the-automated-reviewer).

## The two review apps

**Both apps stay, and Qodo is the primary one** (decided 2026-10-24, [issue #1256](https://github.com/vfarcic/dot-agent-deck/issues/1256#issuecomment-6374535456)). Over 45 pull requests Qodo raised 81 valid findings, 66 of which Greptile did not, and Greptile found 5 P1-class defects that Qodo missed. CodeRabbit is not active here, so a wait for it never ends.

| | Qodo (`qodo-code-review[bot]`) | Greptile (`greptile-apps[bot]`) |
|---|---|---|
| Reviews | every push, a merge-only one and a bot's included | once, when the pull request opens |
| Why | no quota here | a monthly quota: `triggerOnUpdates: false` in `greptile.json`, because re-reviews used up the month |
| Signal that it finished | its "Code Review by Qodo" issue comment, once settled (below). **It creates no check-run.** | its summary issue comment, which opens with `<!-- greptile_summary -->`. The `Greptile Review` check-run sits on the opening commit, so it disappears from `gh pr checks` after a push. |
| Findings | medium and above inline; the informational tier only in that comment | inline, with a summary comment |

- **Silence from Greptile usually means the quota is used up.** It then creates no comment and no check-run, which looks the same as an uninstalled app. Check its dashboard before you conclude that the integration broke.
- **Qodo trims its comment on a large pull request** ("Comment size exceeded"); the full list is then only in its web app.
- **After `gh pr update-branch`, Qodo may list findings in code the pull request did not touch** as new summary items. They open no thread and are not the pull request's.
- **A review object is not evidence that Qodo ran, and its absence is not evidence that it did not.** It submits one only when it has inline findings.
- **Read `original_commit_id` on an inline comment, never `commit_id`.** GitHub moves `commit_id` to the current head while the comment still applies, so an old finding looks like a review of a commit its author never saw (issue #1270).

`.pr_agent.toml` keeps Qodo from disturbing what the other tools read: it never edits the pull request body, and it keeps the informational tier out of the inline comments, because each inline comment is a thread that blocks the merge. It also makes Qodo review pull requests from bots, which PR-Agent skips by default; without that a Renovate pull request never gets an independent review (issue #1286). Qodo reads the file from the default branch, so a change applies only to pull requests opened after it merges.

**To drop or replace an app**, change its config file, uninstall it, and update its entries in: `.claude/skills/pr-create/reviewers.json`; `unanswered-findings.sh` beside it; `DENY_PATHS`, `DENY_PRECEDENCE`, `INDEPENDENT_REVIEWERS`, `SUMMARY_SETTLE_SECONDS` and `REVIEW_AND_SUMMARY_TITLES` in `.github/scripts/pr_review_common.py`; `DENY_REASONS` in `pr_review_vote.py`; the rubric; and this page.

## When a Qodo review is finished

`wait-reviews.sh` decides this for the skills, from the numbers in `reviewers.json`. The agent reviewer's gate, `independent_review_at` in `pr_review_common.py`, applies the same rule.

**The commit Qodo's comment names is not enough.** Qodo edits one comment in place, and on a later push it points the comment at the new head before it has finished reviewing that head. Over 150 pull requests, 130 of its 340 inline findings arrived 47 to 714 seconds after the comment first named their commit (issue #2507). Nothing in the body tells the two states apart. A code review comment that names the head therefore counts once one of these holds:

- Qodo has posted an inline finding, not a reply, whose `original_commit_id` is the head, because a head's findings arrive in one batch;
- the comment was never edited and is one minute old, because the first review is posted in one step;
- its last edit is 15 minutes old. The longest gap seen before findings arrived was 664 seconds.

A push that brings no finding therefore costs about 15 minutes, and the wait is bounded at 40.

**The "PR Summary by Qodo" comment is not the review, with one exception.** After a push that leaves the diff unchanged, such as a rebase, Qodo may name the new head only there (issue #3000). The summary stands in when no code review comment names the head, the summary names it and has been unedited for 15 minutes, a code review comment names an older commit, and the pull request's diff is the same at both commits. "The same" allows only line numbers to move. A rebase that changed the lines around an edit fails the test, and the wait then runs to its bound. The rule is strict because Qodo's summary has named a head whose code review had failed, and heads whose changed diff it reviewed up to 44 minutes later. What it can still miss is an edit moved between two places with identical context, in a push that also changes that file's base.

**The gate is stricter than the wait script in two ways:** it recognises each comment by its heading rather than by text anywhere in the body, and the older code review comment must itself have settled. So `wait-reviews.sh` can print `DONE=Qodo` before the gate accepts the same head.

**The numbers and titles exist twice on purpose.** `.claude/` is not in `DENY_PATHS`, so if the gate read `reviewers.json`, a pull request the agent may approve could relax the gate its own approval rests on. `the_settle_rule_matches_the_wait_scripts_registry` in `xtask/linkage-check` fails when the copies differ. `xtask/linkage-check/src/review_wait.rs` tests the wait script against an offline `gh`.

## The agent reviewer's parts

`pr-review-batch.yml` selects pull requests (`pr_review_select.py`), calls the agent once for each (`pr-review.lock.yml`, generated from `pr-review.md`, with the criteria in `pr-review-rubric.md`), and casts the vote in a separate job (`pr_review_vote.py`).

**The agent never holds a credential that can approve.** It writes a verdict comment. The vote job holds the App token and checks the head, the required checks, the verdict's author and the independent review again. That bounds what an injected agent could do; it does not make a verdict safe, because a diff that talks the agent into `APPROVE` is approved.

**Runs go one at a time, in order** (`queue: max`), so that two votes cannot race and a head is not reviewed twice.

## What the agent cannot see, and must not fetch

gh-aw withholds content from authors without write access to the repository. On a pull request such an author opened, the agent's read of the issue comments comes back as an **empty list and not an error**, so Qodo's comment is invisible to it (issue #1629). Of the authors reviewed here, that applied to Renovate only when it was last checked (2026-11-04).

- **The selector tells the agent whether an independent review covers the head**, from the unfiltered API: the reviewer and the kind of artefact. An empty read is therefore not reported as a missing review.
- **The filter is the trust boundary, and the agent does not fetch what it withholds** (issue #1847, decided 2026-11-04). The coverage line carries no URL and no id, because the agent once used an id to read a withheld comment, and gh-aw flagged that as prompt injection. The rubric names the only three reads the agent uses for an independent review, each with `--paginate`: the `issues/<n>/comments`, `pulls/<n>/reviews` and `pulls/<n>/comments` lists. Everything else that returns a withheld artefact is forbidden, including GraphQL (`gh pr view --json comments`), a read by id, the timeline, and a direct HTTP request, authenticated or not.
- **That is an instruction to the model and not an enforced boundary.** The agent can run `gh api` and has used `curl`, `python3`, `git` and WebFetch, and the firewall allows `github.com` and `api.github.com`. Tests in `xtask/linkage-check/src/pr_review_verdict.rs` check that the coverage line has no URL and that the rubric's sentences are still there; they cannot check what the agent does.
- **`trusted-users` would not help today.** `pr-review.md` sets `mode: gh-proxy`, and gh-aw builds that proxy's policy without the trusted list (read at v0.86.2, and again at v1.5.6 on 2026-12-26). Compiling without the proxy would leave the agent's `gh pr view` and `gh pr diff` unfiltered, which is a wider change than the one decided.
- **Before you upgrade gh-aw, check the diffs.** Its documentation at v1.5.6 says that a pull request's diff has `none` integrity whoever wrote it, so under the `approved` level an upgrade could withhold the diffs this reviewer reads.

## Renovate pull requests

**The agent approves a Renovate pull request on its own read of the whole diff** (issue #3031, requested by the maintainer on 2026-12-26). Before that, every update `renovate.json` holds for review waited for the maintainer, because the agent could not read Qodo's comment.

- **Still required:** an independent review of the head, and every thread resolved.
- **Added:** the agent lists every changed file in `covered_paths`, and the vote job refuses an `APPROVE` whose list, together with earlier verdicts at that head, leaves a file out. It checks that the list is complete, not that the files were read. The agent also checks what the hold on that package protects, such as version pins that move together, breaking majors and exact pins.
- **Given up:** the agent does not judge findings that appear only in Qodo's comment, and release notes written outside this repository now bear on a verdict that can approve.
- **Still for a person:** a change to `actions/download-artifact` or `actions/upload-artifact` in `release.yml`. Those run beside the Apple signing key. The vote job casts no approval on such a change, whatever the verdict says (`changes_signing_job_actions`).

`INTEGRITY_FILTERED_AUTHORS` in `pr_review_common.py` names the authors this applies to. The rubric's section is written for dependency updates, so read it before you add another author.

## Regenerating the gh-aw files

`.github/workflows/pr-review.lock.yml` is generated from `pr-review.md` by the `gh aw` compiler, a `gh` extension that this repository does not pin elsewhere. Install the release the lock names: `gh extension install github/gh-aw --pin v0.86.2`. Check `gh aw --version` first, and name the version in the commit.

- **`gh aw compile pr-review`** regenerates that lock only.
- **When the `gh aw` version changes, run a bare `gh aw compile`.** It also regenerates `agentics-maintenance.yml`, which closes the failure reports gh-aw files once they expire (`maintenance.action_failure_issue_expires` in `aw.json`).
- **Do not edit the pins in a lock by hand.** A Renovate bump inside a generated file once broke every agent job.

`xtask/linkage-check/src/gh_aw_lock_consistency.rs` fails when a lock's pins and its manifest disagree, or when the maintenance workflow is missing or pins another release. Its header describes the traps.
