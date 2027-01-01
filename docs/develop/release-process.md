# The release process: reasons behind the steps

> **Developer / maintainer reference.** The procedure is the [`tag-release`](../../.claude/skills/tag-release/SKILL.md) skill. This page holds the history and the reasons that whoever changes the skill or its scripts needs, and that a release run does not. It is not published.

Related pages: [`versioning.md`](versioning.md) (the bump policy), [`whats-new-entries.md`](whats-new-entries.md) (the entries and why they land by PR), [`desktop-signing.md`](desktop-signing.md) (the certificate), [`governance.md`](governance.md) (`RELEASE_TOKEN` and direct pushes), [`target-cleanup.md`](target-cleanup.md) and [`e2e-temp-dirs.md`](e2e-temp-dirs.md) (two of the cleanup tools), and [`box-agent-updates.md`](box-agent-updates.md) (the last step).

## Why a workflow pushes the pin and the tag

Until issue #1089 the skill told a person to bump the `flake.nix` pin, commit it, push it to `main` and create the tag by hand. For an admin that push succeeds and prints `remote: Bypassed rule violations for refs/heads/main`, so the protected branch was bypassed silently at every release. `tag-release.yml` now does both under the `RELEASE_TOKEN` admin PAT.

The same issue forked the skill from the `dot-ai-tag-release` mirror, because its most important step was already specific to this repository and a sync would have deleted it.

## Why the dispatch names a SHA

`expected_head` is optional in the workflow so that a dispatch from GitHub's page still works. Omitting it weakens the human checkpoint. The workflow recomputes the version from the fragments, which catches a typo, a stale reading and a fragment that changed the bump. It does not catch a fragment of the same bump class that merged in between, because the computed version is then identical. With the SHA the workflow refuses instead.

The workflow does not rebase and retry when `main` advances under its pin push: that would move the pin onto a tree nobody inspected.

`main`'s CI run for the SHA must be green because pull requests do not run `build-macos`, so that run is the first one that tests macOS.

## Why the release stays a draft

Issue #2878: no client and no `brew` may see a release that lacks an asset. `release.yml` uploads everything to a draft, and `scripts/release-publish-gate.sh` answers `PUBLISH` or `REFUSE <reason>` before `release-publish.yml` publishes. Publishing without a desktop platform (`leave_out`) is accepted only from a run a person dispatched. `rerun-unacquired.yml` reruns a release whose only failures are jobs GitHub gave no runner, up to three times: v0.52.4 needed exactly three.

## The images and the chart of a cluster deck

PRD #2662. `release.yml`'s `images` job publishes three packages for each release, all named by `scripts/release-images.sh`:

| Package | What it is |
| --- | --- |
| `ghcr.io/vfarcic/dot-agent-deck/deck:<version>` | the daemon a cluster deck's pod runs, for amd64 and arm64 |
| `ghcr.io/vfarcic/dot-agent-deck/agent:<version>` | the image its agents run in, for amd64 and arm64 |
| `oci://ghcr.io/vfarcic/charts/dot-agent-deck`, version `<version>` | the chart, which names both images by digest |

`dot-agent-deck cluster-deck prepare` prints a `helm` command for exactly that chart and its own version. `the_release_publishes_the_chart_prepare_asks_for` (`src/cluster_deck_cli/prepare.rs`) fails when the two drift apart.

**The binaries are the release's own.** `images/Dockerfile`'s `build` stage compiles the deck for `cargo xtask images`; a release replaces that stage with the binaries the `build` job made. The amd64 one is linked on `ubuntu-latest`, so the images' Debian must have a glibc at least that new: v0.52.5 needs 2.39, Debian bookworm has 2.36 and trixie 2.41. Each image runs the binary once while it is built, so a runner that moves past the base fails the `images` job and the release stays a draft. The fix is a newer base in `images/Dockerfile`.

**A registry has no drafts.** The version is therefore readable on ghcr.io some minutes before the release is published, and stays there if the release never is. Nothing points at it in that time: no `latest` tag is pushed, and the build that asks for this version is on the draft. Both architectures are pushed without a tag, and the binary checked, before the version's tag exists.

**A version with build metadata (`+…`) is refused**, in `prepare` and again by the script, because a registry tag holds no `+`: `1.2.3+one` and `1.2.3+two` would both be published as `1.2.3`.

**The tools are pinned by digest**: BuildKit and Syft as images in `scripts/release-images.sh`, the Dockerfile's frontend on its first line. Renovate moves all three.

**The coding agents are pinned by lockfile.** The agent image installs Claude Code, Codex, OpenCode and Pi with `npm ci --ignore-scripts` from `images/agents/`, and then runs the install scripts of Claude Code and OpenCode, which put their programs in place, in a step with no network. Renovate opens a pull request for each agent, three days after its release, and does not merge it: run that agent's real-agent test first, because no CI job does. Its Debian packages are whatever Debian serves on the day of the build: a snapshot would pin them, but Renovate has no source to move one. Antigravity is not in the published image, because we found no permission from Google to pass it on; `images/Dockerfile.antigravity` adds it for the KinD tests, pinned by checksum, and says how to move it in.

**The gate** reads the three back with no credential, renders the chart, checks it installs exactly those two digests, and looks for each one's attestation. That comes last in the job, so a digest that has it was also signed and has its SBOM. `leave_out` does not cover the images or the chart. `publish` also waits for the `images` job to succeed, because the gate cannot tell what an earlier run pushed from what this one did.

**A rerun** builds and pushes the version again while the release is a draft. Once it is published the job skips every step that pushes, signs or attests.

**The first release needs a person, once.** ghcr.io creates a package private, and no workflow can change that. The first run therefore ends in the gate's `cannot be read without an account`, with the release still a draft. Make `dot-agent-deck/deck`, `dot-agent-deck/agent` and `charts/dot-agent-deck` public in each package's settings on GitHub, then rerun the failed jobs.

**On a pull request**, `release-images-check.yml` runs the same script against a registry inside the job when the images, the chart, the script or `release.yml` change, with the latest release's binaries. It does not sign, because that needs the release's identity, and it does not run on any other pull request.

To check a published version by hand, name the ref the release ran from. A tag push signs as the workflow at that tag, and a release dispatched by hand as the workflow at the branch it was dispatched from, whatever version it was given. The first command is for a tag push, the second for a dispatch from `main`:

```bash
cosign verify ghcr.io/vfarcic/dot-agent-deck/deck:<version> --certificate-oidc-issuer https://token.actions.githubusercontent.com --certificate-identity https://github.com/vfarcic/dot-agent-deck/.github/workflows/release.yml@refs/tags/v<version>
cosign verify ghcr.io/vfarcic/dot-agent-deck/deck:<version> --certificate-oidc-issuer https://token.actions.githubusercontent.com --certificate-identity https://github.com/vfarcic/dot-agent-deck/.github/workflows/release.yml@refs/heads/main
gh attestation verify oci://ghcr.io/vfarcic/dot-agent-deck/deck:<version> --repo vfarcic/dot-agent-deck
```

## Cleanup: what is removed without asking

The maintainer decided this on 2026-12-07, in two steps. First: "Can we change the process so that you don't ask me for branches, worktrees, and dirs that contain work that is finished?" Then: anything that no running deck unit and no open PR uses, and that nothing has touched for 24 hours, is abandoned and is removed whatever its labels, with the report saying what was lost. Only the confirmations went. Each check that runs immediately before a removal stayed.

`~/Downloads` is not read on macOS, also when it or `$HOME` is the sibling root, because listing it can wait forever on a privacy prompt (issue #2754).

An orchestration member is reported by `dot-agent-deck roles --json` with its orchestration's folder rather than its own. A worker running in another worktree is therefore protected there by its process, which the process check and `--holders` see.

### Why branches are deleted with `-D`

`git branch -d` tests ancestry: whether the tip is reachable from the branch's upstream or from `HEAD`. A squash merge never puts the branch's commits on `main`, so `-d` refuses every correctly squash-merged branch and hints at `-D`. On 2026-09-14 it would have refused all 13 correctly merged dispatch branches. A check that is wrong that often teaches people to type `-D` everywhere, including on the one branch that was not merged.

What replaces it is PR state. `cleanup.sh` offers a branch only when its tip is reachable from `origin/<default>` or carries nothing beyond what a merged same-repo PR of that name carried, and never when an open PR or a live deck unit uses the name. The SHA comparison in the delete command catches a branch that moved since the scan, and the open-PR check catches a PR opened since.

`dot-agent-deck worktree reclaim` ignores ancestry in both directions, because it removes directories, which can hold work that exists nowhere else. Deleting a branch whose tip is reachable from `origin/main` loses no commit, so `cleanup.sh` keeps that case.

### Why processes are never killed by pattern

A `pkill -f` pattern matches every process on the machine whose command line contains it. One aimed at a sandbox daemon on 2026-09-15 stopped nine production panes ([#428](https://github.com/vfarcic/dot-agent-deck/issues/428#issuecomment-5688814518)).
