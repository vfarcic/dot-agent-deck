# Codex that draws the deck's line late

What two Codex 0.179.0 panes (24 x 80) drew on a fully loaded Windows machine, with several agents starting at once and a stand-in model service, recorded on 2026-12-23. `.bin` is what the daemon's reader got, from the pane's start. `.json` has the line the deck typed (`lines`), each read's length (`read_lens`) and its arrival in milliseconds from the ring's admission (`read_ms`), and the offsets of the empty box at admission and of the end (`points`). The user folder in the paths was replaced by one of the same length.

- `line`: the token head and the rest were typed, and the whole line showed about 26 s after it, with stalls of up to 4.4 s part-way.
- `head`: the token head showed about two seconds after it was typed, with no readable input box for the 1.6 seconds before: Codex had stopped part-way through a redraw.

The deck of that day gave up on both after 1.5 s, and neither agent got its first task. `doorbell_036_a_recorded_late_codex_echo_is_waited_for` replays them.
