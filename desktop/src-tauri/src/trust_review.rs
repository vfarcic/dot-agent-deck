//! PRD #1885: the desktop half of the trust prompt, `Review project commands`.
//!
//! Before the app starts an orchestration from a project's config — the New
//! agent dialog's orchestration launch — the webview asks the deck that launch goes to whether that orchestration's
//! commands and prompts are approved as they now read
//! ([`desktop_project_trust_state`]). An approved, unchanged one starts as
//! before. Otherwise the webview shows the review dialog, and the user's
//! **Approve and start** approves exactly the text shown
//! ([`desktop_approve_project_trust`], carrying the digest of that text) before
//! anything starts. The daemon owns the decision and the store; nothing here
//! reads a project's config or the approval store itself (that would be a
//! client-side project read, which `xtask/linkage-check`'s desktop boundary
//! refuses, and against a remote deck it would read the wrong machine).
//!
//! # Every piece of config text is escaped HERE
//!
//! A project's commands, descriptions and prompts are untrusted text. Each is
//! passed through `untrusted_text::escape_control_and_bidi` — the function the
//! TUI's prompt draws through — so a control character or a bidi override is
//! shown as its escape (`\u{1b}`, `\u{202e}`) in both clients, never obeyed. The
//! multi-line fields arrive as one escaped string per line, split the way the
//! TUI splits them. The webview renders all of it as plain text.
//!
//! # An older deck
//!
//! A deck that does not advertise the trust requests is older than this app and
//! gates nothing itself. This app cannot check that deck's approvals — they
//! live on the deck's host, and reading them here is the client-side read the
//! boundary forbids — so it never starts an orchestration there silently: it
//! answers [`DesktopProjectTrust::Unsupported`] with a refusal naming the
//! approving command, and the webview starts nothing.

use dot_agent_deck::agent_pty::is_valid_display_name;
use dot_agent_deck::daemon_client::GatedQuery;
use dot_agent_deck::platform::paths::{pasted_untrusted_folder, pasted_untrusted_word};
use dot_agent_deck::trust_diff::{ReviewChange, shown_name};
use dot_agent_deck::untrusted_text::escape_control_and_bidi;
use serde::Serialize;
use tauri::{State, Webview};

use crate::dto::{safe_message, validate_pasted_project_path};
use crate::terminal::DesktopState;

/// The command that approves an orchestration on the deck's host.
const APPROVE_VERB: &str = "dot-agent-deck trust approve";

/// The longest digest accepted from the webview. The daemon's is a SHA-256 in
/// lowercase hex, 64 characters; anything longer is not one.
const DIGEST_MAX_CHARS: usize = 128;

/// The deck's answer about one orchestration's commands and prompts, or why it
/// cannot give one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopProjectTrust {
    /// The deck's view: approved, or what the dialog shows.
    Review(Box<DesktopProjectTrustView>),
    /// The deck predates the trust requests. `reason` is the refusal the
    /// webview shows instead of starting anything.
    Unsupported { reason: String },
}

/// What the review dialog shows. Every string except `state`, `digest` and a
/// role's `change` is config or path text, already escaped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopProjectTrustView {
    /// The project the approval is recorded under (a git repository's main
    /// working tree).
    pub project: String,
    /// The directory the config was read from, when it is not `project` (a
    /// linked worktree).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    pub orchestration: String,
    /// `approved`, `never_approved` or `changed`.
    pub state: String,
    /// `never_approved` because the approval of exactly this text expired
    /// (issue #3058).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
    pub roles: Vec<DesktopTrustRole>,
    /// Roles the approval had that the orchestration no longer has.
    pub removed_roles: Vec<String>,
    /// Issue #2936: what changed since the approval, when there is one to
    /// compare with and the deck sent its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<DesktopTrustChange>,
    /// The digest of exactly this text, which the approval carries back.
    pub digest: String,
    /// The config revision of the bytes this text was read from. A launch
    /// after approving this text sends it, so an approval of text re-shown
    /// after a change starts against that text's revision rather than the
    /// one listed before the change. Absent from a deck that does not send it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
}

/// Issue #2936: what changed since the approval, compared by the crate module
/// the TUI's prompt and `trust approve` show too, so the three say the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopTrustChange {
    /// The summary, the changed and new roles, the order and the unchanged
    /// roles' names, escaped for display where they were compared.
    #[serde(flatten)]
    pub compared: ReviewChange,
    /// The approved text of each role that is gone.
    pub removed: Vec<DesktopTrustRole>,
}

/// One role as the dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopTrustRole {
    pub name: String,
    /// `changed` or `new` relative to the stored approval; absent when the
    /// role is unchanged or nothing was ever approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The role's `start` flag: the orchestration starts with this role. Part
    /// of what is approved, so it is shown.
    pub start: bool,
    /// The role's `clear` flag: its agent is restarted before each task. Part
    /// of what is approved, so it is shown.
    pub clear: bool,
    /// One escaped string per line; absent when the role has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Vec<String>>,
    /// One escaped string per line; absent when the role has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Vec<String>>,
}

/// A multi-line config field, one escaped string per line — the TUI's split
/// (`str::lines`), so a `\r\n` file reads the same in both clients.
fn escaped_lines(text: &str) -> Vec<String> {
    let lines: Vec<String> = text.lines().map(escape_control_and_bidi).collect();
    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

/// A role's recorded text, as the dialog shows it, marked `$change`. By field
/// name, for [`review_from_view`]'s reason.
macro_rules! role_from_text {
    ($text:expr, $change:expr) => {{
        let text = $text;
        DesktopTrustRole {
            name: shown_name(&text.name),
            change: $change,
            command: escape_control_and_bidi(&text.command),
            agent: text.agent.as_deref().map(escape_control_and_bidi),
            start: text.start,
            clear: text.clear,
            description: text.description.as_deref().map(escaped_lines),
            prompt: text.prompt_template.as_deref().map(escaped_lines),
        }
    }};
}

/// `compared`, with the removed roles' text as the dialog shows it.
fn change_shown(compared: ReviewChange) -> DesktopTrustChange {
    DesktopTrustChange {
        removed: compared
            .removed
            .iter()
            .map(|role| role_from_text!(role, None))
            .collect(),
        compared,
    }
}

/// The deck's view, as the dialog shows it, with what changed in it. Takes the fields by name rather
/// than the crate type, whose module is outside what the desktop may import.
macro_rules! review_from_view {
    ($view:expr, $change:expr) => {{
        let view = $view;
        let config_dir =
            (view.config_dir != view.project).then(|| escape_control_and_bidi(&view.config_dir));
        DesktopProjectTrustView {
            project: escape_control_and_bidi(&view.project),
            config_dir,
            orchestration: escape_control_and_bidi(&view.orchestration),
            state: view.state.clone(),
            expired: view.expired,
            roles: view
                .roles
                .iter()
                .map(|role| role_from_text!(&role.text, role.change.map(|c| c.word().to_string())))
                .collect(),
            removed_roles: view
                .removed_roles
                .iter()
                .map(|name| shown_name(name))
                .collect(),
            change: $change,
            digest: view.digest.clone(),
            config_revision: view.config_revision.clone(),
        }
    }};
}

/// The refusal for a deck too old to answer trust requests. Names the command
/// that approves the orchestration on the deck's host, as the daemon's own
/// refusals do.
///
/// On a Windows host, which its path tells, a name or folder from the project
/// that a shell there could take for something else is not in the command
/// ([`pasted_untrusted_word`], PRD #2828), as in the daemon's own refusals: the
/// command without the name covers every orchestration, and a folder like that
/// is renamed first. Nobody is sent into the folder, where `cmd.exe` would run
/// the project's own `dot-agent-deck.bat`.
pub(crate) fn older_deck_refusal(path: &str, orchestration: &str) -> String {
    let on_windows = path.starts_with(r"\\")
        || matches!(path.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic());
    let from_the_tui = "and start the orchestration from the TUI there";
    let how = if on_windows {
        match (
            pasted_untrusted_folder(path, true),
            pasted_untrusted_word(orchestration, true),
        ) {
            (Ok(folder), Some(name)) => format!(
                "review and approve them with `{APPROVE_VERB} {folder} --orchestration {name}` \
                 {from_the_tui}"
            ),
            (Ok(folder), None) => format!(
                "review and approve them with `{APPROVE_VERB} {folder}`, which covers every \
                 orchestration of the project, {from_the_tui}"
            ),
            (Err(first), _) => format!(
                "{first}, then choose the orchestration here again to see the command that \
                 approves it"
            ),
        }
    } else {
        format!(
            "review and approve them with `{APPROVE_VERB} {path} --orchestration {orchestration}` \
             {from_the_tui}"
        )
    };
    safe_message(format!(
        "This deck's daemon is older than this app and cannot show the review of the \
         orchestration's commands and prompts, so nothing was started. Upgrade that deck's \
         daemon, or on its host {}.",
        escape_control_and_bidi(&how),
    ))
}

fn validate_target(deck_id: Option<&str>, path: &str, orchestration: &str) -> Result<(), String> {
    let scope = crate::dto::DeckScope::resolve(deck_id)?;
    validate_pasted_project_path(scope.endpoint(), path)?;
    if !is_valid_display_name(orchestration) {
        return Err(
            "orchestration name is invalid, oversized, empty, or contains control characters"
                .into(),
        );
    }
    Ok(())
}

/// The deck a review is for: the one `deck_id` names (the New agent dialog's),
/// or, without one, the selected deck — refused under All Decks.
async fn review_daemon(
    state: &DesktopState,
    deck_id: Option<&str>,
) -> Result<std::sync::Arc<crate::daemon_bridge::TrustedDaemon>, String> {
    let daemon = match deck_id {
        Some(deck_id) => {
            let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
            state.daemon.trusted(scope.endpoint()).await?
        }
        None => crate::daemon_bridge::trusted_daemon(&state.daemon).await?,
    };
    daemon.require_compatible()?;
    Ok(daemon)
}

/// [`desktop_project_trust_state`] minus the webview.
pub(crate) async fn project_trust_state_on(
    state: &DesktopState,
    deck_id: Option<&str>,
    path: &str,
    orchestration: &str,
) -> Result<DesktopProjectTrust, String> {
    validate_target(deck_id, path, orchestration)?;
    let daemon = review_daemon(state, deck_id).await?;
    let answer = crate::daemon_bridge::bounded_reply(
        "ProjectTrustState",
        daemon.client.project_trust_state(path, orchestration),
    )
    .await?;
    Ok(match answer {
        GatedQuery::Answered(view) => DesktopProjectTrust::Review(Box::new(review_from_view!(
            &view,
            ReviewChange::of(&view).map(change_shown)
        ))),
        GatedQuery::Unsupported => DesktopProjectTrust::Unsupported {
            reason: older_deck_refusal(path, orchestration),
        },
    })
}

/// [`desktop_approve_project_trust`] minus the webview.
pub(crate) async fn approve_project_trust_on(
    state: &DesktopState,
    deck_id: Option<&str>,
    path: &str,
    orchestration: &str,
    digest: &str,
) -> Result<DesktopProjectTrust, String> {
    if digest.is_empty()
        || digest.chars().count() > DIGEST_MAX_CHARS
        || !digest.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("the approval names no digest of the text that was shown".into());
    }
    validate_target(deck_id, path, orchestration)?;
    let daemon = review_daemon(state, deck_id).await?;
    let answer = crate::daemon_bridge::bounded_reply(
        "ApproveProjectTrust",
        daemon
            .client
            .approve_project_trust(path, orchestration, digest),
    )
    .await?;
    Ok(match answer {
        GatedQuery::Answered(view) => DesktopProjectTrust::Review(Box::new(review_from_view!(
            &view,
            ReviewChange::of(&view).map(change_shown)
        ))),
        GatedQuery::Unsupported => DesktopProjectTrust::Unsupported {
            reason: older_deck_refusal(path, orchestration),
        },
    })
}

/// PRD #1885: whether `orchestration` of the project in `path` is approved on
/// the deck `deck_id` names (the selected deck when absent), and the text the review dialog shows when it is
/// not. Read-only.
#[tauri::command]
pub(crate) async fn desktop_project_trust_state(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: Option<String>,
    path: String,
    orchestration: String,
) -> Result<DesktopProjectTrust, String> {
    crate::ensure_main_webview(&webview)?;
    project_trust_state_on(&state, deck_id.as_deref(), &path, &orchestration).await
}

/// PRD #1885: approve `orchestration` of the project in `path` on the user's
/// **Approve and start**, carrying the `digest` of the text the dialog showed.
/// The deck records exactly that text, or refuses with `trust-text-changed`
/// when the config changed since, and the dialog shows the new text.
#[tauri::command]
pub(crate) async fn desktop_approve_project_trust(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: Option<String>,
    path: String,
    orchestration: String,
    digest: String,
) -> Result<DesktopProjectTrust, String> {
    crate::ensure_main_webview(&webview)?;
    approve_project_trust_on(&state, deck_id.as_deref(), &path, &orchestration, &digest).await
}

/// The refusal for a deck that raises no in-deck approval requests: it is
/// older than this app, so it never asked, and there is nothing to decline.
const NO_TRUST_REQUESTS: &str =
    "This daemon raises no approval requests, so there is nothing to decline.";

/// [`desktop_deny_trust_request`] minus the webview.
pub(crate) async fn deny_trust_request_on(
    state: &DesktopState,
    deck_id: &str,
    id: u64,
    digest: &str,
) -> Result<(), String> {
    if digest.is_empty()
        || digest.chars().count() > DIGEST_MAX_CHARS
        || !digest.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("the decline names no digest of the text the deck asked about".into());
    }
    let daemon = review_daemon(state, Some(deck_id)).await?;
    let answer = crate::daemon_bridge::bounded_reply(
        "DenyTrustRequest",
        daemon.client.deny_trust_request(id, digest),
    )
    .await?;
    match answer {
        GatedQuery::Answered(_) => Ok(()),
        GatedQuery::Unsupported => Err(NO_TRUST_REQUESTS.into()),
    }
}

/// Issue #2330: the user declined in-deck approval request `id` of the deck
/// `deck_id` names, about the text `digest` names (the deck declines only
/// when the request it holds under `id` is about that text: after a restart
/// the same number can name another one) — its review's **Deny** or `Esc`. The deck
/// closes the request in every client and refuses that exact text again,
/// saying the user declined it, until it restarts. A request another client
/// already answered is no error. Withheld from a deck that does not advertise
/// `trust-requests`, which is refused here in [`NO_TRUST_REQUESTS`]'s words.
#[tauri::command]
pub(crate) async fn desktop_deny_trust_request(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    id: u64,
    digest: String,
) -> Result<(), String> {
    crate::ensure_main_webview(&webview)?;
    deny_trust_request_on(&state, &deck_id, id, &digest).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words the webview's dialog shows must be the TUI's (CLAUDE.md rule
    /// 22). The TUI's live in `dot_agent_deck::trust_prompt`; the webview's
    /// copy is `desktop/src/lib/projectTrust.ts`, which this reads, so a change
    /// to either that the other does not follow fails here.
    #[test]
    fn the_review_dialog_uses_the_tui_prompts_words() {
        let words = include_str!("../../src/lib/projectTrust.ts");
        for (what, word) in [
            ("title", dot_agent_deck::trust_prompt::TITLE),
            (
                "never approved",
                dot_agent_deck::trust_prompt::NOT_APPROVED_BEFORE,
            ),
            (
                "changed",
                dot_agent_deck::trust_prompt::CHANGED_SINCE_APPROVAL,
            ),
            ("expired", dot_agent_deck::trust_prompt::APPROVAL_EXPIRED),
            ("start label", dot_agent_deck::trust_prompt::START_LABEL),
            ("start = true", dot_agent_deck::trust_prompt::START_TRUE),
            ("start = false", dot_agent_deck::trust_prompt::START_FALSE),
            ("clear label", dot_agent_deck::trust_prompt::CLEAR_LABEL),
            ("clear = true", dot_agent_deck::trust_prompt::CLEAR_TRUE),
            ("clear = false", dot_agent_deck::trust_prompt::CLEAR_FALSE),
            // Issue #2936: a review of changed text.
            ("changes label", dot_agent_deck::trust_prompt::CHANGES_LABEL),
            (
                "removed label",
                dot_agent_deck::trust_prompt::REMOVED_SINCE_APPROVAL,
            ),
            (
                "unchanged label",
                dot_agent_deck::trust_prompt::UNCHANGED_LABEL,
            ),
            (
                "unchanged roles label",
                dot_agent_deck::trust_prompt::UNCHANGED_ROLES_LABEL,
            ),
            ("order label", dot_agent_deck::trust_prompt::ORDER_LABEL),
            // Issue #2330: a review the deck asked for.
            ("request intro", dot_agent_deck::trust_prompt::REQUEST_INTRO),
            (
                "asked-by label",
                dot_agent_deck::trust_prompt::ASKED_BY_LABEL,
            ),
        ] {
            assert!(
                words.contains(&format!("\"{word}\"")),
                "projectTrust.ts must carry the TUI's {what} word {word:?}"
            );
        }
    }

    /// Issue #2330: the sentences a request's review leaves behind are the
    /// TUI's status lines. `projectTrust.ts` writes each as a template literal
    /// over `orchestration`, so the TUI's sentence with that placeholder put
    /// in must appear there verbatim; the key guard is the TUI's too.
    #[test]
    fn a_requests_notices_use_the_tui_status_lines() {
        let words = include_str!("../../src/lib/projectTrust.ts");
        let name = "${orchestration}";
        for (what, sentence) in [
            (
                "declined",
                dot_agent_deck::trust_prompt::request_denied_message(name),
            ),
            (
                "answered elsewhere",
                dot_agent_deck::trust_prompt::request_answered_elsewhere_message(name),
            ),
        ] {
            assert!(
                words.contains(&format!("`{sentence}`")),
                "projectTrust.ts must carry the TUI's {what} line {sentence:?}"
            );
        }
        let arm_ms = dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM.as_millis();
        assert!(
            words.contains(&format!("REQUEST_KEYS_ARM_MS = {arm_ms};")),
            "projectTrust.ts must ignore keys for the TUI's {arm_ms} ms"
        );
    }

    /// Stand-ins with the crate view's field names, which the macro reads by
    /// name (the crate type's module is outside what the desktop imports).
    #[derive(Clone, Copy)]
    struct FakeChange;
    impl FakeChange {
        fn word(&self) -> &'static str {
            "changed"
        }
    }
    struct FakeText {
        name: String,
        command: String,
        agent: Option<String>,
        start: bool,
        clear: bool,
        description: Option<String>,
        prompt_template: Option<String>,
    }
    struct FakeRole {
        text: FakeText,
        change: Option<FakeChange>,
    }
    struct FakeView {
        project: String,
        config_dir: String,
        orchestration: String,
        state: String,
        expired: bool,
        roles: Vec<FakeRole>,
        removed_roles: Vec<String>,
        digest: String,
        config_revision: Option<String>,
    }

    /// PRD #1885 review (reviewer 3, reviewer 4). Scenario: the deck answers a
    /// review whose only change is a role's `clear` flag, with the config
    /// revision it read. The dialog's DTO carries both flags of every role and
    /// that revision, so the dialog can show a flag-only change and the launch
    /// can use the revision of the text approved.
    #[test]
    fn the_review_carries_start_clear_and_the_config_revision() {
        let role = |name: &str, start: bool, clear: bool, change: Option<FakeChange>| FakeRole {
            text: FakeText {
                name: name.into(),
                command: "cat".into(),
                agent: None,
                start,
                clear,
                description: None,
                prompt_template: None,
            },
            change,
        };
        let view = FakeView {
            project: "/srv/demo".into(),
            config_dir: "/srv/demo".into(),
            orchestration: "team".into(),
            state: "changed".into(),
            expired: false,
            roles: vec![
                role("orchestrator", true, true, None),
                role("coder", false, false, Some(FakeChange)),
            ],
            removed_roles: Vec::new(),
            digest: "ab".into(),
            config_revision: Some("fnv1a128-01".into()),
        };
        let shown = review_from_view!(&view, None);
        assert_eq!(shown.config_revision.as_deref(), Some("fnv1a128-01"));
        assert!(shown.roles[0].start && shown.roles[0].clear);
        assert!(!shown.roles[1].start && !shown.roles[1].clear);
        assert_eq!(shown.roles[1].change.as_deref(), Some("changed"));
        let json = serde_json::to_value(DesktopProjectTrust::Review(Box::new(shown))).unwrap();
        assert_eq!(json["configRevision"], "fnv1a128-01");
        assert_eq!(json["roles"][1]["start"], false);
        assert_eq!(json["roles"][1]["clear"], false);
        assert_eq!(json["roles"][0]["start"], true);
    }

    /// Issue #2936. Scenario: the deck answers a review of changed text with
    /// the text that was approved. The dialog's DTO carries the comparison the
    /// TUI shows, in the names `projectTrust.ts` reads, and the removed role
    /// with what it ran, escaped.
    #[test]
    fn the_review_carries_what_changed_since_the_approval() {
        let view: dot_agent_deck::daemon_protocol::AttachResponse =
            serde_json::from_value(serde_json::json!({
                "ok": true,
                "project_trust": {
                    "project": "/srv/demo",
                    "config_dir": "/srv/demo",
                    "orchestration": "team",
                    "state": "changed",
                    "roles": [
                        {"name": "coder", "command": "claude --model opus", "change": "changed"},
                    ],
                    "removed_roles": ["tester"],
                    "approved_roles": [
                        {"name": "coder", "command": "claude --model sonnet"},
                        {"name": "tester", "command": "codex \u{1b}[2J"},
                    ],
                    "digest": "ab",
                },
            }))
            .expect("a reply");
        let view = view.project_trust.expect("a view");
        let shown = review_from_view!(&view, ReviewChange::of(&view).map(change_shown));
        let json = serde_json::to_value(DesktopProjectTrust::Review(Box::new(shown))).unwrap();
        assert_eq!(
            json["change"],
            serde_json::json!({
                "summary": "1 command changed, 1 role removed",
                "runs": true,
                "roles": [{
                    "name": "coder",
                    "index": 0,
                    "change": "changed",
                    "fields": [{
                        "label": "command",
                        "runs": true,
                        "notes": ["this is what runs as you"],
                        "rows": [
                            {"kind": "removed", "parts": [
                                {"text": "claude --model ", "changed": false},
                                {"text": "sonnet", "changed": true},
                            ]},
                            {"kind": "added", "parts": [
                                {"text": "claude --model ", "changed": false},
                                {"text": "opus", "changed": true},
                            ]},
                        ],
                    }],
                    "same": ["start", "clear"],
                }],
                "removed": [{
                    "name": "tester",
                    "command": "codex \\u{1b}[2J",
                    "start": false,
                    "clear": false,
                }],
                "unchanged": [],
            })
        );
    }

    /// Escaped one line at a time, as the TUI draws them: an ESC and a bidi
    /// override are shown, a line break splits.
    #[test]
    fn multi_line_fields_arrive_as_escaped_lines() {
        assert_eq!(
            escaped_lines("first \u{1b}[2J\r\nsecond \u{202e}x"),
            vec![
                "first \\u{1b}[2J".to_string(),
                "second \\u{202e}x".to_string()
            ]
        );
        assert_eq!(escaped_lines(""), vec![String::new()]);
    }

    /// The older-deck refusal names the approving command, and never lets a
    /// hostile path paint the message.
    #[test]
    fn the_older_deck_refusal_names_the_approving_command() {
        let reason = older_deck_refusal("/srv/demo\u{1b}]0;x\u{7}", "review");
        assert!(reason.contains("dot-agent-deck trust approve"), "{reason}");
        assert!(reason.contains("--orchestration review"), "{reason}");
        assert!(reason.contains("nothing was started"), "{reason}");
        assert!(!reason.contains('\u{1b}'), "{reason}");
    }

    /// PRD #2828: for a deck on Windows the command is quoted for both shells
    /// there, and holds no name or folder one of them could take for something
    /// else.
    #[test]
    fn the_older_deck_refusal_shows_no_hostile_windows_command() {
        for (path, name, how) in [
            (
                r"C:\a b",
                "my team",
                r#"host review and approve them with `dot-agent-deck trust approve "C:\a b" --orchestration "my team"` and"#,
            ),
            (
                r"C:\a",
                "$ & calc & ",
                r"host review and approve them with `dot-agent-deck trust approve C:\a`, which covers every orchestration of the project, and start the orchestration from the TUI there.",
            ),
            (
                r"C:\$a",
                "team",
                r"host rename the folder C:\$a, whose name has a character a Windows terminal could misread ($), trying again if Windows says a folder is in use, then choose the orchestration here again to see the command that approves it.",
            ),
            (
                r"\\?\C:\proj",
                "team",
                r"host review and approve them with `dot-agent-deck trust approve C:\proj --orchestration team` and",
            ),
            (r"\\?\C:\$a", "team", r"host rename the folder C:\$a, whose"),
        ] {
            let reason = older_deck_refusal(path, name);
            assert!(reason.contains(how), "{reason}");
        }
        assert!(
            older_deck_refusal("/srv/a b", "my team")
                .contains("`dot-agent-deck trust approve /srv/a b --orchestration my team`")
        );
    }

    /// Issue #2330: a decline whose digest is not one is refused before any
    /// deck is contacted.
    #[tokio::test]
    async fn a_decline_without_a_real_digest_is_refused_before_any_deck() {
        let state = DesktopState::default();
        for digest in ["", "not-hex!", &"a".repeat(DIGEST_MAX_CHARS + 1)] {
            assert_eq!(
                deny_trust_request_on(&state, "deck-nowhere", 4, digest).await,
                Err("the decline names no digest of the text the deck asked about".to_string()),
                "{digest:?}"
            );
        }
    }

    /// A digest that is not one is refused before any deck is contacted.
    #[tokio::test]
    async fn an_approval_without_a_real_digest_is_refused_before_any_deck() {
        let state = DesktopState::default();
        for digest in ["", "not-hex!", &"a".repeat(DIGEST_MAX_CHARS + 1)] {
            let refused = approve_project_trust_on(
                &state,
                Some("deck-nowhere"),
                "/srv/demo",
                "review",
                digest,
            )
            .await;
            assert_eq!(
                refused,
                Err("the approval names no digest of the text that was shown".to_string()),
                "{digest:?}"
            );
        }
    }
}
