# Governance: maintainers and the protected `main`

> **Developer / maintainer reference.** Not published. Read it to learn how a change reaches `main`, what the agent reviewer does and refuses, what each bypass is for, or how to change, lift or restore the protection. To open a pull request use [`pr-create`](../../.claude/skills/pr-create/SKILL.md), and to merge one use [`merge-pr`](../../.claude/skills/merge-pr/SKILL.md). The review apps and the reviewer's internals are in [`automated-review.md`](automated-review.md).

## The model

`main` is protected by a repository ruleset named `main-protected`. A change written by hand reaches `main` through a pull request that an actor other than its author approves. That actor is normally the agent reviewer, `dot-agent-deck-reviewer[bot]`: its approval is the approval, and no maintainer review needs requesting ([decided 2026-11-29](https://github.com/vfarcic/dot-agent-deck/issues/2114#issuecomment-7254845348)).

Two bypasses reach `main` without an approval, and each has one purpose:

| Bypass actor | Mode | What it is for |
|---|---|---|
| Repository role `admin` (id 5) | `always` | The two release workflows push to `main` under an admin PAT ([Why the release workflows push directly](#why-the-release-workflows-push-directly)) |
| The Renovate app (id 2740) | `pull_request` | Renovate merges its automerge updates; it cannot push directly ([Renovate and automerge](#renovate-and-automerge)) |

**The admin bypass also covers the owner's own hands.** A direct push, or a merge of an unapproved pull request, by an admin succeeds; a push only prints `remote: Bypassed rule violations`. Nothing but the rule stops it. **Never merge your own unapproved pull request, and never push to `main`.** [Making the gate bind the owner too](#making-the-gate-bind-the-owner-too) is the stricter arrangement.

**A gate needs a second approving actor.** Nobody can approve their own pull request, so with one collaborator and no reviewer every merge would be a bypass. If the agent reviewer is ever retired, this has to be solved first.

## What is gated

Read the live rules rather than trusting this table: `gh api repos/vfarcic/dot-agent-deck/rules/branches/main`. Verified 2026-12-27:

| Rule | Setting | Effect |
|---|---|---|
| Approving reviews | 1, from an account with write or admin permission | The author's own does not count |
| `dismiss_stale_reviews_on_push` | `true` | A pushed commit voids the approval |
| `required_review_thread_resolution` | `true` | One unresolved review thread blocks the merge |
| Required checks | `build`, `build-macos`, `build-windows`, `security`, `e2e-deterministic` | Each must pass or be skipped |
| `strict_required_status_checks_policy` | `false` | A branch may merge while it is behind `main` |
| `require_code_owner_review`, `require_last_push_approval` | `false` | Neither is a gate |
| Deletion and force push | refused | |

- **A classic branch-protection rule also exists on `main`.** It requires no reviews and no checks; it only refuses force pushes and deletion, and not for admins (`gh api repos/vfarcic/dot-agent-deck/branches/main/protection`).
- **Only objective checks are required.** `Greptile Review` is left out on purpose: waiving a finding is a legitimate approval, and requiring the reviewer would turn advice into a veto.
- **A job skipped by its own `if:` counts as passed.** `build-macos` is skipped on pull requests, so `main`'s run after the merge is the first macOS test of a change. A Renovate pull request that touches only the devbox or only the flake files skips the Rust jobs.
- **A check that never reports blocks the pull request forever**, with nothing red to fix. That happens to a fork whose workflows never ran (#416). Look for such pull requests before you require another check.
- **`strict` is off** because with many open pull requests it means constant rebasing. The cost is that two pull requests, each green, can break `main` together; it happened twice in two days (issue #1610). `merge-pr`'s [overlap check](../../.claude/skills/merge-pr/SKILL.md#the-overlap-check-before-a-merge) before every merge, and watching `main` afterwards, are what cover it.
- **A broken `main` can turn a pull request red only in a CI run started after the break**, because a run tests the branch merged with `main` as it was when the run's event happened. A push to `main` starts no run on a pull request, so an earlier green check stays green and does not stop a merge onto a broken `main`. Re-running an old run keeps its original merge commit, so it does not test the latest `main`; a new push to the branch does. When several unrelated pull requests fail the same job, look at `main` first.
- **There is no path scoping.** A typo needs a review like a protocol change does, because rulesets cannot match file paths.

## Who counts as a maintainer

GitHub counts an approval only from an account with **write** or **admin** permission, so the collaborator list is what decides. [`MAINTAINERS.md`](../../MAINTAINERS.md) lists the maintainers.

[`.github/CODEOWNERS`](../../.github/CODEOWNERS) is one rule, `* @vfarcic`, and it **routes** review requests; it does not gate. It asks the owner to review a pull request that someone else opens. It names no paths because a path list goes stale silently when files move. When routing seems broken:

- it is read from the base branch, so a pull request that edits it does not benefit from its own change;
- a malformed entry disables it without an error: `gh api repos/vfarcic/dot-agent-deck/codeowners/errors`;
- a draft is not routed until it is marked ready.

## How review is requested, and who merges

- **Request the agent review last.** A pushed commit voids an approval, so settle CI and answer the review apps' findings first. Then: `gh workflow run pr-review-batch.yml -f pr_number=<n> -f dry_run=false`. `dry_run` defaults to `true`, which casts no vote. An `@mention` is not a review request.
- **`gh pr update-branch` was measured not to void an approval** (eight pull requests, 2026-09-07), while a conflict resolved by hand and pushed did. A rebase was not measured. Read `gh pr view <n> --json reviewDecision,reviews` rather than predicting.
- **Resolve every review thread.** An open one blocks the merge button, and the agent reviewer skips a pull request that has one, so it blocks the approval too. Resolve only what you addressed.
- **A green check is not the review.** Findings are in the inline comments and the apps' summary comments. On #286 a passing check accompanied a real P1 that shipped.
- **An agent merges an approved pull request through `merge-pr`, or stops at the pull request for a person. It never arms auto-merge** (decided 2026-11-09), because then nobody checks for overlap or watches `main`.
- **A merge is done when `main`'s CI run for the merge commit is green.** `tag-release.yml` refuses to release a `main` whose run is not. `main-red-backstop.yml` tells the maintainer once `main` has been red for an hour and no agent owns it.

**A person may arm auto-merge**, which is enabled on the repository. Two traps:

- **It does not wait for a check that is not required**, such as `renovate/stability-days` or `Greptile Review`.
- **On an approved pull request it can merge at once.** When only a check that is not required is pending or failing, GitHub reports `UNSTABLE`, and `gh pr merge --auto` treats that as mergeable: it merges on the spot, exits 0, and prints nothing when stdout is not a terminal. `autoMergeRequest` reading `null` afterwards is the sign. #1208 landed inside Renovate's stability window that way (issue #1222). To wait for such a check, poll `gh pr checks <n>` and merge when it passes.

## The automated reviewer

`.github/workflows/pr-review-batch.yml` runs an agent that reads a pull request against [`.github/pr-review-rubric.md`](../../.github/pr-review-rubric.md), and casts a real review as `dot-agent-deck-reviewer[bot]`. It sweeps the open pull requests daily at 05:00 and 17:00 UTC, and reviews one on request. The repository variable `PR_REVIEW_ENABLED` turns it on, and `PR_REVIEW_LIVE` lets it vote. It reaches a real agent with the repository secret `ANTHROPIC_API_KEY`, so agent credentials do reach CI here, although no test credential does.

It works beside two review apps, Qodo and Greptile, which post findings and never vote. **Its question is whether anything is outstanding**: an independent review covers this head, its findings are answered, and this repository's obligations are met. An approval is not a claim that it read every line, except on a Renovate pull request.

**What it does not review:** a draft, a pull request from a fork, one whose author is not in `REVIEW_AUTHORS`, one whose required checks are not green, one with an unresolved thread, one on which someone else requested changes, and a head it already has a verdict for. The run's log gives the reason for each skip.

**What it does with its verdict:**

| Situation | Result |
|---|---|
| `APPROVE`, ordinary paths | It approves |
| `APPROVE`, a path in `DENY_PATHS` (`.github/`, `CLAUDE.md`, `src/daemon_protocol.rs` and others in `pr_review_common.py`) | It approves with a warning and the label `needs-human-eye`, so that a person reads the change. If auto-merge is armed, it casts no vote. |
| `APPROVE`, but no independent review covers the head | No vote. Comment `/review` to ask Qodo for one, then request the review again. |
| `REQUEST_CHANGES` | It requests changes. **When it names a manual obligation, such as the cross-version test, a person has to answer it.** Another push or a green check does not. |
| `INSUFFICIENT` | No vote. A sweep retries once if an independent review covers the head; after that it is for a person. For a diff too large for one pass, add `-f focus_unreviewed=true`, which reviews only what earlier passes at the same head left out. |

It votes at most once per head, and withdraws its own rejection of an older head when its new verdict no longer rejects.

Who may merge a pull request labelled `needs-human-eye` is in [`MAINTAINERS.md`](../../MAINTAINERS.md) and [`merge-pr`](../../.claude/skills/merge-pr/SKILL.md#what-counts-as-not-a-feature).

**The review apps can be silent.** An exhausted quota looks the same as an uninstalled app, so never block a merge on one, and bound every wait. `.claude/skills/pr-create/wait-reviews.sh <n>` does both. [`automated-review.md`](automated-review.md) has the measurements behind it, the reviewer's trust boundary, and how to change or replace any part.

## Renovate and automerge

**Renovate may merge its own updates with no approval, by design.** Eight `packageRules` in `renovate.json` set `automerge: true`: Rust patches, Rust minors of crates at 1.0 or later, devbox packages, GitHub Actions, npm patches and minors, the tool versions read by the custom managers, OpenCode 2.x patches and minors, and the weekly lock file maintenance.

**Why the bypass exists:** Renovate is a GitHub App, so the admin role does not cover it, and a bot cannot approve its own pull request. Without the bypass every automerge group stalls, with no error anywhere. Its `pull_request` mode is narrower than the admin's: it may merge a pull request that lacks an approval, and cannot push.

**What it costs:** the bypass skips the required checks as well as the approval, so on this lane `renovate.json` is the gate, and it deserves the scrutiny the ruleset gets. An update that touches only the devbox or flake files merges with no Rust job run, and `main`'s run afterwards is the first test. Set `RENOVATE_BYPASS=false` in the script to close the lane.

- **What "green" means depends on `platformAutomerge`.** Rust, devbox and GitHub Actions updates use GitHub's auto-merge, which waits only for the required checks. The other four set `platformAutomerge: false`, so Renovate merges them itself, once every check on the head has passed or been skipped. They need that because the jobs that catch a bad lock file or npm update, `desktop-web` and `desktop-driver`, are not required.
- **Do not rely on an unresolved thread to hold an automerge.** Thread resolution is part of the pull-request rule that Renovate bypasses. This has not been observed with a real thread. A thread does block the agent reviewer, and an ordinary merge of a held update.
- **The order of the rules matters.** A hold is a later rule that sets `automerge: false` again. `renovate_automerge_lanes` in `xtask/linkage-check` replays the rules and fails when a hold is released.
- **A red `renovate/artifacts` status keeps an automerging update waiting for an approval even when CI is green.** The known cause is a crate whose locked version carries build metadata, such as `toml_edit`; the TOML rules in `renovate.json` handle it (issue #2948).
- **A held update needs a review like any other pull request.** The agent reviewer can approve it, and then an agent or a person merges it, because Renovate does not. A review thread on a Renovate pull request is yours to answer; Renovate never does.

## Why the release workflows push directly

Two workflows push to `main`: `tag-release.yml` pushes the `flake.nix` version pin (or, when `main`'s tip carries a CI skip marker, an empty commit) and then the release tag, and `release.yml` pushes the changelog. Do not add a third without arguing it here.

**They push under `RELEASE_TOKEN`, a fine-grained PAT with Contents: read and write, owned by an admin.** The default `GITHUB_TOKEN` cannot do it, and cannot be named a bypass actor on a user-owned repository (the API answers `422`). Without the PAT the push fails with `GH006: Protected branch update failed`, which is what killed v0.35.6.

- **Both jobs check in their first step that the secret is not empty.** That is all the check proves: an expired, revoked or under-scoped token passes it and fails later at the push. Do not bring back a fallback to `github.token`; it only moved the failure to after the tag.
- **After rotating the PAT, the next release is the test.** There is no free canary. Cut that release with a version `flake.nix` does not carry yet, and read the `Commit and push the pin` step: a PAT that cannot bypass fails there, before anything is tagged. If the pin is already right, the first push may be the changelog's, after the tag.
- **If the PAT cannot bypass**, use a classic PAT, whose `repo` scope reaches every repository the account can see, or [the GitHub App](#making-the-gate-bind-the-owner-too).
- **A commit by `github-actions[bot]` on `main` does not show who pushed it.** The push ran under the PAT.

## Rollout

The gate is up: the approval since 2026-08-09, and the required checks since 2026-08-11. This is the procedure to put it up again. Each step is safe to stop at.

1. **Have the plumbing on `main`:** the `token:` lines in the two workflows, and `scripts/apply-branch-protection.sh`.
2. **Create the PAT and store it as `RELEASE_TOKEN`.** `scripts/apply-branch-protection.sh status` shows whether the secret exists.
3. **Have a second approving actor**, today the agent reviewer with `PR_REVIEW_LIVE` set. Without one, apply step 4 with `REQUIRED_APPROVALS=0`.
4. **Apply the ruleset:** `scripts/apply-branch-protection.sh apply`. It refuses to run without `RELEASE_TOKEN`.
5. **Validate the PAT with a real push to the protected `main`**, as described [above](#why-the-release-workflows-push-directly). A push before step 4 proves nothing about the bypass.
6. **Required checks** come with step 4, from `REQUIRED_CHECKS`. Before you add one, check for pull requests on which it never ran, and remember that every open pull request becomes unmergeable until it is green there.

**`apply` sends a full `PUT` and so replaces the ruleset.** Anything the script's `payload()` does not emit is deleted, and the call still succeeds. Put every change in the script and not in GitHub's settings page. Run `status` after every `apply`, and before a release if the ruleset changed, and confirm the four rules, the five checks and both bypass actors. Only an admin can see the bypass actors. A second list, `FALLBACK_REQUIRED_CONTEXTS` in `pr_review_common.py`, is tied to `REQUIRED_CHECKS` by a test.

## Emergency override

Disarm auto-merge first. `allow_auto_merge` is a repository setting that the ruleset does not cover, so a pull request with auto-merge armed can land unreviewed the moment the gate is gone.

```bash
gh pr list --state open --limit 500 --json number,autoMergeRequest \
  --jq '.[] | select(.autoMergeRequest != null) | .number'   # what is armed
gh pr merge <n> --disable-auto                               # disarm each one
gh repo edit vfarcic/dot-agent-deck --enable-auto-merge=false # stop new arming
scripts/apply-branch-protection.sh delete                    # remove the gate
```

Restore in the reverse order, so that auto-merge is never available on an unprotected `main`:

```bash
scripts/apply-branch-protection.sh apply                     # put the gate back
scripts/apply-branch-protection.sh status                    # four rules, five checks, both bypass actors
gh repo edit vfarcic/dot-agent-deck --enable-auto-merge=true  # re-enable arming
```

Do not skip `status`: a ruleset that came back without its checks looks the same on a pull request's page. The repository audit log records these changes.

## Making the gate bind the owner too

To replace the admin bypass with a GitHub App:

1. Create a GitHub App owned by the repository owner, with **Contents: read and write**, and install it on this repository.
2. Have the two release workflows mint an installation token, for example with `actions/create-github-app-token`, and pass it to `actions/checkout` instead of `RELEASE_TOKEN`.
3. In the script's `bypass_actors_json`, replace the `RepositoryRole` entry with the App (`actor_type: "Integration"`), then `apply`. Keep Renovate's entry unless you also want to close that lane.

The owner can still delete the ruleset, but that is then a deliberate act the audit log records.

## Forks

**A fork without a `RELEASE_TOKEN` secret cannot release**: `release.yml` fails in the first step of `prepare`. Create a PAT with **Contents: read and write** on the fork and store it under that name. On an unprotected `main` it needs no admin rights. Upstream cannot read a fork's secrets, so each fork's operator has to check this.

**A fork that runs `scripts/apply-branch-protection.sh` must set `REQUIRED_CHECKS`** to its own job names, separated by commas, because a required check its CI never produces blocks every pull request. For the gate with no required checks, set both variables:

```bash
REQUIRED_CHECKS= ALLOW_NO_REQUIRED_CHECKS=true scripts/apply-branch-protection.sh apply
```

An empty `REQUIRED_CHECKS` alone is refused, because on a repository that has required checks it would remove all of them without an error.
