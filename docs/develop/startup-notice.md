# The startup notice

The startup notice is one text a release can carry to tell users something before they rely on it, such as that support for a system is a preview (PRD #2974). Both clients show it at startup, on a first install as well as after an upgrade, until the user presses Don't show again. This page is for whoever writes or ends a notice, or works on the code that shows it.

## Write a notice

Put the text in `startup-notice.md` at the repository root and merge it by an ordinary PR. The file is embedded in the build, so users see the notice from the first release built from a tree that has it. An empty file, which is the normal state, means there is no notice.

```markdown
platforms: windows

# Windows support is a preview

Some things are **not known to work** yet. [Open an issue](https://github.com/vfarcic/dot-agent-deck/issues/new) when something does not.
```

- **`platforms:`** is optional and only read on the first line. It takes a comma-separated list of `linux`, `macos` and `windows`, and limits the notice to those systems. Without it, the notice shows on every system. The system is the one the client runs on, so a TUI opened with `connect` goes by the remote host's.
- **The text is Markdown:** headings, paragraphs, lists, block quotes, code blocks, rules, bold, italic, strikethrough, inline code and links. The parser refuses raw HTML (comments included), images, tables, and links that are not `https://` addresses, because one of the clients could not show them. A relative link to a docs page is refused too, so give the page's address.
- **Keep it short.** Both dialogs scroll, but this text stands between the user and the deck.
- **Do not name a date.** The notice stays until a release ends it.

`cargo test --lib startup_notice` checks the file (`the_embedded_notice_parses`), and so does `cargo test-fast`. To see it in the TUI, build with `--features e2e` and name any file in `DOT_AGENT_DECK_TEST_STARTUP_NOTICE`.

There is one notice at a time. A second one replaces the first; to say two things, write both in the one text.

## Change or end a notice

- **To end it, empty the file.** The next release then shows nothing. File the issue that will do this when you write the notice, because nothing in the file or the workflows ends it.
- **Any change to the text shows it again**, a typo fix included, to people who hid it too: what is remembered is a fingerprint of the text. Changing only the `platforms:` line, line endings or blank lines around the text does not.

## How it works

`src/app/startup_notice.rs` holds the text, the parser and the record; both clients draw the same parsed blocks. `due()` answers the notice to show at this start: the build's, when it is for this system, is not turned off and was not hidden.

- **The TUI** (`src/app/ui_startup_notice.rs`) opens it after the startup has settled on a mode, over whatever that is, and closing it returns there. So a star reminder or a restored team's review opened earlier in the startup comes after it. What's new's footer hint is withheld while it is open.
- **The desktop app** (`desktop/src/components/StartupNoticeDialog.tsx`) puts it first in the order of prompts that open by themselves (`desktop/src/hooks/useStartupTurn.ts`), and the others wait until the app knows whether one is due. A reload of the webview does not bring back a notice dismissed in the same run.
- Like the star reminder, it takes no key or click for its first moment on screen.
- It is not shown by CLI subcommands or the daemon, which never ask for it.

The record is `startup-notice-state.json` in the config directory, shared by the TUI and the desktop app and written under the same lock and atomic replacement as What's new's. It holds the fingerprints of the last 32 hidden notices, so two installed releases carrying different notices do not undo each other's Don't show again. It is a file of its own rather than a field in `whats-new-state.json` because v0.52.5, the release before this feature, rewrites that file without the fields it does not know, which would bring a hidden notice back for a user who runs both.

| Variable | What it does |
| --- | --- |
| `DOT_AGENT_DECK_STARTUP_NOTICE` | `0`, `false` or `off` shows no notice. The PTY test harness and the cross-version harness set it. |
| `DOT_AGENT_DECK_STARTUP_NOTICE_STATE` | The record's path. |
| `DOT_AGENT_DECK_TEST_STARTUP_NOTICE` | A notice file to use instead of the embedded one. Read only in a build with the `e2e` feature. |

The desktop's browser preview shows a sample notice with `?startup-notice=1`.
