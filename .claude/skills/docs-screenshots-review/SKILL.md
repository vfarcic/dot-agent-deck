---
name: docs-screenshots-review
description: 'Check that a change to the user-facing docs covers both clients (the TUI and the desktop app) unless the feature exists in only one, keep screenshots out of the agent-facing docs pages, and keep the landing page''s and the installation page''s screenshots current. Use whenever you create, edit, move or delete any file under docs/ that is NOT under docs/develop/ (the pages published to deck.devopstoolkit.ai), or the home page (site/landing/), in any task, including when the docs edit is a side effect of a code change, a changelog-driven update or a one-line fix. Also use when a user-visible UI change (TUI or desktop app) makes a screenshot on the landing page or in docs/installation.md stale. Invoke it before you report the docs change as done. Screenshots of a change for its pull request are pr-create''s, not this skill''s.'
user-invocable: true
---

# Both clients, and the few screenshots, for docs changes

The user docs under `docs/` (not `docs/develop/`, which is never published) and the site's home page describe two clients of one daemon, the TUI and the desktop app. This skill makes sure every docs change covers both clients, and that screenshots appear only where a person looks at them.

**Who reads what** (PRD #1419, issue #2438). The published docs are written for the user's agent: they are served as raw Markdown, through `llms.txt` and `llms-full.txt`, and by `dot-agent-deck docs`. An agent reads an image's alt text, not the picture, so **the docs pages carry no screenshots**: what a user sees is said in words. Two pages are read by people and keep theirs: the **landing page** (`site/landing/index.html`) and **`docs/installation.md`**, which the landing page links as GitHub renders it. The maintainer reviews both whenever they change. A person reviewing a UI change sees it in the **pull request**, whose screenshots the [`pr-create`](../pr-create/SKILL.md) skill asks for, **always in both the light and the dark theme**, side by side (PR #2491).

## 0. Show and explain both clients, unless only one has the feature

**The rule: every page explains both the TUI and the desktop app, unless the feature works in only one of them.** Most features live in the daemon, so both clients have them; they just present them differently (a card or a row, a tab or a group, `Ctrl+n` or **New agent**). Name both where they differ. Do not write a page or a paragraph that describes only the TUI and leaves the desktop app implied, or the other way round.

A feature one client lacks is the exception, and it is stated, not left implicit: say which client has it, so a reader of the other client knows why they do not see it. Known examples when this was last checked: the Schedules manager is TUI-only; several daemons on one dashboard is desktop-only. Add a deck is in both clients (`A` in the TUI), and only the TUI's adds a deck in a Kubernetes cluster until the desktop's screens land (PRD #2662). Treat that list, and the desktop feature inventory in [PRD #1321's archived document](https://github.com/vfarcic/dot-agent-deck/blob/764d6c144994d546936d879e2fdd624b0e202ec0/prds/done/1321-user-docs-both-clients.md), as a starting point that goes stale as features move, not the source of truth: check "both have it" or "only one has it" against the code before writing it (CLAUDE.md rule 17).

On the landing page, the reader should not have to choose a client, so both clients' images sit **side by side**, each labelled (the story rows in `site/landing/index.html` are the pattern). **The desktop app comes first** in every pair, on the left or on top when stacked, and in text that names both clients, because the desktop app is becoming the main interface (the maintainer's decision of 2026-12-05, issue #2664); `xtask/site/tests/landing_page_clients.rs` checks the landing page's pairs. In `docs/installation.md`, one image per client goes under a `**Desktop:**` and a `**TUI:**` label, desktop first, with a blank line around each image.

## 1. Describe the screen in words, not with an image

On every published page except `docs/installation.md`, do not add an image. Where a section is about a screen (a pane, a dialog, a form, a status, a layout), say what the user sees in it: the labels, buttons, states and where they are, for each client that has it. That sentence is what the reader acts on, and it does not go stale silently the way a picture does, because it is text a reviewer reads in the diff.

## 2. Keep the landing page's and the installation page's screenshots current

When the change, or the code change behind it, alters a screen one of those two pages shows (a label, a column, a button, a status word), regenerate that image. List what they use with:

```bash
grep -oE '/img/[A-Za-z0-9._-]+' site/landing/index.html docs/installation.md | sort -u
```

**Images named `<scenario>-<client>.png` come from `cargo docs-screenshots`**; [`docs/develop/docs-screenshots.md`](../../../docs/develop/docs-screenshots.md) is the reference. Two generated images keep other names: the hero pair, `orchestration-desktop-home.png` and `orchestration-tui-home.png`, are the `hero` scenario's dark images (`--scenario hero --single-theme dark --out <a scratch directory>`, then copy `hero-desktop.png` and `hero-tui.png` over them). Refresh both together, and with them their alt text in `site/landing/index.html` and `README.md`, the captions under them, the desktop one's `og:image:alt` and `twitter:image:alt`, and, when an image's size changes, its `width`, `height` and share of `--hero-columns` on the landing page.

**Light and dark, and what that means for these two pages.** Every screenshot of a user-visible change is captured in both themes, `<scene>-<client>-light.png` and `<scene>-<client>-dark.png` (PR #2491; [Light and dark](../../../docs/develop/docs-screenshots.md#light-and-dark)). That rule is for the screenshots that show a change, in its pull request. The landing page and `docs/installation.md` keep their existing images: one per client, in the dark theme, under the theme-less names they reference. So regenerate one of them with `--single-theme dark`, which writes that name in that theme; a plain run writes the light and dark pair under other names, which those pages do not use. Showing these pages' images in pairs, or following the landing page's own theme toggle, would be a change to the pages, for the maintainer to ask for, not something to do while refreshing an image. A PR that regenerates one still shows the changed screen in both themes in its body, as `pr-create` says.

```bash
cargo docs-screenshots --list
cargo docs-screenshots --scenario <name> --client <tui|desktop> --single-theme dark   # into docs/img, which is site/static/img
```

Regenerate only the images those pages use: `--scenario` and `--client` narrow the run, and an image nothing references is not committed (`git status` after the run shows any the command wrote besides). Whatever fonts the machine has are fine; the maintainer reviews these pages on every change. Look at each image before committing it, and at the light version of the screen too (a plain run into a scratch `--out`), since the PR shows both, and never commit one that shows a real home path, host name, token or someone else's project.

**The other images are hand-made** (`busy-deck-real.webp`, `dispatch.webp` and the like). When one goes stale, tell the user in your report: the page, the image, what it should show now.

Then build the site, `cargo xtask site <a-new-directory>`, which fails on a broken image or link.

## 2a. Call the product DOT Deck

CLAUDE.md rule 24 is the naming rule; check the page or the landing page against it. The first mention on the page reads "DOT Deck (`dot-agent-deck`)", later prose says "DOT Deck", and commands, file names, the config file, environment variables and the repository stay `dot-agent-deck`. "Agent Deck" on its own is another project's name: find it with

```bash
grep -niE 'agent[[:space:]]+deck' <the files you changed> \
  | sed -E 's#/Volumes/Agent Deck##g; s#Agent Deck(\.app|_)##g' \
  | grep -iE 'agent[[:space:]]+deck'
```

and rewrite every hit. The `sed` removes only the allowed names, not the whole line, so a bare name on the same line as `Agent Deck.app` is still reported, and `-i` catches any capitalisation. It reads one line at a time, so a name broken across two lines escapes it: read the diff too. What the `sed` lets through is the desktop app's bundle (`Agent Deck.app`), the volume its disk image mounts and the release's file names, which keep that name until the maintainer decides how to migrate it; text that points the user at one of them names it exactly. The landing page's own test (`xtask/site/tests/landing_page_metadata.rs`) fails on the bare name there, so this grep matters most for `docs/`.

## 2b. Review the writing and size budget

For each changed user page, check CLAUDE.md rule 21 alongside the both-clients and naming checks:

- Start with a 2–3 sentence summary for people saying what the feature does and the one command or click that starts it.
- Read sections on their own: name the command, setting and context they need, replacing "see above" references.
- Check for lines longer than about 1,000 characters. Shorten prose or split it into focused paragraphs, keeping each paragraph on one line (CLAUDE.md rule 10); do not hard-wrap it to meet the limit.
- Run `DAD_REMOTE_EXEC=local cargo nextest run -p xtask-site --test page_size_budget`. Its page, total and generated-bundle token budgets live in `xtask/site/tests/page_size_budget.rs`; move implementation detail to `docs/develop/` or split by user goal when a page outgrows them, rather than raising the caps.
- Run `DAD_REMOTE_EXEC=local cargo nextest run -p xtask-site --test legacy_anchors`. Keep moved sections' old anchors as `###` pointer headings with their original text under `## Sections that moved to other pages`, followed by links to the new sections. Add a page-level redirect when a page URL moves; the redirect alone does not preserve heading anchors. The baseline and guard are in `xtask/site/tests/legacy_anchors.rs`.

## 3. Report

Say in your report which of the two pages' images you regenerated, or that the change alters none of them, whether the naming and writing checks found anything, and the size-budget and legacy-anchor test results.

## Why a skill and not a hook

Most tasks never touch `docs/` or the home page, so this is a skill rather than a `CLAUDE.md` rule that every session would load. If agents turn out not to invoke it reliably, the fallback is a hook scoped to edits under `docs/**` that prompts for this review. That hook is **not built**; it is the next step only if this skill is observed being skipped (PRD #1321).
