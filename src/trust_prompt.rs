//! PRD #1885: the TUI's trust prompt, `Review project commands`.
//!
//! Before the TUI opens an orchestration from a project's `.dot-agent-deck.toml`
//! — from the New Agent form (`Ctrl+n`) or when it restores a saved session — it
//! asks the attached daemon whether that orchestration's commands and prompts
//! are approved as they now read ([`crate::pane::PaneController::project_trust_state`]).
//! An approved, unchanged orchestration opens with no prompt. Otherwise this
//! prompt shows the project, the orchestration and every role's name, command,
//! description and prompt text, marking a role whose text changed since the
//! approval. A changed orchestration opens on what changed
//! ([`crate::trust_diff`], issue #2936), and `f` switches to the full text and
//! back. `a` approves exactly the text shown (its digest goes back to the
//! daemon, which refuses if the file changed meanwhile) and then opens it, and
//! `Esc` opens and stores nothing.
//!
//! This module holds what is independent of `ui.rs`'s state: the decision
//! ([`decide`]), the words, and the widget ([`render`], with
//! [`render_to_buffer`] as the L1 test entry point). Every piece of config text
//! is drawn through [`escape_control_and_bidi`], so a control character or a
//! bidi override in it is shown, never obeyed.

use std::path::Path;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::daemon_client::{GatedQuery, without_refusal_labels};
use crate::project_config::OrchestrationConfig;
use crate::project_trust::{ApprovedRole, ProjectTrustView, RoleChange, TrustCheck};
use crate::trust_diff::{DiffRow, Part, ReviewChange, RowKind, shown_name};
use crate::untrusted_text::escape_control_and_bidi;

/// The prompt's title.
pub const TITLE: &str = "Review project commands";

/// What the prompt says of an orchestration nothing was ever approved for.
pub const NOT_APPROVED_BEFORE: &str = "not approved before";

/// What it says of one whose approved text changed.
pub const CHANGED_SINCE_APPROVAL: &str = "changed since you approved it";

/// The state of a text whose approval expired
/// ([`crate::project_trust::TrustVerdict::Expired`], issue #3058).
pub const APPROVAL_EXPIRED: &str = "approval expired: no running team used it for 7 days";

/// Issue #2936: the label of the one-line summary of what changed
/// ([`ReviewChange::summary`]). The desktop app shows the same words, as it
/// does the four labels after it (`desktop/src/lib/projectTrust.ts`).
pub const CHANGES_LABEL: &str = "Changes";

/// The label of a role the approval had that is gone.
pub const REMOVED_SINCE_APPROVAL: &str = "Removed since you approved it";

/// The label of the fields of a changed role that did not change.
pub const UNCHANGED_LABEL: &str = "unchanged";

/// The label of the roles that did not change.
pub const UNCHANGED_ROLES_LABEL: &str = "Unchanged roles";

/// The label of the roles' old and new order.
pub const ORDER_LABEL: &str = "Order of the roles";

/// Issue #2936: what a review of changed text shows. A review with nothing to
/// compare with always shows the full text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shown {
    /// What changed, with everything else named and left out.
    #[default]
    Changes,
    /// Every role's full text, as it is approved.
    FullText,
}

impl Shown {
    pub fn toggled(self) -> Self {
        match self {
            Shown::Changes => Shown::FullText,
            Shown::FullText => Shown::Changes,
        }
    }

    /// The key that shows the other, and what it shows, as the footer has it.
    pub fn toggle_label(self) -> &'static str {
        match self {
            Shown::Changes => "f full text",
            Shown::FullText => "f changes only",
        }
    }
}

/// The label of a role's `start` flag. The prompt shows the flag on every role
/// in both clients (`desktop/src/lib/projectTrust.ts` carries the same words),
/// so moving the orchestration's start role, or nothing but a flag, is visible.
pub const START_LABEL: &str = "start";

/// The value shown for `start = true`: the orchestration starts with this role.
pub const START_TRUE: &str = "true — the orchestration starts with this role";

/// The value shown for `start = false`.
pub const START_FALSE: &str = "false";

/// The label of a role's `clear` flag.
pub const CLEAR_LABEL: &str = "clear";

/// The value shown for `clear = true`: the role's agent is restarted before
/// each task it is given.
pub const CLEAR_TRUE: &str = "true — restarted before each task";

/// The value shown for `clear = false`: the role's agent keeps running between
/// tasks.
pub const CLEAR_FALSE: &str = "false — keeps running between tasks";

/// The status line when the daemon approved the orchestration but the TUI's
/// own read of the config no longer matches what was approved: the file moved
/// again while it was being opened, so nothing was started.
pub const CHANGED_WHILE_OPENING: &str = "Orchestration not started: its config changed while it \
     was being opened. Choose it again to review the new text.";

/// Prefixed to the refusal when the daemon is too old to answer trust
/// requests: the TUI checked the approval store itself, and does not prompt.
pub const OLDER_DAEMON_NOTE: &str =
    "The deck daemon is older than this TUI and cannot show the review prompt.";

/// Issue #2330: the sentence a review opened by the deck's own request starts
/// with. The desktop app shows the same words (`desktop/src/lib/projectTrust.ts`).
pub const REQUEST_INTRO: &str = "The deck refused to start this orchestration because it is \
     not approved as its config now reads. Approve it to let the same attempt start when it is \
     retried.";

/// Issue #2330: the label of what asked for the approval.
pub const ASKED_BY_LABEL: &str = "Asked by";

/// Issue #2330: how long a review the deck opened on its own ignores keys and
/// clicks after it appears, so typing or a double click already under way
/// cannot answer it. The star reminder's guard (`STAR_KEYS_ARM_MS` in
/// `desktop/src/lib/starPrompt.ts`).
pub const REQUEST_KEYS_ARM: std::time::Duration = std::time::Duration::from_millis(400);

/// The longest silence between two arrivals of one key that still reads as the
/// key being held. A terminal sends a held key's repeats as ordinary presses
/// and no release, and the first repeat comes after the keyboard's own delay,
/// commonly 500 to 660 ms, which outlasts [`REQUEST_KEYS_ARM`]. A keyboard set
/// to a delay this long or longer is not recognised as holding the key.
pub const HELD_KEY_GAP: std::time::Duration = std::time::Duration::from_millis(1000);

/// Issue #2511: the footer badge saying how many requests wait while a dialog
/// holds their review back, the desktop app's marker's words
/// (`approvalsWaitingLabel` in `desktop/src/lib/projectTrust.ts`).
pub fn approvals_waiting_label(count: usize) -> String {
    if count == 1 {
        "1 approval waiting".to_string()
    } else {
        format!("{count} approvals waiting")
    }
}

/// Issue #2330: the status line after denying a request.
pub fn request_denied_message(orchestration: &str) -> String {
    escape_control_and_bidi(&format!(
        "Declined orchestration '{orchestration}'. The deck will not ask about this text again \
         until it restarts."
    ))
}

/// Issue #2330: the status line when a request's review closes because it was
/// answered in another client, approved elsewhere, or its text changed.
pub fn request_answered_elsewhere_message(orchestration: &str) -> String {
    escape_control_and_bidi(&format!(
        "The approval request for orchestration '{orchestration}' was answered elsewhere."
    ))
}

/// What approving does: open the chosen orchestration, or restore a saved one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAction {
    /// From the New Agent form.
    Start,
    /// From session restore.
    Restore,
    /// Issue #2330: from the deck's own request, after it refused to start
    /// the orchestration. Approving records the approval and starts nothing;
    /// `Esc` declines it.
    Request,
}

/// The cancel key and what it does, as the footer shows it. A click on it
/// cancels, as `Esc` does.
pub const CANCEL_LABEL: &str = "Esc cancel";

/// Issue #2330: the cancel key of a request's review, which declines it.
pub const DENY_LABEL: &str = "Esc deny";

/// What separates the footer's items.
const FOOTER_SEPARATOR: &str = " · ";

impl PromptAction {
    /// The approve key and what it does, as the footer shows it.
    pub fn approve_label(self) -> &'static str {
        match self {
            PromptAction::Start => "a approve and start",
            PromptAction::Restore => "a approve and restore",
            PromptAction::Request => "a approve",
        }
    }

    /// The cancel key and what it does, as the footer shows it.
    pub fn cancel_label(self) -> &'static str {
        match self {
            PromptAction::Start | PromptAction::Restore => CANCEL_LABEL,
            PromptAction::Request => DENY_LABEL,
        }
    }

    /// The footer: `a approve and start · Esc cancel · ↑↓ scroll`, with
    /// `toggle` ([`Shown::toggle_label`]) before the last when there is one.
    pub fn footer(self, toggle: Option<&str>) -> String {
        let mut items = vec![self.approve_label(), self.cancel_label()];
        items.extend(toggle);
        items.push("↑↓ scroll");
        items.join(FOOTER_SEPARATOR)
    }
}

/// What to do with an orchestration the user chose (or a session saved).
#[derive(Debug, Clone, PartialEq)]
pub enum Gate {
    /// Open it: the daemon says it is approved, and this is exactly the
    /// approved text.
    Open(OrchestrationConfig),
    /// Ask first: the daemon's view of it, never approved or changed.
    Prompt(ProjectTrustView),
    /// Open nothing, and say why.
    Refuse(String),
}

/// Whether `orchestration`'s resolved roles are exactly the text `view`
/// describes — the text the daemon approved or would approve.
pub fn roles_match(orchestration: &OrchestrationConfig, view: &ProjectTrustView) -> bool {
    orchestration.roles.len() == view.roles.len()
        && orchestration
            .roles
            .iter()
            .zip(&view.roles)
            .all(|(role, shown)| ApprovedRole::from_config(role) == shown.text)
}

/// Decide what opening `chosen` (from the config in `dir`) does, from the
/// daemon's `answer` to the trust-state request.
///
/// - An approved view whose text is `chosen`'s opens `chosen`. One whose text
///   differs from `chosen` — the TUI read the file before it last changed —
///   opens what `reread` reads now when that is the approved text, and
///   otherwise nothing.
/// - A view that is not approved prompts.
/// - A daemon that does not serve trust requests is older than this TUI and
///   gates nothing itself, so the TUI checks the approval store directly with
///   `local` (read-only: it never writes an approval) and opens `chosen` only
///   when it is approved; otherwise it refuses with the text that names the
///   approving command. It never prompts then, because it cannot approve
///   through such a daemon.
/// - A request that failed opens nothing.
pub fn decide(
    answer: Result<GatedQuery<ProjectTrustView>, String>,
    chosen: &OrchestrationConfig,
    reread: impl FnOnce() -> Option<OrchestrationConfig>,
    local: impl FnOnce() -> TrustCheck,
) -> Gate {
    match answer {
        Ok(GatedQuery::Answered(view)) if view.state == "approved" => {
            if roles_match(chosen, &view) {
                return Gate::Open(chosen.clone());
            }
            match reread() {
                Some(fresh) if fresh.name == chosen.name && roles_match(&fresh, &view) => {
                    Gate::Open(fresh)
                }
                _ => Gate::Refuse(CHANGED_WHILE_OPENING.to_string()),
            }
        }
        Ok(GatedQuery::Answered(view)) => Gate::Prompt(view),
        Ok(GatedQuery::Unsupported) => {
            let check = local();
            match check.refusal() {
                None => Gate::Open(chosen.clone()),
                Some(refusal) => {
                    Gate::Refuse(format!("{OLDER_DAEMON_NOTE} Not started: {refusal}"))
                }
            }
        }
        Err(e) => Gate::Refuse(escape_control_and_bidi(&format!(
            "Orchestration not started: its approval could not be checked ({}).",
            without_refusal_labels(&e)
        ))),
    }
}

/// [`decide`], with the TUI's own read-only check of the approval store for an
/// older daemon.
pub fn decide_for_dir(
    answer: Result<GatedQuery<ProjectTrustView>, String>,
    dir: &Path,
    chosen: &OrchestrationConfig,
    reread: impl FnOnce() -> Option<OrchestrationConfig>,
) -> Gate {
    decide(answer, chosen, reread, || {
        crate::project_trust::check_blocking(
            &crate::project_trust::TrustStore::default_location(),
            dir,
            chosen,
        )
    })
}

/// What re-sending a running orchestration's instructions to its start role
/// (the remit re-arm after a compaction or a `/clear`) may publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rearm {
    /// The text being recomposed is the approved text.
    Publish,
    /// The text the tab holds is not the approved text, but the config as it
    /// now reads is, with the same roles in the same order: re-arm from that.
    PublishApproved(OrchestrationConfig),
    /// Publish nothing, and say why.
    Refuse(String),
}

/// The lead of every re-arm refusal.
fn rearm_lead(name: &str) -> String {
    format!("Orchestration '{name}': its instructions were not sent to its coordinator again")
}

/// A re-arm refusal, escaped for display like [`crate::project_trust::refusal_text`]:
/// it names the config's orchestration and path and can quote the daemon's
/// error, so a control or bidi character in any of them is shown, never
/// obeyed.
fn refuse_rearm(message: String) -> Rearm {
    Rearm::Refuse(escape_control_and_bidi(&message))
}

/// Decide what a remit re-arm of `current` — the orchestration text a running
/// tab holds, which a warm reattach read from the config without asking — may
/// publish, from the daemon's `answer` to the trust-state request for it.
///
/// A re-arm is an unattended path: it never prompts. It publishes `current`
/// only when the daemon says the config is approved and its text is
/// `current`'s; when the config as `reread` reads it now is the approved text
/// with the same roles, it publishes that instead. With an older daemon it
/// checks `current` itself against the approval store with `local`. Anything
/// else refuses with the command that approves it.
pub fn decide_rearm(
    answer: Result<GatedQuery<ProjectTrustView>, String>,
    current: &OrchestrationConfig,
    reread: impl FnOnce() -> Option<OrchestrationConfig>,
    local: impl FnOnce() -> TrustCheck,
) -> Rearm {
    decide_rearm_for(answer, current, reread, local, cfg!(windows))
}

/// [`decide_rearm`] with the host as a parameter.
fn decide_rearm_for(
    answer: Result<GatedQuery<ProjectTrustView>, String>,
    current: &OrchestrationConfig,
    reread: impl FnOnce() -> Option<OrchestrationConfig>,
    local: impl FnOnce() -> TrustCheck,
    windows_host: bool,
) -> Rearm {
    let lead = rearm_lead(&current.name);
    match answer {
        Ok(GatedQuery::Answered(view)) if view.state == "approved" => {
            if roles_match(current, &view) {
                return Rearm::Publish;
            }
            match reread() {
                Some(fresh) if fresh.name == current.name && roles_match(&fresh, &view) => {
                    let same_roles = fresh.roles.len() == current.roles.len()
                        && fresh
                            .roles
                            .iter()
                            .zip(&current.roles)
                            .all(|(a, b)| a.name == b.name && a.start == b.start);
                    if same_roles {
                        Rearm::PublishApproved(fresh)
                    } else {
                        refuse_rearm(format!(
                            "{lead}: its roles changed since it was opened. Open it again to \
                             use the new roles."
                        ))
                    }
                }
                _ => refuse_rearm(format!(
                    "{lead}: its config changed while it was being checked."
                )),
            }
        }
        Ok(GatedQuery::Answered(view)) => {
            let state = if view.state == "changed" {
                CHANGED_SINCE_APPROVAL
            } else if view.expired {
                "was approved, but that approval expired"
            } else {
                "was never approved"
            };
            refuse_rearm(format!(
                "{lead}, because its config {state}. {}",
                view.how_to_approve_a_running(&current.name, windows_host)
            ))
        }
        Ok(GatedQuery::Unsupported) => match local().rearm_refusal(&current.name, windows_host) {
            None => Rearm::Publish,
            Some(refusal) => refuse_rearm(format!("{lead}. {OLDER_DAEMON_NOTE} {refusal}")),
        },
        Err(e) => refuse_rearm(format!(
            "{lead}: its approval could not be checked ({}).",
            without_refusal_labels(&e)
        )),
    }
}

/// [`decide_rearm`], with the TUI's own read-only check of `current` against
/// the approval store for an older daemon.
pub fn decide_rearm_for_dir(
    answer: Result<GatedQuery<ProjectTrustView>, String>,
    dir: &Path,
    current: &OrchestrationConfig,
    reread: impl FnOnce() -> Option<OrchestrationConfig>,
) -> Rearm {
    decide_rearm(answer, current, reread, || {
        crate::project_trust::check_blocking(
            &crate::project_trust::TrustStore::default_location(),
            dir,
            current,
        )
    })
}

/// Whether an approval request failed because the config changed after the
/// prompt showed it ([`crate::daemon_protocol::PROJECT_ERR_TRUST_TEXT_CHANGED`]):
/// the prompt then shows the new text and asks again.
pub fn is_text_changed(error: &str) -> bool {
    error.contains(crate::daemon_protocol::PROJECT_ERR_TRUST_TEXT_CHANGED)
}

/// A field's label (`Command: `, `State: `), and the scroll hint.
///
/// The terminal's own foreground, faded with `Modifier::DIM`, so it sits
/// behind the value on light and dark themes alike (issue #2518). Faded
/// halfway toward the background, as xterm draws faint text, black on white
/// measures about 3.95:1; `theme/contrast/003` holds a dimmed label to 3:1 and
/// the value beside it to 4.5:1. It was `Color::Gray`, ANSI 7, which a light
/// theme that keeps the slot light shows at about 1.3:1 to 2.5:1 on its
/// background. A terminal that ignores `DIM` draws the label at full contrast,
/// which is still legible, with the `: ` after it separating it from the value.
fn label_style() -> Style {
    Style::default()
        .fg(Color::Reset)
        .add_modifier(Modifier::DIM)
}

/// A value the user is asked to approve: a role's command, its prompt, its
/// flags.
///
/// `Color::Reset`, the terminal's own foreground, which contrasts with the
/// terminal's own background whatever the theme (`src/palette.rs`'s module
/// docs). It was `Color::White`, ANSI 15, which a light theme shows at about
/// 1:1 on its background (issue #2518).
fn value_style() -> Style {
    Style::default().fg(Color::Reset)
}

fn mark_style() -> Style {
    Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD)
}

/// `label` then `value` on rows of `width` columns, continuation rows indented
/// under the value.
fn push_field(out: &mut Vec<Line<'static>>, indent: usize, label: &str, value: &str, width: usize) {
    let lead = format!("{}{label}: ", " ".repeat(indent));
    let room = width.saturating_sub(lead.chars().count()).max(8);
    let rows = crate::upgrade_dialog::wrap(&escape_control_and_bidi(value), room);
    for (n, row) in rows.into_iter().enumerate() {
        if n == 0 {
            out.push(Line::from(vec![
                Span::styled(lead.clone(), label_style()),
                Span::styled(row, value_style()),
            ]));
        } else {
            out.push(Line::styled(
                format!("{}{row}", " ".repeat(lead.chars().count())),
                value_style(),
            ));
        }
    }
}

/// A possibly multi-line text field: on one row after its label when it is
/// one line, otherwise under it, every line escaped and wrapped.
fn push_text(
    out: &mut Vec<Line<'static>>,
    indent: usize,
    label: &str,
    text: Option<&str>,
    width: usize,
) {
    match text {
        None => push_field(out, indent, label, "(none)", width),
        Some(text) if !text.contains('\n') => push_field(out, indent, label, text, width),
        Some(text) => {
            out.push(Line::styled(
                format!("{}{label}:", " ".repeat(indent)),
                label_style(),
            ));
            let pad = " ".repeat(indent + 2);
            let room = width.saturating_sub(indent + 2).max(8);
            for line in text.lines() {
                for row in crate::upgrade_dialog::wrap(&escape_control_and_bidi(line), room) {
                    out.push(Line::styled(format!("{pad}{row}"), value_style()));
                }
            }
        }
    }
}

/// The prompt's body for `view`, wrapped to `width` columns: the project, the
/// orchestration and its state, then every role's name (marked `changed` or
/// `new`), command, agent, `start` and `clear` flags, description and prompt
/// text, then any role the approval had that the orchestration no longer has.
///
/// With `change` — what changed since the approval (issue #2936) — it says so
/// in one line under the state and, for [`Shown::Changes`], shows that instead
/// of every role's text. A review the deck asked for (issue #2330) is led by
/// [`REQUEST_INTRO`] and what asked (`asked_by`).
pub fn body_lines(
    view: &ProjectTrustView,
    change: Option<&ReviewChange>,
    shown: Shown,
    asked_by: Option<&str>,
    width: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if let Some(asked_by) = asked_by {
        for row in crate::upgrade_dialog::wrap(REQUEST_INTRO, width.max(8)) {
            out.push(Line::styled(row, mark_style()));
        }
        push_field(&mut out, 0, ASKED_BY_LABEL, asked_by, width);
        out.push(Line::from(""));
    }
    push_field(&mut out, 0, "Project", &view.project, width);
    if view.config_dir != view.project {
        push_field(&mut out, 0, "Config in", &view.config_dir, width);
    }
    push_field(&mut out, 0, "Orchestration", &view.orchestration, width);
    let state = match view.state.as_str() {
        "never_approved" if view.expired => APPROVAL_EXPIRED,
        "never_approved" => NOT_APPROVED_BEFORE,
        "changed" => CHANGED_SINCE_APPROVAL,
        _ => "approved",
    };
    out.push(Line::from(vec![
        Span::styled("State: ", label_style()),
        Span::styled(state.to_string(), mark_style()),
    ]));
    if let Some(change) = change {
        let style = if change.runs {
            mark_style()
        } else {
            value_style().add_modifier(Modifier::BOLD)
        };
        let lead = format!("{CHANGES_LABEL}: ");
        let room = width.saturating_sub(lead.len()).max(8);
        let rows = crate::upgrade_dialog::wrap(&change.summary, room);
        for (n, row) in rows.into_iter().enumerate() {
            let lead = if n == 0 {
                lead.clone()
            } else {
                " ".repeat(lead.len())
            };
            out.push(Line::from(vec![
                Span::styled(lead, label_style()),
                Span::styled(row, style),
            ]));
        }
    }
    out.push(Line::from(""));
    for row in crate::upgrade_dialog::wrap(
        "Starting it runs these commands and gives these prompts to its agents. Approve only \
         what you trust.",
        width.max(8),
    ) {
        out.push(Line::styled(row, value_style()));
    }
    if let (Some(change), Shown::Changes) = (change, shown) {
        push_changes(&mut out, view, change, width);
        return out;
    }
    for role in &view.roles {
        out.push(Line::from(""));
        push_role_head(&mut out, &role.text.name, role.change);
        push_role_text(&mut out, &role.text, width);
    }
    match change {
        Some(change) => push_removed(&mut out, &change.removed, width),
        // Only the names: the daemon did not send what they ran.
        None if !view.removed_roles.is_empty() => {
            out.push(Line::from(""));
            // `push_field` escapes the joined names.
            push_field(
                &mut out,
                0,
                REMOVED_SINCE_APPROVAL,
                &view
                    .removed_roles
                    .iter()
                    .map(|name| shown_name(name))
                    .collect::<Vec<_>>()
                    .join(", "),
                width,
            );
        }
        None => {}
    }
    out
}

/// `Role: coder  changed`.
fn push_role_head(out: &mut Vec<Line<'static>>, name: &str, change: Option<RoleChange>) {
    let mut head = vec![
        Span::styled("Role: ", label_style()),
        Span::styled(shown_name(name), value_style().add_modifier(Modifier::BOLD)),
    ];
    if let Some(change) = change {
        head.push(Span::styled(format!("  {}", change.word()), mark_style()));
    }
    out.push(Line::from(head));
}

/// Every recorded field of a role, in full, under its head.
fn push_role_text(out: &mut Vec<Line<'static>>, role: &ApprovedRole, width: usize) {
    push_field(out, 2, "command", &role.command, width);
    if let Some(agent) = &role.agent {
        push_field(out, 2, "agent", agent, width);
    }
    // Both flags on every role, so moving the start role or changing
    // nothing but a flag is visible in what is approved.
    let start = if role.start { START_TRUE } else { START_FALSE };
    push_field(out, 2, START_LABEL, start, width);
    let clear = if role.clear { CLEAR_TRUE } else { CLEAR_FALSE };
    push_field(out, 2, CLEAR_LABEL, clear, width);
    push_text(out, 2, "description", role.description.as_deref(), width);
    push_text(out, 2, "prompt", role.prompt_template.as_deref(), width);
}

/// Each role the approval had that is gone, with what it ran.
fn push_removed(out: &mut Vec<Line<'static>>, removed: &[ApprovedRole], width: usize) {
    for role in removed {
        out.push(Line::from(""));
        push_field(
            out,
            0,
            REMOVED_SINCE_APPROVAL,
            &shown_name(&role.name),
            width,
        );
        push_role_text(out, role, width);
    }
}

/// Issue #2936: only what changed. A changed role shows the fields that
/// differ, a new or removed one its full text, and everything left out is
/// named, with the key that shows it.
fn push_changes(
    out: &mut Vec<Line<'static>>,
    view: &ProjectTrustView,
    change: &ReviewChange,
    width: usize,
) {
    for role in &change.roles {
        let Some(current) = view.roles.get(role.index) else {
            continue;
        };
        out.push(Line::from(""));
        push_role_head(out, &current.text.name, Some(role.change));
        if role.change == RoleChange::New {
            push_role_text(out, &current.text, width);
            continue;
        }
        for field in &role.fields {
            let style = if field.runs {
                mark_style()
            } else {
                label_style()
            };
            for row in crate::upgrade_dialog::wrap(
                &format!("{}:", field.heading()),
                width.saturating_sub(2).max(8),
            ) {
                out.push(Line::styled(format!("  {row}"), style));
            }
            for row in &field.rows {
                push_diff_row(out, row, width);
            }
        }
        if !role.same.is_empty() {
            push_field(out, 2, UNCHANGED_LABEL, &role.same.join(", "), width);
        }
    }
    push_removed(out, &change.removed, width);
    if let Some(order) = &change.order {
        out.push(Line::from(""));
        out.push(Line::styled(format!("{ORDER_LABEL}:"), label_style()));
        for (kind, names) in [
            (RowKind::Removed, &order.before),
            (RowKind::Added, &order.after),
        ] {
            let parts = vec![Part {
                text: names.clone(),
                changed: false,
            }];
            push_diff_row(out, &DiffRow { kind, parts }, width);
        }
    }
    if !change.unchanged.is_empty() {
        out.push(Line::from(""));
        push_field(
            out,
            0,
            UNCHANGED_ROLES_LABEL,
            &change.unchanged.join(", "),
            width,
        );
    }
}

/// One row of a comparison: its marker, on every screen row it wraps to, then
/// its text with the words that changed in bold and underlined. The text keeps
/// the terminal's own foreground, like every value the user approves, and
/// wraps after a space without dropping it, since spacing can be the change.
fn push_diff_row(out: &mut Vec<Line<'static>>, row: &DiffRow, width: usize) {
    const LEAD: usize = 4;
    let marker = Span::styled(
        format!("{:>LEAD$} ", row.kind.marker()),
        match row.kind {
            RowKind::Removed => value_style().fg(Color::Red).add_modifier(Modifier::BOLD),
            RowKind::Added => value_style().fg(Color::Green).add_modifier(Modifier::BOLD),
            RowKind::Context | RowKind::Skipped => label_style(),
        },
    );
    let plain = match row.kind {
        RowKind::Skipped => label_style(),
        _ => value_style(),
    };
    let room = width.saturating_sub(LEAD + 1).max(8);
    // By the character groups ratatui draws, whose width is not always the sum
    // of their characters': a row measured short would lose its end.
    let parts: Vec<(Span, bool)> = row
        .parts
        .iter()
        .map(|part| (Span::raw(part.text.as_str()), part.changed))
        .collect();
    let cells: Vec<(&str, usize, bool)> = parts
        .iter()
        .flat_map(|(span, changed)| {
            crate::ui::drawn_clusters(span).map(|(group, width)| (group, width, *changed))
        })
        .collect();
    let mut from = 0;
    loop {
        let mut used = 0;
        let mut to = from;
        let mut after_space = None;
        while let Some((group, group_width, _)) = cells.get(to) {
            used += group_width;
            if used > room {
                break;
            }
            to += 1;
            if *group == " " {
                after_space = Some(to);
            }
        }
        if to < cells.len() {
            // At least one group a row, however wide it is.
            to = after_space.unwrap_or(to).max(from + 1);
        }
        let mut spans = vec![marker.clone()];
        for run in cells[from..to].chunk_by(|a, b| a.2 == b.2) {
            let style = if run[0].2 {
                plain.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                plain
            };
            spans.push(Span::styled(
                run.iter().map(|(group, ..)| *group).collect::<String>(),
                style,
            ));
        }
        out.push(Line::from(spans));
        from = to;
        if from >= cells.len() {
            return;
        }
    }
}

/// Where [`render`] put the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptLayout {
    /// The popup inside its border.
    pub inner: Rect,
    /// The footer row's position, `(x, y)`, when the popup has room for it.
    pub footer: Option<(u16, u16)>,
    /// Where the footer's approve label ([`PromptAction::approve_label`]) was
    /// drawn, when the footer row has room for all of it: clicking it approves,
    /// as `a` does.
    pub approve: Option<Rect>,
    /// Where the footer's [`CANCEL_LABEL`] was drawn, when the footer row has
    /// room for all of it: clicking it cancels, as `Esc` does.
    pub cancel: Option<Rect>,
    /// Where the footer's [`Shown::toggle_label`] was drawn, when the review
    /// has something to compare with and the footer row has room for all of
    /// it: clicking it switches, as `f` does.
    pub toggle: Option<Rect>,
    /// The furthest the body can scroll: rows of body below the last row shown
    /// at scroll 0. A `usize`, not ratatui's `u16` scroll offset, so a body
    /// longer than 65,535 rows is reachable to its end.
    pub max_scroll: usize,
}

/// The widest the popup grows.
const MAX_WIDTH: u16 = 120;

/// Draw the prompt for `view` over `area`, its body scrolled down by `scroll`
/// rows (clamped to the body's end), and say where it went. The body scrolls;
/// the footer stays on the popup's last inner row.
///
/// Only the visible window of rows is handed to ratatui, whose own scroll
/// offset is a `u16`: a body of more than 65,535 rows (a long prompt is valid
/// config) must still let the user reach every later role before approving it.
///
/// `change` and `shown` are [`body_lines`]'s: with a `change` the footer also
/// offers the other of the two.
#[allow(clippy::too_many_arguments)]
pub fn render(
    frame: &mut Frame,
    area: Rect,
    view: &ProjectTrustView,
    change: Option<&ReviewChange>,
    shown: Shown,
    asked_by: Option<&str>,
    action: PromptAction,
    scroll: usize,
) -> PromptLayout {
    let popup_width = area.width.saturating_sub(4).clamp(1, MAX_WIDTH);
    let text_width = usize::from(popup_width.saturating_sub(4));
    let lines = body_lines(view, change, shown, asked_by, text_width);
    let toggle_label = change.map(|_| shown.toggle_label());
    // The body, a blank row and the footer, plus the border.
    let wanted = lines.len().saturating_add(2 + 2);
    let popup_height = u16::try_from(wanted)
        .unwrap_or(u16::MAX)
        .min(area.height.saturating_sub(2))
        .max(1);
    let x = area.x + area.width.saturating_sub(popup_width) / 2;
    let y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup = Rect::new(x, y, popup_width, popup_height);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {TITLE} "))
        .title_style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .border_style(Style::default().fg(Color::Yellow));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let footer_rows: u16 = 2;
    let body_rows = inner.height.saturating_sub(footer_rows);
    let max_scroll = lines.len().saturating_sub(usize::from(body_rows));
    let scroll = scroll.min(max_scroll);
    let body_area = Rect::new(
        inner.x.saturating_add(1),
        inner.y,
        inner.width.saturating_sub(2),
        body_rows,
    );
    // `body_lines` wraps to the width already, so one line is one row.
    let window: Vec<Line<'static>> = lines
        .into_iter()
        .skip(scroll)
        .take(usize::from(body_rows))
        .collect();
    frame.render_widget(Paragraph::new(window), body_area);

    // The footer, and with it the approve label, only above a row of the
    // review: a label with none of the text it approves is not drawn, so `a`
    // and a click are refused as for any choice a frame does not show.
    let footer = (body_rows > 0).then(|| {
        let row = inner.y + inner.height - 1;
        let text = action.footer(toggle_label);
        let mut more = match (scroll > 0, scroll < max_scroll) {
            (true, true) => "   (more above and below)",
            (true, false) => "   (more above)",
            (false, true) => "   (more below)",
            (false, false) => "",
        };
        // On a narrow terminal the hint shortens rather than being cut off.
        let room = usize::from(inner.width.saturating_sub(2));
        if !more.is_empty() && text.chars().count() + more.chars().count() > room {
            more = " (more)";
        }
        let mut spans = vec![Span::styled(
            text,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )];
        spans.push(Span::styled(more, label_style()));
        let at = inner.x.saturating_add(1);
        let footer_area = Rect::new(at, row, inner.width.saturating_sub(2), 1);
        frame.render_widget(Paragraph::new(Line::from(spans)), footer_area);
        (footer_area, row)
    });
    // The labels a click answers with, each only where the footer row
    // holds the whole of it.
    let label_rect = |footer_area: Rect, offset: usize, label: &str| {
        let width = u16::try_from(label.chars().count()).ok()?;
        let x = footer_area.x.checked_add(u16::try_from(offset).ok()?)?;
        let rect = Rect::new(x, footer_area.y, width, 1);
        (rect.right() <= footer_area.right()).then_some(rect)
    };
    let approve_label = action.approve_label();
    let approve = footer.and_then(|(area, _)| label_rect(area, 0, approve_label));
    let cancel = footer.and_then(|(area, _)| {
        let offset = approve_label.chars().count() + FOOTER_SEPARATOR.chars().count();
        label_rect(area, offset, action.cancel_label())
    });
    let toggle = footer.zip(toggle_label).and_then(|((area, _), label)| {
        let offset = approve_label.chars().count()
            + action.cancel_label().chars().count()
            + 2 * FOOTER_SEPARATOR.chars().count();
        label_rect(area, offset, label)
    });
    PromptLayout {
        inner,
        footer: footer.map(|(area, row)| (area.x, row)),
        approve,
        cancel,
        toggle,
        max_scroll,
    }
}

/// L1 entry point: the prompt for `view` as it opens, drawn alone on a
/// `width` × `height` terminal, scrolled by `scroll` rows, as the buffer a
/// `TestBackend` holds.
pub fn render_to_buffer(
    view: &ProjectTrustView,
    action: PromptAction,
    scroll: impl Into<usize>,
    width: u16,
    height: u16,
) -> Buffer {
    render_shown_to_buffer(view, Shown::default(), action, scroll, width, height)
}

/// L1 entry point: as [`render_to_buffer`], showing `shown`.
pub fn render_shown_to_buffer(
    view: &ProjectTrustView,
    shown: Shown,
    action: PromptAction,
    scroll: impl Into<usize>,
    width: u16,
    height: u16,
) -> Buffer {
    let change = ReviewChange::of(view);
    let scroll = scroll.into();
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).expect("a test terminal");
    terminal
        .draw(|frame| {
            let area = frame.area();
            render(
                frame,
                area,
                view,
                change.as_ref(),
                shown,
                None,
                action,
                scroll,
            );
        })
        .expect("draw the trust prompt");
    terminal.backend().buffer().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_config::OrchestrationRoleConfig;
    use crate::project_trust::TrustRoleView;

    fn role(name: &str, command: &str) -> OrchestrationRoleConfig {
        OrchestrationRoleConfig {
            agent: None,
            name: name.to_string(),
            command: command.to_string(),
            start: name == "orchestrator",
            description: Some(format!("{name} description")),
            prompt_template: Some(format!("{name} prompt")),
            clear: false,
            size: None,
        }
    }

    fn orchestration(coder_command: &str) -> OrchestrationConfig {
        OrchestrationConfig {
            default: false,
            on_demand: false,
            branches: Default::default(),
            name: "team".to_string(),
            roles: vec![role("orchestrator", "cat"), role("coder", coder_command)],
        }
    }

    fn view_of(orch: &OrchestrationConfig, state: &str) -> ProjectTrustView {
        ProjectTrustView {
            project: "/work/project".to_string(),
            config_dir: "/work/project".to_string(),
            orchestration: orch.name.clone(),
            state: state.to_string(),
            expired: false,
            roles: orch
                .roles
                .iter()
                .map(|r| TrustRoleView {
                    text: ApprovedRole::from_config(r),
                    change: None,
                })
                .collect(),
            removed_roles: Vec::new(),
            approved_roles: None,
            digest: "d".to_string(),
            config_revision: None,
        }
    }

    fn unused_check() -> TrustCheck {
        panic!("the store is read only for a daemon that cannot answer")
    }

    fn grid(buffer: &Buffer) -> String {
        let area = buffer.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_approve_label_is_drawn_only_above_a_row_of_the_review() {
        let chosen = orchestration("cat");
        let view = view_of(&chosen, "never_approved");
        for (height, drawn) in [(6, false), (7, true)] {
            let buffer = render_to_buffer(&view, PromptAction::Start, 0usize, 100, height);
            let screen = grid(&buffer);
            assert_eq!(
                screen.contains(PromptAction::Start.approve_label()),
                drawn,
                "100x{height}:\n{screen}"
            );
            if drawn {
                assert!(
                    screen.contains("Project:"),
                    "100x{height}: a row of the review:\n{screen}"
                );
            }
        }
    }

    #[test]
    fn an_approved_unchanged_orchestration_opens_as_chosen() {
        let chosen = orchestration("cat");
        let gate = decide(
            Ok(GatedQuery::Answered(view_of(&chosen, "approved"))),
            &chosen,
            || panic!("no re-read for a match"),
            unused_check,
        );
        assert_eq!(gate, Gate::Open(chosen));
    }

    #[test]
    fn an_unapproved_or_changed_orchestration_prompts() {
        let chosen = orchestration("cat");
        for state in ["never_approved", "changed"] {
            let view = view_of(&chosen, state);
            let gate = decide(
                Ok(GatedQuery::Answered(view.clone())),
                &chosen,
                || None,
                unused_check,
            );
            assert_eq!(gate, Gate::Prompt(view));
        }
    }

    /// The form read the config before it changed and the new text was then
    /// approved: what opens is the new read, never the stale copy, and nothing
    /// opens when the new read is not the approved text either.
    #[test]
    fn an_approval_of_newer_text_opens_only_the_matching_read() {
        let stale = orchestration("cat");
        let approved = orchestration("cut");
        let view = view_of(&approved, "approved");
        let gate = decide(
            Ok(GatedQuery::Answered(view.clone())),
            &stale,
            || Some(approved.clone()),
            unused_check,
        );
        assert_eq!(gate, Gate::Open(approved));
        let gate = decide(
            Ok(GatedQuery::Answered(view)),
            &stale,
            || Some(orchestration("cot")),
            unused_check,
        );
        assert_eq!(gate, Gate::Refuse(CHANGED_WHILE_OPENING.to_string()));
    }

    /// A remit re-arm publishes the text the tab holds only when it is the
    /// approved text; it never prompts, and a changed or never-approved
    /// config refuses with the approving command.
    #[test]
    fn a_rearm_publishes_only_approved_text() {
        let held = orchestration("cat");
        let rearm = decide_rearm(
            Ok(GatedQuery::Answered(view_of(&held, "approved"))),
            &held,
            || panic!("no re-read for a match"),
            unused_check,
        );
        assert_eq!(rearm, Rearm::Publish);

        for state in ["never_approved", "changed"] {
            match decide_rearm(
                Ok(GatedQuery::Answered(view_of(&held, state))),
                &held,
                || None,
                unused_check,
            ) {
                Rearm::Refuse(message) => {
                    assert!(message.contains("'team'"), "{message}");
                    assert!(
                        message.contains(
                            "dot-agent-deck trust approve /work/project --orchestration team"
                        ),
                        "{message}"
                    );
                }
                other => panic!("{state}: expected a refusal, got {other:?}"),
            }
        }

        assert!(matches!(
            decide_rearm(Err("no answer".to_string()), &held, || None, unused_check),
            Rearm::Refuse(m) if m.contains("could not be checked")
        ));
    }

    /// The tab holds text a warm reattach read before the config changed: the
    /// newer read is re-armed when it is the approved text with the same
    /// roles, and nothing when the roles moved or the read is not approved.
    #[test]
    fn a_rearm_of_stale_text_uses_only_an_approved_read_with_the_same_roles() {
        let held = orchestration("cat");
        let approved = orchestration("cut");
        let view = view_of(&approved, "approved");
        assert_eq!(
            decide_rearm(
                Ok(GatedQuery::Answered(view.clone())),
                &held,
                || Some(approved.clone()),
                unused_check,
            ),
            Rearm::PublishApproved(approved.clone())
        );
        assert!(matches!(
            decide_rearm(
                Ok(GatedQuery::Answered(view)),
                &held,
                || Some(orchestration("cot")),
                unused_check,
            ),
            Rearm::Refuse(_)
        ));

        let mut renamed = approved.clone();
        renamed.roles[1].name = "writer".to_string();
        assert!(matches!(
            decide_rearm(
                Ok(GatedQuery::Answered(view_of(&renamed, "approved"))),
                &held,
                || Some(renamed.clone()),
                unused_check,
            ),
            Rearm::Refuse(m) if m.contains("roles changed")
        ));
    }

    #[test]
    fn a_failed_request_opens_nothing() {
        let chosen = orchestration("cat");
        let gate = decide(
            Err("the deck did not answer".to_string()),
            &chosen,
            || None,
            unused_check,
        );
        assert!(matches!(gate, Gate::Refuse(m) if m.contains("could not be checked")));
    }

    /// PRD #2828: a refused check is told in the daemon's sentence, without
    /// the code in front of it, as in the desktop app (CLAUDE.md rule 22).
    #[test]
    fn a_refused_check_is_told_in_the_daemons_sentence() {
        let refused = || {
            Err(format!(
                "{}: that path is not a project directory",
                crate::daemon_protocol::PROJECT_ERR_UNRESOLVED
            ))
        };
        let chosen = orchestration("cat");
        match decide(refused(), &chosen, || None, unused_check) {
            Gate::Refuse(message) => assert_eq!(
                message,
                "Orchestration not started: its approval could not be checked (that path is not \
                 a project directory)."
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        match decide_rearm(refused(), &chosen, || None, unused_check) {
            Rearm::Refuse(message) => assert!(
                message.ends_with(
                    ": its approval could not be checked (that path is not a project directory)."
                ),
                "{message}"
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// PRD #2828: Windows refuses to rename a folder a program runs in, so a
    /// refused re-arm of a running orchestrator whose folder no command can
    /// hold names the form that approves it, from either check.
    #[test]
    fn a_refused_rearm_does_not_ask_to_rename_the_folder_it_runs_in() {
        let held = orchestration("cat");
        let mut view = view_of(&held, "changed");
        view.config_dir = "/work/50%off".to_string();
        let local = || TrustCheck {
            project: "/work/project".into(),
            config_dir: "/work/50%off".into(),
            orchestration: held.name.clone(),
            roles: crate::project_trust::role_texts(&held),
            verdict: crate::project_trust::TrustVerdict::NeverApproved,
            approved_roles: None,
        };
        for answer in [Ok(GatedQuery::Answered(view)), Ok(GatedQuery::Unsupported)] {
            for windows_host in [true, false] {
                let answer = answer.clone();
                let Rearm::Refuse(told) =
                    decide_rearm_for(answer, &held, || None, local, windows_host)
                else {
                    panic!("expected a refusal");
                };
                assert!(!told.contains("rename"), "{told}");
                let form = told.contains("New Agent form on the folder /work/50%off,");
                assert_eq!(form, windows_host, "{told}");
            }
        }
    }

    /// Text a terminal would obey: ESC, BEL and RIGHT-TO-LEFT OVERRIDE.
    const HOSTILE: &str = "\u{1b}[2J\u{7}\u{202e}";

    fn assert_shown_escaped(message: &str) {
        assert!(
            !message
                .chars()
                .any(|c| c.is_control() || crate::untrusted_text::is_bidi_format_char(c)),
            "a raw control or bidi character reached the refusal: {message:?}"
        );
        assert!(
            message.contains("\\u{1b}") && message.contains("\\u{202e}"),
            "the hostile text is shown escaped, not dropped: {message:?}"
        );
    }

    /// PRD #1885 (Qodo #8 on PR #2256): a refusal built from a daemon error
    /// or from the config's orchestration name shows control and bidi
    /// characters escaped, wherever the caller puts it.
    #[test]
    fn refusals_show_hostile_names_and_errors_escaped() {
        let chosen = orchestration("cat");
        match decide(
            Err(format!("boom {HOSTILE}")),
            &chosen,
            || None,
            unused_check,
        ) {
            Gate::Refuse(message) => assert_shown_escaped(&message),
            other => panic!("expected a refusal, got {other:?}"),
        }

        let mut held = orchestration("cat");
        held.name = format!("team{HOSTILE}");
        for state in ["never_approved", "changed"] {
            match decide_rearm(
                Ok(GatedQuery::Answered(view_of(&held, state))),
                &held,
                || None,
                unused_check,
            ) {
                Rearm::Refuse(message) => assert_shown_escaped(&message),
                other => panic!("{state}: expected a refusal, got {other:?}"),
            }
        }
        match decide_rearm(
            Ok(GatedQuery::Answered(view_of(
                &orchestration("cut"),
                "approved",
            ))),
            &held,
            || None,
            unused_check,
        ) {
            Rearm::Refuse(message) => assert_shown_escaped(&message),
            other => panic!("expected a refusal, got {other:?}"),
        }
        match decide_rearm(Err(format!("boom {HOSTILE}")), &held, || None, unused_check) {
            Rearm::Refuse(message) => assert_shown_escaped(&message),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// An older daemon: the TUI reads the store itself, opens an approved
    /// orchestration, and refuses an unapproved one with the approving command
    /// rather than prompting.
    #[test]
    fn an_older_daemon_is_judged_from_the_store_without_a_prompt() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"team\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
        )
        .expect("write the config");
        let chosen = crate::project_config::load_project_config(dir.path())
            .expect("read the config")
            .expect("a config")
            .orchestrations
            .remove(0);
        let store_dir = tempfile::tempdir().expect("store dir");
        let store = crate::project_trust::TrustStore::at(store_dir.path());
        let check = || crate::project_trust::check_blocking(&store, dir.path(), &chosen);
        match decide(Ok(GatedQuery::Unsupported), &chosen, || None, check) {
            Gate::Refuse(message) => {
                assert!(message.starts_with(OLDER_DAEMON_NOTE), "{message}");
                assert!(
                    message.contains("dot-agent-deck trust approve"),
                    "{message}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        let digest = check().digest();
        assert_eq!(
            crate::project_trust::approve_if_unchanged(&store, dir.path(), "team", &digest)
                .expect("approve"),
            crate::project_trust::ApproveOutcome::Approved
        );
        let gate = decide(Ok(GatedQuery::Unsupported), &chosen, || None, check);
        assert_eq!(gate, Gate::Open(chosen.clone()));
    }

    #[test]
    fn the_prompt_shows_every_role_its_marks_and_the_footer() {
        let chosen = orchestration("env X=1 cat");
        let mut view = view_of(&chosen, "changed");
        view.roles[1].change = Some(RoleChange::Changed);
        view.removed_roles = vec!["reviewer".to_string()];
        let shown = grid(&render_to_buffer(
            &view,
            PromptAction::Start,
            0usize,
            120,
            40,
        ));
        for needle in [
            TITLE,
            "/work/project",
            "team",
            CHANGED_SINCE_APPROVAL,
            "orchestrator",
            "env X=1 cat",
            "coder description",
            "coder prompt",
            "reviewer",
            "a approve and start · Esc cancel · ↑↓ scroll",
        ] {
            assert!(shown.contains(needle), "{needle:?} missing:\n{shown}");
        }
        assert!(
            shown
                .lines()
                .any(|l| l.contains("coder") && l.contains("changed")),
            "{shown}"
        );
        let never = view_of(&chosen, "never_approved");
        let shown = grid(&render_to_buffer(
            &never,
            PromptAction::Restore,
            0usize,
            120,
            40,
        ));
        assert!(shown.contains(NOT_APPROVED_BEFORE), "{shown}");
        assert!(shown.contains("a approve and restore"), "{shown}");
        // Issue #3058: text that was approved, whose approval expired.
        let mut expired = never;
        expired.expired = true;
        let shown = grid(&render_to_buffer(
            &expired,
            PromptAction::Restore,
            0usize,
            120,
            40,
        ));
        assert!(shown.contains(APPROVAL_EXPIRED), "{shown}");
    }

    /// Config text is shown, never obeyed: an escape sequence or a bidi
    /// override in a command reaches the screen as visible escapes.
    #[test]
    fn control_characters_in_config_text_are_shown_escaped() {
        let chosen = orchestration("cat\u{1b}[2J\u{202e}evil");
        let view = view_of(&chosen, "never_approved");
        let shown = grid(&render_to_buffer(
            &view,
            PromptAction::Start,
            0usize,
            120,
            40,
        ));
        assert!(shown.contains("\\u{1b}[2J"), "{shown}");
        assert!(shown.contains("\\u{202e}evil"), "{shown}");
        assert!(!shown.contains('\u{1b}'));
    }

    /// A long prompt scrolls: the footer stays put, the body moves, and the
    /// scroll is clamped to the body's end.
    #[test]
    fn a_long_prompt_scrolls_under_a_fixed_footer() {
        let mut chosen = orchestration("cat");
        chosen.roles[1].prompt_template = Some(
            (1..=60)
                .map(|n| format!("LINE-{n}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let view = view_of(&chosen, "never_approved");
        let top = grid(&render_to_buffer(
            &view,
            PromptAction::Start,
            0usize,
            100,
            30,
        ));
        assert!(
            top.contains("LINE-1\u{20}") || top.contains("LINE-1 "),
            "{top}"
        );
        assert!(!top.contains("LINE-60"), "{top}");
        assert!(top.contains("(more below)"), "{top}");
        let bottom = grid(&render_to_buffer(
            &view,
            PromptAction::Start,
            u16::MAX,
            100,
            30,
        ));
        assert!(bottom.contains("LINE-60"), "{bottom}");
        assert!(bottom.contains("(more above)"), "{bottom}");
        assert!(bottom.contains("a approve and start"), "{bottom}");
    }
}
