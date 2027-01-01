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

// Shared by the per-agent hook-config adapters (`codex_hooks_manage`,
// `antigravity_hooks_manage`) and `retired_devin`; nothing outside the
// crate calls it.
mod agent_hook_config;
// PRD #2662 M2: `dot-agent-deck agent-host`, the process that runs an agent
// for a daemon elsewhere. Unix only.
#[cfg(unix)]
pub mod agent_host;
// PRD #2662 M2: the wire between the daemon and an agent host.
pub mod agent_link;
pub mod agent_notice;
pub mod agent_permission_prompt;
pub mod agent_permissions;
pub mod agent_pty;
pub mod agent_registry;
pub mod agent_restore;
pub mod auto_restore;
// PRD #211: the Antigravity CLI's hook installer.
pub mod antigravity_hooks_manage;
// PRD #211: the Antigravity experimental notice's words, shared by both clients.
pub mod antigravity_notice;
pub mod attach_recovery;
pub mod authoring_seeds;
// PRD #2662 M9d: the agent CLI options that stop an agent asking before it acts.
pub mod blanket_approval;
pub mod bounded_read;
// An agent's word that it waits for the user, and the `waiting` command that says it.
pub mod agent_waiting;
// What the commands an agent runs in its own pane share.
pub mod pane_cli;
pub mod waiting_cli;
// Posting the deck's own messages to an agent's inbox, and their delivery states.
pub mod build_id;
pub mod build_version_handshake;
pub(crate) mod deck_message;
// PRD #385: a pane selection copied to the native clipboard and OSC 52.
pub mod clipboard;
/// PRD #2662 M9b: `cluster-deck prepare` and `owner-commands`.
pub mod cluster_deck_cli;
pub mod copy_mode;
// PRD #1589: the daemon side of `close` — resolve, authorize, refuse or close.
pub mod close_agents;
// PRD #2828: the daemon's reader of a Windows pane's input mode.
pub mod console_mode;
pub mod control_plane;
// PRD #1589: the `close` command's request building and report rendering.
pub mod claude_interrupt;
pub mod close_cli;
pub mod cluster_link;
// PRD #2662 M9d: Add a deck in a cluster, the part both clients share.
pub mod cluster_setup;
pub mod codex_hooks_manage;
pub mod codex_rollout_tail;
pub mod config;
pub mod config_gen;
pub mod config_validation;
// PRD #1487: refuses agent-config writes outside an owned root in a test process.
pub mod config_write_guard;
pub mod connect;
pub mod daemon;
pub mod daemon_attach;
pub mod daemon_client;
// Issue #2468: the bounded log `daemon serve` writes without being asked to.
pub mod daemon_log;
pub mod daemon_protocol;
pub mod daemon_proxy_stdio;
pub mod daemon_restart;
pub mod daemon_service;
pub mod daemon_supervise;
// Issue #1490: why a deck is not connected, and starting its daemon.
pub mod daemon_start;
pub mod daemon_status;
pub mod daemon_stop;
pub mod daemon_upgrade;
pub mod daemon_upgrade_batch;
pub mod deck_list;
// PRD #1666 part 3 (Q105b.2): the test and `e2e` builds' writer and attach
// controls; a release build has none.
#[cfg(any(test, feature = "e2e"))]
pub mod e2e_controls;
// PRD #1666: the deck's persistent id, carried in inbox addresses and message ids.
pub mod deck_identity;
// PRD #1223 M1: the daemon's one-level, bounded directory listing that backs
// the desktop's new-agent directory step.
pub mod directory_listing;
pub mod dispatch;
pub mod dispatch_return;
pub mod dispatch_task;
// PRD #1666 S4: the fixed one-line doorbell for an agent with no armed inbox component.
pub mod doorbell;
// PRD #1666 part 3 round 5-wake: which agent releases the doorbell may type into.
pub mod doorbell_activation;
pub mod doorbell_generation;
// PRD #1666 part 3 round 5-wake: an agent's screen read losslessly, and the measured recognisers.
pub mod doorbell_screen;
pub mod doorbell_switch;
// PRD #1666 part 3 round 5-wake: the doorbell transaction as a pure model, inert until activation.
pub mod doorbell_txn;
// PRD #1589: the record of dispatched units the `close` verb is authorized from.
pub mod dispatched_units;
// PRD #1666 part 3 (Q35): checking an agent's input box through its own Ctrl+G.
pub mod composer_probe;
pub mod embedded_pane;
// PRD #1419 Decision 4: the user docs embedded at build time for `docs [topic]`.
pub mod embedded_docs;
pub mod ended_role;
#[cfg(unix)]
pub mod enter_verified;
// Issue #1121: the endpoint I/O that `platform::paths`' pure resolvers must not
// do — creating the owner-only fallback directory, and the connect side's
// read-only probe of the pre-#1121 endpoint spelling.
pub mod endpoint_resolve;
// Issue #1516: an in-process stand-in for a few environment knobs, so a test can
// change one while the deck's own tasks are reading it. Production never sets an
// override; the environment variables stay the user-facing knobs.
#[doc(hidden)]
pub mod env_override;
pub mod error;
pub mod event;
pub mod event_subscriber;
// PRD #1666 part 3 round 5-wake: whether a parsed frame was drawn for the PTY's current width.
pub mod evidence_state;
pub mod features;
// PRD #2737: the section ids and deck targets the deck reads in a fleet view's HTML page.
pub mod fleet_page_html;
// PRD #2557: the fleet view's component catalog and the validator every view passes.
pub mod fleet_view;
pub mod fleet_view_cli;
pub mod fleet_view_store;
pub mod instance_cli;
// Issue #2616: GitHub owner/repository name grammar, shared with the desktop.
pub mod github_names;
// Issue #2418: strict parsing of the PR/issue references agents report on cards.
pub mod github_refs;
pub mod guarded;
// PRD #1105 M11: when the TUI claims focus on its daemon (terminal focus-in and
// throttled input).
pub mod focus_report;
// PRD #1258: measurements of the host the process runs on. Its load-per-CPU is
// the one implementation the lib tests' `test_budget` and the test harness both
// call (M2).
pub mod host_metrics;
// Issue #1181: the ambient git location environment, and the one place this
// crate switches it off. Every `git` the crate spawns is built here.
pub(crate) mod git_env;
pub mod hook;
pub mod hook_binary;
mod hook_event_order;
pub mod hook_override;
pub mod hook_provenance;
pub mod hooks_manage;
pub mod hooks_refresh;
pub mod hyperlink;
pub mod idle_instances;
// PRD #1666: the per-agent inbox every deck message is posted to (pure data).
pub mod inbox;
// PRD #1666 part 3 round 5-wake: human operations on an agent's input, arrival to PTY.
pub mod inbox_attempts;
pub mod inbox_cli;
pub mod inbox_display;
pub mod inbox_hub;
pub mod inbox_oneshot;
pub mod inbox_prompt;
pub mod inbox_pubsub;
pub mod inbox_receipt;
pub mod inbox_receiver;
pub mod inbox_spills;
pub mod inbox_watcher;
pub mod inbox_witness;
pub mod ingress_ledger;
pub mod init;
pub mod injected_prompt;
// PRD #1666 part 3 round 5-wake: a wrapper's samples of its agent's line discipline.
pub mod input_mode;
// PRD #1790 stage 2: the `dot-agent-deck interrupted` command group.
pub mod interrupted_cli;
// PRD #1790 stage 2: the interrupted work list, derived from the work journal.
pub mod interrupted_work;
// PRD #1790 stage 2: the daemon side of the interrupted work verbs.
pub mod interrupted_work_daemon;
// PRD #1790 stage 2: the bounded `git` and `gh` children of those verbs.
pub mod interrupted_work_probe;
pub mod jsonc_edit;
pub mod keybindings;
// Issue #1540: the deck's last New-agent-form command, owned by the daemon.
pub mod last_command;
pub mod launch_mark;
pub mod launch_records;
pub mod lifetime_tag;
pub mod lock_rank;
pub mod logging;
// PRD #1790 stage 2 (final review, auditor 1): Git working trees of any
// repository lying inside a worktree a removal would delete.
pub mod login_shell;
pub mod nested_git_trees;
// PRD #1223 M2: what the daemon reports about itself to a new-agent form.
pub mod new_agent_options;
pub mod opencode_manage;
pub mod opencode_mode;
pub mod opencode_version;
// Issue #1947: finding and messaging an orchestration's orchestrator.
pub mod orchestrator_address;
pub mod orchestrator_context;
pub mod orchestrator_ext;
pub mod osc52;
pub mod page_libraries;
pub mod painted_cursor;
pub mod palette;
pub mod pane;
pub mod pane_input;
pub mod pane_screen_text;
pub mod platform;
pub mod plugin_errors;
// PRD #819 M4: the short-lived preparation token that bridges the gap between
// the launch verb and the `StartAgent` sequence that actually spawns.
pub mod prep_token;
pub mod project_config;
// Issue #824: the daemon's write of an orchestration's role commands into a
// project config, keeping the file's comments and layout.
pub mod project_config_write;
// PRD #819 M3: the bounded, symlink-safe project reader and the daemon-side
// enumeration built on it. Separate from `project_config` because the loader
// there is for files this process wrote, and this one is for a path a caller
// selected over the attach socket.
pub mod project_resolve;
// PRD #1885: remembered approvals of a project's orchestration commands and prompts.
pub mod project_trust;
// Issue #1884: the bounded macOS retry of PTY allocation.
pub mod pty_open_retry;
// PRD #1401: the pull request an agent's work produced, on the session wire.
pub mod pull_request;
pub mod pull_request_info;
// Issue #2418: the daemon's own check of the PR/issue references cards name.
pub mod question;
pub mod quota_block;
pub mod quota_signals;
pub mod reference_check;
// PRD #1666 part 3 round 5-wake: an agent's release, read off its start-up header.
pub mod release_scanner;
pub mod remote;
pub mod remote_daemon;
pub mod remote_doctor;
pub mod remote_setup;
pub mod remote_test;
pub mod remote_tunnel;
pub mod repo_identity;
pub mod report_recovery;
pub mod request_origin;
// Issue #2492: a restore confirmed from the agent's own conversation store.
pub(crate) mod resume_witness;
pub mod retained_store;
// Issue #2641: taking an earlier deck's hooks back out of Devin's config.
pub mod retired_devin;
// Issue #2110: spacing between orchestration workers' agent starts.
pub mod role_start_pacing;
pub mod roles_cli;
// Issue #1897: each agent run in a cgroup of its own, where systemd delegated one.
pub mod run_cgroup;
pub mod schedule_cli;
// PRD #1885: a schedule's last fire, when it was refused as not approved.
pub mod schedule_outcome;
// Issue #1635: upgrading this machine's CLI and desktop app in place.
pub mod scheduler;
pub mod self_upgrade;
pub mod service_wait;
pub mod spawn;
pub mod state;
// PRD #2662: connecting a deck to Agent Substrate (settings, check, clients).
pub mod substrate;
// PRD #211: agent status read from OSC 7501 sequences in a pane's output.
pub mod status_osc;
pub mod submitted_prompt;
// PRD #1401: the TUI's `o` key, which hands a wire URL to the system browser.
pub mod system_browser;
// PRD #2174: the star reminder's words, shared by the TUI and the desktop app.
pub mod star_prompt;
// PRD #2974: the notice both clients show at startup, from `startup-notice.md`.
pub mod startup_notice;
pub mod tab;
pub mod tab_layout;
pub mod task_completion;
pub mod team_restore;
pub mod work_done_text;
// PRD #1741: agent-run telemetry over OTLP, off unless an endpoint is set.
pub mod telemetry;
pub mod terminal_hangup;
// PRD #2828: the TUI's events, with a Windows paste put back together.
pub mod terminal_input;
// Issue #1537: the DEC private-mode parser shared by the TUI's mouse-mode scan
// and the daemon's output ring, which restores those modes on replay.
pub(crate) mod terminal_modes;
pub mod terminal_widget;
// Issue #322: test-only, and never part of the shipped library. Unit tests in
// this crate do not link `tests/common/`, so before this they allocated scratch
// space in the OS temp dir — the RAM-backed `/tmp` the issue is about.
#[cfg(test)]
mod test_temp;
// Test-only: what every git fixture starts from, shared with `tests/` and
// `xtask/` by `#[path]`.
#[cfg(test)]
mod test_git;
// Test-only, like `test_temp`.
#[cfg(test)]
mod test_links;
// Issue #666 follow-up: test-only, for the same reason as `test_temp` above.
// Unit tests do not link `tests/common/`, so `init_test_env`'s scrub of the deck
// endpoint variables never ran for them and a fixture that spawned an emitter
// posted hook events into the developer's live dashboard.
// Issue #709's load-scaled wait ceilings, for the lib target's own unit tests.
// `tests/common/lib.rs` has the same helper and the full rationale, but this
// target does not link that file — the wall `test_isolation` documents.
#[cfg(test)]
mod test_budget;
#[cfg(test)]
mod test_isolation;
// Issue #1637: test-only. A Unix-style fixture path is not absolute on Windows,
// so tests of absolute-vs-relative classification spell their paths through it.
#[cfg(test)]
mod test_paths;
// Issue #1132: test-only, and shared for the same reason as the two above —
// unit tests in `spawn.rs`, `ui.rs` and `state.rs` all drive the same `/bin/cat`
// PTY byte target, and the content-keyed waits that make their assertions
// deterministic were private to one of them.
#[cfg(test)]
mod test_pty_wait;
// PRD #1885: `dot-agent-deck trust list | approve | revoke`.
pub mod trust_cli;
pub mod trust_diff;
pub mod trust_prompt;
pub mod trust_requests;
pub mod trust_usage;
pub mod typed_delivery;
pub mod typed_delivery_daemon;
pub mod ui;
// Issue #2094: what the deck sets for an agent in a pane another agent drives.
pub mod unattended_pane;
// PRD #1590: a follow-up to a dispatched unit by name, and its answer back.
pub mod unit_follow_up;
pub mod unit_waiting;
// Issue #670: the one implementation of the control-character / Unicode-bidi
// filter applied to producer-supplied strings before they reach a terminal.
pub mod untrusted_text;
pub mod upgrade_all_dialog;
pub mod upgrade_dialog;
pub mod version;
// vt100 0.18 sizes grids in `NonZeroU16`; the deck's `u16` geometry crosses here.
pub mod vt_grid;
pub mod vt_work;
pub mod watch;
// PRD #2905: What's new after an upgrade — the embedded entries, the range a
// client shows and the seen-state the TUI and the desktop app share.
pub mod whats_new;
// PRD #2905: `dot-agent-deck whats-new`, the list as text or JSON.
pub mod whats_new_cli;
// PRD #385: the deck's ratatui backend, drawing a two-column glyph so its
// second column is right whichever width the host terminal gives it.
pub mod wide_glyph_backend;
// PRD #1889: the work journal, the deck's durable record of its units of work.
pub mod work_journal;
// PRD #1889: which work each launch, attempt, report and end belongs to.
pub mod work_tracking;
// The worktrees `dispatch` and the interrupted-work verbs create, track and
// remove, and the bounded `git` subprocesses they run.
pub mod worktree;
pub mod worktree_owner;
pub mod worktree_reclaim;
pub mod wrap;
