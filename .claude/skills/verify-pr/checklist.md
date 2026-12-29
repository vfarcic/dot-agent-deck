# verify-pr review rubric

Read this in Phase 3 with the diff open. Skip the sections whose bucket `scan.sh` did not report. Cite findings as `file_path:line` and classify each as **blocking**, **excepted** or **nit** (Phase 3).

## A. Does it do what it says

- [ ] The diff matches the PR description and the linked issue or PRD. Anything extra is explained in the description, or is a finding. A fix for a problem the author found while working is fine when the description names it.
- [ ] No unrelated reformatting, dependency bumps or renames.
- [ ] Nothing was silently **removed**: deleted tests, dropped `#[spec]` annotations, orphaned `tests/CATALOG.md` entries. Check `git log --diff-filter=D` and the test counts before and after.
- [ ] If it closes a PRD, the acceptance criteria are met, not only ticked.

## B. Tests — CLAUDE.md rules 3, 4 and 7

Applies when the diff changes user-visible TUI behaviour. A refactor with no visible change needs no new test.

- [ ] The right layer: L1 (`TestBackend` + `insta`) for pure widget and layout changes; L2 (`e2e_*.rs`, PTY + vt100) when the change touches the spawned binary, daemon, hooks, attach protocol or a real agent.
- [ ] A **major user-facing feature** has at least one **PTY-attached L2** test, not only a headless daemon-serve (`RunNow`) one.
- [ ] A **major user-facing feature** also has at least one **real-agent** test on a cheap model that shows the feature as a user sees it: a live interactive agent working in the pane with real status. It uses a directive prompt and a uniquely named **sentinel file**, so that the assertion survives the model's phrasing. `claude -p`, `cat`, a scripted echo and synthesized hook events do not meet this bar. `chain-smoke/claude/001` (`tests/e2e_inbox_seeds_live.rs`) is the reference.
- [ ] No milestone or PRD prefix in a new filename.
- [ ] Each new or changed `#[spec(...)]` test has a `/// Scenario:` comment of 1–3 sentences that describes what the test does. The gate checks that the comment has a body and that `cargo xtask docs --tests` succeeds; whether it is accurate is yours to check.
- [ ] Test names follow `<sub-area>_<NNN>_<suffix>`, so that a filter picks exactly one.

## C. Snapshots

- [ ] Every changed `.snap` under `tests/snapshots/` read as a rendered screen, one line per row, and accepted only if it matches the catalog entry's prose.

## D. The cross-version contract — CLAUDE.md rule 12

Applies when `scan.sh` reports `RULE_12_TRIGGERED=true`. [`cross-version`](../cross-version/SKILL.md) says what counts as a break and how each kind is marked. In someone else's PR, check that:

- [ ] The PR body answers whether the TUI↔daemon contract changed, and you agree with the answer from the diff. Look for a **semantic** break behind a stable wire, which no gate detects.
- [ ] A break carries its marks: `PROTOCOL_VERSION` bumped for a changed wire shape, or a `changelog.d/<issue>.breaking.md` fragment and its `CONTRACT_BREAKS` entry for a changed meaning.
- [ ] The head has a cross-version run: a passing `cross-version` CI job, or one you ran. A job that refused because `PROTOCOL_VERSION` moved, or that passed with a `declared contract break` warning, is recorded as that. Otherwise report it as unverified.

## E. The experimental flag — CLAUDE.md rule 9

- [ ] A new user-visible surface is visible unless a person's explicit instruction to gate it is recorded in the PRD, the issue or the PR. An ungated surface is **not** a finding; a surface gated without that instruction is.
- [ ] If it is gated: exactly **one** wrapper in `src/features.rs` (`show_<feature>()`), checked **only at the render and input-binding seam**, never in business logic, daemon protocols or hook handling.
- [ ] If it is gated: the flag is noted in the PRD, the changelog fragment and `docs/develop/experimental-flag.md`, and a `graduate-<feature>` issue exists with the `graduation` label.

## F. Docs and changelog

- [ ] Prose paragraphs are single lines (rule 10).
- [ ] Contributor docs are under `docs/develop/`, linked from `CONTRIBUTING.md` and never from a published page. A new user page under `docs/` has a `[[page]]` entry in `docs/published.toml` whose `title` equals the page's first `#` heading, its relative `.md` links resolve (`cargo xtask site <out-dir>` checks them), and it carries no front matter or MDX.
- [ ] A `changelog.d/<issue>.<type>.md` fragment exists for a change a user can observe, with the right type, and none for a change they cannot (rule 19).
- [ ] A change in user-facing behaviour is reflected in the published docs.

## G. Dependencies

- [ ] A bumped **exact pin** in `Cargo.toml` did the work its comment demands. For `crossterm = "=0.29.0"` that means re-verifying the `parse.rs` line references in `ui::ctrl_c0_byte`; `portable-pty`'s comment documents a Windows ConPTY stall. A new exact pin has such a comment. A silent bump is blocking.
- [ ] A new dependency is justified, maintained, licence-compatible, and does not repeat what an existing one does.
- [ ] `cargo audit` is clean, or the advisory is understood and accepted.

## H. Code quality

- [ ] No `unwrap()` on a path reachable from user input or IPC.
- [ ] New code matches its neighbours, and a non-obvious decision has a comment saying *why*.
- [ ] No blocking call on the async runtime, and no lock held across `await`.
- [ ] Rendering changes respect the four invariants in `docs/develop/rendering-contract.md`.
- [ ] `#[cfg(unix)]` is at the right granularity where Unix-only APIs appear (`docs/develop/windows-cross-check.md`).

## I. Security — for any PR you did not write

- [ ] `.claude/**`: hooks, settings and skills execute on **your** machine, with your credentials, as soon as you work in that worktree. Read every line. An added hook in an otherwise innocent PR is blocking until explained.
- [ ] `.github/workflows/**`, `.github/actions/**`: check for an added `pull_request_target` or `workflow_run`, new `permissions:`, secret echoes, curl-to-shell, and third-party actions on a mutable tag instead of a SHA.
- [ ] `build.rs`, `.cargo/config.toml`, `xtask/**`, `scripts/**`, `devbox.json` execute during an ordinary build or devbox shell. Network access or writes outside the target directory are findings.
- [ ] No secret in the diff, and none newly logged. The tests import the host's `claude` and `codex` credentials into a per-test HOME, so look hard at code that reads those paths.
- [ ] No new outbound network call to a host the project does not already talk to.

## J. What the local run cannot tell you

Say these in the report rather than letting them read as verified:

- **macOS**: unverified on every PR. `build-macos` runs on pushes to `main`, and there is no local proxy.
- **Windows**: `checks.sh`'s `windows-cross` step is only a type-check. CI's `build-windows` runs the real build, clippy and tests on the PR.
- **Real-agent tests that skipped**, which count as passed (`e2e-skips.txt`).
- **The cross-version run**, unless CI or you ran it.
- **Any red test without an exit**: each is fixed or quarantined, not merely tracked (Phase 5, "Flakes and quarantine").
