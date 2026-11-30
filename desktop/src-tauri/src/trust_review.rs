//! PRD #1885: the desktop half of the trust prompt, `Review project commands`.
//!
//! Before the app starts an orchestration from a project's config — the New
//! agent dialog's orchestration launch and the Runs screen's Activate — the
//! webview asks the deck that launch goes to whether that orchestration's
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
//! One field is deliberately NOT escaped: each role's [`DesktopRoleEditable`]
//! (issue #824), the raw name and command the role-commands editor edits and
//! sends back. Escaping is not reversible (a tab shows as `\t`, and so does a
//! literal backslash followed by `t`), so the editor cannot write a display
//! string back without changing the command. Its raw command is offered only
//! when the only character the escape would change is a tab, so what the
//! editor shows is what the file holds; its raw name is an identity the
//! editor sends back and never renders.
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
use dot_agent_deck::untrusted_text::{escape_control_and_bidi, is_bidi_format_char};
use serde::{Deserialize, Serialize};
use tauri::{State, Webview};

use crate::dto::{safe_message, validate_pasted_project_path};
use crate::terminal::DesktopState;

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
    Review(DesktopProjectTrustView),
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
    pub roles: Vec<DesktopTrustRole>,
    /// Roles the approval had that the orchestration no longer has.
    pub removed_roles: Vec<String>,
    /// The digest of exactly this text, which the approval carries back.
    pub digest: String,
    /// The config revision of the bytes this text was read from. A launch
    /// after approving this text sends it, so an approval of text re-shown
    /// after a change starts against that text's revision rather than the
    /// one listed before the change. Absent from a deck that does not send it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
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
    /// Issue #824: the role as the role-commands editor edits it, raw.
    pub edit: DesktopRoleEditable,
}

/// Issue #824: one role's name and command exactly as the config holds them,
/// for the role-commands editor, beside the escaped twins the review shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRoleEditable {
    /// The role's name as the config spells it: the identity a save names.
    /// Never rendered: the review's escaped `name` is what is shown.
    pub name: String,
    /// The role's command as the config spells it, when the editor can show
    /// it as written: absent when the command holds a line break, another
    /// control character than tab or a text-direction character, or the name
    /// holds a control character. Such a role is edited in the file; the
    /// daemon refuses to write a command or name with a control character
    /// other than tab anyway.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// What the escape would change, other than a tab: a control character or a
/// text-direction character.
fn shown_differently(c: char) -> bool {
    (c.is_control() && c != '\t') || is_bidi_format_char(c)
}

/// The editable projection of one role (see [`DesktopRoleEditable`]).
fn role_editable(name: &str, command: &str) -> DesktopRoleEditable {
    let editable = !name.chars().any(char::is_control) && !command.chars().any(shown_differently);
    DesktopRoleEditable {
        name: name.to_string(),
        command: editable.then(|| command.to_string()),
    }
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

/// The deck's view, as the dialog shows it. Takes the fields by name rather
/// than the crate type, whose module is outside what the desktop may import.
macro_rules! review_from_view {
    ($view:expr) => {{
        let view = $view;
        let config_dir =
            (view.config_dir != view.project).then(|| escape_control_and_bidi(&view.config_dir));
        DesktopProjectTrustView {
            project: escape_control_and_bidi(&view.project),
            config_dir,
            orchestration: escape_control_and_bidi(&view.orchestration),
            state: view.state.clone(),
            roles: view
                .roles
                .iter()
                .map(|role| DesktopTrustRole {
                    name: escape_control_and_bidi(&role.text.name),
                    change: role.change.map(|change| change.word().to_string()),
                    command: escape_control_and_bidi(&role.text.command),
                    agent: role.text.agent.as_deref().map(escape_control_and_bidi),
                    start: role.text.start,
                    clear: role.text.clear,
                    description: role.text.description.as_deref().map(escaped_lines),
                    prompt: role.text.prompt_template.as_deref().map(escaped_lines),
                    edit: role_editable(&role.text.name, &role.text.command),
                })
                .collect(),
            removed_roles: view
                .removed_roles
                .iter()
                .map(|name| escape_control_and_bidi(name))
                .collect(),
            digest: view.digest.clone(),
            config_revision: view.config_revision.clone(),
        }
    }};
}

/// The refusal for a deck too old to answer trust requests. Names the command
/// that approves the orchestration on the deck's host, as the daemon's own
/// refusals do.
pub(crate) fn older_deck_refusal(path: &str, orchestration: &str) -> String {
    safe_message(format!(
        "This deck's daemon is older than this app and cannot show the review of the \
         orchestration's commands and prompts, so nothing was started. Upgrade that deck's \
         daemon, or on its host review and approve them with `dot-agent-deck trust approve \
         {} --orchestration {}` and start the orchestration from the TUI there.",
        escape_control_and_bidi(path),
        escape_control_and_bidi(orchestration),
    ))
}

fn validate_target(path: &str, orchestration: &str) -> Result<(), String> {
    validate_pasted_project_path(path)?;
    if !is_valid_display_name(orchestration) {
        return Err(
            "orchestration name is invalid, oversized, empty, or contains control characters"
                .into(),
        );
    }
    Ok(())
}

/// The deck a review is for: the one `deck_id` names (the New agent dialog's),
/// or, without one, the selected deck as the Runs screen's launch takes it —
/// refused under All Decks, exactly as that launch is.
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
    validate_target(path, orchestration)?;
    let daemon = review_daemon(state, deck_id).await?;
    let answer = crate::daemon_bridge::bounded_reply(
        "ProjectTrustState",
        daemon.client.project_trust_state(path, orchestration),
    )
    .await?;
    Ok(match answer {
        GatedQuery::Answered(view) => DesktopProjectTrust::Review(review_from_view!(&view)),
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
    validate_target(path, orchestration)?;
    if digest.is_empty()
        || digest.chars().count() > DIGEST_MAX_CHARS
        || !digest.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("the approval names no digest of the text that was shown".into());
    }
    let daemon = review_daemon(state, deck_id).await?;
    let answer = crate::daemon_bridge::bounded_reply(
        "ApproveProjectTrust",
        daemon
            .client
            .approve_project_trust(path, orchestration, digest),
    )
    .await?;
    Ok(match answer {
        GatedQuery::Answered(view) => DesktopProjectTrust::Review(review_from_view!(&view)),
        GatedQuery::Unsupported => DesktopProjectTrust::Unsupported {
            reason: older_deck_refusal(path, orchestration),
        },
    })
}

/// PRD #1885: whether `orchestration` of the project in `path` is approved on
/// the deck `deck_id` names (the selected deck when absent, as the Runs
/// screen's launch takes it), and the text the review dialog shows when it is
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

/// Issue #824: what the role-commands editor says, and keeps read-only, for a
/// deck whose daemon cannot write a project's config (it does not advertise
/// `project-role-commands`). Nothing is sent to such a deck.
pub(crate) const ROLE_COMMANDS_UNSUPPORTED: &str = "This daemon cannot write project config, so \
     the commands here are read-only. Upgrade the daemon, or edit the project's config file in \
     an editor.";

/// Issue #824 (Qodo): the code a role-commands save answers with when the
/// deck wrote the file but could not read the new text back. It leads an
/// `Err` so the webview's answer keeps one shape; the editor words it as
/// saved, never as a refusal, and reads the project again.
pub(crate) const ROLE_COMMANDS_SAVED_UNREAD: &str = "saved-unread";

/// One role's new command, as the role-commands editor sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRoleCommandEdit {
    /// The role's name, as the deck's trust view named it.
    pub name: String,
    pub command: String,
    /// Sent only when the user set it; absent leaves the role's `agent` as it
    /// is.
    #[serde(default)]
    pub agent: Option<String>,
}

/// The deck a role-commands request names, and nothing else: an id this app
/// does not observe is refused before any deck is contacted.
async fn named_daemon(
    state: &DesktopState,
    deck_id: &str,
) -> Result<std::sync::Arc<crate::daemon_bridge::TrustedDaemon>, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    Ok(daemon)
}

/// [`desktop_project_role_commands_support`] minus the webview.
pub(crate) async fn project_role_commands_support_on(
    state: &DesktopState,
    deck_id: &str,
) -> Result<Option<String>, String> {
    let daemon = named_daemon(state, deck_id).await?;
    let capabilities = crate::daemon_bridge::bounded_reply(
        "the capability handshake",
        daemon.client.capabilities(),
    )
    .await?;
    Ok(
        (!capabilities.supports(dot_agent_deck::daemon_protocol::CAP_PROJECT_ROLE_COMMANDS))
            .then(|| ROLE_COMMANDS_UNSUPPORTED.to_string()),
    )
}

/// [`desktop_set_project_role_commands`] minus the webview.
pub(crate) async fn set_project_role_commands_on(
    state: &DesktopState,
    deck_id: &str,
    path: &str,
    orchestration: &str,
    expected_revision: &str,
    roles: Vec<DesktopRoleCommandEdit>,
) -> Result<DesktopProjectTrust, String> {
    validate_target(path, orchestration)?;
    if expected_revision.is_empty() || expected_revision.chars().any(char::is_control) {
        return Err("the save names no revision of the config it was edited from".into());
    }
    if roles.is_empty() {
        return Err("the save names no role to change".into());
    }
    let daemon = named_daemon(state, deck_id).await?;
    let edits = roles
        .into_iter()
        .map(|role| dot_agent_deck::daemon_protocol::RoleCommandEdit {
            name: role.name,
            command: role.command,
            agent: role.agent,
        })
        .collect();
    // The deck's refusal as it composed it, code first (`stale-revision: …`),
    // so the editor can word it by its code.
    let write = async {
        daemon
            .client
            .set_project_role_commands(path, orchestration, expected_revision, edits)
            .await
            .map_err(|error| match error {
                dot_agent_deck::daemon_client::ClientError::Server(refusal) => refusal,
                other => other.to_string(),
            })
    };
    let answer = crate::daemon_bridge::bounded_reply("SetProjectRoleCommands", write).await?;
    role_commands_answer(match answer {
        GatedQuery::Answered(view) => {
            GatedQuery::Answered(view.map(|view| review_from_view!(&view)))
        }
        GatedQuery::Unsupported => GatedQuery::Unsupported,
    })
}

/// What a role-commands save answers the webview: the review of the new text,
/// [`ROLE_COMMANDS_SAVED_UNREAD`] for a write the deck could not read back,
/// or the read-only sentence for a deck that cannot write project config.
fn role_commands_answer(
    answer: GatedQuery<Option<DesktopProjectTrustView>>,
) -> Result<DesktopProjectTrust, String> {
    match answer {
        GatedQuery::Answered(Some(review)) => Ok(DesktopProjectTrust::Review(review)),
        GatedQuery::Answered(None) => Err(format!(
            "{ROLE_COMMANDS_SAVED_UNREAD}: the deck wrote the file but could not read it back"
        )),
        GatedQuery::Unsupported => Ok(DesktopProjectTrust::Unsupported {
            reason: ROLE_COMMANDS_UNSUPPORTED.to_string(),
        }),
    }
}

/// Issue #824: whether the deck `deck_id` names can write a project's role
/// commands — `None` when it can, the sentence the editor shows when it
/// cannot. Asks the deck for nothing but its capabilities.
#[tauri::command]
pub(crate) async fn desktop_project_role_commands_support(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<Option<String>, String> {
    crate::ensure_main_webview(&webview)?;
    project_role_commands_support_on(&state, &deck_id).await
}

/// Issue #824: write `roles`' commands into `orchestration` of the project
/// in `path` on the deck `deck_id` names, from the config the editor read at
/// `expected_revision`. The deck keeps every comment and refuses, writing
/// nothing, when the file changed since (`stale-revision`), when the
/// orchestration's current text is not approved (`not-approved`), and for the
/// other codes the role-commands editor words. On success the answer is the
/// review of the new text, which the editor offers to approve; a write whose
/// new text the deck could not read back answers
/// [`ROLE_COMMANDS_SAVED_UNREAD`]. Withheld from a
/// deck that does not advertise `project-role-commands`, which answers
/// [`DesktopProjectTrust::Unsupported`] with nothing sent.
#[tauri::command]
pub(crate) async fn desktop_set_project_role_commands(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    path: String,
    orchestration: String,
    expected_revision: String,
    roles: Vec<DesktopRoleCommandEdit>,
) -> Result<DesktopProjectTrust, String> {
    crate::ensure_main_webview(&webview)?;
    set_project_role_commands_on(
        &state,
        &deck_id,
        &path,
        &orchestration,
        &expected_revision,
        roles,
    )
    .await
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
/// the same number can name another one) — its review's **Deny**, `Esc` or voice's `close`. The deck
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

    /// Issue #824 (Qodo). Scenario: the deck answers a role-commands save `ok`
    /// with no view — it wrote the file but could not read it back. The
    /// webview gets the `saved-unread` code, which the editor words as saved
    /// (`desktop/src/lib/roleCommands.ts` carries the same code), never a
    /// refusal.
    #[test]
    fn a_save_the_deck_could_not_read_back_answers_saved_unread() {
        let answer = role_commands_answer(GatedQuery::Answered(None));
        let error = answer.expect_err("not a review");
        assert!(
            error.starts_with(&format!("{ROLE_COMMANDS_SAVED_UNREAD}:")),
            "{error}"
        );
        let editor = include_str!("../../src/lib/roleCommands.ts");
        assert!(
            editor.contains(&format!("\"{ROLE_COMMANDS_SAVED_UNREAD}\"")),
            "roleCommands.ts must carry the code {ROLE_COMMANDS_SAVED_UNREAD:?}"
        );
        assert!(matches!(
            role_commands_answer(GatedQuery::Unsupported),
            Ok(DesktopProjectTrust::Unsupported { .. })
        ));
    }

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
            ("start label", dot_agent_deck::trust_prompt::START_LABEL),
            ("start = true", dot_agent_deck::trust_prompt::START_TRUE),
            ("start = false", dot_agent_deck::trust_prompt::START_FALSE),
            ("clear label", dot_agent_deck::trust_prompt::CLEAR_LABEL),
            ("clear = true", dot_agent_deck::trust_prompt::CLEAR_TRUE),
            ("clear = false", dot_agent_deck::trust_prompt::CLEAR_FALSE),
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

    /// Issue #2330: the three sentences a request's review leaves behind are
    /// the TUI's status lines. `projectTrust.ts` writes each as a template
    /// literal over `orchestration` and `askedBy`, so the TUI's sentence with
    /// those placeholders put in must appear there verbatim; the key guard is
    /// the TUI's too.
    #[test]
    fn a_requests_notices_use_the_tui_status_lines() {
        let words = include_str!("../../src/lib/projectTrust.ts");
        let (name, asker) = ("${orchestration}", "${askedBy}");
        for (what, sentence) in [
            (
                "approved",
                dot_agent_deck::trust_prompt::request_approved_message(name, asker),
            ),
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
            roles: vec![
                role("orchestrator", true, true, None),
                role("coder", false, false, Some(FakeChange)),
            ],
            removed_roles: Vec::new(),
            digest: "ab".into(),
            config_revision: Some("fnv1a128-01".into()),
        };
        let shown = review_from_view!(&view);
        assert_eq!(shown.config_revision.as_deref(), Some("fnv1a128-01"));
        assert!(shown.roles[0].start && shown.roles[0].clear);
        assert!(!shown.roles[1].start && !shown.roles[1].clear);
        assert_eq!(shown.roles[1].change.as_deref(), Some("changed"));
        let json = serde_json::to_value(DesktopProjectTrust::Review(shown)).unwrap();
        assert_eq!(json["configRevision"], "fnv1a128-01");
        assert_eq!(json["roles"][1]["start"], false);
        assert_eq!(json["roles"][1]["clear"], false);
        assert_eq!(json["roles"][0]["start"], true);
        assert_eq!(json["roles"][0]["edit"]["name"], "orchestrator");
        assert_eq!(json["roles"][0]["edit"]["command"], "cat");
    }

    /// Issue #824 review. Scenario: the role-commands editor is given each
    /// role's raw name and command beside the escaped twins the review shows.
    /// A tab and a literal backslash-t, which display the same, arrive apart;
    /// quotes arrive as written; a command with a line break, another control
    /// character or a text-direction character is not offered for editing;
    /// and a name with unusual characters arrives raw, so a save still names
    /// the role the config has.
    #[test]
    fn the_editor_gets_the_raw_text_the_review_escapes() {
        let tab = role_editable("planner", "claude\t--model sonnet");
        let literal = role_editable("planner", "claude\\t--model sonnet");
        assert_eq!(
            escape_control_and_bidi("claude\t--model sonnet"),
            escape_control_and_bidi("claude\\t--model sonnet"),
            "the display twins cannot tell them apart"
        );
        assert_eq!(tab.command.as_deref(), Some("claude\t--model sonnet"));
        assert_eq!(literal.command.as_deref(), Some("claude\\t--model sonnet"));
        assert_eq!(
            role_editable("coder", r#"sh -c 'echo "it is"'"#)
                .command
                .as_deref(),
            Some(r#"sh -c 'echo "it is"'"#)
        );
        for unshowable in ["first\nsecond", "a\rb", "a\u{1b}[2Jb", "a\u{202e}b", "a\0b"] {
            assert_eq!(
                role_editable("coder", unshowable).command,
                None,
                "{unshowable:?} is edited in the file"
            );
        }
        let unusual = role_editable("r\u{f4}le \"x\" \u{202e}y", "cat");
        assert_eq!(unusual.name, "r\u{f4}le \"x\" \u{202e}y");
        assert_eq!(unusual.command.as_deref(), Some("cat"));
        assert_eq!(role_editable("a\nb", "cat").command, None);

        let json = serde_json::to_value(&tab).unwrap();
        assert_eq!(json["name"], "planner");
        assert_eq!(json["command"], "claude\t--model sonnet");
        let json = serde_json::to_value(role_editable("notes", "a\nb")).unwrap();
        assert!(json.get("command").is_none(), "{json}");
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
