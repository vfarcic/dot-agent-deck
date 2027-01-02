//! The fast tier's rendering tests: widgets and layouts drawn in process, most of them
//! compared with a snapshot.
//!
//! Snapshot files carry this target's name: `snapshots/fast_render__<file>__<name>.snap`.
//!
//! One binary for many files (issue #3123): a new file is added here with `mod`, and
//! `xtask/linkage-check/src/test_targets.rs` fails when it is in no target or in the
//! wrong one.
//!
//! nextest runs each test in a process of its own, and plain `cargo test` runs all of
//! these as threads of one, so a file that changes process-wide state (the environment,
//! the current directory, the umask, a global logger) has a target of its own instead.

mod copy_mode;
mod hook_stale_notice;
mod mode_indication;
mod mouse_select;
mod render_agent_permission_prompt;
mod render_close_confirmation;
mod render_dashboard;
mod render_form_buttons;
mod render_help_overlay;
mod render_host_metrics;
mod render_host_metrics_copy;
mod render_host_metrics_hostile;
mod render_inbox_attention;
mod render_inline_edit;
mod render_input_held;
mod render_interrupted_work;
mod render_keybindings;
mod render_modal_buttons;
mod render_on_demand_instances;
mod render_orchestration_guard;
mod render_picker_buttons;
mod render_quit_forecast;
mod render_restart_notice;
mod render_schedule_form;
mod render_seam_bounds;
mod render_startup_notice;
mod render_tab_strip;
mod render_terminal_widget;
mod render_trust_prompt;
mod render_upgrade_all_dialog;
mod render_upgrade_dialog;
mod render_whats_new;
