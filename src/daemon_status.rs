//! `dot-agent-deck daemon status [--json]`.
//!
//! Read-only diagnostic snapshot of the daemon's managed agents. A pure CLI
//! consumer of the existing `AttachRequest::ListAgents`: no new attach request
//! variant, and therefore no `PROTOCOL_VERSION` bump — the command adds nothing
//! to the TUI↔daemon wire, so an older daemon serves a newer CLI's status query
//! unchanged. (Issue #459: that rationale used to be a citation of a design note
//! under `.dot-agent-deck/`, which `.gitignore` excludes, so nobody reading the
//! merged source could follow it. The reasoning is inlined here instead.) This
//! module only reshapes `ListAgents`' `Vec<AgentRecord>` into the CLI's own
//! documented fields — it touches no daemon-side locking, since the existing
//! `ListAgents` handler (`daemon_protocol.rs`) already bounds itself to a
//! short `AppState` read lock released before any I/O await.
//!
//! Deliberately excluded from both the human table and the JSON document:
//!
//! * `last_user_prompt` / `first_prompts`. A status query is a diagnostic, run
//!   by anyone who can reach the socket and routinely pasted into a bug report
//!   or a terminal someone else is watching; prompt text is the user's private
//!   content and has no diagnostic value that the status/tool columns do not
//!   already carry. Pinned by `daemon/status/004`. The same reasoning is why
//!   [`StatusTool`] carries the tool NAME without its `detail` (issue #455).
//! * `hook_session_id` / `last_activity`. Wanted, but neither field exists on
//!   `SessionSnapshot` today; adding them means updating every
//!   `SessionSnapshot` struct literal across the crate. Left as a deliberate
//!   follow-up rather than folded in here.

use std::time::Duration;

use serde::Serialize;

use crate::agent_pty::{AgentRecord, TabMembership};
use crate::inbox_hub::InboxSummary;
use crate::state::{ActiveTool, SessionStatus};

/// Version of the `--json` document shape. Bump on a field removal or a
/// meaning change; additive fields don't need a bump — consumers should
/// tolerate unknown keys.
///
/// `2` (issue #455): `active_tool.detail` was REMOVED. Version 1 serialized the
/// internal [`ActiveTool`] whole, so the JSON document carried the tool's
/// `detail` — the first line of the command being run, the file path being
/// read/written, the search pattern, the subagent description (see
/// `crate::hook`) — while the human table had always printed the tool NAME
/// only. Both modes now honour the same privacy contract, so a consumer that
/// read `active_tool.detail` gets nothing rather than something subtly
/// different: a field removal, which this constant exists to announce.
pub const SCHEMA_VERSION: u32 = 2;

/// Deadline for the whole connect+request round trip against the attach
/// socket. This is one-shot, local Unix-socket IPC, so 3s comfortably covers a
/// live daemon under load without leaving a caller stuck waiting on a wedged
/// one.
///
/// Expiry ABANDONS the query — it must never retry in a loop, and must never
/// cause lazy daemon startup. Both halves are load-bearing for a diagnostic
/// (issue #459 — inlined here rather than left as a citation of a note under
/// the gitignored `.dot-agent-deck/`): the command's whole job is to report the
/// daemon's condition without perturbing it, so a retry loop against a wedged
/// daemon would add load to the exact failure being diagnosed, and spawning a
/// daemon to answer "is a daemon running?" would make the question
/// unanswerable — the honest answer for an unreachable daemon is the
/// `unavailable` failure exit, not a freshly-minted empty one.
pub const STATUS_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

/// The public projection of a live [`ActiveTool`]: the tool's NAME, and
/// nothing else.
///
/// Issue #455: this type exists so the privacy contract is enforced by the
/// type system rather than by remembering. `StatusAgent` used to carry
/// `Option<ActiveTool>` — the internal state type — so every field ever added
/// to `ActiveTool` rode into the `--json` document for free, which is exactly
/// how `detail` (a command line, a file path, a search pattern — see
/// `crate::hook`) leaked out of a command documented as never printing prompt
/// text. Adding a field to `ActiveTool` can no longer widen this document; it
/// takes a deliberate edit here, and that edit owes a [`SCHEMA_VERSION`] bump.
///
/// Kept as an object with a `name` key rather than flattened to a bare string
/// so the change is a pure field REMOVAL: a v1 consumer reading
/// `active_tool.name` still reads it under v2, and only `active_tool.detail`
/// disappears.
#[derive(Debug, Clone, Serialize)]
pub struct StatusTool {
    pub name: String,
}

/// One row of the status output — the CLI's own documented shape, not a raw
/// re-export of `AgentRecord`/`SessionSnapshot`.
#[derive(Debug, Clone, Serialize)]
pub struct StatusAgent {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<StatusTool>,
    /// PRD #1666 S3: the agent's inbox — counts, last acknowledgement and how a
    /// new message would reach it. Carried as the daemon reports it: none of
    /// its fields is private content. Additive, so [`SCHEMA_VERSION`] stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox: Option<InboxSummary>,
    /// Issue #3029: a restore or start over started this agent, and finishes
    /// once the person answers the question it asks in its pane
    /// ([`mark_waiting`]). Absent when not. Additive.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restore_waiting: bool,
    /// PRD #2662 M4: where the agent runs, as both clients' badge reads it
    /// (`Substrate`, `Substrate · asleep`, `Substrate · wake failed`, …);
    /// absent for an agent on the deck's own machine. Additive, so
    /// [`SCHEMA_VERSION`] stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// PRD #2662 M4: why the deck could not wake the agent, while its
    /// placement reads `wake failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_error: Option<String>,
    /// PRD #2662 M5a: the hosts the agent's network refused, the most recent
    /// first; absent when there are none. Additive, so [`SCHEMA_VERSION`]
    /// stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Vec<crate::agent_pty::BlockedView>>,
}

/// Issue #3029: mark the agents `list` says a restore started and that wait
/// for the person's answer.
pub fn mark_waiting(agents: &mut [StatusAgent], list: &crate::interrupted_work::InterruptedList) {
    for agent in agents {
        agent.restore_waiting = list
            .items
            .iter()
            .flat_map(|item| &item.agents)
            .filter_map(|listed| listed.waiting.as_ref())
            .any(|waiting| waiting.agent_id == agent.agent_id);
    }
}

/// Top-level `--json` document: a [`SCHEMA_VERSION`] and the `agents` array,
/// each entry a [`StatusAgent`].
///
/// Issue #459 follow-through: this used to defer to "the design rationale",
/// which was a note under the gitignored `.dot-agent-deck/` — no reader of the
/// merged source could follow it. The shape is stated here instead, and what is
/// deliberately absent from it (`last_user_prompt` / `first_prompts`,
/// `hook_session_id` / `last_activity`) is stated in the module doc comment
/// above, with the reason for each.
#[derive(Debug, Clone, Serialize)]
pub struct StatusDocument {
    pub schema_version: u32,
    pub agents: Vec<StatusAgent>,
}

impl StatusDocument {
    pub fn new(agents: Vec<StatusAgent>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            agents,
        }
    }
}

/// `TabMembership` -> a short human role label. `None` (no membership, i.e.
/// a dashboard pane) stays `None` — the caller decides how to render that.
fn role_of(tab_membership: &Option<TabMembership>) -> Option<String> {
    match tab_membership {
        None => None,
        Some(TabMembership::Mode { name }) => Some(format!("mode:{name}")),
        Some(TabMembership::Orchestration {
            role_name,
            is_start_role,
            ..
        }) => {
            let role = if role_name.is_empty() {
                "role"
            } else {
                role_name.as_str()
            };
            if *is_start_role {
                Some(format!("{role} (orchestrator)"))
            } else {
                Some(role.to_string())
            }
        }
    }
}

/// Reduce the daemon's `ListAgents` reply to the CLI's own status shape.
/// Pure — no I/O — so it's unit-testable independent of a live daemon.
pub fn build_status_agents(records: Vec<AgentRecord>) -> Vec<StatusAgent> {
    records
        .into_iter()
        .map(|record| {
            let live = record.live;
            let inbox = record.inbox;
            let placement = record.placement.as_ref().map(|p| p.badge());
            let blocked = record
                .placement
                .as_ref()
                .and_then(|p| p.blocked.clone())
                .filter(|b| !b.is_empty());
            let wake_error = record.placement.and_then(|p| p.wake_error);
            StatusAgent {
                agent_id: record.id,
                pane_id: record.pane_id_env,
                label: record.display_name,
                cwd: record.cwd,
                role: role_of(&record.tab_membership),
                status: live.as_ref().map(|s| s.status.clone()),
                // Issue #455: project down to the NAME here, at the one place
                // that crosses from internal state into the CLI's document —
                // `detail` never leaves this function.
                active_tool: live
                    .and_then(|s| s.active_tool)
                    .map(|tool: ActiveTool| StatusTool { name: tool.name }),
                inbox,
                restore_waiting: false,
                placement,
                wake_error,
                blocked,
            }
        })
        .collect()
}

const DASH: &str = "-";

fn cell(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or(DASH)
}

/// The INBOX cell: `2q 1f` for two queued and one fetched message, a dash when
/// nothing is pending.
fn inbox_cell(inbox: Option<&InboxSummary>) -> String {
    match inbox {
        // Issue #2389: a stalled wake says so, as the clients' cards do, so a
        // supervising agent reading the table sees a receiver not taking its
        // mail; `--json` carries `wake_stalled` and `wake_hold` themselves.
        Some(i) if (i.queued > 0 || i.fetched > 0) && i.wake_stalled => {
            format!("{}q {}f stalled", i.queued, i.fetched)
        }
        Some(i) if i.queued > 0 || i.fetched > 0 => format!("{}q {}f", i.queued, i.fetched),
        _ => DASH.to_string(),
    }
}

/// PRD #2662 M4: where `a` runs: the badge, with why a wake failed after it.
fn place_cell(a: &StatusAgent) -> String {
    match (&a.placement, &a.wake_error) {
        (Some(badge), Some(why)) => format!("{badge}: {why}"),
        (Some(badge), None) => badge.clone(),
        (None, _) => DASH.to_string(),
    }
}

/// PRD #2662 M5a: the hosts `a`'s network refused, as the card's line names
/// them.
fn blocked_cell(a: &StatusAgent) -> String {
    crate::agent_pty::blocked_names(a.blocked.as_deref()).unwrap_or_else(|| DASH.to_string())
}

/// `inbox`'s hold as its codes (`cannot_type/scanner_geometry`) and its words,
/// while messages wait behind it.
fn held_reason(inbox: &InboxSummary) -> Option<(String, String)> {
    let hold = inbox.wake_hold.filter(|_| inbox.queued > 0)?;
    let words = hold.words_with(inbox.hold_detail.as_ref())?;
    let code = |value: serde_json::Result<serde_json::Value>| {
        value.ok().and_then(|v| v.as_str().map(str::to_string))
    };
    let mut codes = code(serde_json::to_value(hold))?;
    if let Some(cause) = inbox
        .hold_detail
        .as_ref()
        .and_then(|detail| code(serde_json::to_value(detail.cause)))
    {
        codes = format!("{codes}/{cause}");
    }
    Some((codes, words))
}

/// Render the concise, one-row-per-agent human table. Never includes prompt
/// text or scrollback (see the module docs for why) — only the diagnostic
/// fields on [`StatusAgent`] are candidates for a column here, and the TOOL
/// column deliberately shows the tool's name without its `detail`. PLACE and
/// BLOCKED (PRD #2662) are there only while an agent runs in Substrate, so a
/// deck on a machine keeps its columns.
pub fn format_human(agents: &[StatusAgent]) -> String {
    if agents.is_empty() {
        return "no managed agents\n".to_string();
    }
    let in_substrate = agents.iter().any(|a| a.placement.is_some());
    let mut out = String::new();
    out.push_str("PANE\tAGENT\tROLE\tSTATUS\tTOOL\tINBOX\tWAKE\t");
    if in_substrate {
        out.push_str("PLACE\tBLOCKED\t");
    }
    out.push_str("LABEL\tCWD\n");
    for a in agents {
        let status = a
            .status
            .as_ref()
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| DASH.to_string());
        let tool = a
            .active_tool
            .as_ref()
            .map(|t| t.name.as_str())
            .unwrap_or(DASH);
        let wake = a.inbox.as_ref().map_or(DASH, |i| i.wake.label());
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t",
            cell(&a.pane_id),
            a.agent_id,
            cell(&a.role),
            status,
            tool,
            inbox_cell(a.inbox.as_ref()),
            wake,
        ));
        if in_substrate {
            out.push_str(&format!("{}\t{}\t", place_cell(a), blocked_cell(a)));
        }
        out.push_str(&format!(
            "{}\t{}\n",
            cell(&a.label),
            crate::platform::paths::without_verbatim_prefix(cell(&a.cwd))
        ));
    }
    // Issue #2468: why the deck holds an agent's messages, one line each below
    // the table: the sentence the clients' cards show, and the codes `--json`
    // carries.
    for a in agents {
        if let Some((codes, words)) = a.inbox.as_ref().and_then(held_reason) {
            out.push_str(&format!(
                "{}: messages held ({codes}): {words}\n",
                cell(&a.pane_id)
            ));
        }
    }
    for a in agents.iter().filter(|a| a.restore_waiting) {
        out.push_str(&format!(
            "{}: {}\n",
            cell(&a.pane_id),
            crate::interrupted_work::AGENT_WAITING
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_pty::{LinkView, PlacementView};

    /// Scenario: `daemon status` lists a local agent, a Substrate agent at
    /// work, one asleep, and one the deck could not wake. The PLACE column
    /// reads `-`, `Substrate`, `Substrate · asleep` and
    /// `Substrate · wake failed: <why>`, and `--json` carries the badge and
    /// the wake error as `placement` and `wake_error`. With no agent in
    /// Substrate the table has neither PLACE nor BLOCKED.
    #[spec("substrate/sleep/014")]
    #[test]
    fn sleep_014_daemon_status_shows_where_an_agent_runs_and_whether_it_sleeps() {
        let placed = |id: &str, link: Option<LinkView>, why: Option<&str>| {
            let mut r = record(id, &format!("p-{id}"), None);
            r.placement = link.map(|link| PlacementView {
                link,
                wake_error: why.map(str::to_string),
                ..PlacementView::default()
            });
            r
        };
        let agents = build_status_agents(vec![
            placed("local", None, None),
            placed("busy", Some(LinkView::Connected), None),
            placed("dozing", Some(LinkView::Asleep), None),
            placed(
                "stuck",
                Some(LinkView::WakeFailed),
                Some("the cluster has no room for the agent"),
            ),
        ]);
        let table = format_human(&agents);
        let mut lines = table.lines();
        let header: Vec<_> = lines.next().unwrap().split('\t').collect();
        let place = header
            .iter()
            .position(|c| *c == "PLACE")
            .unwrap_or_else(|| panic!("daemon status must show a PLACE column: {table}"));
        let cells: Vec<String> = lines
            .map(|line| line.split('\t').nth(place).unwrap().to_string())
            .collect();
        assert_eq!(
            cells,
            [
                "-",
                "Substrate",
                "Substrate · asleep",
                "Substrate · wake failed: the cluster has no room for the agent",
            ],
            "{table}"
        );
        let json = serde_json::to_value(StatusDocument::new(agents)).unwrap();
        assert!(json["agents"][0].get("placement").is_none(), "{json}");
        assert_eq!(json["agents"][2]["placement"], "Substrate · asleep");
        assert_eq!(json["agents"][3]["placement"], "Substrate · wake failed");
        assert_eq!(
            json["agents"][3]["wake_error"],
            "the cluster has no room for the agent"
        );

        let local = format_human(&build_status_agents(vec![placed("local", None, None)]));
        assert_eq!(
            local.lines().next(),
            Some("PANE\tAGENT\tROLE\tSTATUS\tTOOL\tINBOX\tWAKE\tLABEL\tCWD")
        );
        assert_eq!(local.lines().nth(1).unwrap().split('\t').count(), 9);
    }
    use crate::state::SessionSnapshot;
    use spec::spec;

    fn record(id: &str, pane: &str, live: Option<SessionSnapshot>) -> AgentRecord {
        AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: id.to_string(),
            pane_id_env: Some(pane.to_string()),
            display_name: None,
            cwd: Some("/tmp/x".to_string()),
            tab_membership: None,
            agent_type: None,
            rows: 0,
            cols: 0,
            live,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    fn snapshot(status: SessionStatus) -> SessionSnapshot {
        SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            startup_question: false,
            subagent_wait: None,
            status,
            agent_type: None,
            active_tool: None,
            tool_count: 0,
            first_prompts: Vec::new(),
            last_user_prompt: None,
            live_target: None,
            last_activity_ms: None,
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: None,
            background_revision: None,
            input_held: None,
        }
    }

    /// Scenario: build status rows from a driven agent (has a live
    /// `Thinking` snapshot) and an untouched control agent (no live
    /// snapshot). Confirm the rendered human table names both pane ids and
    /// that stripping each row's own pane id still leaves them different —
    /// this is the pure-function core of `daemon/status/001`.
    #[test]
    fn build_status_agents_distinguishes_driven_from_control() {
        let records = vec![
            record("agent-1", "driven", Some(snapshot(SessionStatus::Thinking))),
            record("agent-2", "control", None),
        ];
        let agents = build_status_agents(records);
        let table = format_human(&agents);
        assert!(table.contains("driven"));
        assert!(table.contains("control"));

        let driven_line = table.lines().find(|l| l.contains("driven")).unwrap();
        let control_line = table.lines().find(|l| l.contains("control")).unwrap();
        let driven_norm = driven_line
            .replace("driven", "<pane>")
            .replace("agent-1", "<agent>");
        let control_norm = control_line
            .replace("control", "<pane>")
            .replace("agent-2", "<agent>");
        assert_ne!(driven_norm, control_norm);
    }

    /// Scenario: an agent runs in a folder a Windows deck recorded in the form
    /// its paths take once resolved. The table shows the ordinary spelling, and
    /// the JSON the recorded one, which a program compares.
    #[test]
    fn the_table_shows_a_windows_folder_in_its_ordinary_spelling() {
        for (recorded, named) in [
            (r"\\?\C:\work\proj", r"C:\work\proj"),
            (r"\\?\UNC\server\share\proj", r"\\server\share\proj"),
        ] {
            let mut agent = record("agent-1", "p", None);
            agent.cwd = Some(recorded.to_string());
            let agents = build_status_agents(vec![agent]);
            let table = format_human(&agents);
            assert!(table.ends_with(&format!("\t{named}\n")), "{table}");
            assert_eq!(agents[0].cwd.as_deref(), Some(recorded));
        }
    }

    /// Scenario: one agent holds a queued message for a reason with a cause,
    /// one for a reason without, and one has nothing queued. The table is
    /// followed by a line for each of the first two, with the codes `--json`
    /// carries and the card's words, and by none for the third.
    #[test]
    fn the_table_says_why_a_message_is_held() {
        use crate::inbox_display::{HoldCause, HoldDetail, WakeHold};
        let summary = |queued, hold, cause: Option<HoldCause>| InboxSummary {
            queued,
            fetched: 0,
            claimed: 0,
            undeliverable: 0,
            last_acked_at: None,
            wake: crate::inbox_hub::WakePath::Doorbell,
            component: None,
            wake_stalled: true,
            wake_hold: Some(hold),
            hold_detail: cause.map(|cause| HoldDetail::new(cause, None, None)),
            notices: Default::default(),
        };
        let mut records = vec![
            record("1", "caused", None),
            record("2", "plain", None),
            record("3", "empty", None),
        ];
        let cause = HoldCause::ScannerGeometry;
        records[0].inbox = Some(summary(1, WakeHold::CannotType, Some(cause)));
        records[1].inbox = Some(summary(1, WakeHold::NotTaken, None));
        records[2].inbox = Some(summary(0, WakeHold::CannotType, Some(cause)));
        let table = format_human(&build_status_agents(records));
        let below: Vec<&str> = table.lines().skip(4).collect();
        assert_eq!(
            below,
            [
                format!(
                    "caused: messages held (cannot_type/scanner_geometry): {}",
                    cause.reason_words().unwrap()
                ),
                format!(
                    "plain: messages held (not_taken): {}",
                    WakeHold::NotTaken.words().unwrap()
                ),
            ]
        );
    }

    /// Scenario: a status row built from a live snapshot carrying a seeded
    /// `last_user_prompt` must never leak that prompt text into either the
    /// human table or the JSON document — the pure-function core of
    /// `daemon/status/004`.
    #[test]
    fn format_human_and_json_never_include_prompt_text() {
        let mut snap = snapshot(SessionStatus::Working);
        snap.last_user_prompt = Some("SENTINEL-PROMPT-TEXT".to_string());
        snap.first_prompts = vec!["SENTINEL-PROMPT-TEXT".to_string()];
        let agents = build_status_agents(vec![record("agent-1", "leak", Some(snap))]);

        let table = format_human(&agents);
        assert!(!table.contains("SENTINEL-PROMPT-TEXT"));

        let json = serde_json::to_string(&StatusDocument::new(agents)).unwrap();
        assert!(!json.contains("SENTINEL-PROMPT-TEXT"));
    }

    /// Scenario: a status row built from a live snapshot whose `active_tool`
    /// carries a `detail` must publish the tool's NAME and drop the detail —
    /// in the human table (which always did) and in the JSON document (which
    /// serialized `ActiveTool` whole until issue #455). The pure-function core
    /// of `daemon/status/004`'s `--json` half.
    #[test]
    fn active_tool_publishes_the_name_and_never_the_detail() {
        let mut snap = snapshot(SessionStatus::Working);
        snap.active_tool = Some(ActiveTool {
            name: "Read".to_string(),
            detail: Some("SENTINEL-TOOL-DETAIL".to_string()),
        });
        let agents = build_status_agents(vec![record("agent-1", "tool-pane", Some(snap))]);

        let table = format_human(&agents);
        assert!(
            table.contains("Read"),
            "table must name the tool: {table:?}"
        );
        assert!(!table.contains("SENTINEL-TOOL-DETAIL"));

        let json = serde_json::to_string(&StatusDocument::new(agents)).unwrap();
        assert!(
            !json.contains("SENTINEL-TOOL-DETAIL"),
            "json leaked: {json}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let tool = &parsed["agents"][0]["active_tool"];
        assert_eq!(tool["name"], "Read");
        assert!(
            tool.get("detail").is_none(),
            "`active_tool.detail` must be gone from the document, not merely \
             empty; got {tool:?}"
        );
    }

    /// The public `status` string for every [`SessionStatus`] variant.
    ///
    /// Issue #456: `StatusAgent::status` serializes state.rs's `SessionStatus`
    /// directly, so a variant rename or a serde attribute there changes the
    /// `--json` document with nothing in this module touched. The match has no
    /// wildcard arm on purpose — adding a variant stops this module compiling
    /// until someone writes the string that variant will publish (and decides
    /// whether it owes a [`SCHEMA_VERSION`] bump), then adds it to
    /// [`ALL_STATUSES`].
    fn published_status(status: &SessionStatus) -> &'static str {
        match status {
            SessionStatus::Thinking => "Thinking",
            SessionStatus::Working => "Working",
            SessionStatus::Compacting => "Compacting",
            SessionStatus::WaitingForInput => "WaitingForInput",
            SessionStatus::Idle => "Idle",
            SessionStatus::Error => "Error",
            // Issue #714. No `SCHEMA_VERSION` bump, deliberately: the value is
            // additive, and a consumer of this document already has to tolerate
            // a status string it does not know (`"Unknown"` below is exactly
            // that case re-emitted), so no existing reader's contract moves.
            SessionStatus::Blocked => "Blocked",
            // Issue #1757, additive like `Blocked` — no `SCHEMA_VERSION` bump.
            // Distinct from Needs input's `WaitingForInput`.
            SessionStatus::Waiting => "Waiting",
            // Deserialize-side catch-all for a status string a newer daemon
            // sends that this build does not know. The CLI still re-emits it,
            // so it is part of what a script can read.
            SessionStatus::Unknown => "Unknown",
        }
    }

    const ALL_STATUSES: [SessionStatus; 9] = [
        SessionStatus::Thinking,
        SessionStatus::Working,
        SessionStatus::Compacting,
        SessionStatus::WaitingForInput,
        SessionStatus::Idle,
        SessionStatus::Error,
        SessionStatus::Blocked,
        SessionStatus::Waiting,
        SessionStatus::Unknown,
    ];

    /// Scenario: for every `SessionStatus` variant, build a fully populated
    /// status row plus a row with no optional fields, serialize the whole
    /// `--json` document, and compare it to a literal. A renamed field, a
    /// changed status string, a dropped `skip_serializing_if`, or a reshaped
    /// `active_tool` fails here (issue #456).
    #[test]
    fn json_document_pins_field_names_and_every_status_string() {
        for status in ALL_STATUSES {
            let expected_status = published_status(&status);
            let mut snap = snapshot(status.clone());
            snap.active_tool = Some(ActiveTool {
                name: "Bash".to_string(),
                detail: Some("cargo test".to_string()),
            });
            let mut populated = record("agent-1", "pane-1", Some(snap));
            populated.display_name = Some("api".to_string());
            populated.tab_membership = Some(TabMembership::Mode {
                name: "review".to_string(),
            });
            let mut bare = record("agent-2", "unused", None);
            bare.pane_id_env = None;
            bare.cwd = None;

            let document = StatusDocument::new(build_status_agents(vec![populated, bare]));
            let json = serde_json::to_value(&document).unwrap();
            assert_eq!(
                json,
                serde_json::json!({
                    "schema_version": 2,
                    "agents": [
                        {
                            "agent_id": "agent-1",
                            "pane_id": "pane-1",
                            "label": "api",
                            "cwd": "/tmp/x",
                            "role": "mode:review",
                            "status": expected_status,
                            "active_tool": { "name": "Bash" },
                        },
                        { "agent_id": "agent-2" },
                    ],
                }),
                "the public `daemon status --json` shape moved for {status:?}; if that is \
                 deliberate, bump SCHEMA_VERSION for a removal or meaning change and \
                 update this literal"
            );
        }
    }

    /// Scenario: Build `daemon status` rows for an agent whose card is Waiting, then print the table and the `--json` document. Both name the status `Waiting`, a value distinct from Needs input's `WaitingForInput`, and the document keeps schema version 2 because the value is additive.
    #[spec("status/waiting/005")]
    #[test]
    fn status_waiting_005_daemon_status_publishes_waiting() {
        // Issue #1757: read through the wire name so this module compiles
        // before the variant exists; `Unknown` until then.
        let waiting: SessionStatus = serde_json::from_value(serde_json::json!("Waiting")).unwrap();
        assert_ne!(
            waiting,
            SessionStatus::Unknown,
            "issue #1757: SessionStatus::Waiting does not exist yet"
        );
        let agents =
            build_status_agents(vec![record("agent-1", "pane-1", Some(snapshot(waiting)))]);
        let table = format_human(&agents);
        assert!(
            table.lines().nth(1).unwrap().split('\t').nth(3) == Some("Waiting"),
            "STATUS column: {table:?}"
        );
        let json = serde_json::to_value(StatusDocument::new(agents)).unwrap();
        assert_eq!(json["agents"][0]["status"], "Waiting");
        assert_ne!(json["agents"][0]["status"], "WaitingForInput");
        assert_eq!(json["schema_version"], 2);
    }

    #[test]
    fn json_document_carries_schema_version_and_pane_id() {
        let agents = build_status_agents(vec![record("agent-1", "json-pane", None)]);
        let json = serde_json::to_string(&StatusDocument::new(agents)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        // Version 2 (issue #455): `active_tool.detail` was removed from the
        // document, and `SCHEMA_VERSION`'s contract is to announce exactly
        // that.
        assert_eq!(parsed["schema_version"], 2);
        assert!(json.contains("json-pane"));
    }

    /// PRD #1666 S3: INBOX shows queued and fetched counts, a dash when both
    /// are zero or the daemon reported no inbox, and `stalled` after them
    /// when the wake stalled (issue #2389); WAKE a dash for no inbox.
    #[test]
    fn inbox_and_wake_cells() {
        use crate::inbox_hub::{InboxSummary, WakePath};
        let summary = |queued, fetched, wake| InboxSummary {
            queued,
            fetched,
            claimed: 0,
            undeliverable: 3,
            last_acked_at: None,
            wake,
            component: None,
            wake_stalled: false,
            wake_hold: None,
            hold_detail: None,
            notices: Default::default(),
        };
        assert_eq!(inbox_cell(Some(&summary(2, 1, WakePath::Native))), "2q 1f");
        assert_eq!(inbox_cell(Some(&summary(0, 2, WakePath::Native))), "0q 2f");
        assert_eq!(inbox_cell(Some(&summary(0, 0, WakePath::Native))), "-");
        assert_eq!(inbox_cell(None), "-");
        // Issue #2389: a stalled wake is named beside the counts.
        let stalled = InboxSummary {
            wake_stalled: true,
            ..summary(1, 0, WakePath::Doorbell)
        };
        assert_eq!(inbox_cell(Some(&stalled)), "1q 0f stalled");
        let table = format_human(&build_status_agents(vec![record("1", "p", None)]));
        let row: Vec<&str> = table.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!((row[5], row[6]), ("-", "-"));
    }

    /// Issue #3029: an agent a restore started that waits for the person's
    /// answer gets a line under the table and a field in the JSON; the others
    /// get neither.
    #[test]
    fn an_agent_waiting_for_an_answer_is_named() {
        let mut agents =
            build_status_agents(vec![record("7", "asks", None), record("8", "works", None)]);
        let list = serde_json::from_value(serde_json::json!({
            "items": [{"id": "w-jzlx6igm-99e7656d490675ee", "kind": "agent", "last_entry": {"kind": "attempt_ended", "ts_ms": 1}, "agents": [{
                "attempt": "r/1", "restore": {"kind": "resume"},
                "waiting": {"attempt": "r/1", "agent_id": "7", "pane_id": "asks"}
            }]}]
        }))
        .unwrap();
        mark_waiting(&mut agents, &list);
        let table = format_human(&agents);
        assert!(
            table.ends_with(&format!(
                "asks: {}\n",
                crate::interrupted_work::AGENT_WAITING
            )),
            "{table}"
        );
        assert!(!table.contains("works: "), "{table}");
        let json = serde_json::to_value(StatusDocument::new(agents)).unwrap();
        assert_eq!(json["agents"][0]["restore_waiting"], true, "{json}");
        assert!(json["agents"][1].get("restore_waiting").is_none(), "{json}");
    }
}
