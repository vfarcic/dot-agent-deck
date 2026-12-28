# Codex 0.178.0: a redraw that arrived in two reads

`codex-0.178.0-head-echo-split-redraw` is one ring of a `doorbell_036_live_codex_head_echo_small_second` run on 2026-12-24 (24 × 80, `gpt-5.6-luna`, the deck's hooks trusted), the fourth of its capture. Codex's redraw after the token head came in two PTY reads. The first erased the composer from its second character on, which left the `A` of the placeholder `Ask Codex to do anything`; the second, 1.8 ms later, drew the `(`. The deck goes on waiting there, since other text is a mismatch only once it has lasted `ECHO_WAIT`, and `doorbell_036_codex_178_head_echo_split_redraw` (`tests/codex_head_echo_evidence.rs`) checks that the measurement does too.

**It is reduced, not a whole capture.** The first read of the `.bin` is not Codex's: it is the screen just before the head, written out by the deck's own terminal parser (`state_formatted`) from the 61 726 bytes before it. The reads after it are Codex's own bytes, lengths and times, from the head to just after the Enter. The ring is renumbered from 4 to 1, and `.result.json` keeps only what `tests/support/codex_head_echo.rs` reads, plus the release, the executable's SHA-256, the model and the recorder's SHA-256. When it was made, the composer and dialog of each frame were compared with the same reads of the whole capture and were equal.

`status-line/` has its own README.
