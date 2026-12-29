# Codex 0.180.0: how its input box shows pasted texts

`codex-0.180.0-pasted-40x100` and `codex-0.180.0-pasted-24x80`, and the same two with `-ruled`, are four runs of Codex 0.180.0 on 2026-12-29 (issue #2997), recorded with `tests/support/codex_pasted_text_record.py`. Each text went in as one bracketed paste into an empty box, and Ctrl+C cleared the box before the next. The `.json` holds each text (`texts`) and the offset in the `.bin` at which its screen had settled, 1.2 s after the paste (`points`). The sizes of the PTY reads were not recorded: `read_lens` has one entry for each stretch between two points. The run used a home of its own and a model provider that needs no login and answers nothing, and no Enter was sent, so no model ran.

Each `.bin` starts at Codex's switch to the alternate screen: what came before was a warning that named the recording's own directory.

What they show, which `codex_box_against` (`src/doorbell_screen.rs`) reads:

- a line break starts a new row and a blank line is a blank row;
- a longer line wraps at a blank, which is not drawn, or inside a word, at three columns less than the pane's width;
- a line that fills its row leaves the cursor on the next row, which stays blank;
- a tab takes one cell;
- a paste of 1001 characters or more shows as `[Pasted Content N chars]`, `N` counting characters and not bytes; 1000 are shown as they are;
- a box taller than its share of the pane scrolls, with an arrow in the last column;
- where the terminal answered Codex's question for its colours, the box is tinted, with a blank tinted row above and below its text; where it didn't (`-ruled`, the recorder's `--untinted`), a rule of `─` from edge to edge stands on each of those rows, as in a real pane of the deck's tests.
