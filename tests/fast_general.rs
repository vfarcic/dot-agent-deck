//! The rest of the fast tier's tests.
//!
//! No file here may change the process before `main`.
//!
//! One binary for many files (issue #3123): a new file is added here with `mod`, and
//! `xtask/linkage-check/src/test_targets.rs` fails when it is in no target or in the
//! wrong one.
//!
//! nextest runs each test in a process of its own, and plain `cargo test` runs all of
//! these as threads of one, so a file that changes process-wide state (the environment,
//! the current directory, the umask, a global logger) has a target of its own instead.

mod assemble_changelog;
mod build_version;
mod card_prompt_injected_turns;
mod card_supersession;
mod config_generation;
mod daemon_supervise;
mod deck_log_containment;
mod hook_rule_identification;
mod mouse_dispatch;
mod orchestration_tab_growth;
mod orchestrator_address_agent;
mod output_paste_mode;
mod palette_contrast;
mod pane_close;
mod plugin_errors;
mod project_projection;
mod restore_warning;
mod snapshot_replay_dims;
mod subagent_tool_status;
mod vendored_crates;
mod version_unknown;
mod waiting_status;
