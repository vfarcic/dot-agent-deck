//! The fast tier's tests of what the deck reads from and types into an agent's pane:
//! screens, composers, editors, the doorbell and the inbox.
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

mod claude_tool_failure;
mod codex_adapter;
mod codex_composer_guard;
mod codex_editor_evidence;
mod codex_head_echo_evidence;
mod codex_hook_ingestion;
mod codex_session_cwd;
mod composer_wire;
mod doorbell_activation_table;
mod doorbell_claude_notice;
mod doorbell_evidence_state;
mod doorbell_input_mode_store;
mod doorbell_ring_evidence;
mod doorbell_screen_profiles;
mod doorbell_txn;
mod editor_attestation;
mod editor_helper_decisions;
mod editor_keymap;
mod editor_observer;
mod fence_gate;
mod inbox_offer_deadlines;
mod inbox_status;
mod inbox_subscriptions;
mod input_epoch;
mod input_framing;
mod input_planner;
mod invocation_record;
mod live_gate;
mod live_target;
mod opencode_composer;
mod pi_agent_event_cli;
mod pi_extension_lockstep;
mod pi_native_observer;
mod query_ledger;
mod segments;
