# Claude Code start-ups by renderer

Raw PTY captures of the installed Claude Code 2.1.353 (executable SHA-256 `6c8bbf41f69362e84ab62bfc261cd6d191de8c8c004fe4c4a93774e4c08df399`), recorded on 2026-12-19, 2026-12-20 and, for `claude-2.1.353-classic-tall-resizes-24x100`, 2026-12-22 for issue #2916 by `doorbell_036_live_release_renderer_starts` and `doorbell_044_live_claude_classic_resizes_are_read_again` (lane 2, `tests/e2e_claude_release_measure.rs`; recorder `tests/support/claude_release_measure.py`) in the TUI harness's private HOME. The only prompts submitted are the eight of the resizes, each blocked by a hook, so no run had a model turn.

| Stem | How the renderer was chosen | Header row |
| --- | --- | --- |
| `claude-2.1.353-fullscreen-50x200` | `"tui": "fullscreen"` in the HOME's settings | 1 |
| `claude-2.1.353-classic-50x200` | `"tui": "default"`, the classic renderer a user chooses | 0 |
| `claude-2.1.353-classic-fallback-{24x80,50x145,50x200}` | `"tui": "fullscreen"`, with a `fullscreenBootPending` entry in `~/.claude.json` for a process that had already ended, as a start killed halfway leaves it | 3, 2, 2 |
| `claude-2.1.353-classic-turned-off-24x80` | as the fallback, with two such entries: Claude turns full screen off until `/tui fullscreen` | 3 |
| `claude-2.1.353-classic-resizes-24x100` | `"tui": "default"` | 0 |
| `claude-2.1.353-classic-tall-resizes-24x100` | `"tui": "default"` | 0 |

Rows count from 0. The fallback draws its notice above the header, on three rows at 80 columns and on two at 145 and 200. The classic renderer uses no alternate screen and draws the composer right under the header.

**Points.** `empty`: one second after the composer showed, before anything was typed. `typed`: the deck-shaped line in `lines` was written, with no Enter. `cleared`: after four Ctrl+U. `nudged` and `restored`: one second after the terminal became one column narrower, then its own width again; each `mark:` is the offset of that change, and `edges` holds the sizes.

**The resizes** have other points. Each size change is a `mark:<name>` and its screenshot `<name>` one second later: `nudged` and `restored` (one column), `narrow` and `wide` (twenty columns), `shorter` and `taller` (six rows), and `after-nudged` and `after-restored`. They are made over a fresh screen (`start-…`), under a transcript taller than the terminal (`long-…`, after eight blocked prompts) and, the widths only, with the draft in `lines` in the box (`draft-…`).

**What else they show.** After a size change the classic renderer redraws without `ESC[2J ESC[H`, the marker the Claude screen profile waits for before it trusts the screen again, and the redraw leaves the notice out. Each classic redraw recorded on 2026-12-19 and 2026-12-20 holds, once, `ESC[H`, then `ESC[2K ESC[1B` for every row of the terminal's new height, then `ESC[H`, and then draws the screen. After `start-taller` Claude drew nothing. The full-screen capture has a coloured `/buddy` hint above the composer at `empty` and `typed`, which is gone at `cleared`.

**The tall resizes.** On 2026-12-22 the same executable redrew a screen its transcript fills differently. Each redraw in `claude-2.1.353-classic-tall-resizes-24x100` holds, once and with `N` the terminal's new height, `\r ESC[<N-1>A`, then `ESC[2K` for every row with `ESC[1B` between them, then `\r ESC[<N-1>A`, and then draws the screen; `long-taller` writes `\r\r\n` three times before that. Over a fresh screen that run still cleared the terminal from home, as above. The fixture leaves out what lies between `empty` and `long`, which is those fresh-screen changes and the eight prompts, so it starts with the launch and goes on at `long-nudged`, and its `long` point is where the cut is, not a screenshot. A second run, made four minutes later, wrote the same bytes after each change.

**Export.** `python3 -I tests/support/claude_fixture_export.py renderer <capture> <stem>`. The one path these screens draw is the run's disposable working directory; the export replaces it with a label of the same byte length (`/work/xxx…`), so every offset and wrap is as recorded, and refuses a trace that still has a home, temporary or variable-data path, an email address or an API key in it. Each index records that under `sanitization`, with the original trace's hash. The tall resizes were exported with `--hide-plan --without empty long`: the account's plan in the header is a label of the same byte length too, and `sanitization` says how many bytes were left out. The full-screen start draws the plan as well; it was masked the same way after its export, so its `sanitization` has a `plan_replaced` count and its `original_trace_sha256` is still the unmasked capture's.
