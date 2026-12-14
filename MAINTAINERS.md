# Maintainers

Maintainers may merge pull requests. There is no per-area ownership.

**Review approval comes from the approval workflow, not from another maintainer** ([decided 2026-11-29](https://github.com/vfarcic/dot-agent-deck/issues/2114#issuecomment-7254845348)). `main` requires one approving review, and the routine one is the agent reviewer's: `pr-review-batch.yml` reviews a pull request and casts its approval as `dot-agent-deck-reviewer`. A pull request it approves, with its required checks green and every thread resolved, is ready to merge. What the workflow hands to a person stays with one: a pull request labelled `needs-human-eye`, and a `REQUEST_CHANGES` that names a manual obligation (CLAUDE.md rule 8). One exception, the maintainer's decision of 2026-12-13 (issue #2793): a dispatched unit whose work is not a feature merges its own approved, green pull request even when it is labelled `needs-human-eye`, and its report names the sensitive files it merged, so they are read after the merge rather than before (`.claude/skills/issue-queue/SKILL.md`, "Bug-fix units review, fix and merge their own PR").

| Maintainer | GitHub | Role |
| --- | --- | --- |
| Viktor Farcic | [@vfarcic](https://github.com/vfarcic) | Owner |

## How this list is enforced

It isn't, directly — it documents the GitHub collaborator list, which is the actual mechanism.

GitHub only counts approvals from actors with **write** or **admin** permission. The people who hold that access are the collaborator list, and this file exists so that list is visible in the repository rather than only in repository settings. Update it in the same change that grants or revokes access.

[`.github/CODEOWNERS`](.github/CODEOWNERS) is a single pathless rule, `* @vfarcic`. It routes a pull request someone else opens to the owner, since GitHub omits the author when auto-requesting review from code owners, and it is not how a pull request is approved: that is the agent reviewer's (CLAUDE.md rule 8). It is deliberately pathless — per-path ownership is the part that goes stale silently when files are renamed or split — and it stays a router rather than a gate, because the ruleset keeps `require_code_owner_review: false`.

See [`docs/develop/governance.md`](docs/develop/governance.md) for the ruleset itself, how review is requested, and the rollout sequence.

## Becoming a maintainer

The owner invites maintainers. There is no fixed contribution threshold, but the question asked is whether someone's judgement about the codebase is one the existing maintainers would accept when it contradicts their own — because that, not merge access, is what the role actually confers.

Being a maintainer is recurring work, and reviewing pull requests for approval is not part of it: that is the approval workflow's. What falls to a maintainer is what the workflow hands to a person — a `needs-human-eye` pull request (or, for one a dispatched non-feature unit merged, the sensitive files its report names), or a `REQUEST_CHANGES` naming a manual obligation such as CLAUDE.md rule 12's cross-version test on the daemon, the TUI↔daemon protocol, orchestration or hooks, where a mistake breaks interoperability between an older and a newer build.
