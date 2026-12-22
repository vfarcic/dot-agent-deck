# What Claude Code draws above its empty box while idle

Raw PTY captures of the installed Claude Code 2.1.353 (executable SHA-256 `6c8bbf41f69362e84ab62bfc261cd6d191de8c8c004fe4c4a93774e4c08df399`), recorded on 2026-12-20 for PRD #2737 by `tests/e2e_claude_idle_notice_measure.rs` (lane 2; recorder `tests/support/claude_idle_notice_measure.py`) in the TUI harness's private HOME, in truecolor, with the default renderer. Each launch had one model turn on Haiku, whose answer (the numbers 1 to 40) filled the screen.

| Stem | Launched at | Also resized to |
| --- | --- | --- |
| `claude-2.1.353-idle-tip-24x80` | 24 rows, 80 columns | 100, 120 and 145 columns, after typing |
| `claude-2.1.353-idle-tip-30x100` | 30 rows, 100 columns | 60, 80, 81, 82, 120 and 145 columns |
| `claude-2.1.353-idle-tip-40x120` | 40 rows, 120 columns | 60, 80, 81, 82, 100 and 145 columns |

**The tip.** `talk with Claude out loud · /voice call`, 39 cells, ends two cells short of the right edge at each width, so it starts at the width less 41: column 19 at 60, 39 at 80, 59 at 100, 79 at 120 (counted from 0). It is neither shortened nor wrapped at these widths. The words are `#a8a8a8` and the command `#b1b9f9`. The row right above it holds the transcript's last line, `✻ Worked for 3s · done …` from column 0, because the answer filled the screen; in a taller pane with a short transcript that row is blank.

**Points.** `start-NN`: each change of the row above the box in the first 18 seconds. `idle-NN`: the same after the turn, until the tip showed. `tip-W`: the empty box at `W` columns. `draft-W`: the letter `x` in the box. `list-W` and `rows-W`: the slash list for `/voi` and for `/`. `after-W`: the box emptied again with Backspace. The 24×80 capture was made by the recorder's first version, which has no `tip-W` before the typing and cleared the box with Ctrl+U: its `tip-W` points show `ctrl+y to paste deleted text` in place of the tip, so use its `idle-00`.

**Export.** `python3 -I tests/support/claude_fixture_export.py renderer <capture> <stem>`, as for `../renderer-starts/`: the disposable working directory is replaced by a label of the same length, and a capture that still has a private path, an address or an API key is refused. The account's plan in the header was masked after the export, as `--hide-plan` does (a label of the same byte length, counted as `plan_replaced` under `sanitization`); `original_trace_sha256` is still the unmasked capture's.
