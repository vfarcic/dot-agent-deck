---
name: user-docs
description: Write, add, move or remove a published user page, meaning any Markdown file under docs/ that is not under docs/develop/. Covers what a user page may say, the manifest entry and bundle a new page needs, size budgets, old heading anchors and redirects, and how the build keeps maintainer pages private. Load it whenever a task touches such a page, together with docs-screenshots-review, which covers both clients and screenshots.
user-invocable: true
---

# Writing and publishing user docs

This is the procedure behind [CLAUDE.md](../../../CLAUDE.md) rules 11 and 21. A page is written once, as Markdown. It is then published as HTML at `/docs/<route>/`, as raw Markdown at `/docs/<slug>.md`, in the site's `llms` files, and inside the binary, where `dot-agent-deck docs <slug>` prints it.

Also load [`docs-screenshots-review`](../docs-screenshots-review/SKILL.md): every page covers both the TUI and the desktop app, and that skill says how.

## What a page says

- What the feature does for the user, what they do, what they see, what they can configure, and what to do when it goes wrong.
- It opens with a 2–3 sentence summary: what the feature does and the one command or click that starts it.
- Each section makes sense when an agent retrieves it alone. Name the command, setting or context instead of writing "see above".
- Leave out internal mechanisms and names, byte- or protocol-level behaviour, timings and their history, issue and PRD history ("before this change…"), what a test proves, and exhaustive internal edge cases. Do not explain why the deck is built the way it is. Say what the user gets: not "the orchestrator cannot notice a stuck worker, so the deck…", but "if a worker stops responding, the deck tells the orchestrator". Such detail goes to `docs/develop/` when a maintainer needs it.
- The name follows CLAUDE.md rule 24: "DOT Deck (`dot-agent-deck`)" on first mention, "DOT Deck" after it.

## Add a page

1. Write the page under `docs/`. Its title is its first `#` heading. There is no front matter and no sidebar file.
2. Add a `[[page]]` entry to [`docs/published.toml`](../../../docs/published.toml) with `slug` (the path under `docs/` without `.md`), `title` (equal to the first heading, or the build refuses it) and a one-line `description`. The order of the entries is the reading order.
3. Name the page in its area in `xtask/site/src/bundles.rs`.
4. Link to other pages with relative `.md` links. The build checks them and rewrites them for the HTML pages.

A page cannot be kept private by leaving out its entry: `cargo test-fast` fails for an unlisted page. `cargo xtask site <out-dir>` builds the site locally and runs its link check.

## Keep a page within its size

The limits are in `xtask/site/tests/page_size_budget.rs`. When a page outgrows its limit, move implementation detail to `docs/develop/` first, and split the page by user goal only after that. Do not simply raise the limit.

## Move a section or a page

`xtask/site/tests/legacy_anchors.rs` fails when an old heading anchor disappears.

- **A section that moves**: on the old page, under `## Sections that moved to other pages`, add a `###` heading with the original heading text, followed by a link to the new section.
- **A page whose URL changes**: also add a page-level redirect, an entry in `RETIRED_PAGES` in `xtask/site/src/lib.rs`. A redirect alone does not preserve the page's heading anchors.

## Maintainer pages stay private

Contributor and maintainer documentation goes in `docs/develop/`. The build enforces that nothing there is published: it refuses a `develop/` slug, a page or image that resolves into that directory (a symlink included), and a published link into it. Link such a page from `CONTRIBUTING.md`, and from the root `README.md` if useful. When it is unclear whether a page is for users or for maintainers, ask.
