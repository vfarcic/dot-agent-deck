# vt100 0.18.1, patched

This directory is vt100 0.18.1 as published on crates.io, with two cursor moves added. The root `Cargo.toml` puts it in place of the registry crate with `[patch.crates-io]`. It is excluded from the workspace, so the workspace's fmt and clippy gates do not run on it.

## What the patch adds

`CSI n I` moves the cursor `n` tab stops forward and `CSI n Z` moves it `n` tab stops back, with the stops every eight columns that vt100 already uses for a tab. Upstream ignores both, so what an agent draws after one lands in the wrong place.

Antigravity 1.6.5 draws its prompt with `CSI Z` whenever that is shorter than `CSI D`, which depends on how the typed line was split. The deck then could not read its own "message waiting" line in the prompt, did not press Enter, and the message stayed undelivered (`substrate/kind/066`, three of four runs on 2026-12-31). The TUI drew that pane wrongly for the same reason.

Both moves cost the same whatever `n` is, so `src/vt_work.rs`, which prices each byte before vt100 parses it, needs no price for them.

## Checking it

`git diff --no-index` against the registry copy (`~/.cargo/registry/src/*/vt100-0.18.1`) shows the whole change: the places marked "Patched" in `src/perform.rs`, `src/screen.rs` and `src/grid.rs`; an empty `[workspace]` table in `Cargo.toml`; and the changelog, the readme, `Cargo.lock`, `Cargo.toml.orig`, `.cargo_vcs_info.json` and cargo's own `.cargo-ok` not copied.

`tabs_move_over_stops_in_both_directions` (`src/vt_grid.rs`) covers the moves, and `antigravity_line_drawn_with_a_back_tab_is_read_whole` (`src/doorbell_screen.rs`) the drawing that showed the fault. `tests/vendored_crates.rs` fails when `Cargo.lock` does not resolve to this copy, and `scripts/audit-vendored-upstream.sh` checks RustSec's advisories against the upstream version, as `vendor/crossterm/VENDORED.md` describes.

## Dropping it

When a vt100 release handles `CSI I` and `CSI Z`, delete this directory, its `[patch.crates-io]` and `exclude` entries, and its test in `tests/vendored_crates.rs`. Keep the two tests above.

## License

MIT, as upstream; see `LICENSE`.
