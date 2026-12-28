# Codex answering a nudge, one size change at a time

`codex-0.178.0-nudged-46x117.bin` is what the deck read from the pane of a real Codex 0.178.0, from its first byte, in a lane-2 run of `orchestration_remit_015_real_codex_compaction_reassert_lands_after_the_summary` on Linux on 2026-12-21 (issue #2940). The bytes are as read, except the run's temporary folder names, which are replaced by placeholders of the same length (`fixture-home`, `rec-tests-0000000-abcdef`, `project-01`), so every offset below still holds.

The pane was spawned at another size; the deck resized it to 46 rows and 117 columns before Codex wrote anything. The `.json` beside it holds the size of each PTY read (`read_lens`) and the edges, each at the offset in the stream where the deck applied it:

| Offset | Size | What |
|---|---|---|
| 0 | 46 × 117 | the deck's first resize from the spawn size, before Codex wrote anything (the recording keeps only each edge's target size) |
| 7725 | 46 × 116 | the doorbell's evidence-refresh nudge narrows the pane by one column |
| 7729 | 46 × 117 | 300 ms later the nudge restores it |

`points` names what Codex did after the nudge. It answers each size change in turn, two seconds apart:

1. `first_query`: it asks for the cursor position (`ESC[6n`) right after the narrowing, and nothing answers.
2. `narrow_redraw`: two seconds later it redraws in full (`ESC[?2026h ESC[1;1H ESC[J`) for 116 columns, then asks again (`second_query`).
3. `wide_redraw`: two seconds after that it redraws in full for 117 columns. This frame has the input box between two rules of `─` across the whole width, and `⚠ 1 warning · f2 to view` ending one blank short of the right edge of the last row.

Read by `doorbell_044_codex_answering_a_nudge_is_taken_on_its_rule_and_notice` and `doorbell_044_codex_s_rule_and_notice_drawn_for_another_width_are_no_witness` (`tests/doorbell_evidence_state.rs`).
