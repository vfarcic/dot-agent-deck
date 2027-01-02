//! The TUI and the command line: the crate above `dot-agent-deck-core`
//! (`src/lib.rs`), which holds everything the daemon runs. An edit here compiles
//! this crate alone. Core must not name anything declared here.

// Issue #2847: this crate's unit-test binary has a 21.8 MB `__eh_frame` on
// macOS, past the 16 MB Apple's compact unwind table can index, so `ld` notes
// that unwinding may be slower. Accepted: the unwind tests take at most about
// 0.1 s longer each. The lint cannot name one linker message, so this covers
// the one binary over the limit: the shipped binary (3.2 MB in v0.52.2) and the
// other test binaries still report the note if they reach it. Measurements and
// alternatives: docs/develop/ci-on-demand.md.
#![cfg_attr(all(test, target_os = "macos"), allow(linker_messages))]

// PRD #1666 part 3 (Q59): the `e2e` feature compiles in test seams, many of
// them steered by environment variables (`host_metrics::e2e_fixed_sample` and
// `daemon_protocol::advertised_protocol_version` are two), and none may ship.
// A release-profile build turns `debug_assertions` off, so this refuses
// `--release --features e2e`. `not(debug_assertions)` is the predicate, not
// the profile: a dev build with debug assertions switched off is refused too,
// and a release build with them switched on is not, so a shipping recipe must
// still leave `e2e` out.
#[cfg(all(feature = "e2e", not(debug_assertions)))]
compile_error!(
    "the `e2e` feature is a test seam and must never ship in a release build: \
     build `--features e2e` only with debug assertions on (the dev and test \
     profiles), and build releases without it"
);

// The rest of the library under its old paths, `crate::state` in this crate and
// `dot_agent_deck::state` outside it.
pub use dot_agent_deck_core::*;

pub mod agent_permission_prompt;
// What the commands an agent runs in its own pane share.
pub mod pane_cli;
pub mod waiting_cli;
// PRD #385: a pane selection copied to the native clipboard and OSC 52.
pub mod clipboard;
pub mod copy_mode;
pub mod daemon_proxy_stdio;
pub mod daemon_status;
pub mod daemon_supervise;
pub mod daemon_upgrade_batch;
// PRD #1419 Decision 4: the user docs embedded at build time for `docs [topic]`.
pub mod embedded_docs;
pub mod fleet_view_cli;
pub mod hook_override;
pub mod init;
pub mod instance_cli;
// PRD #1790 stage 2: the `dot-agent-deck interrupted` command group.
pub mod interrupted_cli;
pub mod keybindings;
pub mod logging;
pub mod painted_cursor;
pub mod palette;
pub mod plugin_errors;
pub mod remote_doctor;
pub mod remote_setup;
pub mod schedule_cli;
// PRD #1401: the TUI's `o` key, which hands a wire URL to the system browser.
pub mod system_browser;
// PRD #2174: the star reminder's words, shared by the TUI and the desktop app.
pub mod star_prompt;
// PRD #2974: the notice both clients show at startup, from `startup-notice.md`.
pub mod startup_notice;
pub mod tab;
pub mod tab_layout;
pub mod terminal_hangup;
pub mod terminal_widget;
// PRD #1885: `dot-agent-deck trust list | approve | revoke`.
pub mod trust_cli;
pub mod trust_diff;
pub mod trust_prompt;
pub mod ui;
pub mod upgrade_all_dialog;
pub mod upgrade_dialog;
pub mod watch;
// PRD #2905: What's new after an upgrade — the embedded entries, the range a
// client shows and the seen-state the TUI and the desktop app share.
pub mod whats_new;
// PRD #2905: `dot-agent-deck whats-new`, the list as text or JSON.
pub mod whats_new_cli;
// PRD #385: the deck's ratatui backend, drawing a two-column glyph so its
// second column is right whichever width the host terminal gives it.
pub mod wide_glyph_backend;

// Compiled into both crates: its constructor detaches this test process.
// Its `write_script` has callers here on Unix alone.
#[cfg(test)]
#[cfg_attr(not(unix), allow(dead_code))]
#[path = "../test_isolation.rs"]
mod test_isolation;

// Core is built without `cfg(test)` here, so it is told this is a unit test.
#[cfg(test)]
ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn mark_unit_test_process() {
        dot_agent_deck_core::unit_test_process::mark();
    }
}

#[cfg(test)]
mod core_in_unit_tests {
    /// Core's guards that keep a unit test away from the machine's own files ask
    /// this. Without the constructor above they would all be off, silently.
    #[test]
    fn core_answers_as_in_a_unit_test() {
        assert!(dot_agent_deck_core::unit_test_process::is_unit_test());
        assert_eq!(
            dot_agent_deck_core::composer_probe::ring_keys::system_dir(|_| None),
            std::path::Path::new("/nonexistent/dot-agent-deck/etc-codex"),
        );
    }
}
