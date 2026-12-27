---
name: publish-docs
description: Deploy the docs site from main to Netlify production (deck.devopstoolkit.ai) without cutting a SemVer release. Use when docs/site changes need to go live between releases.
user-invocable: true
---

# Publish Docs (no new release)

Builds the docs site from `origin/main` and deploys it to Netlify production, which serves `deck.devopstoolkit.ai` (and `agent-deck.devopstoolkit.ai`, which redirects to it path for path), labelled `docs-main-<short-sha>`. Does **not** create a release, version bump, binary build, Homebrew formula, Scoop manifest, or GitHub release, and pushes nothing to the repository.

**When not to use:** when cutting a versioned release, or when unreleased code changes should ship too, use [`tag-release`](../tag-release/SKILL.md). A release publishes the docs itself through the same workflow, so do not run this skill inside `/pr-create`, `/prd-full` or a release.

## What a publish builds

`.github/workflows/docs-publish.yml` checks out `main`, runs `cargo xtask site` (`xtask/site`) over `docs/published.toml`, and deploys the result to Netlify. The site is the landing page from `site/landing/`, each manifest page as HTML at `/docs/<route>/` and as raw Markdown at `/docs/<slug>.md`, `docs-search.json`, `llms.txt`, `llms-full.txt`, the `llms-<area>.txt` bundles, `sitemap.xml`, the images under `site/static/img/` (`docs/img` is a symlink to it) and the redirects for old URLs.

**Keep its two jobs apart when you change the workflow.** `site-build` compiles the site with a read-only token and no secret, and uploads `site/build` as `docs-site`. `netlify-deploy` holds the Netlify secrets, checks out the same commit, and deploys `build/public` with `--no-build`, so it runs no code from the site's build.

`dot-agent-deck docs` prints the pages embedded when that binary was built, so installed binaries pick up doc changes only with the next release.

## Workflow

### Step 1: Fetch

The workflow builds `origin/main` whatever is checked out locally, and so do the commands below:

```bash
git fetch origin
```

### Step 2: Confirm there are docs/site changes since the last release

```bash
LAST_TAG=$(git tag --list 'v*' --sort=-v:refname | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -1)
echo "Last release: ${LAST_TAG}"
git log --oneline "${LAST_TAG}..origin/main" -- docs/ site/ xtask/site/ src/published_docs.rs
git diff --stat "${LAST_TAG}..origin/main" -- docs/ site/ xtask/site/ src/published_docs.rs
```

`xtask/site/` and `src/published_docs.rs` generate the site, so a change there counts. A change under `docs/develop/` does not. If nothing is left, tell the user and stop.

### Step 2b: Build the site locally (optional)

This is the command the workflow runs, so a broken link or a manifest error shows up here first. It refuses an output directory that is not empty. Run it in a checkout at `origin/main`: the user's own, or a detached worktree at a disk-backed sibling path (CLAUDE.md rule 14), which you ask about before creating. Skip it when the user has just done this on that commit.

```bash
rm -rf site/build   # generated output, gitignored
cargo xtask site site/build/public
```

### Step 3: Show the user what will change

Show the deploy label, `docs-main-<short-sha>` with the SHA from `git rev-parse --short=7 origin/main`, and the commits from Step 2. Ask the user to confirm before triggering the workflow.

### Step 4: Trigger the workflow

```bash
before=$(gh run list --workflow=docs-publish.yml --limit 1 --json databaseId --jq '.[0].databaseId // 0'); echo "before=$before"
gh workflow run docs-publish.yml --ref main   # normally prints the run's URL; its last path segment is the run id
```

If it succeeds without printing a URL, do not dispatch again. Find the run with the `before` you noted, as [`ci-on-demand.md`](../../../docs/develop/ci-on-demand.md#finding-the-run-a-dispatch-started) says.

### Step 5: Watch the run

```bash
gh run watch <run id> --exit-status
```

### Step 6: Check the live site

Once the run is green, check what it published rather than trusting the run. Use one top-level and one `desktop/` slug from `docs/published.toml`:

```bash
BASE=https://deck.devopstoolkit.ai
# 1. The HTML page: 200, text/html, its title, canonical and Markdown alternate.
curl -sSI "$BASE/docs/getting-started/" | grep -iE '^(HTTP|content-type)'
curl -sS "$BASE/docs/getting-started/" | grep -E '<title>|rel="canonical"|type="text/markdown"'
# 2. The slashless form reaches the same page, and the Markdown is served.
curl -sSI "$BASE/docs/desktop/settings" | grep -iE '^(HTTP|location)'
curl -sSI "$BASE/docs/getting-started.md" | grep -iE '^(HTTP|content-type)'
# 3. The sitemap, a bundle and the search index.
curl -sS "$BASE/sitemap.xml" | head -5
curl -sS "$BASE/sitemap.xml" | grep -c '<lastmod>'
curl -sSI "$BASE/llms-orchestration.txt" | grep -iE '^(HTTP|content-type)'
curl -sS "$BASE/docs-search.json" | head -c 200; echo
# 4. The old domain redirects.
curl -sSI https://agent-deck.devopstoolkit.ai/docs/getting-started.md | grep -iE '^(HTTP|location)'
```

What each must show:

- The HTML page answers `200` with `content-type: text/html`, and has its `<title>`, its canonical (`$BASE/docs/<route>/`) and its `text/markdown` alternate.
- The slashless URL answers `200` or a `301` to the slashed one, never a `404` or a redirect loop. The `.md` answers `200` with `text/markdown; charset=utf-8`.
- The sitemap's `<loc>`s end in `/`, and the `<lastmod>` count equals the number of `<url>` entries. A count of `0` means the build could not read the dates, usually from a shallow clone; the `site-build` log says `no <lastmod> in sitemap.xml` and why.
- The bundle answers with `text/plain; charset=utf-8`, and the search index is JSON starting `{"pages":[`.
- The old domain answers `301` with the same path on the new domain. A `200` means the rules from `alias_domain_redirects` (`xtask/site/src/lib.rs`) did not reach the deploy.

The deploy is already live, so report a failure as a finding, with the command and its output.

### Step 7: Report result

Give the deploy label, the Netlify production URL from the run summary (site `agent-deck-devopstoolkit-ai`) and what Step 6 found. The next release deploys again, labelled `docs-v<semver>`.

A docs-only publish needs no changelog fragment, and publishing the same SHA twice is harmless.
