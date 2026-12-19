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

The parser is `src/whats_new/entries.rs`, which `build.rs` also compiles by `#[path]`. It refuses the following, and a refusal fails the build:

- an unknown key;
- a release with no entries;
- releases out of order (newest first, each version once);
- an `unreleased` section that is not first, or appears twice;
- a `text` or `instead` that is empty, longer than 160 characters, not a single line, or has surrounding whitespace;
- an `instead` on an entry that is not a removal;
- a `page` that `docs/published.toml` does not publish.

`whats_new_entries_001_the_real_file_parses_and_names_published_pages` runs the same checks in `cargo test-fast`. Renaming or removing a docs page that an entry names therefore fails the build until the entry is updated.

## What belongs in an entry

An entry is for something a user does or sees differently after the upgrade: a new feature, a feature that works differently, or a feature that is gone. Bug fixes and internal work (CI, tooling, refactors, the test harness) get no entry, because a list that drifts into them stops being read.

Each entry is one line in the user docs' style (CLAUDE.md rule 21). The docs page carries the detail, and so does the "ask your agent" action, which starts an agent that explains the item from `dot-agent-deck docs <page>`. Every client shows every entry, so an entry about one client names it, e.g. "… in the desktop app". Removals are shown in their own section, with `instead` when something replaces the feature.

The changelog fragment types do not decide any of this. There is no "removed" type: PRD #2875's removal is `changelog.d/2875.misc.md`. And `breaking` means a break in the TUI↔daemon contract (CLAUDE.md rule 12), which a user often cannot see. So the person drafting the entries reads each fragment's text and decides from that.

## `unreleased` and the release step

A PR may add an entry under `version = "unreleased"` before the next version is known. Those entries are shown under whichever version is running, so a build from `main` shows them as part of its own version.

The release fixes the version. [`tag-release`](../../.claude/skills/tag-release/SKILL.md) handles it in three steps:

- **Step 1b:** drafts the release's entries from its `feature`, `misc` and `breaking` fragments, and merges them with what is already under `unreleased`.
- **Step 2:** the maintainer approves the entries' wording at the same checkpoint as the version.
- **Step 2a:** a PR renames the `unreleased` section to the confirmed version (or deletes it when no entry was approved). The PR is merged through `merge-pr` with the agent reviewer's approval. Once `main`'s CI run for the merge commit is green, Step 1 runs again, so the tag's `expected_head` is the tree with the entries.

### Why a PR before the tag, not a workflow commit

The entries must be in the tree the release builds, and only a commit made before the tag can put them there.

- **`release.yml`'s commit cannot.** Its commit to `main` ("docs: update changelog for v<X.Y.Z>", in the `prepare` job) is made after the tag, and the `build` job checks out the tag. Anything that commit adds is missing from the binary.
- **`tag-release.yml`'s commit cannot either.** It does commit before the tag, but only the `flake.nix` version pin. Its "Create and push the tag" step refuses a release commit that differs from the CI-green SHA by anything but that one line, so that no file CI never built ships. Adding the entries there would mean widening that guard and putting a new file on the `RELEASE_TOKEN` direct-push path, which CLAUDE.md rule 8 says has to be argued rather than inherited.
- **A PR keeps both properties.** The entries are reviewed like any change, and the tagged tree is one CI built.

## How a client decides what is due

`src/whats_new/mod.rs` holds the logic, so that both clients answer from one implementation. A client calls `whats_new::launch()` at startup, which records the launch and answers whether a list is due.

### The shared record

One record per machine, `whats-new-state.json` in the config directory (`~/.config/dot-agent-deck/` on Unix, `%APPDATA%\dot-agent-deck\` on Windows), shared by the TUI and the desktop app like the star reminder's state. It holds three versions:

- `last_run`: the newest version a client has run.
- `previous`: the version run before `last_run`.
- `seen_through`: the version through which the list was dismissed.

### The rules

- **A newer version runs for the first time:** `previous` becomes the old `last_run`, and `last_run` becomes the new version.
- **A list is due** when:
  - the running version is not older than `last_run`;
  - it is newer than `seen_through`;
  - at least one entry falls in the range.

  The range starts after `seen_through`, or after `previous` when nothing was ever dismissed. So a list that was never dismissed carries into the next upgrade, and releases the user skipped come together, newest first.
- **Dismissing in either client** sets `seen_through` to the running version, which hides the list in both until the next upgrade. It never moves back.
- **A client older than the record** shows nothing and changes nothing. A CLI from Homebrew and a desktop app can be at different versions on one machine.
- **A build that does not know its own version** (`version::own_version_known()` is false, the `+unknown` placeholder build) neither shows nor records anything.
- **A corrupt or partial state file** reads as no record. The next save replaces it, atomically and under the lock the star reminder uses.

### When there is no record

A record is missing on a first install, and also after an upgrade from a version older than What's new. Without a record, the logic looks for signs that an earlier version ran:

- the star reminder's state with at least one launch counted;
- the desktop app's `desktop.toml`;
- the TUI's `session.toml`.

With a sign, it treats the launch as an upgrade and shows the running version's own entries. With none, it treats it as a first install: it records the version as seen and shows nothing.

TUI and desktop launches count star-reminder launches. So a client must call `launch()` before it counts its launch for the star reminder, or a first install would read as an upgrade.

### The CLI

`dot-agent-deck whats-new` only reads the record and never marks anything seen, because agents run it too. By default it covers what changed after `previous`, up to the running version.

## Overrides

- `DOT_AGENT_DECK_WHATS_NEW_STATE` names the state file instead of the one in the config directory. Every build honours it.
- Two more are honoured only in a build with the `e2e` feature, for the L2 tests:
  - `DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION` sets the version What's new treats as running. It is separate from the self-upgrade's `DOT_AGENT_DECK_TEST_RUNNING_VERSION`.
  - `DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES` names an entries file to read instead of the embedded one.

Assert exact lines against a fixture entries file: the real file changes at every release, when Step 2a renames `unreleased`. Use the real entries only for presence checks.
