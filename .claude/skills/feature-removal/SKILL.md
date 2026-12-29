---
name: feature-removal
description: 'Remove a feature completely: everything in the repository that belongs only to it goes, and what older setups and other features need stays. Use whenever your work takes away something users could see or use (a pane, tab, mode, dialog, command, flag, setting, config key, integration, or a whole feature), however the task words it: a removal that is the whole task, one step of a PRD or issue, or the old surface left over when something new replaces it. Load it before deleting the first file, while planning the change. Not for graduating an experimental flag, for a refactor that keeps the behaviour, or for dead code no user could reach.'
user-invocable: true
---

# Remove a feature completely

**The rule: when a feature is removed, all code and everything else that belongs only to it is removed with it** (the maintainer's standing practice, confirmed 2026-12-25, issue #3016). Hiding the entry point and leaving the rest behind is not a removal.

Removing a feature is the maintainer's decision. If no issue, PRD or message from them asks for it, propose it and stop.

## 1. Map before deleting

List every use of the feature, by its name and by the names of its types, commands, config keys and wire messages, then mark each one:

- **goes**: only this feature uses it;
- **stays, shared**: another feature uses it too. Read the callers rather than judging by the name: in PRD #2875 a mutex inside the removed feature's state ordered every settings save, and had to move out before that state could go. Simplify shared code to what its remaining users need;
- **stays, compatibility**: step 3.

**Post the map as a comment on the issue before the deletion starts**, with anything the issue's plan got wrong. When the removal is a small part of other work, a few lines are enough; with no issue, put it in the PR body. [PRD #2875](https://github.com/vfarcic/dot-agent-deck/issues/2875) has a full example in its comments.

Also list the open PRs that add to or depend on the feature (`gh pr list --state open --search '<name>'`). Whichever merges second has to take out what the other left, so name them on the issue.

## 2. What goes

Check each row, and say in the map when one is empty.

| Where | What to look for |
| --- | --- |
| Code | the daemon, the TUI, the desktop frontend (`desktop/src`) and backend (`desktop/src-tauri`), `xtask/`, `scripts/`, and the agent plugins and extensions the deck installs |
| Tests | the tests, their fixtures, snapshots and helpers, and their `tests/CATALOG.md` entries with the `#[spec]` ids. Do not renumber the remaining ids or reuse a removed one. A test that also covers a shared part is narrowed, not deleted |
| Surface | CLI commands and flags, key bindings, settings, config keys, environment variables, and the feature-flag wrapper in `src/features.rs` with its docs ([`experimental-flag.md`](../../../docs/develop/experimental-flag.md)) |
| User docs | pages with their `docs/published.toml` entries and site area, mentions on other pages, the README and the landing page. [`user-docs`](../user-docs/SKILL.md) and [`docs-screenshots-review`](../docs-screenshots-review/SKILL.md) cover these edits. A deleted page needs a redirect in `RETIRED_PAGES` (`xtask/site/src/lib.rs`) |
| Developer docs and rules | `docs/develop/`, CLAUDE.md, skills, and linkage-check rules. A numbered CLAUDE.md or linkage-check rule is retired in place, so that citations of the later numbers stay valid |
| Images | screenshots, their scenarios ([`docs-screenshots.md`](../../../docs/develop/docs-screenshots.md)), icons and other assets |
| Build | dependencies nothing else uses, with their lockfiles, system packages in CI and the Nix and devbox files, permissions and entitlements, and CI steps |

For what the deletion orphaned, run the static tools `/code-cleanup` uses, `.claude/skills/code-cleanup/find-targets.sh code` (cargo-shear and knip), before and after, and act on the findings that are new. They report candidates: check a dependency's other users before dropping it.

## 3. What deliberately stays

- **Old config files keep loading.** A file that still names the feature is read as if the entry were not there, with at most a warning.
- **Older clients, daemons and agents get a harmless answer.** Prefer withdrawing the feature's capability from `DAEMON_CAPABILITIES`, in the same commit as its handlers, over a `PROTOCOL_VERSION` bump. That is safe only if every client that sends the request checks the capability first, so verify it. Load [`cross-version`](../cross-version/SKILL.md) for the change, including the run it owes.
- **Commands that installed hooks, plugins or extensions call** stay accepted as hidden no-ops, because those files are updated separately from the binary.
- **Append-only and historical records** stay as they are: `CONTRACT_BREAKS` entries, `CHANGELOG.md`, and the wording of published What's new entries. One exception: when an old entry's `page` names a docs page you delete, point it at a surviving page, because the build refuses an entry whose page is not published, and a site redirect does not satisfy it.

Give each one a comment that says what it is for, so that a later cleanup does not take it for a leftover.

## 4. Data on users' machines

List what the feature stored: settings, sessions, caches, profiles, credentials. Delete it on upgrade, touching only what the feature owned, and test that. Where something stays, say why in the PR and tell users how to delete it themselves. PRD #2875 did both: the app drops the feature's old table from `desktop.toml` on the next save, and the release note says how to delete the keys in the OS keychain, because the app does not touch a credential without asking.

## 5. Sweep, then classify every hit

Search the whole tree, file names included, for the feature's name and the other names from the map:

```bash
git grep -n -i -w -E '<name>|<other name>'   # whole words
git grep -n -i -E '<name>'                   # joined names, such as fooState or FOO_ACTIONS
git ls-files | grep -i -E '<name>'
```

`git grep` reads tracked files only, so `git add` new ones first. Each remaining hit is either removed or listed in the PR body with its reason (compatibility, history, a different meaning of the word). `.github/`, `site/` and `.claude/skills/` are where hits are easily missed.

## 6. Issues and the PR

- **Close open issues that only extend the removed feature** as not planned, with a comment pointing at the removal. Edit issues and PRDs that merely mention it, so nobody builds on it. If the removal is still only a PR, do this once it merges.
- **Changelog fragment**: users can see a removal, so it gets one, through [`dot-ai-changelog-fragment`](../dot-ai-changelog-fragment/SKILL.md). It is usually `misc`: `breaking` is for the TUI↔daemon contract. Say what is gone, what to use instead, and what happens to the user's data.
- **What's new**: say in the PR whether the removal deserves an entry, and propose its wording ([`whats-new-entries.md`](../../../docs/develop/whats-new-entries.md)).
- **A feature that never reached a release** needs neither: delete its own unreleased fragment and `unreleased` What's new entry instead.
- **Stop for the maintainer.** A removal is a product change, so take the PR through [`pr-create`](../pr-create/SKILL.md) and do not merge it without their go-ahead, even once the agent reviewer approves it. The body carries the map's outcome: what went, what stayed and why, and the classified sweep.
