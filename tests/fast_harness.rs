//! The fast tier's tests that link the test harness (`dot_agent_deck_test_harness::link!`).
//!
//! The harness's constructor runs before `main` and changes the environment of the whole
//! process (deck endpoints, `XDG_RUNTIME_DIR`, the state directory), so a file that does
//! not link it cannot be here.
//!
//! One binary for many files (issue #3123): a new file is added here with `mod`, and
//! `xtask/linkage-check/src/test_targets.rs` fails when it is in no target or in the
//! wrong one.
//!
//! nextest runs each test in a process of its own, and plain `cargo test` runs all of
//! these as threads of one, so a file that changes process-wide state (the environment,
//! the current directory, the umask, a global logger) has a target of its own instead.

mod agent_event;
mod delegate_reply_wait;
mod foreign_pane_detection;
mod grid_box_helpers;
mod hook_provenance;
mod inbox_process_identity;
mod on_demand_workers;
mod orchestration_delegate;
mod real_agent_containment;
mod real_agent_preflight;
mod render_button_bar;
mod render_layout;
