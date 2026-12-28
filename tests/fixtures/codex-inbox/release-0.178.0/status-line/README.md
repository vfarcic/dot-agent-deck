# Codex 0.178.0: the status line wrapped by the session's title (PRD #2828)

Recorded on 2026-12-21 on the installed native executable (SHA-256 `fd1a66f8…9d3f4`, `summary.json`'s `executable_sha256`) by `tests/support/codex_editor_measure.py`'s `title-deck`, `title-before`, `title-after`, `title-path` and `title-wide` modes (`recorder_sha256` in `summary.json`; the `wide` launch has its own, the recorder having gained that mode), in the nollm sandbox `../../release-0.164.0/session-cwd/README.md` describes. Each launch submitted one prompt, shaped like the deck's own doorbell line, which the canned server on 127.0.0.1 answered; no model was reached. Then `/cd` moved it into another trusted folder.

`tests/codex_session_cwd.rs` (`inbox/probe/103`) parses each `.bin` at its size.

## What was measured

- Codex shows the first prompt as the session's title after the folder, cut to 60 characters with `…`. In the sandbox it stays; with a real model, Codex replaced it with a short title of its own some seconds later (three live `inbox/probe/043` runs, `Fetch waiting agent message` and the like), which wraps too when the pane is narrow enough.
- A status line too long for the pane wraps onto further rows at the same indent, between the rule under the input box and the `? for shortcuts` row. Blanks at the break are dropped, and a line can break after a `-` or a `/` inside a word.
- The most rows seen was three, in the 54-column pane here and in panes 40 and 60 columns wide during an earlier run whose captures aren't committed. In the 40-column one a longer line was cut with `…` on the third row.
- After each character two columns wide Codex moves the cursor to the next cell it draws, so what follows stands in Codex's own columns. It breaks a line between two such characters, with no blank there.
- 0.164.0 cut a line that long short on one row instead (`../../release-0.164.0/session-cwd/`, `work-24x80-cd-long.bin`).

## Files

| File | Size | Cut | Where the line breaks |
| --- | --- | --- | --- |
| `deck-50x110-titled.bin` | 50 × 110 | titled, box empty | inside the title |
| `deck-50x110-cd.bin` | 50 × 110 | after `/cd`, box emptied | inside the title, the other folder shown |
| `before-24x69-titled.bin` | 24 × 69 | titled, box empty | right before the ` · ` after the folder |
| `after-24x70-titled.bin` | 24 × 70 | titled, box empty | right after the ` · ` after the folder |
| `path-30x54-cd.bin` | 30 × 54 | after `/cd`, box emptied | inside the folder and inside the title |
| `wide-50x90-titled.bin` | 50 × 90 | titled, box empty | twice inside a title of Japanese and emoji |
| `wide-50x90-cd.bin` | 50 × 90 | after `/cd`, box emptied | the same, the other folder shown |

Each `.bin` is the launch's raw PTY output from its start up to that point, so the screen it parses to is Codex's ready box. `summary.json`'s `launches` gives each one's size, folders, prompt and the last rows of the screen, and `files` each file's launch, byte count and SHA-256.
