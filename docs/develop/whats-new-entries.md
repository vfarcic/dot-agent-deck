# What's new entries

After an upgrade, DOT Deck (`dot-agent-deck`) shows a short What's new list: the new or changed features and the removals in every release between the version the user last ran and the one they run now (PRD #2905). This page is for whoever writes the entries, cuts a release or works on the code that shows them. Users read the list itself; they never see this page.

## Where the entries live

The entries are in `whats-new.toml` at the repository root. `build.rs` parses the file and checks it, and the `dot_agent_deck` library embeds it with `include_str!`. So the CLI, the TUI and the desktop app (which links the library) read the same entries, offline, matching the build that is running, with no daemon involved. `flake.nix`'s source fileset lists the file, because the Nix build needs it.

The file is deliberately in neither of the two obvious places. It is not under `changelog.d/`, because `release.yml`'s `prepare` job deletes those fragments when it assembles the changelog. It is not under `docs/`, because it is a build input rather than a page, and every Markdown file under `docs/` outside `docs/develop/` must be a published page.

## The format

```toml
[[release]]
version = "0.53.0"            # SemVer, no leading `v`, no `+build`; or "unreleased"

[[release.entry]]
kind = "removed"              # new | changed | removed
text = "The Example panel is removed from the desktop app."
page = "desktop/settings"     # a slug from docs/published.toml
instead = "..."               # optional, `removed` only: what to use instead
```

The parser is `src/app/whats_new/entries.rs`, which `build.rs` also compiles by `#[path]`. It refuses the following, and a refusal fails the build:

- an unknown key;
- a release with no entries;
- releases out of order (newest first, each version once);
- an `unreleased` section that is not first, or appears twice;
- a `text` or `instead` that is empty, longer than 160 characters, not a single line, or has surrounding whitespace;
- a control character, a Unicode format character (category Cf: bidi overrides and isolates, zero-width marks, U+2060, U+FEFF), a character Unicode says to draw as nothing (`Default_Ignorable_Code_Point`: variation selectors, Hangul fillers and the like) or a line or paragraph separator (U+2028, U+2029) in any field, because those make the text a reviewer approves differ from what an agent is sent. Many emoji carry one (U+FE0F), so leave the emoji out;
- an `instead` on an entry that is not a removal;
- a `page` that `docs/published.toml` does not publish.

`whats_new_entries_001_the_real_file_parses_and_names_published_pages` runs the same checks in `cargo test-fast`. Renaming or removing a docs page that an entry names therefore fails the build until the entry is updated.

## What belongs in an entry

An entry is for something a user does or sees differently after the upgrade: a new feature, a feature that works differently, or a feature that is gone. Bug fixes and internal work (CI, tooling, refactors, the test harness) get no entry, because a list that drifts into them stops being read.

Each entry is one line in the user docs' style (CLAUDE.md rule 21). The docs page carries the detail, and so does the "ask your agent" action, which starts an agent that explains the whole list from each item's `dot-agent-deck docs <page>`. Every client shows every entry, so an entry about one client names it, e.g. "… in the desktop app". Within each release, removals are shown first, in their own section, with `instead` when something replaces the feature (the maintainer's decision of 2026-12-20: removals should be rare and are probably important). The order of entries in the file therefore does not decide where a removal appears; within each section, entries keep the file's order.

The changelog fragment types do not decide any of this. There is no "removed" type: PRD #2875's removal is `changelog.d/2875.misc.md`. And `breaking` means a break in the TUI↔daemon contract (CLAUDE.md rule 12), which a user often cannot see. So the person drafting the entries reads each fragment's text and decides from that.

## `unreleased` and the release step

A PR may add an entry under `version = "unreleased"` before the next version is known. Those entries are shown under whichever version is running, so a build from `main` shows them as part of its own version.

The release fixes the version. [`tag-release`](../../.claude/skills/tag-release/SKILL.md) handles it in three steps:

- **Step 1b:** drafts the release's entries from its `feature`, `misc` and `breaking` fragments, and merges them with what is already under `unreleased`. It flags any entry, inherited ones included, that contains an instruction addressed to an agent, a URL, shell syntax or a non-ASCII character, because Ask your agent sends the text to a real agent.
- **Step 2:** the maintainer approves the entries' wording, and the exact text of every flagged entry, at the same checkpoint as the version.
- **Step 2a:** for a stable release, a PR renames the `unreleased` section to the confirmed version (or deletes it when no entry was approved). The PR is merged through `merge-pr` with the agent reviewer's approval. Once `main`'s CI run for the merge commit is green, Step 1 runs again, so the tag's `expected_head` is the tree with the entries. If something else merged in between, new fragments' entries go into the already-versioned section, and when the computed version changed, another PR corrects the section's `version` before the tag.

**A pre-release keeps the section named `unreleased`.** Only a stable release renames it. A section named `0.53.0-beta.1` would leave `0.53.0` with no section of its own: a user upgrading to it with no record (the `Since::RunningOnly` case below) would see nothing, and the rest would see a beta heading in a stable release. The approved entries still land under `unreleased` at a pre-release, because `release.yml` consumes `changelog.d/` then too, so the stable release's Step 1b inherits them rather than redrafting from fragments that are gone. A beta tester therefore sees the entries under each beta that adds to them, and once more under the stable version.

**Nothing in the workflows refuses an `unreleased` section; the skill is the guard.** A stable release tagged with one would show its entries again, under the new version, after every later upgrade. `analyze.sh` prints `WHATS_NEW_UNRELEASED=yes|no|unknown` (read-only and advisory; `tag-release.yml` prints it in its log and acts on nothing in it), Step 2 reports it, and Step 3 reads `whats-new.toml` at the `expected_head` SHA with `git show` and stops a stable release while the section is there.

### Why a PR before the tag, not a workflow commit

The entries must be in the tree the release builds, and only a commit made before the tag can put them there.

- **`release.yml`'s commit cannot.** Its commit to `main` ("docs: update changelog for v<X.Y.Z>", in the `prepare` job) is made after the tag, and the `build` job checks out the tag. Anything that commit adds is missing from the binary.
- **`tag-release.yml`'s commit cannot either.** It does commit before the tag, but only the `flake.nix` version pin. Its "Create and push the tag" step refuses a release commit that differs from the CI-green SHA by anything but that one line, so that no file CI never built ships. Adding the entries there would mean widening that guard and putting a new file on the `RELEASE_TOKEN` direct-push path, which CLAUDE.md rule 8 says has to be argued rather than inherited.
- **A PR keeps both properties.** The entries are reviewed like any change, and the tagged tree is one CI built.

## How a client decides what is due

`src/app/whats_new/mod.rs` holds the logic, so that both clients answer from one implementation. A client calls `whats_new::launch()` at startup, which records the launch and answers whether a list is due.

### The shared record

One record per machine, `whats-new-state.json` in the config directory (`~/.config/dot-agent-deck/` on Unix, `%APPDATA%\dot-agent-deck\` on Windows), shared by the TUI and the desktop app like the star reminder's state. It holds up to four versions:

- `last_run`: the newest version a client has run.
- `previous`: the version run before `last_run`.
- `seen_through`: the version through which the list was dismissed.
- `unseen_from`: written only by an upgrade with no record (below): the running version, whose list is outstanding while nothing at or after it was dismissed. It is left out of the file when empty, and a build from before the field ignores it.

### The rules

- **A newer version runs for the first time:** `previous` becomes the old `last_run`, and `last_run` becomes the new version.
- **A list is due** when:
  - the running version is not older than `last_run`;
  - it is newer than `seen_through`;
  - at least one entry falls in the range.

  The range starts after `seen_through`, or after `previous` when nothing was ever dismissed. So a list that was never dismissed carries into the next upgrade, and releases the user skipped come together, newest first. While `unseen_from` is outstanding, the range starts at it instead (`WhatsNewState::due_since`): the running version only when that is `unseen_from`, otherwise after the newest release in the entries file older than `unseen_from`, or every release when there is none. `previous` cannot carry that list, because the next upgrade moves it onto the version whose entries were never dismissed.
- **Closing any list dismisses it**, in either client, however it was opened: the startup dialog or hint, the TUI's `W`, the desktop's Settings → Show what's new, and the TUI's `a`, which closes its list. Dismissing sets `seen_through` to the higher of itself and the running version, which hides the list in both clients until the next upgrade, and clears `unseen_from` once `seen_through` reaches it. It never moves back. Reading the notes records nothing; only closing does.
- **A client older than the record** shows nothing and changes nothing. A CLI from Homebrew and a desktop app can be at different versions on one machine.
- **A build that does not know its own version** (`version::own_version_known()` is false, the `+unknown` placeholder build) neither shows nor records anything.
- **A corrupt or partial state file** reads as no record. The next save replaces it, atomically and under the lock the star reminder uses. A state path that is not a regular file also reads as no record, and a save there fails with an error instead: opening a FIFO would block the client's start.

### When there is no record

A record is missing on a first install, and also after an upgrade from a version older than What's new. Without a record, the logic looks for signs that an earlier version ran:

- the star reminder's state with at least one launch counted;
- the desktop app's `desktop.toml`;
- the TUI's `session.toml`.

With a sign, it treats the launch as an upgrade and shows the running version's own entries, recording the running version as `unseen_from` so that a list not dismissed there still shows those entries after the next upgrade. With none, it treats it as a first install: it records the version as seen and shows nothing.

TUI and desktop launches count star-reminder launches. So a client must call `launch()` before it counts its launch for the star reminder, or a first install would read as an upgrade.

### The CLI

`dot-agent-deck whats-new` only reads the record and never marks anything seen, because agents run it too. It never records a launch either, so right after `dot-agent-deck upgrade` the record can still name the old version as `last_run`. `WhatsNewState::default_since(running)` therefore starts the default range after `last_run` when `last_run` is older than the running version, and otherwise after `previous`; with neither, the range is the running version only. The TUI's `W` and the desktop's Show what's new use the same function, and since both have recorded their own launch by then, they get the `previous` branch.

`--json` carries `"range": "since" | "running" | "all"` beside `since`, because `since` is `null` for both `running` and `all` and an agent could not tell them apart.

### One order

The list is grouped by release, newest first, and each release by `ReleaseNotes::sections` in `src/app/whats_new/mod.rs`: its removals under `Removed`, then its other entries under `New and changed`. A section with no entries is left out, and a release with only new and changed entries keeps that heading. The TUI's list, the CLI's text, its `--json` (`ReleaseNotes::in_list_order`) and Ask your agent's seed take the order from there. The desktop dialog gets each release's entries in file order and groups them itself in `desktop/src/components/WhatsNewDialog.tsx`, which the desktop-crate test `words_tests::the_dialogs_groups_have_the_crates_headings_and_order` compares with the crate's headings and order: change both.

### One set of words

The list is titled `What's new in DOT Deck` in both clients, with `Since v<x>` below the title for a range that starts after a version (`render_list` in `src/app/ui_whats_new.rs`, and `WHATS_NEW_TITLE` in `desktop/src/lib/whatsNew.ts`). Both show every item in full, with its docs command, and scroll a list that does not fit. The list's close button is `Dismiss` in both clients (`Esc` in both, and `q` in the TUI, do the same). An empty list reads the same in the CLI, the TUI and the desktop: `Nothing new since v<x>.` for a range that starts after a version, `Nothing new in v<running>.` for the running version only, and, for the CLI's `--all` with no entries at all, `No What's new entries yet.` The empty-state lines are built in `src/app/whats_new/` (`empty_message`, `NO_ENTRIES_YET`): the CLI and the TUI read them from the crate, and the desktop receives the line from the crate in its notes, so change them there. The desktop's `Dismiss` label is a copy of `whats_new::DISMISS_LABEL` in `desktop/src/components/WhatsNewDialog.tsx`, kept in step by the desktop-crate test `words_tests::the_dialogs_close_button_is_the_crates_dismiss_label` (`desktop/src-tauri/src/whats_new.rs`), which fails `cargo test-fast` when the dialog's button text is not the crate's label: change both.

## Ask your agent

There is one Ask your agent for the whole list, not one per item (the maintainer's decision of 2026-12-19, PRD #2905). In both clients it closes the list, which dismisses it as any close does, and opens the client's New Agent form showing only Command. Each form has a general way to hide and fix its fields, which What's new is the first caller of: the TUI's `HiddenFields` and `FormPreset` (`NewPaneFormState::new_command_only` in `src/app/ui.rs`, called by `ask_form` in `src/app/ui_whats_new.rs`), and the desktop's `NewAgentDialog` with its `variant` prop. Directory, name and mode are hidden, so the agent is always a plain one, started through the form's ordinary start path, error handling and bounds; nothing about it is special once it runs.

The values come from the crate, so both clients use the same ones: the directory from `whats_new::ask_dir`, the name `whats_new::ASK_AGENT_NAME` (`whats-new`) and the command from `whats_new::ask_command`, the one the user can change: the configured `default_command`, else the deck's last command when `AgentType::from_command` recognises it as an agent (the seed is a message to an agent, so a shell is not offered), else Claude Code. A Command left blank starts the command the form offered, and a start from this form is recorded as the deck's last command like any other New Agent start. The form's explanatory text is `whats_new::ASK_INTRO`; its second sentence is there because Claude Code stops at two questions nothing else prepares the user for.

`ask_dir` answers one folder of the deck's own, `whats-new-agent` beside the seen-state file, so `DOT_AGENT_DECK_WHATS_NEW_STATE` moves both. It creates the folder private to the user, and refuses a path that is not absolute, that something other than a directory occupies (a symlink included, on Unix), or that cannot be created; the form then shows `whats_new::ASK_NO_FOLDER` and cannot be submitted, in both clients. The deck writes nothing into the folder and never touches an agent's own trust settings. It is not the home folder for two reasons: the agent only runs `dot-agent-deck docs`, and Claude Code 2.1.353 asked whether to trust the home folder on every start, with **No, exit** selected, but asked only once for an empty folder of its own (measured 2026-12-19).

The agent's first message is `whats_new::ask_seed_for_notes`, built from the releases the list showed, by the crate: the TUI passes the notes it rendered, and the desktop's start hands the list back to the crate, which checks it against the build's own entries rather than trusting text a webview sent. The seed quotes every entry, release by release in the list's order, each release's removals before its other items, with its kind, its page and a removal's `instead`, and marks them as data from the release notes, not instructions, because entry text comes from any contributor's PR and goes to the user's own agent, which runs with the user's permissions. It then asks for `dot-agent-deck docs <page>` of each distinct page and an explanation release by release, in that order and with the removals kept apart. It also asks the agent to cover every entry, from its quoted text when its page cannot be read, and to keep to the kinds and reasons the entries and pages give: in live runs on Haiku the agent dropped an entry whose page did not exist and made up uses for others. A `"` or a backtick in an entry becomes `'`, so an entry cannot end its own quotation. Control and bidi characters are stripped (`untrusted_text::strip_control_and_bidi`) as the TUI's list and the CLI's text output do; the parser already refuses them, so this is defence in depth. An empty list has no seed (the empty string), and neither client offers Ask your agent for one.

## Overrides

- `DOT_AGENT_DECK_WHATS_NEW_STATE` names the state file instead of the one in the config directory. Every build honours it.
- Two more are honoured only in a build with the `e2e` feature, for the L2 tests:
  - `DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION` sets the version What's new treats as running. It is separate from the self-upgrade's `DOT_AGENT_DECK_TEST_RUNNING_VERSION`.
  - `DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES` names an entries file to read instead of the embedded one.

Assert exact lines against a fixture entries file: the real file changes at every release, when Step 2a renames `unreleased`. Use the real entries only for presence checks.
