---
name: docs-screenshots-review
description: 'Check that a change to the user-facing docs covers both clients (the TUI and the desktop app) unless the feature exists in only one, keep screenshots out of the agent-facing docs pages, and keep the landing page''s and the installation page''s screenshots current. Use whenever you create, edit, move or delete any file under docs/ that is NOT under docs/develop/ (the pages published to deck.devopstoolkit.ai), or the home page (site/landing/), in any task, including when the docs edit is a side effect of a code change, a changelog-driven update or a one-line fix. Also use when a user-visible UI change (TUI or desktop app) makes a screenshot on the landing page or in docs/installation.md stale. Invoke it before you report the docs change as done. Screenshots of a change for its pull request are pr-create''s, not this skill''s.'
user-invocable: true
---

# Both clients, and the few screenshots, for docs changes

The user docs under `docs/` (not `docs/develop/`) and the site's home page describe two clients of one daemon, the TUI and the desktop app. This skill makes sure a docs change covers both, and that screenshots appear only where a person looks at them. Writing, adding or moving a page is [`user-docs`](../user-docs/SKILL.md); load that too.

**Who reads what.** The published docs are written for the user's agent, which reads an image's alt text and not the picture, so **the docs pages carry no screenshots**. Two pages are read by people and keep theirs: the **landing page** (`site/landing/index.html`) and **`docs/installation.md`**. The maintainer reviews both whenever they change. Screenshots of a UI change belong in its pull request, in both the light and the dark theme; [`pr-create`](../pr-create/SKILL.md) asks for them.

## 0. Show and explain both clients, unless only one has the feature

**Every page explains both the TUI and the desktop app, unless the feature works in only one of them.** Most features live in the daemon, so both clients have them and present them differently (a card or a row, a tab or a group, `Ctrl+n` or **New agent**). Name both where they differ, and do not leave the other client implied.

When one client lacks a feature, say which client has it, so a reader of the other knows why they do not see it. Known examples when this was last checked: the Schedules manager is TUI-only; several daemons on one dashboard and Add a deck (which a terminal reaches with `dot-agent-deck remote setup`) are desktop-only. That list goes stale as features move, so check the code before writing "both have it" or "only one has it" (CLAUDE.md rule 17).

**The desktop app comes first** in every pair of images, on the left or on top when stacked, and in text that names both clients (the maintainer's decision of 2026-12-05, issue #2664).

- On the landing page both clients' images sit side by side, each labelled; the story rows in `site/landing/index.html` are the pattern, and `xtask/site/tests/landing_page_clients.rs` checks the pairs.
- In `docs/installation.md`, one image per client goes under a `**Desktop:**` and a `**TUI:**` label, with a blank line around each image.

## 1. Describe the screen in words, not with an image

On every published page except `docs/installation.md`, do not add an image. Where a section is about a screen (a pane, a dialog, a form, a status, a layout), say what the user sees in it, for each client that has it: the labels, buttons and states, and where they are.

## 2. Keep the landing page's and the installation page's screenshots current

When the change, or the code change behind it, alters a screen one of those two pages shows, regenerate that image. List what they use with:

```bash
grep -oE '/img/[A-Za-z0-9._-]+' site/landing/index.html docs/installation.md | sort -u
```

**Images named `<scenario>-<client>.png` come from `cargo docs-screenshots`** ([`docs-screenshots.md`](../../../docs/develop/docs-screenshots.md)). These two pages show one image per client, in the dark theme, under theme-less names, so pass `--single-theme dark`; a plain run writes `-light` and `-dark` files they do not use. Showing pairs there, or following the landing page's theme toggle, is a change for the maintainer to ask for.

```bash
cargo docs-screenshots --list
cargo docs-screenshots --scenario <name> --client <tui|desktop> --single-theme dark   # into docs/img, which is site/static/img
```

**The hero pair keeps other names**: `orchestration-desktop-home.png` and `orchestration-tui-home.png` are the `hero` scenario's dark images. Run `--scenario hero --single-theme dark --out <a scratch directory>` and copy `hero-desktop.png` and `hero-tui.png` over them. Refresh both together, along with their alt text in `site/landing/index.html` and `README.md`, the captions under them, the desktop one's `og:image:alt` and `twitter:image:alt`, and, when an image's size changes, its `width`, `height` and share of `--hero-columns` on the landing page.

Commit only images a page references; `git status` shows what else the run wrote. Look at each image first, and at the light version of the screen (a plain run into a scratch `--out`), because the PR shows both. Never commit one that shows a real home path, host name, token or someone else's project. The machine's fonts do not matter.

**The other images are hand-made** (`busy-deck-real.webp`, `dispatch.webp` and the like). When one goes stale, name the page, the image and what it should show now in your report.

Then build the site, `cargo xtask site <a-new-directory>`, which fails on a broken image or link.

## 2a. Call the product DOT Deck

Check the page against CLAUDE.md rule 24, and find "Agent Deck" on its own, which is another project's name, with:

```bash
grep -niE 'agent[[:space:]]+deck' <the files you changed> \
  | sed -E 's#/Volumes/Agent Deck##g; s#Agent Deck(\.app|_)##g' \
  | grep -iE 'agent[[:space:]]+deck'
```

Rewrite every hit. The `sed` removes the allowed names: the desktop bundle `Agent Deck.app`, the volume its disk image mounts, and the release's file names. The grep reads one line at a time, so read the diff too for a name broken across two lines. `xtask/site/tests/landing_page_metadata.rs` checks the landing page only.

## 2b. Review the writing and size budget

Check each changed user page against [`user-docs`](../user-docs/SKILL.md): the opening summary, sections that stand alone, and no maintainer detail. Then:

- Shorten or split a paragraph longer than about 1,000 characters; do not hard-wrap it (CLAUDE.md rule 10).
- Run both tests. `user-docs` says what to do when one fails.

  ```bash
  cargo nextest run -p xtask-site --test page_size_budget --test legacy_anchors
  ```

## 3. Report

Say which of the two pages' images you regenerated, or that the change alters none of them, whether the naming and writing checks found anything, and the results of the two tests.
