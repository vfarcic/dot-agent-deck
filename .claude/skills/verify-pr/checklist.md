# verify-pr review rubric

Read this during Phase 3, with the diff open. Every item is either a repo rule from `CLAUDE.md` / `CONTRIBUTING.md` that automation cannot check, or a failure mode this repo has actually shipped. Skip items whose bucket the PR does not touch — `scan.sh` tells you which buckets are present.

Cite findings as `file_path:line`. For each finding, decide and record: **blocking** (real; the author fixes it in this PR), **excepted** (real, and one of `pr-create`'s three exceptions applies), or **nit** (mention, no action).

## A. Does it do what it says

- [ ] The diff matches the PR description and the linked issue/PRD. Anything extra is either called out in the description or is a finding.
- [ ] No unrelated drive-by changes riding along — reformatting, dependency bumps, renamed symbols outside the stated scope. A fix for a problem the author found while working is not one, when the description names it (`pr-create`, "Fix what you found in this PR").
- [ ] Nothing was silently **removed**. Deleted tests, dropped `#[spec]` annotations, and orphaned `tests/CATALOG.md` entries are the specific shape that has broken `main` here before: a revert removed two `#[spec]` tests, left their catalog entries dangling, and linkage-check went red on `main` because nothing ran it. Diff `git log --diff-filter=D` and check test counts before/after.
- [ ] If it closes a PRD, the PRD's acceptance criteria are actually met, not just its checkboxes ticked.

## B. Tests — CLAUDE.md rule 4's ladder

Applies when the diff changes user-visible TUI behaviour (panes, statuses, prompts, focus, layout, modes, embedded panes, hook delivery). Pure refactors with no observable behaviour change need no new tests.

- [ ] L1 (`TestBackend` + `insta`) for pure widget/layout changes; L2 (`e2e_*.rs`, `#[cfg(feature = "e2e")]`, PTY + vt100) when the change touches the spawned binary, daemon, hooks, attach protocol, or a real agent.
- [ ] For a **major user-facing feature**: at least one **PTY-attached L2** test, not only a headless daemon-serve (`RunNow`) test. PRD #120's scheduled issue dispatch (since removed) is the cautionary case — its first ten tests were all headless.
- [ ] For a **major user-facing feature**: at least one **real-agent** test on a cheap model (Haiku / a mini model), driving the genuine spawn→agent→work path, with a directive prompt plus a uniquely-named **sentinel file** so the assertion survives LLM phrasing variance. A stand-in (`cat`, scripted echo, synthesized hook events) proves plumbing, never that an agent runs against the cloned/worktree state.
- [ ] The bar: **at least one test validates the feature as a user actually uses and sees it** — a live interactive agent working in the pane with real status. `claude -p` print mode and stand-ins do not clear this bar. `chain-smoke/claude/001` (`tests/e2e_inbox_seeds_live.rs`) is a reference implementation; "headless is hard" is not an accepted reason where it is achievable.
- [ ] CLAUDE.md rule 3: no milestone/PRD prefixes in new filenames (`tests/event_forwarding.rs`, never `tests/m2_17_event_forwarding.rs` or `src/prd76_*.rs`).
- [ ] CLAUDE.md rule 7: every new/modified `#[spec(...)]` test carries a 1–3 sentence `/// Scenario:` doc comment. `linkage-check` enforces this, but read the comment anyway — a comment that does not describe what the test does passes the gate and fails the reader.
- [ ] Test names follow `<sub-area>_<NNN>_<suffix>` (Decision 17) so CLAUDE.md rule 6's single-test filter picks exactly one.

## C. Snapshots

- [ ] Read every changed `.snap` under `tests/snapshots/` as a rendered screen — each line is one row of the parsed dashboard grid. Accept only if the new rendering matches the catalog entry's prose. A snapshot updated to match a regression is how a visual bug lands green.

## D. CLAUDE.md rule 12 — the cross-version contract

Applies when the diff touches the daemon, the TUI↔daemon protocol, orchestration, or hooks (`scan.sh` reports `RULE_12_TRIGGERED=true`).

- [ ] Answer explicitly: **did this change the TUI↔daemon contract?** "Breaking" here means an older and a newer build can no longer interoperate — including a **semantic** break behind a stable wire (a field whose meaning shifts, a role-map value type that changes). It does not mean generic user-facing breakage.
- [ ] Wire *shape* moved → `PROTOCOL_VERSION` bumped in `src/daemon_protocol.rs`.
- [ ] Same wire, different meaning → a `changelog.d/<issue>.breaking.md` fragment exists so it is versioned as a compatibility break.
- [ ] The cross-version manual test was run, or is recorded as unverified: previous-release daemon with an agent under it, branch TUI against it, confirm a **delegate** still routes and **hooks** (work-done, status) still arrive.
- [ ] Bump policy respected — while `0.x`, breaking → minor, feature/bugfix → patch. See `docs/develop/versioning.md`.

## E. CLAUDE.md rule 9 — the experimental flag

- [ ] A new user-visible surface (pane, field, command, tab, footer, keybinding) ships visible unless a person's explicit instruction to gate it is recorded (in the PRD, the issue or the PR). A surface that is not gated is **not** a finding; a surface gated without such an instruction is.
- [ ] If a person asked for the flag: exactly **one** wrapper in `src/features.rs` (`show_<feature>()`), and it is checked **only at the render / input-binding seam**. Business logic, daemon protocols, and hook handling must not branch on the flag — it is a presentation switch (M3.2).
- [ ] The flag is noted in the PRD, the changelog fragment, and `docs/develop/experimental-flag.md`, and a `graduate-<feature>` follow-up issue exists and carries the `graduation` label (the stale bot closes it otherwise).

## F. Docs and changelog

- [ ] CLAUDE.md rule 10: prose paragraphs are single lines. A PR that hard-wraps at 72/80 columns changes nothing in the rendered output and makes every future diff noisier.
- [ ] CLAUDE.md rule 11: contributor-facing docs are under `docs/develop/` and are linked from `CONTRIBUTING.md`, never from a published page. A new user-facing page under `docs/` has a `[[page]]` entry in `docs/published.toml` whose `title` equals the page's first `#` heading, and its relative `.md` links resolve (`cargo xtask site <out-dir>` runs the link check). Published pages carry no front matter or MDX components: they are served and printed by `dot-agent-deck docs` as plain Markdown.
- [ ] A `changelog.d/<issue>.<type>.md` fragment exists for anything user-visible, with the right type (`breaking` / `feature` / `bugfix`).
- [ ] User-facing behaviour changes are reflected in the published docs, not only in the PRD.

## G. Dependencies

- [ ] Every **exact pin** in `Cargo.toml` carries a comment explaining why. A PR that bumps one must have done the work that comment demands — for `crossterm = "=0.29.0"` that means re-verifying the `parse.rs` line references in `ui::ctrl_c0_byte`, because the encoder must stay that decoder's exact inverse. A silent pin bump is blocking.
- [ ] `portable-pty`'s pin comment documents a Windows ConPTY stall (`ESC[6n`). Same rule.
- [ ] New dependencies: justified, maintained, licence-compatible, and not a second crate doing a job an existing dependency already does.
- [ ] `cargo audit` clean, or the advisory is understood and accepted.

## H. Code quality

- [ ] Errors handled, not `unwrap()`-ed on paths reachable from user input or IPC.
- [ ] New code reads like its neighbours — same comment density, naming, and idiom. This codebase comments the *why* (often at length) where a decision is non-obvious; a subtle change with no explanation is a finding.
- [ ] Concurrency: no blocking call on the async runtime, no lock held across `await`.
- [ ] Rendering changes respect the four invariants in `docs/develop/rendering-contract.md` (single layout pass, layout-driven PTY size, 1:1 widget render, fixed resize sequencing).
- [ ] `#[cfg(unix)]` used where Unix-only APIs appear, at the right granularity (per-item vs file-level — see `docs/develop/windows-cross-check.md`).

## I. Security — for any PR you did not write

- [ ] `.claude/**`: hooks, settings, and skills execute on **your** machine. A modified `.claude/settings.json` hook runs as you, with your credentials, as soon as you work in that worktree. Read every line; a hook addition in an otherwise-innocent PR is blocking until explained.
- [ ] `.github/workflows/**`, `.github/actions/**`: workflow changes run in CI with repository secrets. Check for added `pull_request_target`, new `permissions:`, secret echoes, curl-to-shell, and third-party actions pinned to a mutable tag instead of a SHA.
- [ ] `build.rs`, `.cargo/config.toml`, `xtask/**`, `scripts/**`, `devbox.json`: all execute during an ordinary `cargo build` / `cargo xtask` / devbox shell. Network access or writes outside the target dir are findings.
- [ ] Secrets: nothing added to the diff; nothing new logged. This project's tests import host `claude`/`codex` credentials into a per-test HOME — code that reads those paths deserves a hard look.
- [ ] No new outbound network calls to hosts the project does not already talk to.

## J. What the local run cannot tell you

State these explicitly in the report rather than letting them read as verified:

- **macOS and Windows** — `checks.sh`'s `windows-cross` step is a type-check only (and fails outright without an MSVC cross-toolchain), and there is no local macOS proxy. Windows has a PR-time signal: `build-windows` runs a real build + clippy + `cargo nextest run` on Windows on pull requests (on again since issue #2827). macOS does not: `build-macos` runs the same on pushes to `main`, not on pull requests, so macOS is unverified on the PR and is checked by `main`'s run after the merge, which the merger watches (`/merge-pr`) and `tag-release.yml` requires to be green. A macOS-only break is not hypothetical: the `libc` `openpty`/`ioctl` pointer-type differences in `src/wrap.rs` broke the v0.34.0 release build.
- **Real-agent coverage that skipped** — see `e2e-skips.txt`. Skipped real-agent tests count as PASSED.
- **The CLAUDE.md rule 12 manual cross-version test**, unless you actually ran it.
- **Flake vs defect** — a single e2e failure is not a verdict until it has been rerun in isolation (CLAUDE.md rule 6).
- **No red test is left merely tracked** (#908) — the lane must be green before the PR is done: each failure is either fixed in the PR or quarantined with a named owner and an expiry issue.
