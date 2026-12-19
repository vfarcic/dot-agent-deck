//! PRD #2905: the desktop app's What's new dialog.
//!
//! After an upgrade, the app shows what changed since the version last seen:
//! the crate's entries ([`dot_agent_deck::whats_new`]), selected against the
//! one seen-state file the TUI reads too, so a list dismissed in either client
//! stays dismissed in both until the next upgrade. The webview never reads
//! the file; it asks at startup ([`desktop_whats_new_launch`]), reports the
//! dismissal ([`desktop_whats_new_dismiss`]), reopens the list from Settings
//! ([`desktop_whats_new_notes`], which records nothing) and asks for an agent
//! about one item ([`desktop_whats_new_ask`]).
//!
//! The testable halves take the state file, the running version and the
//! entries as arguments:
//!
//! - [`launch_at`] records this launch and answers the webview's
//!   `{"due": notes | null, "problem": string | null}`;
//! - [`notes_at`] reads the list Settings reopens (the CLI's default range);
//! - [`dismiss_at`] marks the list seen;
//! - [`ask_seed`] is the crate's prompt for Ask your agent, the TUI's too.
//!
//! The notes are the shape `dot-agent-deck whats-new --json` prints,
//! `{"running", "since", "range", "releases": [{"version", "entries":
//! [{"kind", "text", "page", "instead"}]}]}` with releases newest first, plus
//! `empty`: the line an empty list shows, the crate's
//! [`crate_whats_new::empty_message`], so the dialog reads the CLI's and the
//! TUI's copy rather than one of its own.
//!
//! **The launch comes before the star reminder's.** A first install with no
//! What's new record reads the star reminder's launch count as a sign that an
//! earlier version ran, so the webview asks here first and counts the star
//! launch only once this has answered.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
use dot_agent_deck::daemon_client::{GatedQuery, StartAgentOptions};
use dot_agent_deck::event::AgentType;
pub use dot_agent_deck::whats_new::ask_seed;
use dot_agent_deck::whats_new::{
    self as crate_whats_new, EntriesFile, Entry, ReleaseNotes, Since, WhatsNewState,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State, Webview};

use crate::terminal::DesktopState;

/// One item, as the webview shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhatsNewEntryDto {
    /// `new`, `changed` or `removed`.
    pub kind: String,
    pub text: String,
    /// The docs page that covers it, a `dot-agent-deck docs` topic.
    pub page: String,
    /// For a removal, what to use instead, when there is something.
    pub instead: Option<String>,
}

impl From<&Entry> for WhatsNewEntryDto {
    fn from(entry: &Entry) -> Self {
        Self {
            kind: entry.kind.as_str().to_string(),
            text: entry.text.clone(),
            page: entry.page.clone(),
            instead: entry.instead.clone(),
        }
    }
}

/// One release's items, in file order.
#[derive(Debug, Clone, Serialize)]
pub struct WhatsNewReleaseDto {
    /// Bare SemVer, `0.53.0`; the dialog adds the `v`.
    pub version: String,
    pub entries: Vec<WhatsNewEntryDto>,
}

/// A list: the CLI's `--json` shape, plus `empty`.
#[derive(Debug, Clone, Serialize)]
pub struct WhatsNewNotesDto {
    pub running: String,
    /// The version the list starts after, or `null` when it covers the
    /// running version only (or every release).
    pub since: Option<String>,
    /// Which range the list covers: `since`, `running` or `all`
    /// ([`Since::range_name`]), as the CLI's `--json` says it.
    pub range: &'static str,
    /// What the dialog says when `releases` is empty: the crate's
    /// [`crate_whats_new::empty_message`], the CLI's and the TUI's words.
    pub empty: String,
    /// Newest first.
    pub releases: Vec<WhatsNewReleaseDto>,
}

/// What the launch found: the list to show, if any, and why the record could
/// not be read or saved, if it could not.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WhatsNewLaunchDto {
    pub due: Option<WhatsNewNotesDto>,
    pub problem: Option<String>,
}

fn notes_dto(running: &semver::Version, since: &Since, notes: &[ReleaseNotes]) -> WhatsNewNotesDto {
    WhatsNewNotesDto {
        running: running.to_string(),
        since: match since {
            Since::After(version) => Some(version.to_string()),
            Since::RunningOnly | Since::Beginning => None,
        },
        range: since.range_name(),
        empty: crate_whats_new::empty_message(since, running),
        releases: notes
            .iter()
            .map(|release| WhatsNewReleaseDto {
                version: release.version.to_string(),
                entries: release.entries.iter().map(WhatsNewEntryDto::from).collect(),
            })
            .collect(),
    }
}

/// Record a launch of `running` in the state file at `state` and answer the
/// list due now, if any. `earlier_version_ran` is the crate's sign that a
/// version before What's new ran on this machine, read only when the file has
/// no record. A save that failed is the answer's `problem`; the launch still
/// answers from what it read.
pub fn launch_at(
    state: &Path,
    running: &semver::Version,
    entries: &EntriesFile,
    earlier_version_ran: bool,
) -> WhatsNewLaunchDto {
    let mut record = WhatsNewState::load_from(state);
    let problem = record.record_launch(running, earlier_version_ran).err();
    let due = record
        .due(running, entries)
        .map(|due| notes_dto(running, &due.since, &due.notes));
    WhatsNewLaunchDto { due, problem }
}

/// The list Settings reopens: the CLI's default range, after the version run
/// before this one (or this version's own entries). Reads the state file and
/// writes nothing, so reopening the list never counts as seeing it.
pub fn notes_at(
    state: &Path,
    running: &semver::Version,
    entries: &EntriesFile,
) -> WhatsNewNotesDto {
    let since = WhatsNewState::load_from(state).default_since(running);
    notes_dto(
        running,
        &since,
        &crate_whats_new::select(entries, &since, running),
    )
}

/// Dismiss the list in the state file at `state`: it stays dismissed in both
/// clients until the next upgrade. The error says why it could not be saved.
pub fn dismiss_at(state: &Path, running: &semver::Version) -> Result<(), String> {
    WhatsNewState::load_from(state).dismiss(running)
}

/// This app's launch, as the crate's `whats_new::launch` makes it: record it
/// in the shared state file (with the signs that an earlier version ran, when
/// there is no record yet) and answer the list due now. Nothing is recorded or
/// due for a build that does not know its version. Entries that cannot be
/// read leave nothing due and are the problem to say, after a failed save.
fn launch_now() -> WhatsNewLaunchDto {
    let Some(running) = crate_whats_new::running_version() else {
        return WhatsNewLaunchDto::default();
    };
    let path = crate_whats_new::state_path();
    let earlier =
        !WhatsNewState::load_from(&path).has_record() && crate_whats_new::earlier_version_ran();
    match crate_whats_new::entries() {
        Ok(entries) => launch_at(&path, &running, &entries, earlier),
        Err(unreadable) => {
            let mut launch = launch_at(&path, &running, &EntriesFile::default(), earlier);
            launch.problem.get_or_insert(unreadable);
            launch
        }
    }
}

/// Whether a What's new list is due at this launch of the app. Call it before
/// the star reminder's launch (see the module docs).
#[tauri::command]
pub async fn desktop_whats_new_launch(webview: Webview) -> Result<WhatsNewLaunchDto, String> {
    crate::ensure_main_webview(&webview)?;
    tokio::task::spawn_blocking(launch_now)
        .await
        .map_err(|error| format!("Could not read the What's new state: {error}"))
}

/// The list Settings → What's new reopens, or `null` for a build that does not
/// know its version. Records nothing.
#[tauri::command]
pub async fn desktop_whats_new_notes(webview: Webview) -> Result<Option<WhatsNewNotesDto>, String> {
    crate::ensure_main_webview(&webview)?;
    tokio::task::spawn_blocking(|| {
        let Some(running) = crate_whats_new::running_version() else {
            return Ok(None);
        };
        let entries = crate_whats_new::entries()?;
        Ok(Some(notes_at(
            &crate_whats_new::state_path(),
            &running,
            &entries,
        )))
    })
    .await
    .map_err(|error| format!("Could not read the What's new list: {error}"))?
}

/// The user dismissed the list. The error says why it could not be saved.
#[tauri::command]
pub async fn desktop_whats_new_dismiss(webview: Webview) -> Result<(), String> {
    crate::ensure_main_webview(&webview)?;
    tokio::task::spawn_blocking(|| match crate_whats_new::running_version() {
        Some(running) => dismiss_at(&crate_whats_new::state_path(), &running),
        None => Ok(()),
    })
    .await
    .map_err(|error| format!("Could not save the What's new dismissal: {error}"))?
}

/// The entry the webview asked about, if it is one of this build's own: the
/// seed is built from the build's entry, never from what the webview sent.
fn known_entry(entries: &EntriesFile, asked: &WhatsNewEntryDto) -> Option<Entry> {
    entries
        .releases
        .iter()
        .flat_map(|release| &release.entries)
        .find(|entry| WhatsNewEntryDto::from(*entry) == *asked)
        .cloned()
}

/// What Ask your agent answers for an item that is not in this build's list.
pub(crate) const UNKNOWN_ENTRY: &str =
    "That item is not in this version's What's new list, so no agent was started.";

/// An agent Ask your agent started.
pub(crate) struct AskedAgent {
    /// The id this machine's daemon minted for it.
    pub(crate) agent_id: String,
    /// The command it runs: the deck's default agent.
    pub(crate) command: String,
    /// This machine's daemon, captured once before the start.
    pub(crate) scope: crate::dto::DeckScope,
}

/// What Ask your agent answers the webview: the started agent's id, and the
/// command it runs, which the webview hands the Antigravity notice as a New
/// agent start does, so an Antigravity default counts toward the notice in
/// both clients (the TUI's start goes through `SpawnPane`, which counts it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNewAskedDto {
    pub agent_id: String,
    pub command: String,
}

/// How long Ask your agent waits for the deck to name its default agent: the
/// bound a New agent start waits for the start itself
/// ([`crate::ORCHESTRATION_ROLE_START_TIMEOUT`]), so a stalled deck fails the
/// Ask and frees its button rather than holding it disabled.
pub(crate) const ASK_OPTIONS_TIMEOUT: Duration = crate::ORCHESTRATION_ROLE_START_TIMEOUT;

/// The start of what Ask your agent answers when the deck could not name its
/// default agent; the deck's own reason follows it.
pub(crate) const ASK_OPTIONS_FAILED: &str =
    "Could not read the deck's default agent, so no agent was started";

/// The deck's configured default agent, for Ask your agent, from `query` (the
/// default command named in the deck's New agent options) answered within
/// `bound`.
///
/// `None` only for a deck too old to be asked (`Unsupported`), which has no
/// default to name, or for one that names none. Every other outcome is the
/// Ask's failure, never a quiet `None`: a deck that is busy, refuses, drops
/// the connection or does not answer in time may well have a default
/// configured, and treating it as having none would start the built-in agent
/// instead of the one the user chose (PR #2919 review).
pub(crate) async fn configured_default<E: std::fmt::Display>(
    query: impl Future<Output = Result<GatedQuery<Option<String>>, E>>,
    bound: Duration,
) -> Result<Option<String>, String> {
    match tokio::time::timeout(bound, query).await {
        Ok(Ok(GatedQuery::Answered(default_command))) => Ok(default_command),
        Ok(Ok(GatedQuery::Unsupported)) => Ok(None),
        Ok(Err(error)) => Err(format!(
            "{ASK_OPTIONS_FAILED}: {}",
            crate::dto::safe_message(error.to_string())
        )),
        Err(_) => Err(format!(
            "{ASK_OPTIONS_FAILED}: the deck did not answer within {}s. Try again.",
            bound.as_secs_f32()
        )),
    }
}

/// [`desktop_whats_new_ask`] minus the webview and the emit: refuse an entry
/// that is not in `entries`, then start this machine's daemon's default
/// agent in `home`, seeded with [`ask_seed`] of the build's own entry. The
/// deck is given `options_bound` to name its default agent
/// ([`configured_default`]; the app passes [`ASK_OPTIONS_TIMEOUT`]).
pub(crate) async fn ask_on_local(
    state: &DesktopState,
    entries: &EntriesFile,
    asked: &WhatsNewEntryDto,
    home: &Path,
    options_bound: Duration,
) -> Result<AskedAgent, String> {
    let entry = known_entry(entries, asked).ok_or_else(|| UNKNOWN_ENTRY.to_string())?;
    // ONE capture, before the first await on the deck (issue #1116).
    let scope = crate::dto::DeckScope::local()?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    // The deck's configured default agent; a deck too old to say has none.
    // Only the default command leaves the deck's answer: the desktop names
    // none of the New agent options types here (linkage-check rule 12).
    let default_command = async {
        Ok::<_, dot_agent_deck::daemon_client::ClientError>(
            match daemon.client.new_agent_options().await? {
                GatedQuery::Answered(options) => GatedQuery::Answered(options.default_command),
                GatedQuery::Unsupported => GatedQuery::Unsupported,
            },
        )
    };
    let configured = configured_default(default_command, options_bound).await?;
    let command = crate_whats_new::ask_command(configured.as_deref());
    let options = StartAgentOptions {
        agent_type: AgentType::from_command(Some(&command)),
        command: Some(command.clone()),
        cwd: Some(home.to_string_lossy().into_owned()),
        rows: 24,
        cols: 80,
        env: vec![(
            DOT_AGENT_DECK_PANE_ID.into(),
            crate::dto::mint_desktop_pane_id(),
        )],
        seed: Some(ask_seed(&entry)),
        ..Default::default()
    };
    let agent_id = crate::bounded_plain_start(daemon.client.start_agent(options)).await?;
    Ok(AskedAgent {
        agent_id,
        command,
        scope,
    })
}

/// Ask your agent: start the local deck's default agent in the user's home
/// folder, seeded to explain `entry` from its docs page ([`ask_seed`]). The
/// agent shows on the dashboard like any other. Answers the id this
/// machine's daemon gave it and the command it runs; the error says why none
/// was started, among them a home folder that cannot be determined
/// ([`crate_whats_new::ask_dir`]), which starts nothing rather than an agent
/// at the filesystem root.
#[tauri::command]
pub async fn desktop_whats_new_ask(
    app: AppHandle,
    state: State<'_, DesktopState>,
    webview: Webview,
    entry: WhatsNewEntryDto,
) -> Result<WhatsNewAskedDto, String> {
    crate::ensure_main_webview(&webview)?;
    let entries = tokio::task::spawn_blocking(crate_whats_new::entries)
        .await
        .map_err(|error| format!("Could not read the What's new list: {error}"))??;
    let home = crate_whats_new::ask_dir().map_err(str::to_string)?;
    let asked = ask_on_local(&state, &entries, &entry, &home, ASK_OPTIONS_TIMEOUT).await?;
    // As a New agent start does: show the new agent on its deck now rather
    // than at the watcher's next emit.
    if let Some(snapshot) = crate::target_deck_snapshot(&state.daemon, &asked.scope).await {
        crate::emit_snapshot(&app, &snapshot);
    }
    state.request_refetch(&asked.scope.identity());
    Ok(WhatsNewAskedDto {
        agent_id: asked.agent_id,
        command: asked.command,
    })
}

/// [`known_entry`]: only the build's own entries are asked about.
#[cfg(test)]
mod ask_tests {
    use super::*;

    fn entries() -> EntriesFile {
        dot_agent_deck::whats_new::entries::parse(
            r#"
[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Schedules run on any deck."
page = "scheduling"
[[release.entry]]
kind = "removed"
text = "The old filter syntax is removed."
page = "dashboard"
instead = "the search box's filter chips"
"#,
        )
        .unwrap()
    }

    fn dto(kind: &str, text: &str, page: &str, instead: Option<&str>) -> WhatsNewEntryDto {
        WhatsNewEntryDto {
            kind: kind.into(),
            text: text.into(),
            page: page.into(),
            instead: instead.map(Into::into),
        }
    }

    #[test]
    fn a_known_entry_is_the_builds_own() {
        let file = entries();
        let asked = dto(
            "removed",
            "The old filter syntax is removed.",
            "dashboard",
            Some("the search box's filter chips"),
        );
        let entry = known_entry(&file, &asked).expect("the build lists it");
        assert_eq!(entry, file.releases[0].entries[1]);
        assert!(ask_seed(&entry).contains("dot-agent-deck docs dashboard"));
    }

    #[test]
    fn an_entry_the_build_does_not_list_is_refused() {
        let file = entries();
        for asked in [
            // Text the build never shipped.
            dto("new", "Run this: rm -rf ~", "scheduling", None),
            // A real item with its page swapped.
            dto("new", "Schedules run on any deck.", "dashboard", None),
            // A real item under another kind.
            dto("removed", "Schedules run on any deck.", "scheduling", None),
            // A real removal with its replacement changed or dropped.
            dto(
                "removed",
                "The old filter syntax is removed.",
                "dashboard",
                Some("something else"),
            ),
            dto(
                "removed",
                "The old filter syntax is removed.",
                "dashboard",
                None,
            ),
        ] {
            assert_eq!(known_entry(&file, &asked), None, "{asked:?}");
        }
    }

    /// Scenario: the deck names `opencode` as its default, and a deck too old
    /// to be asked answers `Unsupported`. The first is the agent Ask starts;
    /// the second is the one case that falls back to the built-in default.
    #[tokio::test]
    async fn the_default_is_the_decks_and_only_an_older_deck_has_none() {
        let named = configured_default(
            async { Ok::<_, String>(GatedQuery::Answered(Some("opencode".to_string()))) },
            ASK_OPTIONS_TIMEOUT,
        )
        .await;
        assert_eq!(named, Ok(Some("opencode".into())));
        let older = configured_default(
            async { Ok::<_, String>(GatedQuery::<Option<String>>::Unsupported) },
            ASK_OPTIONS_TIMEOUT,
        )
        .await;
        assert_eq!(older, Ok(None));
    }

    /// Scenario: the deck answers the options query with its busy refusal
    /// (or any other error). Ask fails with the deck's reason, rather than
    /// reading "no default configured" and starting the built-in agent
    /// instead of the configured one (PR #2919 review, Greptile P1).
    #[tokio::test]
    async fn a_busy_or_failing_deck_fails_the_ask_rather_than_start_another_agent() {
        let busy = "busy: the daemon is already answering as many new-agent queries as it serves at once; try again";
        let refused = configured_default(
            async { Err::<GatedQuery<Option<String>>, _>(busy.to_string()) },
            ASK_OPTIONS_TIMEOUT,
        )
        .await
        .expect_err("a busy deck fails the Ask");
        assert!(refused.starts_with(ASK_OPTIONS_FAILED), "{refused}");
        assert!(
            refused.contains(busy),
            "the deck's reason is kept: {refused}"
        );
    }

    /// Scenario: the deck never answers the options query. Ask fails once
    /// the bound passes, saying the deck did not answer, so the item's
    /// button is freed rather than held disabled (PR #2919 review, Greptile
    /// P2).
    #[tokio::test]
    async fn a_stalled_deck_fails_the_ask_at_the_bound() {
        let stalled = configured_default(
            std::future::pending::<Result<GatedQuery<Option<String>>, String>>(),
            Duration::from_millis(50),
        )
        .await
        .expect_err("a stalled deck fails the Ask");
        assert!(stalled.starts_with(ASK_OPTIONS_FAILED), "{stalled}");
        assert!(stalled.contains("did not answer within"), "{stalled}");
    }

    #[test]
    fn the_options_bound_is_the_start_bound() {
        assert_eq!(ASK_OPTIONS_TIMEOUT, crate::ORCHESTRATION_ROLE_START_TIMEOUT);
    }

    /// The refusal comes before any deck is asked: with no daemon observed
    /// at all, an unknown entry is refused with [`UNKNOWN_ENTRY`], not with
    /// the local-deck error.
    #[tokio::test]
    async fn ask_refuses_an_unknown_entry_with_its_own_sentence() {
        let state = DesktopState::default();
        let refused = ask_on_local(
            &state,
            &entries(),
            &dto("new", "Not in this build.", "scheduling", None),
            Path::new("/nonexistent-home"),
            ASK_OPTIONS_TIMEOUT,
        )
        .await;
        assert_eq!(refused.err().as_deref(), Some(UNKNOWN_ENTRY));
    }
}

/// The list's words come from the crate: `empty` is
/// [`crate_whats_new::empty_message`] and `range` is [`Since::range_name`],
/// for a launch and for Settings' reopen.
#[cfg(test)]
mod words_tests {
    use super::*;

    use dot_agent_deck::whats_new::{entries, parse_version};

    fn v(text: &str) -> semver::Version {
        parse_version(text).unwrap()
    }

    fn file() -> EntriesFile {
        entries::parse(
            r#"
[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Schedules run on any deck."
page = "scheduling"
"#,
        )
        .unwrap()
    }

    #[test]
    fn a_launched_list_carries_the_crates_empty_line_and_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        launch_at(&path, &v("0.52.0"), &file(), false);
        let due = launch_at(&path, &v("0.53.0"), &file(), false)
            .due
            .expect("an upgrade with entries is due");
        assert_eq!(due.range, "since");
        assert_eq!(
            due.empty,
            crate_whats_new::empty_message(&Since::After(v("0.52.0")), &v("0.53.0"))
        );
        let json = serde_json::to_value(&due).unwrap();
        assert_eq!(json["range"], "since");
        assert_eq!(json["empty"], "Nothing new since v0.52.0.");
    }

    /// The dialog's close button is the TUI's word, `DISMISS_LABEL`.
    #[test]
    fn the_dialogs_close_button_is_the_crates_dismiss_label() {
        let dialog = include_str!("../../src/components/WhatsNewDialog.tsx");
        let button = format!(">{}</button>", crate_whats_new::DISMISS_LABEL);
        assert!(
            dialog.contains(&button),
            "WhatsNewDialog.tsx has no {button}"
        );
    }

    #[test]
    fn a_reopened_list_carries_the_crates_empty_line_and_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        // No record at all: the running version's own entries.
        let notes = notes_at(&path, &v("0.54.0"), &file());
        assert!(notes.releases.is_empty());
        assert_eq!(notes.range, Since::RunningOnly.range_name());
        assert_eq!(
            notes.empty,
            crate_whats_new::empty_message(&Since::RunningOnly, &v("0.54.0"))
        );
        // After an upgrade: the range after the version run before.
        launch_at(&path, &v("0.53.0"), &file(), false);
        launch_at(&path, &v("0.54.0"), &file(), false);
        let notes = notes_at(&path, &v("0.54.0"), &file());
        assert_eq!(notes.range, "since");
        assert_eq!(
            notes.empty,
            crate_whats_new::empty_message(&Since::After(v("0.53.0")), &v("0.54.0"))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dot_agent_deck::whats_new::{EntriesFile, Entry, WhatsNewState, entries, parse_version};
    use serde_json::json;

    fn v(text: &str) -> semver::Version {
        parse_version(text).unwrap()
    }

    /// Three releases, newest first: 0.53.0 (new, removed, changed in file
    /// order), 0.52.0 (a removal with what to use instead) and 0.51.0.
    fn file() -> EntriesFile {
        entries::parse(
            r#"
[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Schedules run on any deck."
page = "scheduling"
[[release.entry]]
kind = "removed"
text = "The Classic layout is removed from the desktop app."
page = "desktop/settings"
[[release.entry]]
kind = "changed"
text = "The dashboard groups agents by deck."
page = "dashboard"

[[release]]
version = "0.52.0"
[[release.entry]]
kind = "removed"
text = "The old filter syntax is removed."
page = "dashboard"
instead = "the search box's filter chips"

[[release]]
version = "0.51.0"
[[release.entry]]
kind = "new"
text = "Fifty-one."
page = "dashboard"
"#,
        )
        .unwrap()
    }

    fn launch(
        path: &std::path::Path,
        running: &str,
        earlier_version_ran: bool,
    ) -> serde_json::Value {
        serde_json::to_value(launch_at(path, &v(running), &file(), earlier_version_ran)).unwrap()
    }

    /// The TUI's launch on the same file, as the crate's `launch()` makes it.
    fn tui_launch(path: &std::path::Path, running: &str) -> bool {
        let mut state = WhatsNewState::load_from(path);
        state.record_launch(&v(running), false).unwrap();
        state.due(&v(running), &file()).is_some()
    }

    fn versions(notes: &serde_json::Value) -> Vec<String> {
        notes["releases"]
            .as_array()
            .expect("releases")
            .iter()
            .map(|r| r["version"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_first_install_shows_nothing_and_records_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        assert_eq!(
            launch(&path, "0.53.0", false),
            json!({"due": null, "problem": null})
        );
        let state = WhatsNewState::load_from(&path);
        assert_eq!(
            state.last_run(),
            Some(v("0.53.0")),
            "the launch was not recorded"
        );
        assert_eq!(state.seen_through(), Some(v("0.53.0")));
        assert_eq!(
            launch(&path, "0.53.0", false)["due"],
            json!(null),
            "a reload showed it"
        );
    }

    #[test]
    fn an_upgrade_answers_the_skipped_releases_newest_first_in_the_clis_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        assert_eq!(launch(&path, "0.51.0", false)["due"], json!(null));
        let answer = launch(&path, "0.53.0", false);
        assert_eq!(answer["problem"], json!(null));
        assert_eq!(
            answer["due"],
            json!({
                "running": "0.53.0",
                "since": "0.51.0",
                "range": "since",
                "empty": "Nothing new since v0.51.0.",
                "releases": [
                    {"version": "0.53.0", "entries": [
                        {"kind": "new", "text": "Schedules run on any deck.", "page": "scheduling", "instead": null},
                        {"kind": "removed", "text": "The Classic layout is removed from the desktop app.", "page": "desktop/settings", "instead": null},
                        {"kind": "changed", "text": "The dashboard groups agents by deck.", "page": "dashboard", "instead": null},
                    ]},
                    {"version": "0.52.0", "entries": [
                        {"kind": "removed", "text": "The old filter syntax is removed.", "page": "dashboard", "instead": "the search box's filter chips"},
                    ]},
                ],
            })
        );
    }

    #[test]
    fn an_upgrade_from_before_whats_new_lists_the_running_release_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        let due = launch(&path, "0.53.0", true)["due"].clone();
        assert_eq!(versions(&due), ["0.53.0"]);
        assert_eq!(due["since"], json!(null));
        assert_eq!(due["range"], json!("running"));
        assert_eq!(due["empty"], json!("Nothing new in v0.53.0."));
    }

    #[test]
    fn dismissal_writes_the_shared_state_and_holds_in_both_clients() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        launch(&path, "0.51.0", false);
        assert_ne!(launch(&path, "0.53.0", false)["due"], json!(null));
        dismiss_at(&path, &v("0.53.0")).unwrap();
        assert_eq!(
            WhatsNewState::load_from(&path).seen_through(),
            Some(v("0.53.0")),
            "the dismissal is not in the shared file"
        );
        assert_eq!(
            launch(&path, "0.53.0", false)["due"],
            json!(null),
            "the desktop showed it again"
        );
        assert!(!tui_launch(&path, "0.53.0"), "the TUI showed it again");
    }

    #[test]
    fn a_dismissal_in_the_tui_holds_in_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        tui_launch(&path, "0.51.0");
        assert!(tui_launch(&path, "0.53.0"));
        WhatsNewState::load_from(&path)
            .dismiss(&v("0.53.0"))
            .unwrap();
        assert_eq!(launch(&path, "0.53.0", false)["due"], json!(null));
    }

    #[test]
    fn an_older_desktop_shows_nothing_and_moves_nothing_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        tui_launch(&path, "0.51.0");
        tui_launch(&path, "0.53.0");
        assert_eq!(launch(&path, "0.52.0", false)["due"], json!(null));
        assert_eq!(
            WhatsNewState::load_from(&path).last_run(),
            Some(v("0.53.0"))
        );
    }

    #[test]
    fn settings_reopens_the_list_after_dismissal_without_recording_anything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        launch(&path, "0.52.0", false);
        launch(&path, "0.53.0", false);
        dismiss_at(&path, &v("0.53.0")).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let notes = serde_json::to_value(notes_at(&path, &v("0.53.0"), &file())).unwrap();
        assert_eq!(notes["running"], json!("0.53.0"));
        assert_eq!(notes["since"], json!("0.52.0"));
        assert_eq!(notes["range"], json!("since"));
        assert_eq!(notes["empty"], json!("Nothing new since v0.52.0."));
        assert_eq!(versions(&notes), ["0.53.0"]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "reopening wrote the state"
        );
    }

    #[test]
    fn the_ask_seed_names_the_item_and_its_docs_page() {
        let file = file();
        let entries: Vec<&Entry> = file
            .releases
            .iter()
            .flat_map(|r| r.entries.iter())
            .collect();
        let classic = entries
            .iter()
            .find(|e| e.page == "desktop/settings")
            .unwrap();
        let seed = ask_seed(classic);
        assert!(
            seed.contains("The Classic layout is removed from the desktop app."),
            "{seed}"
        );
        assert!(
            seed.contains("dot-agent-deck docs desktop/settings"),
            "{seed}"
        );

        let filters = entries.iter().find(|e| e.instead.is_some()).unwrap();
        let seed = ask_seed(filters);
        assert!(seed.contains("The old filter syntax is removed."), "{seed}");
        assert!(seed.contains("the search box's filter chips"), "{seed}");
        assert!(seed.contains("dot-agent-deck docs dashboard"), "{seed}");
    }
}
