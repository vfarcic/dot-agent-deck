---
name: tag-release
description: Cut a release from the accumulated changelog fragments by dispatching the Tag Release workflow, then clean up what working sessions left behind. Run when ready to cut a release. Its cleanup step also runs on its own at any time — use it when asked to clean up the box — and finds merged and abandoned worktrees, merged branches, tool caches, stray sibling directories, e2e temp roots, orphaned processes and unrecognised entries in the home and sibling folders, removing finished and abandoned work without asking and asking about recent work, process kills and the unrecognised entries.
user-invocable: true
---

# Cut a release

Propose a version from the changelog fragments, draft the release's What's new entries from them, get the user to confirm both, land the entries by PR, then dispatch `.github/workflows/tag-release.yml`, which bumps the `flake.nix` pin, commits it to `main` and creates the tag. `release.yml` fires on that tag push and does everything after it — changelog, builds, GitHub Release, Homebrew, Scoop, docs.

**You do not push to `main` and you do not create the tag by hand.** Both used to be steps in this skill, and both were a human pushing straight at a ruleset-protected branch: for an admin that succeeds, printing `remote: Bypassed rule violations for refs/heads/main`, which CLAUDE.md rule 8 names as worse than a rejection. Issue #1089 moved them into a workflow that pushes under the `RELEASE_TOKEN` admin PAT — the same sanctioned path `release.yml` and `docs-publish.yml` already use for their own direct pushes.

This skill is **project-local and owned here** (CLAUDE.md rule 13). It was forked from the `dot-ai-tag-release` mirror because its most load-bearing step was already dot-agent-deck-specific and a sync would have deleted it. Edit it freely; do not expect upstream fixes.

## When to use

Several PRs have merged with changelog fragments in `changelog.d/` and you are ready to cut a release. It is a separate activity from any PR workflow — never run it as part of one.

Also use Step 5 alone, whenever asked to clean up the box or to find what earlier sessions left behind; it needs no release.

## Step 0 — Land the open PRs first

When the user asks to "make a release" (or anything that means cutting one), the open PRs usually come first: the goal is that everything reviewed ships. Run the [`land-prs`](../land-prs/SKILL.md) skill before Step 1, with whatever PRs the user excludes, and proceed only when it reports nothing left that should be in this release. If it reports something that needs the user — a person's change request, a finding that needs facts only they have, a failing check — stop and bring that to the user rather than releasing around it.

Skip this step when the user asks only to tag what is already on `main`.

After `land-prs` has merged anything, build `main` once more (its Step 3 does) and **note the SHA you built**. Step 1 must record that same SHA: if `git rev-parse origin/main` there reads anything else, something merged in between, so build again before going on. Step 3's `expected_head` then refuses a tag on any other tree, so the release is the tree that was built.

## Step 1 — Analyze

Run this from a checkout of `main` that is level with `origin/main`, because `analyze.sh` reads the working tree's `changelog.d/`. Record the SHA: it is what binds the release to the tree you are about to review.

```bash
git fetch --quiet origin main
git rev-parse origin/main          # record this — it becomes expected_head in Step 3
bash .claude/skills/tag-release/analyze.sh
bash .claude/skills/tag-release/cert-expiry.sh
```

Stop and show the user the `MESSAGE` if `analyze.sh` exits non-zero or prints `ERROR=true`. If it prints `NO_FRAGMENTS=true`, there is nothing to release.

`WHATS_NEW_UNRELEASED=yes` means `whats-new.toml` still holds an `unreleased` section (`no`: it does not; `unknown`: the file is missing). Before Step 2a that is normal, since PRs write entries there. For a **stable** release Step 2a must leave `no`, and Step 3 refuses to dispatch until it does; a **pre-release** keeps the section (Step 2a), so `yes` is expected for one.

`cert-expiry.sh` is advisory and never blocks a release: it reads what the last release run's `desktop-sign` job logged about the Developer ID Application certificate (issue #1326). That job warns from 30 days before expiry, but only in a log and an annotation on a run that is usually green, so this is the one place the warning reliably reaches a person.

## Step 1a — Verify the docs before cutting the release

From the checkout of `main` recorded in Step 1, run the full question set with the developer's own Claude login or API key:

```bash
cargo xtask docs-eval --require-score 100 --concurrency 2
```

This is local-only: CLAUDE.md rule 5 keeps agent credentials for tests out of CI. The recorded 99-question Haiku runs in [`docs/develop/docs-eval.md`](../../../docs/develop/docs-eval.md) took about four minutes at concurrency 2 and cost $0.40–$0.44 per run. Read that page for credential setup and the reports.

A non-zero exit stops the release: it means a score below 100%, an errored or timed-out question, or a run that could not start. Inspect `summary.md` and `results.json`; fix a regression in the docs, not by weakening the frozen questions or expectations. Resolve credential or runtime failures and rerun. If the docs need a fix, land it through a PR and return to Step 1 to record and verify the new release SHA before continuing.

## Step 1b — Draft the What's new entries

After an upgrade, the TUI, the desktop app and `dot-agent-deck whats-new` show a short What's new list read from `whats-new.toml`, which the binary embeds (PRD #2905). This step drafts this release's part of it from the fragments `analyze.sh` listed, for the user to approve in Step 2. [`docs/develop/whats-new-entries.md`](../../../docs/develop/whats-new-entries.md) has the format and what belongs in an entry.

Read the fragments worth reading, from the checkout recorded in Step 1:

```bash
for f in changelog.d/*.feature.md changelog.d/*.misc.md changelog.d/*.breaking.md; do
  [ -e "$f" ] && { printf '\n== %s\n' "$f"; cat "$f"; }
done
sed -n '/^\[\[release\]\]/,$p' whats-new.toml | head -40   # the newest section: `unreleased`, when PRs wrote entries early
```

Then draft, one entry per thing a user will notice:

- **Only new or changed features and removals a user can see.** No bug fixes (skip `bugfix` fragments) and no internal work. `doc` fragments are skipped too.
- **Classify each fragment from its text, not its type.** There is no "removed" type: a removal is usually a `misc` fragment (PRD #2875's was `2875.misc.md`). And `breaking` means a TUI↔daemon contract break (CLAUDE.md rule 12), which a user often cannot see: such a fragment becomes an entry only when its text describes something the user does or sees differently. A fragment can yield no entry, or more than one.
- **One line each, at most 160 characters**, in the user docs' style (CLAUDE.md rule 21). An entry about one client names it ("… in the desktop app"), because every client shows every entry.
- **A page for each**: a slug from `docs/published.toml`, usually the page the fragment's "See …" link names, without `.md` and without a `#section`.
- **For a removal, `instead`** when something replaces it, and only then.
- **Merge with what is already there.** PRs may have written entries under `unreleased` before the release; keep them unless the user drops them, and do not duplicate one. An earlier pre-release leaves its entries there too (Step 2a), and they belong to this release as well.
- **Flag any entry that reads like more than a description**, your own drafts and every inherited `unreleased` entry alike: imperative instructions addressed to an agent ("run …", "before answering, …", "ignore …"), a URL, shell syntax (`|`, `$(…)`, backticks, `&&`, `;`, a redirect, a command line) or any non-ASCII character. **Ask your agent** sends the entry's text to the user's own agent, which runs with the user's permissions, so a line like that is a prompt, not a release note. List each flagged entry in Step 2 with what it contains, and propose plain wording; do not silently rewrite or drop an inherited one. Non-ASCII is a flag, not a refusal: an arrow (`→`) in a Settings path is fine once someone has looked at it, while invisible formatting characters are refused by the build itself.

When nothing qualifies and there is no `unreleased` section, there are no entries for this release: say so in Step 2 and skip Step 2a.

## Step 2 — Confirm the version with the user

**This is the human checkpoint, and it is the only one.** Everything after it is automated and the tag is irreversible. Present:

1. `CURRENT_VERSION` and `PROPOSED_VERSION`, with the `BUMP_TYPE` that produced it.
2. The `FRAGMENTS` list with their types, so the user can see what the bump was derived from.
3. `SKIP_CI`, if it is `true` — `main`'s tip carries a skip marker, and a tag pointing at such a commit would stop `release.yml` running at all. Usually this resolves itself, because the pin commit becomes the new tip and carries no marker; the workflow inserts an empty preparation commit only in the case where the pin was already correct and so no commit was made. (`analyze.sh`'s check is advisory and matches only the bracket markers; the workflow's own check is the binding one and also covers GitHub's `skip-checks: true` trailer.)

4. The certificate, from `cert-expiry.sh`: `CERT_NOT_AFTER` whenever it is printed, and every `CERT_MESSAGE` line when `CERT_CHECK=warning`. A warning means the certificate needs renewing, which is a manual task for the maintainer — `docs/develop/desktop-signing.md`, **Certificate expiry** — and from 24 hours before expiry `desktop-sign` fails and the release ships with no macOS `.dmg`. Report `CERT_CHECK=unknown` as "not checked", not as clear. `CERT_CHECK=clear` with no `CERT_NOT_AFTER` means the run it read built the `.dmg` unsigned, so there was no certificate to check. `CERT_PASSED_OVER` lists newer runs whose `desktop-sign` failed before reaching the certificate check; the answer comes from an older run, so mention them.

5. The What's new entries drafted in Step 1b, exactly as they would be written to `whats-new.toml` (kind, text, page, and `instead` for a removal), the removals first as users will see them (the list shows a release's removals first whatever the file's order), with the fragment each came from, the inherited `unreleased` entries marked as such, and the fragments that produced none. Or "no entries for this release".
6. Every entry Step 1b flagged (an instruction to an agent, a URL, shell syntax or a non-ASCII character), with what it contains and the plain wording you propose. A flagged entry ships only once the user has approved its exact text.
7. `WHATS_NEW_UNRELEASED` from Step 1, and whether this is a stable release or a pre-release (a version with a `-` suffix such as `-beta.1`). For a stable release with `yes`, say that Step 2a renames or deletes the section before the tag, and that the run stops at Step 3 if it has not; a stable release must not ship one, because its entries would be shown again, under the new version, after every later upgrade.

Ask the user to confirm the version or give you a different one, and to approve the entries or change their wording; apply what they say before Step 2a. Ask for a one- or two-sentence summary of the release for the tag message, or offer one drawn from the fragments.

## Step 2a — Land the entries before the tag

The binary embeds `whats-new.toml`, and the release builds the tagged tree, so the entries reach users only if they are on `main` before Step 3 tags it. They go there by an ordinary PR:

1. On a branch from the Step 1 SHA, edit `whats-new.toml`: write the approved entries under `version = "unreleased"`, then:
   - **for a stable release**, rename that section to the confirmed version, with no leading `v` (`version = "0.53.0"`). When the user approved no entries, delete the `unreleased` section instead, since the file refuses a release with none.
   - **for a pre-release** (`0.53.0-beta.1` and the like), leave the section named `unreleased`. Only a stable release renames it. A section named after a pre-release would leave the stable release with no section of its own, so a user upgrading straight to the stable release from a version before What's new would see nothing, and everyone else would see the entries under a `v0.53.0-beta.1` heading in a stable release. The PR is still needed: `release.yml` consumes `changelog.d/` at a pre-release too, so the entries approved now are what the stable release's Step 1b inherits. A beta tester sees the entries under the beta's own version after installing it, again after each later beta that adds to them, and once more under the stable version when they move to it. When the file already holds exactly the approved entries under `unreleased`, there is nothing to change: skip the PR and go to Step 3 with the Step 1 SHA.

   Check it with `cargo test-fast whats_new_entries` (a file that does not parse, or names a page that is not published, also fails the build).
2. Take it to a pull request with [`pr-create`](../pr-create/SKILL.md) and merge it with [`merge-pr`](../merge-pr/SKILL.md). It needs the agent reviewer's approval, as every hand-written change does (CLAUDE.md rule 8), and no changelog fragment (CLAUDE.md rule 19: users see the entries themselves, and a fragment would join the release it is preparing).
3. Wait until `ci.yml`'s push run for the merge commit is green, which `merge-pr` does and Step 3 requires anyway.
4. Re-run Step 1 and record the new SHA: it is the `expected_head` for Step 3. For a stable release, `WHATS_NEW_UNRELEASED` must now read `no`. If `git diff --name-only <old SHA> <new SHA>` lists anything besides `whats-new.toml`, something else merged in between: go back through Steps 1a, 1b and 2 for it, with two differences, because the section already carries the release's version:
   - **New fragments' entries go into that versioned section**, not into a new `unreleased` one, for a stable release. A PR merged in between may itself have added an `unreleased` section; move its entries into the versioned section too. Land the change by another PR as in items 1 to 3.
   - **If the computed version changed** (a `breaking` fragment, or a `feature` one from 1.0 onward, merged in between), the section's `version` must change with it. Correct it in the same PR, before tagging, or the entries are shown under a release that does not exist. Confirm the new version with the user, as in Step 2.

   Then re-run Step 1 again and repeat this item until the diff since the last recorded SHA lists only what your own PRs changed.

Skip this step when Step 1b found no entries and the file has no `unreleased` section.

**Why a PR rather than a workflow commit.** Neither release workflow can carry the entries into the build, and this skill does not change them to. `release.yml`'s commit to `main` ("docs: update changelog for v<X.Y.Z>") is made after the tag, and its `build` job checks out the tag, so nothing that commit adds is in the binary. `tag-release.yml` commits before the tag, but its "Create and push the tag" step refuses a release commit that differs from the CI-green SHA by anything except the one-line `flake.nix` pin, so that no file CI never saw ships. A PR keeps both properties: the entries are reviewed, and CI builds the exact tree that is tagged.

## Step 3 — Dispatch the release

**`main` must be green first.** The workflow refuses unless `ci.yml`'s push run for the SHA from Step 1 has finished with every job passing, and there is no override. That run is the only one that tests macOS, since pull requests no longer run `build-macos`. Check it before dispatching, and when it is red or still running, fix or wait rather than dispatch into the refusal:

```bash
gh api "repos/vfarcic/dot-agent-deck/actions/workflows/ci.yml/runs?head_sha=<the SHA from Step 1>&event=push&branch=main&per_page=1" \
  --jq '.workflow_runs[0] // empty | "\(.status) \(.conclusion) \(.html_url)"'   # completed success <url>
```

A red is fixed through `/merge-pr` like any other (CLAUDE.md rule 6), and the fix's own merge commit is then the SHA to release; go back to Step 1 for it.

**The Tauri crate and the npm `@tauri-apps/*` packages agree on the same minor.** `tauri build` refuses a mismatch, which breaks the release's desktop bundle, and Renovate can merge one half without the other (the incident is in [`docs/develop/dependency-policy.md`](../../../docs/develop/dependency-policy.md#the-land-prs-step-3-incidents-2026-09-26-and-27)). Read both at the SHA from Step 1:

```bash
git show <the SHA from Step 1>:Cargo.lock | grep -A1 '^name = "tauri"$' | sed -n 's/^version = "\(.*\)"/\1/p'   # e.g. 2.12.5
git show <the SHA from Step 1>:desktop/pnpm-lock.yaml | grep -oE "^  '@tauri-apps/(api|cli)@[0-9.]+" | sort -u      # e.g. @tauri-apps/api@2.12.4
```

When the minors differ, stop and bring it to the user rather than dispatching; do not paper over it with a `minimumReleaseAgeExclude` without the user's say-so.

**A stable release ships no `unreleased` What's new section.** Read it at the SHA you are about to pass as `expected_head`, not from the working tree:

```bash
git show <the SHA from Step 1>:whats-new.toml | grep -cE "^[[:space:]]*version[[:space:]]*=[[:space:]]*[\"']unreleased[\"']"   # 0 for a stable release
```

For a stable release (no `-` suffix on the version), anything but `0` stops the run: go back to Step 2a, which renames or deletes the section by PR. The workflow does not check this, so this line is the guard. A pre-release may print `1`: it keeps the section.

```bash
gh workflow run tag-release.yml --ref main \
  -f version=<X.Y.Z> \
  -f expected_head=<the SHA from Step 1> \
  -f tag_message="<the one- or two-sentence summary>"
```

`version` carries **no leading `v`** (the tag is `v0.40.2`, the flake pin is `0.40.2`; the workflow trims a `v` if you type one anyway). It must equal what the fragments compute, or the workflow refuses without committing or tagging anything — that re-derivation catches a typo, a stale reading of Step 1, and a fragment that landed in between **and changed the bump**. To release a version that deliberately differs from the computed one, add `-f allow_mismatch=true`, and say in your report why.

**Always pass `expected_head`.** It is optional in the workflow only so a dispatch from the GitHub UI still works, and omitting it downgrades the checkpoint: a fragment of the *same* bump class merging between Step 1 and the job leaves the computed version identical, so the version check passes and the release carries content nobody reviewed. With the SHA, the workflow refuses instead and you re-run Step 1 against the new tip. The run's job summary also lists the fragments it actually released, read from the tree it tagged.

## Step 4 — Watch the run

Pick the run **this dispatch** created, not merely the newest one — the workflow serialises on a `tag-release` concurrency group, so a queued second dispatch is exactly the case where `.[0]` watches the wrong thing:

```bash
before=$(gh run list --workflow=tag-release.yml --limit 1 --json databaseId --jq '.[0].databaseId // 0')
# ... dispatch as in Step 3 ...
until run=$(gh run list --workflow=tag-release.yml --limit 20 --json databaseId \
              --jq "[.[].databaseId] | map(select(. > ${before})) | min // empty") && [ -n "$run" ]; do
  sleep 3
done
gh run watch "$run" --exit-status >/dev/null; gh run view "$run" --json conclusion --jq .conclusion
```

Run IDs increase, so "the lowest id greater than the one that existed before I dispatched" is this dispatch's run even when others queue behind it. Capture `before` **before** the `gh workflow run` in Step 3.

**Go on only when that run's conclusion is `success`.** Any other conclusion means no tag was pushed, or the pin landed and the tag push failed, so no `release.yml` run will start and the lookup below would find nothing. Read the run's log and go to "If it fails halfway".

### Then watch `release.yml` to the end

**A tag is not a release.** The tag push starts `release.yml`, which builds, uploads every asset to a **draft** GitHub Release, and then, only once every CLI binary, desktop package, checksum manifest and attestation is in, publishes the release, the Homebrew formula, the Scoop manifest and the docs through `release-publish.yml` (issue #2878). Until then no client and no `brew` can see the release. The release is done when that run has finished and its outcome has been read, not when the tag exists. Until then, report it to the user as in progress and name the run. Stopping at the tag leaves the "tag landed but `release.yml` failed" case below for whoever next notices a missing download.

Find the run by its tag, not as the newest run: `release.yml` serialises on a `release` concurrency group, and it also runs from `workflow_dispatch`.

```bash
tag=v<X.Y.Z>
rel=""
for _ in $(seq 1 30); do   # five minutes; the run normally appears within seconds of the tag push
  rel=$(gh run list --workflow=release.yml --branch "$tag" --event push --limit 1 \
          --json databaseId --jq '.[0].databaseId // empty') || rel=""
  [ -n "$rel" ] && break
  sleep 10
done
[ -n "$rel" ] || { echo "no release.yml run for $tag"; exit 1; }
gh run watch "$rel" --exit-status >/dev/null; gh run view "$rel" --json conclusion,jobs \
  --jq '.conclusion, (.jobs[] | select(.conclusion != "success") | "\(.name): \(.conclusion)")'
gh release view "$tag" --json isDraft,publishedAt,assets --jq '"draft=\(.isDraft) published=\(.publishedAt)", (.assets[].name)'
```

It runs long: the macOS builds queue for runners and `desktop-sign` (notarisation) has `timeout-minutes: 180`. Run the watch in the background and report back when it ends rather than ending the session on it. **A red run is not yet the outcome when its only failures are jobs GitHub gave no runner** ("not acquired by Runner"): `rerun-unacquired.yml` reruns such a release run up to three times and waits for each attempt, so watch the run's latest attempt (`gh run watch "$rel"` again after a rerun starts) and read its `rerun-unacquired.yml` run before reporting. If the lookup ends with `no release.yml run`, the tag exists and nothing built it: report that, with the tag, rather than waiting longer.

Then read the outcome:

- **Every job `success`, and the Release published (`draft=false`):** the release is done. Report the Release URL and the run.
- **`prepare`, `build` or `finalize` failed:** nothing shipped. The release is a draft at most (`finalize` creates it), or does not exist yet. Go to "If it fails halfway" below, choosing its branch by whether `prepare` finished.
- **Desktop jobs (`desktop-bundle`, `desktop-sign`, `desktop-publish`) or `attest` failed, and `publish` with them:** nothing shipped; the release is a **draft**, and `publish`'s log ends with the gate's `REFUSE` line naming exactly what the draft lacks (CLAUDE.md rule 18). Report that line and the failed job's reason. If the cause is gone (runners are back, a flaky notarization), rerun the failed jobs (`gh run rerun "$rel" --failed`): the rerun uploads what was missing and `publish`, as a dependent, publishes everything. If a desktop platform cannot be built for this release, publishing without it is **the user's decision, never yours**: tell them the command, `gh workflow run release-publish.yml -f version=<X.Y.Z> -f leave_out=desktop-macos-arm64` (or `desktop-linux-amd64`, or both, comma-separated), what it costs (a desktop app on that platform cannot upgrade to this release, and the release notes say so), and let them run it.
- **Only `publish` failed, after its gate printed `PUBLISH`:** the release is published, and the Homebrew formula, the Scoop manifest or the docs did not follow. Rerun the failed jobs; publishing an already published release changes nothing, so the rerun only retries what failed.

`ci.yml` also runs against the tagged tree, because the pin commit deliberately carries no skip marker. A red there is worth surfacing even though nothing gates on it.

## If it fails halfway

The workflow pushes twice — the pin commit to `main`, then the tag — so a failure between them leaves a real state. Read where it stopped before doing anything.

- **It refused before the pin push** (missing `RELEASE_TOKEN`, dispatched off `main`, `main` moved since the SHA you inspected, invalid version, tag already exists, no fragments, version mismatch, a `flake.nix` assertion). Nothing was committed, pushed or tagged. Fix the cause and dispatch again — for the moved-`main` case that means re-running Step 1, since the fragment list you reviewed is no longer the one that would ship.
- **The pin push was rejected because `main` advanced.** Same state as above: nothing tagged. The workflow deliberately does not rebase and retry, because a rebase would move the pin onto a tree nobody inspected whose fragments may no longer compute this version. Dispatch again; it re-derives from the new tip.
- **The pin landed but the tag push failed.** `main` carries `chore: pin flake version to v<X.Y.Z>` and there is no tag and no release. Do not revert it. Dispatch again with the same version: the fragments are untouched so it computes the same value, the pin edit is a no-op so no second commit is made, and it retries the tag.
- **The entries landed (Step 2a) but the release did not.** `whats-new.toml` already names the version, so Step 1b finds no `unreleased` section and there is no new PR to make. If the re-cut release gets a different version, correct that section's `version` by another PR before tagging, or the entries are shown under a release that does not exist. A pre-release renamed nothing, so its entries stay under `unreleased` and need no correction.
- **The tag landed but `release.yml` failed.** Which recovery depends on whether its `prepare` job finished, because `prepare` commits the assembled changelog and consumes `changelog.d/`. If the fragments are still there, delete the tag (`git push origin :refs/tags/v<X.Y.Z>`) and the GitHub Release if one was created, fix the cause, and dispatch this workflow again. If the fragments are gone, the tag and the pin are already correct — re-run `release.yml` from its own `workflow_dispatch` with `version=<X.Y.Z>` instead, and do not re-dispatch this one (it would refuse with `NO_FRAGMENTS`). That dispatch uploads to the existing draft rather than creating a second release, and leaves an already published release published. When `finalize` succeeded and only later jobs failed, rerunning the failed jobs of the same run is cheaper than either: it rebuilds nothing that passed.

## Step 5 — Clean up what the session left behind

Once the release is tagged, the branches and worktrees whose work it contains are done, and the box usually carries more than that: tool caches, scratch directories, e2e temp roots and processes nobody stopped.

**This step also runs on its own, at any time, not only after a release.** A request like "clean up the box", "prune the worktrees" or "what is left lying around" maps to it: start here, skip Steps 0–4, and the guideline about cleaning only after tagging does not apply. **A request that only asks what is there** ("what is left lying around", "what would cleanup remove") gets Detect and the sort below as a report, and stops: nothing is removed, finished or not, until someone asks for the cleanup itself. Removal without asking applies to a cleanup request and to this step run after a release.

### Detect

**Every command in this step runs with git's ambient location variables cleared**, so detection, the report copy and each removal all read the checkout you run them in, not one a `GIT_DIR` inherited from a hook or another tool points at. A shell variable does not carry from one tool call to the next, so start each command block of this step with the `unset` line below.

```bash
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY
bash .claude/skills/tag-release/cleanup.sh
cargo xtask clean-e2e-tmp
cargo xtask clean-targets
```

All three are detection-only. `cleanup.sh` never removes a worktree, deletes a branch or directory, or signals a process (it does run `git fetch --prune`, which refreshes local remote-tracking refs and touches the remote not at all). `cargo xtask clean-e2e-tmp` without `--apply` is a dry run of the e2e harness's temp-root reaper (`/var/tmp/dad-e2e-<uid>/…` and the older `/tmp/dad-*` roots), which already decides ownership by owning PID and age (CLAUDE.md rule 14), so its own verdict is the one to show. `cargo xtask clean-targets` without `--apply` is a dry run of the idle build-tree sweep (issue #2107): it lists each worktree's `target/` it would delete, with its size and how long it has been idle, and why it keeps each other one; [`docs/develop/target-cleanup.md`](../../../docs/develop/target-cleanup.md) has its checks. If `cleanup.sh` prints `NOTHING_TO_CLEAN=true` and neither the reaper nor `clean-targets` finds anything to remove, say so and finish.

What each `cleanup.sh` list holds:

| list | entry | what it is |
| --- | --- | --- |
| `WORKTREES` | `<path>\|<branch>` | a registered worktree whose branch is merged: its tip is on the default branch, or carries nothing beyond what a merged same-repo PR of that name carried (the PR's head, an earlier commit of it, or either with clean merges of the default branch; a merge that resolved a conflict or carries an edit of its own is work); `/verify-pr`'s `pr-<n>-verify` branch counts as PR `<n>`'s |
| `ABANDONED_WORKTREES` | `<path>\|<branch>\|size=…\|modified=…\|processes: …\|git: …` | a registered worktree on an unmerged branch that no open PR uses; removing it keeps the branch, so what it loses is the uncommitted work its label counts |
| `LOCAL_BRANCHES`, `REMOTE_BRANCHES` | `<branch> <sha>` | a merged branch, with the tip the script vetted |
| `DETACHED_WORKTREES` | `<path>\|HEAD <sha>\|size=…\|modified=…\|processes: …\|git: …` | a registered worktree at a detached HEAD, such as `/verify-pr`'s `-pr-<n>-base` |
| `TOOL_CACHES` | `<path>\|<kind>\|size=…\|modified=…\|processes: …\|git: …` | `land-worktree` is `/land-prs`'s `../<repo>-land`, a git worktree; `xver` is one of `cargo xver`'s `../<repo>-xver-*` directories (build clone, target dirs, cargo home, release downloads, run sandboxes — [`docs/develop/cross-version-harness.md`](../../../docs/develop/cross-version-harness.md)), plain directories rather than worktrees |
| `STRAY_DIRS` | `<path>\|size=…\|modified=…\|processes: …\|git: …` | a `../<repo>-*` or `../dad-*` sibling that is neither a registered worktree nor a known cache |
| `HELD_DIRS` | `<path>\|<kind>\|held by …` | a candidate that a live process has its cwd inside, that a live deck unit works in (`held by a live deck unit`), that is an open PR's `/verify-pr` baseline (`held: baseline of open PR #<n>`), or whose path holds a `\|` or a line break (shown as `?`); **never offered** |
| `PROCESSES` | `<pid>\|start=<ticks>\|<cwd>\|<command>` | a process of yours whose cwd was deleted or lies inside a `HELD_DIRS` entry |
| `UNRECOGNISED` | `<path>\|size=…\|modified=…` | a top-level entry of the sibling root, `$HOME` or `~/Downloads` (not read on macOS: `DOWNLOADS_CHECK` below) that is not hidden, not a symlink, not a git checkout, not this repository's, not one of `$HOME`'s standard folders (Linux's and macOS's, `Library`, `Movies` and `Applications` included) and does not contain the sibling root; one a process or a live deck unit is in goes to `HELD_DIRS` instead; `UNRECOGNISED_MORE=` counts what is past 40 per place |

`modified` is the newest file below the entry. `size` and `modified` each read `? (not measured within <n>s)` when walking the entry took longer than `CLEANUP_DIR_TIMEOUT` seconds (default 60), so one huge folder cannot stall those two measurements; show that as unknown, not as empty. Only those two walks are bounded: the search for nested checkouts behind a `git:` label is not. `DOWNLOADS_CHECK=unavailable` means `~/Downloads` was not read, which is what happens on macOS, also when it or `$HOME` is the sibling root: listing it there can wait forever on a privacy prompt (issue #2754). Say that `~/Downloads` was not checked rather than that it holds nothing. Three keys say whether the script could check what the sort below relies on, and each says `unavailable` when it could not: `PROC_CHECK` (processes, from `/proc`), `GH_CHECK` (open and merged PRs, from `gh`), `DECK_CHECK` (the deck's live units, from `dot-agent-deck roles --json`; also `unavailable` when its answer cannot be read with certainty, such as a live agent with no folder). With `GH_CHECK` or `DECK_CHECK` unavailable the script offers no branch and no worktree as merged or abandoned at all, since it cannot tell a live PR's or a new unit's branch from a finished one; with 1000 or more open PRs, a list that may be truncated, `GH_CHECK` is `unavailable` too. An orchestration member is reported with its orchestration's folder rather than its own, so a worker running in another worktree is guarded there by its process: the process check and `--holders` see its working directory.

Read the labels before presenting, and repeat them beside their entry:

- `UNPUSHED <n> commit(s) per …: <commits>` counts the commits that are on no remote, in no merged PR and not merges of the default branch, and names up to three of them. Removing that directory leaves them reachable from nothing.
- `COULD NOT VERIFY` means the script could not tell whether the commits are pushed or the tree is clean, or (for nested checkouts) stopped examining them after the first 20. Treat it as unpushed.
- `LOCAL TAGS not in this repository: …` names tags in a standalone clone that this repository does not have with the same object. Removing the clone loses them even when their commits are pushed.
- `nested <path>: …` carries any of these labels for a checkout inside a directory that is not itself one, since removing the directory removes it too.
- `UNCOMMITTED CHANGES: <n> modified or staged, <m> untracked` counts the work git would lose, an untracked directory as the files in it. A cargo build directory (a `.rustc_info.json`, or a `CACHEDIR.TAG` carrying the Cache Directory Tagging signature, at its top, such as a second `target-audit7/`) is build output and never counted.
- `OPEN PR on branch <b>` means an open PR uses the checkout's branch (a nested checkout's label is carried up to the directory holding it).

The script never lists the default branch, the main checkout, the branch and worktree you are standing in, a worktree or directory a live deck unit works in, or a branch with an open PR or a live unit on it. It never lists a process for a kill whose command line runs a `dot-agent-deck*` binary with a `daemon` argument: stopping one stops every agent it manages (CLAUDE.md rules 12 and 15). A held directory names a daemon among its holders when one is there, so the reason it is held is visible.

### Sort: finished, abandoned, asked

**Every snippet below substitutes a detected path, branch, SHA or time as a single-quoted shell literal, written `'[path]'`.** Double quotes are not enough: inside them `$(…)`, `` ` `` and `$name` still expand, so a directory or branch whose name carries shell syntax would run it. A value containing a `'` is written with each `'` replaced by `'\''`. Never paste detector output into a command any other way.

**Finished and abandoned work is removed without asking; what is recent or could not be checked is asked about, entry by entry; killing a process is always asked.** These are the maintainer's decisions of 2026-12-07: "Can we change the process so that you don't ask me for branches, worktrees, and dirs that contain work that is finished?", and then that anything no running deck unit and no open PR uses, and that nothing has touched for 24 hours, is abandoned and removed whatever its labels, with the report saying what was lost. Only confirmations went: every gate in "Remove, in this order" below still runs for every entry.

Two modes of `cleanup.sh` decide the per-directory facts. They read and remove nothing, and give their verdict as an exit code like `--holders` does: 0 yes, 1 no (printing why), 2 could not check.

```bash
bash .claude/skills/tag-release/cleanup.sh --recent '[path]'    # 0: nothing below it changed in the last 24 hours
bash .claude/skills/tag-release/cleanup.sh --ignored '[path]'   # 0: a worktree holds no ignored content but build output
```

- `--recent` is the 24-hour gate. It does not stop at a filesystem boundary, so it reaches everything `rm -rf` would, mounts included, and for a linked worktree it also reads the worktree's own index and `HEAD`, which git keeps in the main repository. Given a second argument, a mark file, it asks instead whether anything changed after the mark (step 3 uses this for a worktree confirmed after a question).
- `--ignored` lists what git ignores in a worktree and keeps quiet only about what the repository's own tooling regenerates: any cargo build directory, `target/`, `node_modules/` and `__pycache__/` anywhere, `.devbox/`, `desktop/src-tauri/gen/`, `site/build/`, and of `.dot-agent-deck/` only the deck's own files in a dispatched worktree (its `.gitignore`, task and report files, delivered inbox messages). Test recordings count as regenerable only when nothing under `.dot-agent-deck/recordings` changed in the last 7 days, the window the e2e harness protects a failed run's recording for. Anything else it prints as `KEEP: <path>`. `/verify-pr`'s reports under `target/verify-pr/` are copied out before anything is removed (step 3).

Sort every directory entry by the first rule that applies:

1. **Never removed, never asked:** `HELD_DIRS`, and an entry labelled `OPEN PR`. Report them as kept, with why.
2. **Asked, one by one:** every directory when `PROC_CHECK`, `GH_CHECK` or `DECK_CHECK` is `unavailable` (say which check could not run); and an entry whose `--recent` exits 1 or 2 (touched in the last 24 hours, or not checkable), unless rule 3 makes it finished.
3. **Finished, removed without asking:** a `WORKTREES` entry whose `--ignored` exits 0; a `DETACHED_WORKTREES` or `land-worktree` entry with `processes: none`, none of `UNPUSHED`, `COULD NOT VERIFY`, `LOCAL TAGS` or `UNCOMMITTED CHANGES` anywhere in it (its `nested …` labels included), and `--ignored` exiting 0.
4. **Abandoned, removed without asking whatever its labels:** any other directory entry — `WORKTREES`, `ABANDONED_WORKTREES`, `DETACHED_WORKTREES`, `TOOL_CACHES`, `STRAY_DIRS` — with no process in it (`processes: none`; a `WORKTREES` entry, which prints no such field, is listed only when none holds it) and `--recent` exiting 0. Its labels, and for a worktree the `KEEP:` lines `--ignored` printed, are what the report lists as lost (for example "2 unpushed commits in `<path>`", "5 untracked files").
5. **Asked:** anything left, which is an entry touched in the last 24 hours.

The rest:

- `LOCAL_BRANCHES`, `REMOTE_BRANCHES`: removed without asking, each only when `gh`, pointed at `origin`'s repository, answers immediately before the delete that no PR is open with that head branch, and for a remote branch `origin` pushes to exactly the repository it fetches from (steps 4 and 5). A branch that check cannot clear is not deleted at all, asked or not: it is reported as blocked. Unmerged branches are never listed, so never deleted; an abandoned worktree's branch survives its worktree.
- e2e temp roots (`clean-e2e-tmp`) and idle build trees (`clean-targets`): removed without asking. They hold build output and harness temp roots, not work, and each tool already decides by owning process and idleness.
- `PROCESSES`: always asked, one by one.
- `UNRECOGNISED`: shown **once, as one batch**, each entry with its size and age, and removed only as the user answers for that batch (all, some named, or none). Never removed without that answer, whatever its age: nothing says what these are.

Give each asked directory its size, last modification, process status and labels, and say of a tool cache that it is recreated on demand at the cost of a cold build. A held directory becomes removable only if its holders are stopped and a fresh run lists it.

Ask all of it — the one-by-one entries, the processes and the unrecognised batch — before removing anything, so one round of answers covers the run. When nothing needs asking, go straight to removal.

### Remove, in this order

Remove the finished and abandoned entries, and the asked entries the user confirmed, in this order. Before each directory goes, take its size — the `size=` its entry printed, or `du -sh -- '[path]'` for a `WORKTREES` entry, which prints none — and, for an abandoned one, its labels and `KEEP:` lines, for the report at the end.

1. **Processes**, only those the user confirmed. Each by its own pid, after checking the pid is still the process `cleanup.sh` listed: the same start time (`/proc/<pid>/stat` field 22, which a reused pid does not share) and the same cwd:

   ```bash
   [ "$(awk '{ sub(/.*\) /, ""); print $20 }' /proc/[pid]/stat)" = '[start]' ] \
     && [ "$(readlink /proc/[pid]/cwd)" = '[cwd]' ] && kill [pid]
   ```

   **Never by a `pkill -f` pattern.** A pattern matches every process on the box whose command line contains it, and CLAUDE.md rule 12's teardown step records one that stopped nine production panes. Never kill a `dot-agent-deck daemon` here, even when asked to in passing: that is a decision about every agent it manages and belongs to CLAUDE.md rule 15's `daemon stop`. `kill` sends SIGTERM; if a process survives it, report it rather than escalating to SIGKILL unless the user asks.

2. **Re-run `cleanup.sh`** and work from the fresh output for everything below. It drops what has gone or moved since the first run, and a held directory whose holders are now stopped appears in its own list. Sort the fresh run again by the rules above: an entry is removed without asking only if it is finished or abandoned on the fresh run, and an asked entry only if the user confirmed it with the label the fresh run still prints. An entry that was finished or abandoned on the first run and is not on this one, such as a directory touched since or now held by a unit, is asked about now or skipped and reported, never removed on the first run's word. Even the fresh run is a snapshot, so each directory removal below is gated on `cleanup.sh --holders <path>`, which re-reads `/proc` at that moment and exits 0 only when it could check and found no process of yours inside the path (1 when one is there, listing it; 2 when it could not check). On a non-zero exit, skip that directory and report why; on 2, removing it anyway is the user's call, made knowing nothing was checked, so a finished entry that hits it becomes an asked one.

3. **Worktrees** — `WORKTREES`, `ABANDONED_WORKTREES`, `DETACHED_WORKTREES` and the `land-worktree` cache. First keep the review reports: `/verify-pr` writes them to `target/verify-pr/` inside a worktree, which this step and step 8 both delete. From the main checkout, copy each one into `.dot-agent-deck/verify-pr/`, named after its worktree's whole path so two worktrees with one basename cannot overwrite each other's copy:

   ```bash
   unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE GIT_OBJECT_DIRECTORY
   mkdir -p .dot-agent-deck/verify-pr && copy_failed=false
   if wts=$(git worktree list --porcelain); then
     while IFS= read -r w; do
       for f in "$w"/target/verify-pr/*.md; do
         [ -e "$f" ] || continue
         id=$(printf '%s' "$w" | git hash-object --stdin | cut -c1-16) || id=''
         [ -n "$id" ] && cp "$f" ".dot-agent-deck/verify-pr/${w##*/}-${id}-${f##*/}" \
           || { echo "NOT KEPT: $f"; copy_failed=true; }
       done
     done < <(printf '%s\n' "$wts" | sed -n 's/^worktree //p')
   else
     echo "NOT KEPT: could not list the worktrees"; copy_failed=true
   fi
   echo "copy_failed=${copy_failed}"
   ```

   Each copy is named after its worktree's basename plus a hash of its whole path, so two worktrees cannot map to one file, and a re-copy replaces only the same worktree's report. Skip every worktree a `NOT KEPT` line names, and every worktree at all when the line says the worktrees could not be listed. When `copy_failed=true`, skip step 8 as well: `clean-targets --apply` would delete the build tree still holding that report. Report both. Worktrees must go before branches, because a branch checked out in a worktree cannot be deleted:

   A **finished** worktree goes without `--force`. A second cargo build directory is untracked, which git refuses over, so remove the ones `--build-dirs` names first, each by the exact path it printed:

   ```bash
   bash .claude/skills/tag-release/cleanup.sh --build-dirs '[worktree_path]'    # BUILD_DIR: <path> lines
   bash .claude/skills/tag-release/cleanup.sh --holders '[worktree_path]' && rm -rf -- '[build_dir]'
   bash .claude/skills/tag-release/cleanup.sh --holders '[worktree_path]' && git worktree remove '[worktree_path]'
   ```

   If git still refuses, the worktree changed since the scan: report it and skip, never reaching for `--force`. An **abandoned** worktree goes with `--force`, because its uncommitted work is exactly what the decision accepts losing and the report lists; nothing else gets `--force`. In one command, immediately before it goes: take what the report will list as lost from the worktree as it is now, not from the scan, since a `WORKTREES` row carries no labels and a scan can be minutes old (the uncommitted and untracked files, and the ignored content `--ignored` keeps); confirm that no PR has been opened on its branch since the fresh run; and confirm that nothing touched it in the meantime. A step that cannot answer stops the removal, so nothing is removed without a known loss:

   ```bash
   lost=$(GIT_OPTIONAL_LOCKS=0 git -C '[worktree_path]' status --short --untracked-files=all) \
     && { bash .claude/skills/tag-release/cleanup.sh --ignored '[worktree_path]'; r=$?; [ "$r" -eq 0 ] || [ "$r" -eq 1 ]; } \
     && printf 'lost:\n%s\n' "$lost" \
     && origin=$(git remote get-url origin) && [ -n "$origin" ] \
     && open=$(gh pr list -R "$origin" --head '[branch]' --state open --json number --jq length) \
     && [ "$open" = 0 ] \
     && state=$(gh pr view -R "$origin" '[n]' --json state --jq .state) && [ "$state" != OPEN ] \
     && bash .claude/skills/tag-release/cleanup.sh --holders '[worktree_path]' \
     && bash .claude/skills/tag-release/cleanup.sh --recent '[worktree_path]' \
     && git worktree remove --force '[worktree_path]'
   ```

   `lost:` and the `KEEP:` lines are what the report names; `--ignored` counts only when it completed (0 or 1). The `--head` lines apply to a worktree on a branch; leave them out for a detached one. The `state=` line applies to a `/verify-pr` checkout, whose PR is known by number — a `pr-<n>-verify` branch or a `*-pr-<n>-base` directory, with `[n]` that number; leave it out for any other. `--recent` also reads the worktree's own index and `HEAD`, which live in the main repository, so a file staged there since counts as a touch.

   When the chain stops on an open PR, the worktree is kept and reported like an `OPEN PR` entry under rule 1: never asked about, and never removed this run. When it stops on a holder, it is kept and reported as held, like a `HELD_DIRS` entry: it becomes removable only when a later run lists it free. When it stops on anything else — a check that could not run, or a touch since the sort — skip it and ask about it, as rule 5 would have, showing the `lost:` and `KEEP:` lines it printed.

   **Asking about a worktree marks the moment.** Right before you put the question, touch a mark file for it in your scratch directory (one per worktree, never inside the worktree), and keep the `lost:` and `KEEP:` lines you showed:

   ```bash
   touch '[mark]'
   ```

   An asked worktree the user confirmed goes the finished way, and with `--force` only when the user confirmed it knowing what it would lose. Either way, in two commands. First, everything in the chain above except the last two lines, which removes nothing; it stops on an open PR or a holder as above:

   ```bash
   lost=$(GIT_OPTIONAL_LOCKS=0 git -C '[worktree_path]' status --short --untracked-files=all) \
     && { bash .claude/skills/tag-release/cleanup.sh --ignored '[worktree_path]'; r=$?; [ "$r" -eq 0 ] || [ "$r" -eq 1 ]; } \
     && printf 'lost:\n%s\n' "$lost"
   # … and the origin, --head, state= and --holders lines from the chain above
   ```

   Compare its `lost:` and `KEEP:` lines with the ones you showed. If they differ in any line, ask again with the new lines and a fresh mark. If they match, remove it, with the open-PR checks repeated and gated on nothing having changed since the mark, which also catches an edit to a file that was already listed:

   ```bash
   origin=$(git remote get-url origin) && [ -n "$origin" ] \
     && open=$(gh pr list -R "$origin" --head '[branch]' --state open --json number --jq length) \
     && [ "$open" = 0 ] \
     && state=$(gh pr view -R "$origin" '[n]' --json state --jq .state) && [ "$state" != OPEN ] \
     && bash .claude/skills/tag-release/cleanup.sh --holders '[worktree_path]' \
     && bash .claude/skills/tag-release/cleanup.sh --recent '[worktree_path]' '[mark]' \
     && git worktree remove --force '[worktree_path]'
   ```

   The `--head` and `state=` lines apply as in the chain above. Leave out `--force` when the user's confirmation did not cover lost work. A `--recent` exit of 1 here means the worktree changed while the question was open: ask again. An exit of 2 means it could not be checked, which another question does not fix: skip it and report the `RECENT_ERROR:` line `--recent` printed, which names what it could not read. A branch whose worktree is still held stays checked out there, so `git branch -D` refuses it in the next step; report it and skip.

4. **Local branches.** Each entry is `<branch> <sha>`, where the SHA is the tip `cleanup.sh` vetted; confirm that no PR is open on that name and that the branch still points at it, and then use `-D`:

   ```bash
   origin=$(git remote get-url origin) && [ -n "$origin" ] \
     && open=$(gh pr list -R "$origin" --head '[branch]' --state open --json number --jq length) \
     && [ "$open" = 0 ] && [ "$(git rev-parse '[branch]')" = '[sha]' ] && git branch -D '[branch]'
   ```

   For a `pr-<n>-verify` branch, whose PR has a different head name, the numbered check from step 3 also runs, and like every network check it comes before the SHA comparison, so the comparison and the delete stay back to back:

   ```bash
   origin=$(git remote get-url origin) && [ -n "$origin" ] \
     && open=$(gh pr list -R "$origin" --head '[branch]' --state open --json number --jq length) \
     && [ "$open" = 0 ] \
     && state=$(gh pr view -R "$origin" '[n]' --json state --jq .state) && [ "$state" != OPEN ] \
     && [ "$(git rev-parse '[branch]')" = '[sha]' ] && git branch -D '[branch]'
   ```

   The open-PR half fails closed: when `gh` errors, `open` is never `0` and nothing is deleted. `-R` ties the lookup to the repository `git push origin` would delete from, rather than to `GH_REPO` or a configured default. A branch it stops is reported as blocked, with whether a PR is open or `gh` could not answer; it is not offered for confirmation, since no answer from the user makes the PR state known. The check also covers a PR opened after the fresh run, which `cleanup.sh` cannot see.

   **`-D`, and the `-d` this used to recommend was not the safety net it read as.** `git branch -d` tests *ancestry* — is this tip reachable from the branch's upstream, or from `HEAD` — and a squash merge never lands the branch's commits on `main`, so it refuses every correctly squash-merged branch and hints the operator straight to `-D`. Measured 2026-09-14: it would have refused all 13 correctly-merged dispatch branches. Re-measured while forking this skill on PR #1081's merged head: `error: the branch 'agent/dispatch-prd-220' is not fully merged`. A check that is wrong that often does not make anyone careful — it teaches them to type `-D` on everything, including the one branch that genuinely was not merged. The same trap is on the record at `src/main.rs:238`, where the deck's own `worktree` reclaim command says it *"never inspects git ancestry for merge state — squash-merges never enter `main`'s ancestry, and an ancestor branch with no PR must never be removed"*. Note that command drops the ancestry test in **both** directions, and this one does not: it removes worktree *directories*, which can hold work that is nowhere else, so an unmerged ancestor branch matters to it. Deleting a branch whose tip is reachable from `origin/main` loses no commit, so that arm is kept here.

   The check that does hold is the one `cleanup.sh` already made, from PR state rather than ancestry: it offers a branch only when its tip is either reachable from `origin/<default>` or carries nothing beyond what a merged, same-repo PR of that name carried, and never when an open PR or a live deck unit uses that name. The SHA comparison above is what carries that verdict to the delete — it is what catches the branch having moved since the scan, which is the one thing the scan cannot see. So delete only names `cleanup.sh` printed, and re-run it rather than reusing a stale list.

5. **Remote branches**, gated the same way, on the open-PR check and their vetted SHA. Deleting a PR's head branch closes the PR, so this check matters most here:

   ```bash
   fetch=$(git remote get-url origin) && push=$(git remote get-url --push --all origin) && [ "$push" = "$fetch" ] \
     && open=$(gh pr list -R "$fetch" --head '[branch]' --state open --json number --jq length) \
     && [ "$open" = 0 ] && [ "$(git rev-parse 'refs/remotes/origin/[branch]')" = '[sha]' ] \
     && git push --force-with-lease='refs/heads/[branch]:[sha]' origin --delete 'refs/heads/[branch]'
   ```

   The lease makes the server refuse the delete unless the branch still points at the vetted SHA there, so a push someone made after `cleanup.sh`'s fetch survives; the fully qualified `refs/heads/…` keeps a same-named tag from being what gets deleted.

   The first line requires `origin` to push to exactly the one repository it fetches from, which is the one whose refs `cleanup.sh` vetted and whose PRs the lookup reads. With a separate or second push URL the delete could land, and close a PR, in a repository nothing checked, so the branch is reported as blocked instead.

   The local comparison catches a list gone stale in your hands, and the lease catches the remote advancing since `cleanup.sh`'s fetch. Re-run `cleanup.sh` rather than working from an old list.

6. **Directories** — `xver` caches, strays and the `UNRECOGNISED` entries the user approved — by the exact path the fresh run printed:

   ```bash
   bash .claude/skills/tag-release/cleanup.sh --holders '[path]' && rm -rf -- '[path]'
   ```

   Only a path the fresh run still lists under `TOOL_CACHES`, `STRAY_DIRS` or `UNRECOGNISED`, never one under `HELD_DIRS`, and never a path built by hand or by a glob. Keep the path in single quotes exactly as printed (the quoting rule above), so a space, a glob character or shell syntax in a directory name cannot split it, expand it into other paths or run anything. A cache or stray goes without asking only when the fresh run's sort made it abandoned (`processes: none`, `--recent` exiting 0), and then with the age gate repeated in the same command, so a directory touched since the sort is skipped and asked about rather than removed:

   ```bash
   bash .claude/skills/tag-release/cleanup.sh --holders '[path]' \
     && bash .claude/skills/tag-release/cleanup.sh --recent '[path]' && rm -rf -- '[path]'
   ```

   One touched in the last 24 hours goes only when the user confirmed it with its labels in front of them. An `UNRECOGNISED` entry goes only when the user's answer for the batch included it.

7. **E2E temp roots:**

   ```bash
   cargo xtask clean-e2e-tmp            # dry run again, immediately before
   cargo xtask clean-e2e-tmp --apply
   ```

   No confirmation: temp roots hold no work, and the reaper never reaps a root whose owning process is alive. `--apply` decides each root afresh rather than from the earlier dry run's list, which keeps a root whose owning process came alive since but also lets a root cross the age threshold between the two runs. So run the dry run again right before applying and compare it with the Detect run's: if the `reap:` count or size, any per-reason count or size, or any listed path differs, say what changed in the report. The reaper prints at most 20 paths per group and says `… and N more` past that; when it does, say that the remainder is counted in the summary but not listed. Report what it removed and the per-reason summary of what it kept.

8. **Idle build trees:**

   ```bash
   cargo xtask clean-targets            # dry run again, immediately before
   cargo xtask clean-targets --apply
   ```

   No confirmation: a `target/` is build output, once the review reports are kept out of it. So run step 3's copy again immediately before this step, which also catches a report written since; skip this step entirely when either run printed `copy_failed=true`. Like the reaper, `--apply` decides each tree afresh, and it re-checks for processes holding a tree immediately before deleting it. So run the dry run again right before applying and compare its `reclaim` lines with the Detect run's; name any tree that was added in the report. A worktree step 3 removed took its tree with it, so it is no longer listed. Report the `deleted` lines and the `reclaimed` total.

Finally, prune stale worktree metadata:

```bash
git worktree prune
```

### Report

Say what was removed without asking, grouped by kind, each directory with the size taken before it went, and the reaper's and `clean-targets`' totals. **For every abandoned entry, say what was lost with it**, in plain words from its labels and `KEEP:` lines: "2 unpushed commits in `<path>` (`<subjects>`)", "5 untracked files", "a local tag `v1`". Then what the user confirmed and was removed; and what was kept or skipped and why — a held directory or a live deck unit, an open PR, a gate that refused, a `--holders` exit, an entry that changed between the runs, a branch blocked by the open-PR check, a check that was unavailable.

## Step 6 — Upgrade the box's agents that are not running

After a release, move the agent CLIs that do not update themselves (Codex, Pi, OpenCode 2.x) to their latest releases, so the box's real-agent tests run against what users install (issue #2806). Claude Code updates itself and is left alone. This runs here, not on a schedule, because the box almost always has agents running and the updater skips any agent it finds running: right after a release, when the maintainer often upgrades the deck on the box and its agents are stopped, is the likeliest quiet moment. [`docs/develop/box-agent-updates.md`](../../../docs/develop/box-agent-updates.md) says what the updater does.

**Run the installed updater by its path, under a deadline, into a result file of this release's own.** The path is the one `scripts/box/bootstrap.sh` installs, so a different `dad-agent-update` earlier on `PATH` is never run. `timeout` sends `TERM` first, which makes the updater put back an OpenCode it had moved aside, and kills it only 25 minutes later: the updater acts on `TERM` only once a running install has returned, and each install has its own 20-minute limit plus a minute's grace, so the restore runs before any kill. The result file holds this run's output and exit status alone, so the report never picks up an earlier run's lines from the shared log:

```bash
U="$HOME/.local/bin/dad-agent-update"
R="$HOME/.local/state/dad-agent-update-v<X.Y.Z>.txt"
[ -x "$U" ] || { echo "dad-agent-update is not installed here; skipping"; exit 0; }
{ timeout --kill-after=25m 2h "$U"; echo "exit=$?"; } > "$R" 2>&1; cat "$R"
```

**Where it runs depends on whether the user is upgrading the deck on this machine**, so ask rather than guess when that is unclear:

- **Upgrading the deck:** the agents are stopped only while the deck is down. A deck that restores its sessions on start brings them straight back, and this session runs inside the deck too, so it cannot run the updater in that window itself. Give the user the block above, with the version filled in, to run between stopping the old deck and starting the new one. When you are back, read `$R`; if it is missing, or has no `exit=` line, say the run did not happen or did not finish, and report nothing from the shared log.
- **Not upgrading:** run the block here. It can take up to the two-hour deadline, so run it in the background and read `$R` when it ends.

How to read the result:

- **`exit=0`** is a finished run; **`exit=124`** means the deadline stopped it, and **`exit=143`** that it was stopped some other way: report which. **`exit=137`** means it was killed outright, which can leave OpenCode's install moved aside as `node_modules.dad-agent-update-prev`: before any OpenCode session starts again (before the deck starts, in the hand-off), run the block once more, since a later run puts a copy left aside back once no install is busy in that prefix, and report what it says. A run that found another one holding its lock prints `another run holds … nothing done` and upgraded nothing.
- **It decides per agent**: an agent with any process running is skipped and keeps its version until the next release's run, and the others are upgraded. Codex's own background app-server daemon does not count as Codex running: it is a separate install the upgrade does not touch (issue #3006). So run it whether or not some agents are open. Do not stop an agent to make room for it.
- **Report one line per agent**: `upgraded <old> -> <new>`, `<version> is current`, or `skipped, busy` with the version that is waiting.
- **Report every `WARNING` line with its text, and do not assume the agent is intact.** Most say what happened: `restored <version>` means the old install is back; `skipped` means nothing was installed. Two need attention before sessions of that agent are started again: `could NOT restore` (OpenCode's install is missing; the line names where its copy was moved) and `now <version>` after a failed upgrade, or a `--version` that reports something else (the install changed and may not run). Name the agent and the line, and leave the repair to the user rather than retrying blindly.

## Guidelines

- **Review the fragments before proposing a version.** The bump is derived from their types, so a mistyped type changes the release.
- **The bump policy is `docs/develop/versioning.md`.** `analyze.sh` is the implementation of the table there, including the pre-1.0 recalibration where `breaking` bumps the *minor* and `feature`/`bugfix` are patches. Do not restate the policy — read it there, and if you change one, change both.
- **Keep the What's new entries brief.** One line each, features and removals only; the docs page and "ask your agent" carry the detail. If entries drift into bug fixes, users stop reading them.
- **Keep the tag message to one or two sentences.** The GitHub Release body comes from the fragments, not from here.
- **Within a release, clean up only after tagging**, never before. Run on its own, Step 5 has no such precondition.
