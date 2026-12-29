//! PRD #2662 M9d: **Add a deck** in a Kubernetes cluster, as the desktop app
//! runs it, and the readiness lines of a cluster deck's section.
//!
//! Every field, check, step and word is the shared library's
//! ([`dot_agent_deck::cluster_setup`]), which the TUI draws too: these
//! commands only carry it to the webview and back. What runs `kubectl` or
//! `helm` blocks, so each command runs it on a blocking thread, never on the
//! one that answers the webview.
//!
//! Nothing here keeps state between calls except the one-install-at-a-time
//! guard: the webview sends the form as the user typed it, and every value in
//! it goes through the form's own checks before anything runs. A value that
//! looks like a credential is refused by those checks, never repeated in a
//! refusal, and named in [`Review::hidden`] so the webview stops showing it.
//! No kubeconfig path reaches the webview that the user did not type.
//!
//! PRD #2662 M9e: **Remove deck**, **Upgrade** and **Change credentials** of
//! a deck in a cluster ([`dot_agent_deck::cluster_setup::manage`]): the
//! question a person confirms, and the work once they did. The webview names
//! a deck by its selection, never by a name or an address.

use std::sync::atomic::{AtomicBool, Ordering};

use dot_agent_deck::cluster_deck_cli::Report;
use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, default_path};
use dot_agent_deck::cluster_setup::form::{
    self, Contexts, CredentialInput, Field, Refusal, SetupForm,
};
use dot_agent_deck::cluster_setup::install::{
    self, InstallButton, InstallRequest, Outcome, Progress, ShownCommand,
};
use dot_agent_deck::cluster_setup::manage;
use dot_agent_deck::cluster_setup::readiness::{self, Readiness};
use dot_agent_deck::cluster_setup::tools::{Tool, ToolState};
use dot_agent_deck::cluster_setup::{self as setup, FoundDeck};
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::deck_list::shown_field;
use dot_agent_deck::substrate::check::PieceState;
use dot_agent_deck::substrate::credential_list::typed_reference;
use dot_agent_deck::substrate::repository::holds_credential;
use dot_agent_deck::untrusted_text::escape_control_and_bidi;
use serde::{Deserialize, Serialize};
use tauri::Webview;
use tauri::ipc::Channel;

/// One tool as the settings screen shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolDto {
    pub state: ToolState,
    pub usable: bool,
    /// What to do about it, when it stops something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The line shown when it is ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
}

impl ToolDto {
    fn of(tool: Tool, state: ToolState) -> Self {
        Self {
            usable: state.usable(),
            problem: tool.problem(&state),
            found: tool.found_line(&state),
            state,
        }
    }
}

/// The settings screen's main button.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ButtonDto {
    pub button: InstallButton,
    pub label: &'static str,
}

impl From<InstallButton> for ButtonDto {
    fn from(button: InstallButton) -> Self {
        Self {
            button,
            label: button.label(),
        }
    }
}

/// Whether this computer has `kubectl` and `helm`, and the button before any
/// check ran.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Tools {
    pub kubectl: ToolDto,
    pub helm: ToolDto,
    pub install: ButtonDto,
}

fn tools_now() -> Tools {
    let kubectl = Tool::Kubectl.state();
    let helm = Tool::Helm.state();
    Tools {
        install: install::install_button(None, &helm).into(),
        kubectl: ToolDto::of(Tool::Kubectl, kubectl),
        helm: ToolDto::of(Tool::Helm, helm),
    }
}

/// What the form's fields are refused for, and which of them hold a value
/// that looks like a credential, which the webview stops showing.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Review {
    /// What stops Check.
    pub check: Vec<Refusal>,
    /// What stops Install.
    pub install: Vec<Refusal>,
    pub hidden: Hidden,
}

/// The fields whose value looks like a credential.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Hidden {
    pub fields: Vec<Field>,
    /// Credential rows, counted from 0, whose purpose does.
    pub purposes: Vec<usize>,
    /// Credential rows whose Secret does.
    pub secrets: Vec<usize>,
}

/// [`Review`] of `form`.
pub(crate) fn review(form: &SetupForm) -> Review {
    let mut hidden = Hidden::default();
    for (field, value) in [
        (Field::Kubeconfig, &form.kubeconfig),
        (Field::Cluster, &form.context),
        (Field::Namespace, &form.namespace),
        (Field::Name, &form.name),
        (Field::Cpu, &form.cpu),
        (Field::Memory, &form.memory),
        (Field::StorageClass, &form.storage_class),
    ] {
        if holds_credential(value) {
            hidden.fields.push(field);
        }
    }
    for (i, row) in form.credentials.iter().enumerate() {
        if holds_credential(&row.purpose) {
            hidden.purposes.push(i);
        }
        if holds_credential(&row.secret) {
            hidden.secrets.push(i);
        }
    }
    Review {
        check: form.check_refusals(),
        install: form.install_refusals(),
        hidden,
    }
}

/// One line of the cluster check, or of a deck's readiness, as the webview
/// shows it: the CLI's mark, its title and its words, escaped.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LineDto {
    pub title: String,
    /// `pass`, `fail`, `skipped`, `info` or `warn`.
    pub state: &'static str,
    pub mark: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

fn state_word(state: PieceState) -> &'static str {
    match state {
        PieceState::Pass => "pass",
        PieceState::Fail => "fail",
        PieceState::Skipped => "skipped",
        PieceState::Info | PieceState::Unknown => "info",
        PieceState::Warn => "warn",
    }
}

fn line(title: &str, state: PieceState, message: &str, remedy: Option<&str>) -> LineDto {
    LineDto {
        title: escape_control_and_bidi(title),
        state: state_word(state),
        mark: dot_agent_deck::substrate::piece_mark(state),
        message: escape_control_and_bidi(message),
        remedy: remedy.map(escape_control_and_bidi),
    }
}

fn report_lines(report: &Report) -> Vec<LineDto> {
    report
        .lines
        .iter()
        .map(|l| line(l.title, l.state, &l.message, l.remedy.as_deref()))
        .collect()
}

/// What **Check** answered.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum CheckAnswer {
    /// A field stops the check; nothing ran.
    Refused { refusals: Vec<Refusal> },
    /// The check could not run, and why.
    Failed { why: String },
    /// Its lines, and the button they leave.
    Checked {
        lines: Vec<LineDto>,
        install: ButtonDto,
    },
}

fn check_now(form: &SetupForm) -> CheckAnswer {
    let options = match form.check_options(false) {
        Ok(options) => options,
        Err(refusals) => return CheckAnswer::Refused { refusals },
    };
    match dot_agent_deck::cluster_deck_cli::check::run(&options) {
        Ok(report) => CheckAnswer::Checked {
            install: install::install_button(Some(&report), &Tool::Helm.state()).into(),
            lines: report_lines(&report),
        },
        Err(why) => CheckAnswer::Failed {
            why: escape_control_and_bidi(&why),
        },
    }
}

/// A deck the cluster holds, as the webview lists it: no kubeconfig path.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FoundDto {
    pub name: String,
    pub namespace: String,
    pub id: String,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub here: Option<String>,
    /// Whether **Add** can register it.
    pub addable: bool,
}

impl From<&FoundDeck> for FoundDto {
    fn from(deck: &FoundDeck) -> Self {
        Self {
            name: shown_field(&deck.name),
            namespace: shown_field(&deck.namespace),
            id: escape_control_and_bidi(&deck.id),
            running: deck.running,
            here: deck.here.as_deref().map(shown_field),
            addable: deck.entry.is_some(),
        }
    }
}

/// What a search of the cluster found.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FoundList {
    pub decks: Vec<FoundDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
}

impl From<setup::Found> for FoundList {
    fn from(found: setup::Found) -> Self {
        Self {
            decks: found.decks.iter().map(FoundDto::from).collect(),
            unread: found.unread.as_deref().map(escape_control_and_bidi),
        }
    }
}

/// A deck now on this computer: its name as it is shown, and the id the
/// Daemon selector names it by, which is what looks it up.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddedDeck {
    pub name: String,
    pub selection: String,
}

fn added(entry: &ClusterDeckEntry) -> AddedDeck {
    AddedDeck {
        name: shown_field(&entry.name),
        selection: crate::cluster_decks::ClusterDeckId::of(entry)
            .as_str()
            .to_string(),
    }
}

/// **Show the command**'s screen, as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShownDto {
    pub helm: String,
    pub values_file: String,
    pub values: String,
    pub add: String,
    pub owner: String,
    /// What to do with what the commands hide, when they hide something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<String>,
}

impl From<ShownCommand> for ShownDto {
    /// Escaped for display: a context or a path the registry accepted may
    /// still hold a direction mark.
    fn from(shown: ShownCommand) -> Self {
        Self {
            helm: escape_control_and_bidi(&shown.helm),
            values_file: dot_agent_deck::cluster_deck_cli::shown_value(
                &shown.values_file.to_string_lossy(),
            ),
            values: shown
                .values
                .lines()
                .map(escape_control_and_bidi)
                .collect::<Vec<_>>()
                .join("\n"),
            add: escape_control_and_bidi(&shown.add),
            owner: escape_control_and_bidi(&shown.owner),
            hidden: shown.hidden,
        }
    }
}

/// How an install ended.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub(crate) enum Installed {
    Added { deck: AddedDeck },
    Shown { shown: ShownDto },
}

/// Set while an install runs: the screen runs one at a time.
static INSTALLING: AtomicBool = AtomicBool::new(false);

/// The webview's words while another install runs.
const ALREADY_INSTALLING: &str = "Another install from this app is still running: wait for it to finish, then press Install again.";

/// A deck's readiness, as its section and the Added screen show it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReadinessDto {
    pub ready: bool,
    /// Whether the check could be asked at all.
    pub checked: bool,
    pub headline: String,
    pub lines: Vec<LineDto>,
    /// Who does the Substrate owner's step, and the command that prints it,
    /// when that is what is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

pub(crate) fn readiness_dto(
    readiness: &Readiness,
    deck: Option<&ClusterDeckEntry>,
) -> ReadinessDto {
    let (lines, owner) = match readiness {
        Readiness::Waiting { owner_step, lines } => (
            lines
                .iter()
                .map(|l| line(&l.title, l.state, &l.message, l.remedy.as_deref()))
                .collect(),
            owner_step
                .then_some(deck)
                .flatten()
                .map(readiness::owner_step_words),
        ),
        _ => (Vec::new(), None),
    };
    ReadinessDto {
        ready: readiness.is_ready(),
        checked: !matches!(readiness, Readiness::Unchecked { .. }),
        headline: readiness.headline(),
        lines,
        owner,
    }
}

/// The decks in clusters on this computer's list.
fn registered_decks() -> Result<Vec<ClusterDeckEntry>, String> {
    ClusterDecksFile::load(&default_path())
        .map(|file| file.decks)
        .map_err(|e| format!("the list of decks in clusters could not be read: {e}"))
}

/// Why a selection that names no registered deck is refused.
const NOT_ON_THIS_COMPUTER: &str = "That deck is not on this computer.";

/// The registered deck `selection` names ([`AddedDeck`]).
fn registered(selection: &str) -> Result<ClusterDeckEntry, String> {
    selected(registered_decks()?, selection).ok_or_else(|| NOT_ON_THIS_COMPUTER.to_string())
}

/// The one of `decks` that `selection` names.
fn selected(decks: Vec<ClusterDeckEntry>, selection: &str) -> Option<ClusterDeckEntry> {
    let id = crate::cluster_decks::ClusterDeckId::parse(selection)?;
    decks
        .into_iter()
        .find(|deck| crate::cluster_decks::ClusterDeckId::of(deck) == id)
}

/// The words of a refusal of `form`'s fields, which never repeat a value.
fn refused(refusals: &[Refusal]) -> String {
    refusals
        .iter()
        .map(|r| format!("{}: {}", r.field.label(), r.message))
        .collect::<Vec<_>>()
        .join("; ")
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| format!("the work stopped: {e}"))
}

/// Whether `kubectl` and `helm` are on this computer, with their versions.
#[tauri::command]
pub async fn cluster_setup_tools(webview: Webview) -> Result<Tools, String> {
    crate::ensure_main_webview(&webview)?;
    blocking(tools_now).await
}

/// The contexts of the kubeconfig the user typed (`kubectl`'s own default
/// when empty), for the Cluster field.
#[tauri::command]
pub async fn cluster_setup_contexts(
    webview: Webview,
    kubeconfig: String,
) -> Result<Contexts, String> {
    crate::ensure_main_webview(&webview)?;
    let form = SetupForm {
        kubeconfig,
        ..SetupForm::default()
    };
    if let Some(refusal) = form
        .check_refusals()
        .into_iter()
        .find(|r| r.field == Field::Kubeconfig)
    {
        return Err(refused(&[refusal]));
    }
    blocking(move || form::contexts(form.kubeconfig_path().as_deref()))
        .await?
        .map_err(|e| escape_control_and_bidi(&e))
}

/// What stops Check and Install, and which fields to stop showing.
#[tauri::command]
pub fn cluster_setup_review(webview: Webview, form: SetupForm) -> Result<Review, String> {
    crate::ensure_main_webview(&webview)?;
    Ok(review(&form))
}

/// Run the check of the cluster the form names.
#[tauri::command]
pub async fn cluster_setup_check(webview: Webview, form: SetupForm) -> Result<CheckAnswer, String> {
    crate::ensure_main_webview(&webview)?;
    blocking(move || check_now(&form)).await
}

/// The decks already in the cluster of `context`.
#[tauri::command]
pub async fn cluster_setup_found(
    webview: Webview,
    kubeconfig: String,
    context: String,
) -> Result<FoundList, String> {
    crate::ensure_main_webview(&webview)?;
    let form = SetupForm {
        kubeconfig,
        context,
        ..SetupForm::default()
    };
    if let Some(refusal) = form
        .check_refusals()
        .into_iter()
        .find(|r| matches!(r.field, Field::Kubeconfig | Field::Cluster))
    {
        return Err(refused(&[refusal]));
    }
    blocking(move || setup::found_decks(form.kubeconfig_path(), form.context.trim()))
        .await?
        .map(FoundList::from)
        .map_err(|e| escape_control_and_bidi(&e))
}

/// **Add** the deck with id `id` the cluster of `context` holds: it is found
/// again, so what is registered is what the cluster says, not what the
/// webview sent.
#[tauri::command]
pub async fn cluster_setup_add_found(
    webview: Webview,
    kubeconfig: String,
    context: String,
    id: String,
) -> Result<AddedDeck, String> {
    crate::ensure_main_webview(&webview)?;
    let form = SetupForm {
        kubeconfig,
        context,
        ..SetupForm::default()
    };
    blocking(move || {
        let found = setup::found_decks(form.kubeconfig_path(), form.context.trim())
            .map_err(|e| escape_control_and_bidi(&e))?;
        let deck = found
            .decks
            .into_iter()
            .find(|deck| deck.id == id)
            .ok_or_else(|| "That deck is no longer in the cluster.".to_string())?;
        if let Some(name) = deck.here {
            return Err(setup::words::fill(
                setup::words::ALREADY_HERE,
                "name",
                &shown_field(&name),
            ));
        }
        let entry = deck
            .entry
            .ok_or_else(|| setup::words::NOT_A_DECK.to_string())?;
        setup::add_found(entry)
            .map(|entry| added(&entry))
            .map_err(|e| escape_control_and_bidi(&e))
    })
    .await?
}

/// What **Prepare and show the command** writes, and where, before it runs;
/// refused, without repeating a value, when a field stops the install.
pub(crate) fn show_command_writes(form: &SetupForm) -> Result<Vec<String>, String> {
    let refusals = form.install_refusals();
    if !refusals.is_empty() {
        return Err(refused(&refusals));
    }
    let values_file =
        install::values_file_for(&dot_agent_deck::remote::default_remotes_path(), form);
    Ok(install::show_command_writes(form, &values_file))
}

/// The screen before **Prepare and show the command** writes anything.
#[tauri::command]
pub fn cluster_setup_show_command_writes(
    webview: Webview,
    form: SetupForm,
) -> Result<Vec<String>, String> {
    crate::ensure_main_webview(&webview)?;
    show_command_writes(&form)
}

/// **Install**, **Install anyway**, or **Prepare and show the command** (with
/// or without accepting an unread Substrate version): each step's progress
/// goes to `on_progress` as it happens.
#[tauri::command]
pub async fn cluster_setup_install(
    webview: Webview,
    form: SetupForm,
    button: InstallButton,
    on_progress: Channel<Progress>,
) -> Result<Installed, String> {
    crate::ensure_main_webview(&webview)?;
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err(ALREADY_INSTALLING.into());
    }
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            INSTALLING.store(false, Ordering::SeqCst);
        }
    }
    let release = Release;
    let outcome = blocking(move || {
        let _release = release;
        let request = InstallRequest::new(form, button);
        install::install(&request, &mut |progress| {
            // A window that went away hears nothing; the install goes on.
            let _ = on_progress.send(progress);
        })
    })
    .await?;
    match outcome {
        Ok(Outcome::Added(entry)) => Ok(Installed::Added {
            deck: added(&entry),
        }),
        Ok(Outcome::ShowCommand(shown)) => Ok(Installed::Shown {
            shown: shown.into(),
        }),
        Err(why) => Err(escape_control_and_bidi(&why)),
    }
}

/// The readiness of the deck registered as `name`, asked through its link
/// as a client not attached to it does: the Added screen's.
#[tauri::command]
pub async fn cluster_setup_readiness(
    webview: Webview,
    selection: String,
) -> Result<ReadinessDto, String> {
    crate::ensure_main_webview(&webview)?;
    let entry = registered(&selection)?;
    let readiness = readiness::check(&entry).await;
    Ok(readiness_dto(&readiness, Some(&entry)))
}

/// What the webview asks to do to a deck in a cluster.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ManageRequest {
    Remove {
        selection: String,
    },
    /// The decks named, or, for the question, every one on this computer's
    /// list when none is.
    Upgrade {
        selections: Vec<String>,
    },
    Credentials {
        selection: String,
        rows: Vec<CredentialInput>,
    },
}

/// The question before a change, as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuestionDto {
    pub title: String,
    /// What must be read whole before confirming.
    pub warning: String,
    pub detail: String,
    /// The confirming button's label.
    pub confirm: &'static str,
    /// The entries it is about, each by its connection's id, which the run
    /// names: an entry that changes gets another id.
    pub selections: Vec<String>,
}

/// How a change ended, as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManagedDto {
    /// What a person reads, a line of text each.
    pub lines: Vec<String>,
    pub ok: bool,
    /// Whether the deck is gone from this computer.
    pub forgotten: bool,
}

impl From<manage::Finished> for ManagedDto {
    fn from(done: manage::Finished) -> Self {
        Self {
            // Escaped line by line: the line breaks are the result's own.
            lines: done.text.lines().map(escape_control_and_bidi).collect(),
            ok: done.ok,
            forgotten: done.forgotten,
        }
    }
}

/// The one of `decks` the webview names: by its selection, as the Daemon
/// selector does, or by its connection's id, as its section and the settings
/// do.
fn named(decks: &[ClusterDeckEntry], name: &str) -> Result<ClusterDeckEntry, String> {
    selected(decks.to_vec(), name)
        .or_else(|| pinned(decks, name))
        .ok_or_else(|| NOT_ON_THIS_COMPUTER.to_string())
}

/// The id of `deck`'s connection, which every field of its entry goes into:
/// a question answers it, so the run finds the entry that was asked about or
/// none.
fn pin(deck: &ClusterDeckEntry) -> String {
    crate::dto::deck_wire_id(&dot_agent_deck::daemon_client::Endpoint::Cluster(
        deck.clone(),
    ))
}

/// The one of `decks` with the connection id `id`.
fn pinned(decks: &[ClusterDeckEntry], id: &str) -> Option<ClusterDeckEntry> {
    decks.iter().find(|deck| pin(deck) == id).cloned()
}

/// `request` on the decks it names, each found by `deck`.
fn action_of(
    request: ManageRequest,
    deck: impl Fn(&str) -> Result<ClusterDeckEntry, String>,
) -> Result<manage::Action, String> {
    Ok(match request {
        ManageRequest::Remove { selection } => manage::Action::Remove(deck(&selection)?),
        ManageRequest::Upgrade { selections } => manage::Action::Upgrade(
            selections
                .iter()
                .map(|selection| deck(selection))
                .collect::<Result<_, _>>()?,
        ),
        ManageRequest::Credentials { selection, rows } => {
            let rows: Vec<(String, String)> = rows
                .into_iter()
                .map(|row| {
                    let secret = typed_reference(&row.secret);
                    (row.purpose.trim().into(), secret.into())
                })
                .collect();
            manage::credential_list(&rows).map_err(|why| escape_control_and_bidi(&why))?;
            manage::Action::Credentials(deck(&selection)?, rows)
        }
    })
}

/// The question for `request`; `agents` is how many agents a deck to remove
/// has, when known.
pub(crate) fn question_of(
    request: ManageRequest,
    decks: &[ClusterDeckEntry],
    count: impl FnOnce(&ClusterDeckEntry) -> Option<usize>,
) -> Result<QuestionDto, String> {
    let request = match request {
        ManageRequest::Upgrade { selections } if selections.is_empty() => ManageRequest::Upgrade {
            selections: decks.iter().map(pin).collect(),
        },
        request => request,
    };
    let action = action_of(request, |name| named(decks, name))?;
    let (about, agents) = match &action {
        manage::Action::Remove(entry) => (vec![entry], count(entry)),
        manage::Action::Upgrade(entries) => (entries.iter().collect(), None),
        manage::Action::Credentials(entry, _) => (vec![entry], None),
    };
    Ok(QuestionDto {
        title: action.title(),
        warning: action.warning(agents),
        detail: action.detail(),
        confirm: action.confirm(),
        selections: about.into_iter().map(pin).collect(),
    })
}

/// Do what `request` asks of the decks of `decks`, each named as the question
/// named it, through `programs`; each step's line goes to `line`, escaped.
pub(crate) fn manage_now(
    request: ManageRequest,
    decks: &[ClusterDeckEntry],
    caller_is_agent: fn() -> bool,
    programs: &manage::Programs,
    remotes: &std::path::Path,
    ask_deck: manage::AskDeck<'_>,
    line: &mut dyn FnMut(String),
) -> Result<ManagedDto, String> {
    let action = action_of(request, |id| {
        pinned(decks, id).ok_or_else(|| manage::ENTRY_CHANGED.to_string())
    })?;
    Ok(action
        .run(caller_is_agent, programs, remotes, ask_deck, &mut |text| {
            line(escape_control_and_bidi(&text))
        })
        .into())
}

/// Set while a change runs: the app runs one at a time.
static MANAGING: AtomicBool = AtomicBool::new(false);

/// The webview's words while another change runs.
const ALREADY_MANAGING: &str = "Another change to a deck in a cluster is still running: wait for it to finish, then try again.";

/// The question a person confirms before `request`. With `count_agents`, a
/// deck to remove is asked how many agents it has first, which can take
/// seconds; without, the question says all of them.
#[tauri::command]
pub async fn cluster_manage_question(
    webview: Webview,
    request: ManageRequest,
    count_agents: bool,
) -> Result<QuestionDto, String> {
    crate::ensure_main_webview(&webview)?;
    blocking(move || {
        question_of(request, &registered_decks()?, |entry| {
            count_agents.then(|| manage::agent_count(entry)).flatten()
        })
    })
    .await?
}

/// Do `request`, which a person confirmed; each step's line goes to
/// `on_line` as it happens.
#[tauri::command]
pub async fn cluster_manage_run(
    webview: Webview,
    request: ManageRequest,
    on_line: Channel<String>,
) -> Result<ManagedDto, String> {
    crate::ensure_main_webview(&webview)?;
    if MANAGING.swap(true, Ordering::SeqCst) {
        return Err(ALREADY_MANAGING.into());
    }
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            MANAGING.store(false, Ordering::SeqCst);
        }
    }
    let release = Release;
    blocking(move || {
        let _release = release;
        manage_now(
            request,
            &registered_decks()?,
            manage::caller_is_agent,
            &manage::Programs::this_computer(),
            &dot_agent_deck::remote::default_remotes_path(),
            // An agent was refused before this.
            &mut |entry| manage::ask_deck(entry, false),
            &mut |line| {
                // A window that went away hears nothing; the change goes on.
                let _ = on_line.send(line);
            },
        )
    })
    .await?
}

/// Why the daemon would refuse to start the setup agent with `command`,
/// before it is asked, in its words: an option that lets the agent run
/// commands without asking, or a program that is no agent it knows.
#[tauri::command]
pub fn cluster_setup_blanket_approval(
    webview: Webview,
    command: String,
) -> Result<Option<String>, String> {
    crate::ensure_main_webview(&webview)?;
    Ok(blanket_refusal(&command))
}

pub(crate) fn blanket_refusal(command: &str) -> Option<String> {
    dot_agent_deck::blanket_approval::in_start(command)
        .map(dot_agent_deck::blanket_approval::refusal)
}

/// The readiness of the connected cluster deck `client` reaches, from its
/// own check; `deck` is its registry row, for the owner's command.
pub(crate) async fn deck_readiness(
    client: &DaemonClient,
    deck: Option<&ClusterDeckEntry>,
) -> ReadinessDto {
    let timeout = dot_agent_deck::substrate::TEST_TIMEOUT;
    let readiness = match tokio::time::timeout(timeout, client.test_substrate_connection()).await {
        Ok(Ok(GatedQuery::Answered(report))) => readiness::readiness(&report, deck),
        Ok(Ok(GatedQuery::Unsupported)) => Readiness::Unchecked {
            why: "the deck does not run the connection check".into(),
        },
        Ok(Err(error)) => Readiness::Unchecked {
            why: error.to_string(),
        },
        Err(_) => Readiness::Unchecked {
            why: format!(
                "its connection check did not answer within {} seconds",
                timeout.as_secs()
            ),
        },
    };
    readiness_dto(&readiness, deck)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::cluster_setup::form::CredentialInput;
    use dot_agent_deck::substrate::check::{CheckPiece, PieceId, SubstrateTestReport};

    /// A made-up GitHub token, long enough for the token check.
    const TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ0123456789";

    fn form_with(value: &str) -> SetupForm {
        SetupForm {
            kubeconfig: value.into(),
            context: value.into(),
            namespace: value.into(),
            name: value.into(),
            cpu: value.into(),
            memory: value.into(),
            storage_class: value.into(),
            credentials: vec![CredentialInput {
                purpose: value.into(),
                secret: value.into(),
            }],
        }
    }

    /// The desktop keeps a copy of the shared words beside its own code; the
    /// two must not drift.
    #[test]
    fn the_desktop_s_copy_of_the_words_is_the_shared_library_s() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/cluster-setup-words.json"
        );
        let copy: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("the copy is there"))
                .unwrap();
        let shared = serde_json::to_value(setup::words::words()).unwrap();
        assert_eq!(
            copy,
            shared,
            "desktop/src/lib/cluster-setup-words.json differs from the shared words; write it again from:\n{}",
            serde_json::to_string_pretty(&shared).unwrap()
        );
    }

    /// What the preview shows of a removal is what the app would, for each
    /// of the ways it ends that the preview has.
    #[test]
    fn the_preview_s_removals_read_as_real_ones() {
        use dot_agent_deck::cluster_deck_cli::{Target, owner};
        use dot_agent_deck::substrate::removal::{DeckRemoval, Left};
        use manage::{InstalledBy, RemoveOutcome, RemoveStep};
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/cluster-removals-fixture.json"
        );
        let copy: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("the copy is there"))
                .unwrap();
        let target = Target {
            kubeconfig: None,
            context: "prod".into(),
            namespace: "agent-decks".into(),
            name: "team-deck".into(),
        };
        let atespace = "dot-agent-deck-k7m2q4xa";
        let deleted = |deleted, left| DeckRemoval {
            atespace: atespace.into(),
            deleted,
            left,
            kept: Vec::new(),
        };
        let emptied = deleted(3, Vec::new());
        let stuck = deleted(
            2,
            vec![Left {
                what: "actor a-1".into(),
                why: "the deck may not delete actors here".into(),
                command: Some(format!("kubectl ate delete actor a-1 -a {atespace}")),
            }],
        );
        let done = |step: RemoveStep, what: String| format!("✓ {}: {what}", step.label());
        let by = |by: InstalledBy| done(RemoveStep::Access, format!("installed by {}", by.label()));
        let helm = || {
            by(InstalledBy::Helm {
                release: "team-deck".into(),
            })
        };
        let ending = |steps: Vec<String>, outcome: RemoveOutcome| {
            serde_json::json!({
                "steps": steps,
                "lines": outcome.render().lines().collect::<Vec<_>>(),
            })
        };
        let real = serde_json::json!({
            "removed": ending(
                vec![
                    helm(),
                    done(RemoveStep::Agents, emptied.headline()),
                    done(RemoveStep::Uninstall, "release team-deck uninstalled".into()),
                    done(RemoveStep::Forget, "deleted its keys and this entry".into()),
                ],
                RemoveOutcome::Removed {
                    kept: None,
                    owner: owner::remove_commands(&target, "k7m2q4xa", None),
                },
            ),
            "incomplete": ending(
                vec![
                    helm(),
                    format!("✗ {}: {}", RemoveStep::Agents.label(), stuck.headline()),
                ],
                RemoveOutcome::Incomplete {
                    removal: stuck,
                    target: target.clone(),
                },
            ),
        });
        assert_eq!(
            copy,
            real,
            "desktop/src/lib/cluster-removals-fixture.json differs; write it again from:\n{}",
            serde_json::to_string_pretty(&real).unwrap()
        );
    }

    #[test]
    fn a_key_in_any_field_is_refused_hidden_and_never_repeated() {
        let review = review(&form_with(TOKEN));
        assert_eq!(review.hidden.fields.len(), 7, "{:?}", review.hidden);
        assert_eq!(review.hidden.purposes, vec![0]);
        assert_eq!(review.hidden.secrets, vec![0]);
        let text = serde_json::to_string(&review).unwrap();
        assert!(!text.contains(TOKEN), "{text}");
        for field in Field::ALL {
            assert!(
                review.install.iter().any(|r| r.field == field),
                "{field:?} is refused"
            );
        }
    }

    #[test]
    fn a_plain_form_hides_nothing_and_install_wants_a_size() {
        let form = SetupForm {
            context: "kind-dot".into(),
            name: "team-deck".into(),
            ..SetupForm::default()
        };
        let review = review(&form);
        assert_eq!(review.hidden, Hidden::default());
        assert!(review.check.is_empty(), "{:?}", review.check);
        let fields: Vec<Field> = review.install.iter().map(|r| r.field).collect();
        assert_eq!(fields, vec![Field::Cpu, Field::Memory]);
    }

    #[test]
    fn a_blanket_approval_option_is_named_before_the_start() {
        let refusal = blanket_refusal("claude --dangerously-skip-permissions").unwrap();
        assert!(
            refusal.contains("--dangerously-skip-permissions"),
            "{refusal}"
        );
        assert_eq!(blanket_refusal("claude"), None);
        assert_eq!(blanket_refusal("devbox run claude"), None);
        // A program that is no agent it knows, given an option or not: the
        // daemon's own sentence for it, not the one for two commands.
        for command in ["cat", "my-agent", "my-agent --yolo"] {
            let refusal = blanket_refusal(command).unwrap();
            assert!(
                refusal.contains("is not an agent DOT Deck knows"),
                "{command}: {refusal}"
            );
            assert!(!refusal.contains("more than one command"), "{refusal}");
        }
    }

    fn piece(id: PieceId, state: PieceState, message: &str) -> CheckPiece {
        serde_json::from_value(serde_json::json!({
            "id": id.as_str(), "state": state, "message": message, "remedy": "do \u{1b}[2Jit"
        }))
        .unwrap()
    }

    #[test]
    fn readiness_waiting_for_the_owner_names_the_owner_s_command_escaped() {
        let report = SubstrateTestReport {
            ok: false,
            atespace: "deck-abcdefgh".into(),
            pieces: vec![
                piece(PieceId::ControlApi, PieceState::Pass, "fine"),
                piece(PieceId::Atespace, PieceState::Fail, "missing \u{1b}[31m"),
            ],
        };
        let entry = crate::cluster_decks::tests::deck("team", "abcdefgh");
        let dto = readiness_dto(&readiness::readiness(&report, Some(&entry)), Some(&entry));
        assert!(!dto.ready);
        assert!(dto.checked);
        assert_eq!(dto.headline, readiness::WAITING_FOR_OWNER);
        assert_eq!(dto.lines.len(), 1);
        assert_eq!(dto.lines[0].mark, "FAIL");
        assert!(!dto.lines[0].message.contains('\u{1b}'));
        assert!(!dto.lines[0].remedy.as_deref().unwrap().contains('\u{1b}'));
        assert!(
            dto.owner.as_deref().unwrap().contains("owner-commands"),
            "{:?}",
            dto.owner
        );
        let ready = readiness_dto(&Readiness::Ready, Some(&entry));
        assert!(ready.ready && ready.lines.is_empty() && ready.owner.is_none());
        let unchecked = readiness_dto(&Readiness::Unchecked { why: "gone".into() }, None);
        assert!(!unchecked.checked);
    }

    /// An added deck's name is hidden from the webview when the deck list
    /// hides it, and the deck is still found: by its id, not its name.
    #[test]
    fn an_added_deck_with_a_hidden_name_is_found_by_its_selection() {
        let entry =
            crate::cluster_decks::tests::deck("demo.glpat-aaaaaaaaaaaaaaaaaaaa", "abcdefgh");
        let deck = added(&entry);
        assert_eq!(deck.name, dot_agent_deck::deck_list::HIDDEN_CREDENTIAL);
        assert_eq!(deck.selection, "cluster:abcdefgh");
        let decks = vec![
            crate::cluster_decks::tests::deck("review", "bcdefghi"),
            entry.clone(),
        ];
        assert_eq!(selected(decks.clone(), &deck.selection), Some(entry));
        assert_eq!(selected(decks, &deck.name), None);
    }

    /// A namespace named like a token, which may be listed but not searched,
    /// is hidden in what the webview gets, with nothing of the name left.
    #[cfg(unix)]
    #[test]
    fn a_namespace_that_could_not_be_searched_is_hidden_from_the_webview() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let kubectl = dir.path().join("kubectl");
        std::fs::write(
            &kubectl,
            "#!/bin/sh\ncase \"$*\" in\n\
             *' get namespaces '*) printf 'team-a\\nglpat-aaaaaaaaaaaaaaaaaaaa\\n' ;;\n\
             *--namespace=team-a*) ;;\n\
             *) echo 'statefulsets.apps is forbidden' >&2; exit 1 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: nextest runs each test in a process of its own.
        unsafe {
            std::env::set_var(dot_agent_deck::cluster_link::kubectl::KUBECTL_ENV, &kubectl);
            std::env::set_var(
                "DOT_AGENT_DECK_CLUSTER_DECKS",
                dir.path().join("cluster-decks.toml"),
            );
        }
        let found = FoundList::from(setup::found_decks(None, "kind-dev").unwrap());
        let unread = found.unread.unwrap();
        assert!(
            unread.contains("namespace (hidden: it looks like a credential)"),
            "{unread}"
        );
        assert!(
            !unread.contains("glpat") && !unread.contains("aaaa"),
            "{unread}"
        );
    }

    /// A removal that left a template named like a token reads the same in
    /// the webview without the name: its line and its command say it is
    /// hidden, and what to put in.
    #[test]
    fn a_left_template_named_like_a_token_is_hidden_from_the_webview() {
        use dot_agent_deck::substrate::removal::{DeckRemoval, Left};
        const NAME: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        // As a deck of an older version answers it.
        let removal = DeckRemoval {
            atespace: "dot-agent-deck-k7m2q4xa".into(),
            deleted: 0,
            left: vec![Left {
                what: format!("the template {NAME}"),
                why: format!("FailedPrecondition: {NAME} is in use"),
                command: Some(format!(
                    "kubectl ate delete actor-template {NAME} -a dot-agent-deck-k7m2q4xa"
                )),
            }],
            kept: Vec::new(),
        };
        let shown = ManagedDto::from(manage::Finished {
            text: manage::RemoveOutcome::Incomplete {
                removal,
                target: manage::target_of(&deck("team-deck", "k7m2q4xa")),
            }
            .render(),
            ok: false,
            forgotten: false,
        })
        .lines
        .join("\n");
        assert!(
            !shown.contains("glpat") && !shown.contains("aaaa"),
            "{shown}"
        );
        assert!(
            shown.contains("the template (hidden: it looks like a credential)")
                && shown.contains("put in the value you saved for this deck"),
            "{shown}"
        );
    }

    #[test]
    fn the_install_button_without_helm_prepares_and_shows_the_command() {
        let dto: ButtonDto = install::install_button(None, &ToolState::Missing).into();
        assert_eq!(dto.button, InstallButton::ShowCommand);
        assert_eq!(dto.label, "Prepare and show the command");
        let text = serde_json::to_string(&dto).unwrap();
        assert!(text.contains("\"show_command\""), "{text}");
        let anyway: ButtonDto = InstallButton::ShowCommandAnyway.into();
        let text = serde_json::to_string(&anyway).unwrap();
        assert!(text.contains("\"show_command_anyway\""), "{text}");
    }

    /// The screen before Prepare and show the command writes names where it
    /// writes; a form holding a key is refused without repeating it.
    #[test]
    fn the_writes_are_listed_before_anything_runs_and_a_key_is_refused() {
        let form = SetupForm {
            context: "kind-dot".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
            cpu: "2".into(),
            memory: "8Gi".into(),
            ..SetupForm::default()
        };
        let writes = show_command_writes(&form).unwrap();
        assert_eq!(writes.len(), 3, "{writes:?}");
        assert!(writes[0].contains("kind-dot") && writes[0].contains("team-a"));
        assert!(writes[2].contains("cluster-values"), "{writes:?}");
        let why = show_command_writes(&SetupForm {
            name: TOKEN.into(),
            ..form
        })
        .unwrap_err();
        assert!(why.starts_with("Deck name: "), "{why}");
        assert!(!why.contains(TOKEN), "{why}");
    }

    /// A shown command is drawn escaped.
    #[test]
    fn a_shown_command_is_escaped_for_display() {
        let dto = ShownDto::from(ShownCommand {
            helm: "helm --kube-context kind\u{202e}dot".into(),
            values_file: "/home/dev/\u{202e}v.yaml".into(),
            values: "deck:\n  name: \u{1b}[2Jteam\n".into(),
            add: "remote add --context kind\u{202e}dot".into(),
            owner: "owner-commands --context kind\u{202e}dot".into(),
            hidden: None,
        });
        let text = serde_json::to_string(&dto).unwrap();
        assert!(
            !text.contains('\u{202e}') && !text.contains('\u{1b}'),
            "{text}"
        );
        assert!(dto.values.starts_with("deck:\n"), "{:?}", dto.values);
    }

    #[test]
    fn a_found_deck_lists_no_path_and_says_whether_it_can_be_added() {
        let mut entry = crate::cluster_decks::tests::deck("review", "bcdefghi");
        entry.kubeconfig = Some("/home/dev/.kube/team".into());
        let row = FoundDeck {
            name: "review".into(),
            namespace: "team-b".into(),
            id: "bcdefghi".into(),
            running: true,
            here: None,
            entry: Some(entry),
        };
        let dto = FoundDto::from(&row);
        assert!(dto.addable);
        assert!(!serde_json::to_string(&dto).unwrap().contains(".kube"));
    }

    fn deck(name: &str, id: &str) -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        }
    }

    /// The question names the deck by its selection or its connection's id,
    /// carries the TUI's words, and an upgrade that names no deck asks about
    /// every one on the list.
    #[test]
    fn a_change_is_asked_about_in_the_shared_words() {
        let decks = [deck("team-deck", "k7m2q4xa"), deck("review", "bcdefghi")];
        let wire = crate::dto::deck_wire_id(&dot_agent_deck::daemon_client::Endpoint::Cluster(
            decks[0].clone(),
        ));
        for name in ["cluster:k7m2q4xa", wire.as_str()] {
            let question = question_of(
                ManageRequest::Remove {
                    selection: name.into(),
                },
                &decks,
                |_| Some(2),
            )
            .unwrap();
            assert_eq!(question.title, "Remove deck team-deck");
            assert_eq!(
                question.warning,
                manage::remove_confirmation("team-deck", Some(2))
            );
            assert_eq!(question.detail, manage::NOT_DELETED);
            assert_eq!(question.confirm, manage::REMOVE_DECK);
            assert_eq!(question.selections, [wire.as_str()]);
        }
        let every = question_of(
            ManageRequest::Upgrade { selections: vec![] },
            &decks,
            |_| panic!("an upgrade counts no agents"),
        )
        .unwrap();
        assert_eq!(every.title, manage::UPGRADE_ALL);
        assert_eq!(every.warning, manage::UPGRADE_WARNING);
        assert!(every.detail.contains("team-deck, review"), "{every:?}");
        assert_eq!(every.selections, [pin(&decks[0]), pin(&decks[1])]);
        assert_eq!(
            question_of(
                ManageRequest::Remove {
                    selection: "cluster:zzzzzzzz".into()
                },
                &decks,
                |_| None
            )
            .unwrap_err(),
            NOT_ON_THIS_COMPUTER
        );
    }

    /// A credentials list is checked before it is asked about, and a key in
    /// it is refused without repeating it.
    #[test]
    fn a_credentials_list_is_checked_before_it_is_asked_about() {
        let decks = [deck("team-deck", "k7m2q4xa")];
        let ask = |purpose: &str, secret: &str| {
            question_of(
                ManageRequest::Credentials {
                    selection: "cluster:k7m2q4xa".into(),
                    rows: vec![CredentialInput {
                        purpose: purpose.into(),
                        secret: secret.into(),
                    }],
                },
                &decks,
                |_| None,
            )
        };
        let question = ask("anthropic", "agent-secrets/anthropic/api-key").unwrap();
        assert_eq!(question.title, "Credentials of team-deck");
        assert_eq!(question.warning, manage::CHANGE_WARNING);
        assert!(
            question
                .detail
                .contains("anthropic from agent-secrets/anthropic/api-key"),
            "{question:?}"
        );
        // A typed prefix keeps its space.
        let question = ask(
            " custom:models.example.com ",
            " a/b/c,env=MODELS_KEY,prefix=Key ",
        )
        .unwrap();
        assert!(
            question.detail.contains(
                "custom:models.example.com from a/b/c,env=MODELS_KEY,prefix=Key . Its pod"
            ),
            "{question:?}"
        );
        let refused = ask("anthropic", TOKEN).unwrap_err();
        assert!(!refused.contains(TOKEN), "{refused}");
    }

    /// A question about a deck whose entry then names another cluster, under
    /// the same id: what the question named runs nothing, for each change,
    /// and neither does the deck's id alone, which would find the new entry.
    #[test]
    fn a_confirmed_change_never_reaches_a_replaced_entry() {
        let asked = [deck("team-deck", "k7m2q4xa")];
        let moved = [ClusterDeckEntry {
            context: "another-cluster".into(),
            ..asked[0].clone()
        }];
        let remove = |selection: String| ManageRequest::Remove { selection };
        let question = question_of(remove("cluster:k7m2q4xa".into()), &asked, |_| None).unwrap();
        let named = question.selections[0].clone();
        for request in [
            remove(named.clone()),
            remove("cluster:k7m2q4xa".into()),
            ManageRequest::Upgrade {
                selections: vec![named.clone()],
            },
            ManageRequest::Credentials {
                selection: named,
                rows: Vec::new(),
            },
        ] {
            let refused = manage_now(
                request,
                &moved,
                || panic!("nothing is run"),
                &manage::Programs {
                    kubectl: "/nonexistent/kubectl".into(),
                    helm: "/nonexistent/helm".into(),
                },
                std::path::Path::new("/nonexistent/remotes.toml"),
                &mut |_| panic!("the deck is not asked"),
                &mut |line| panic!("{line}"),
            );
            assert_eq!(refused.unwrap_err(), manage::ENTRY_CHANGED);
        }
    }

    /// The webview's requests, as it sends them.
    #[test]
    fn the_webview_s_requests_are_read() {
        for request in [
            serde_json::json!({"kind": "remove", "selection": "cluster:k7m2q4xa"}),
            serde_json::json!({"kind": "upgrade", "selections": []}),
            serde_json::json!({"kind": "credentials", "selection": "cluster:k7m2q4xa", "rows": [{"purpose": "anthropic", "secret": "a/b/c"}]}),
        ] {
            serde_json::from_value::<ManageRequest>(request.clone())
                .unwrap_or_else(|e| panic!("{request}: {e}"));
        }
    }

    /// The list of decks cannot be read, and its folder is named like a
    /// token: the error a question or a change is rejected with hides it.
    #[test]
    fn a_list_that_cannot_be_read_is_rejected_without_a_token_in_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("glpat-aaaaaaaaaaaaaaaaaaaa");
        std::fs::create_dir(&folder).unwrap();
        let list = folder.join("cluster-decks.toml");
        std::fs::write(&list, "deck = 1").unwrap();
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var("DOT_AGENT_DECK_CLUSTER_DECKS", &list) };
        let refused = registered_decks().unwrap_err();
        assert!(!refused.contains("glpat"), "{refused}");
        assert!(
            refused.contains("(hidden: it looks like a credential)")
                && refused.contains("cluster-decks.toml"),
            "{refused}"
        );
    }

    /// An agent's app changes nothing, and a removal the deck never got or
    /// never answered says which, with the commands to run by hand, and
    /// keeps the deck on the list. One that is incomplete shows commands for
    /// the deck's saved cluster, whatever the current context is.
    #[cfg(unix)]
    #[test]
    fn a_change_ends_as_the_tui_s_does() {
        use dot_agent_deck::substrate::removal::{DeckRemoval, Left};
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let remotes = dir.path().join("remotes.toml");
        let kubectl = dir.path().join("kubectl");
        std::fs::write(
            &kubectl,
            "#!/bin/sh\ncase \" $* \" in\n  *' get statefulset '*) echo '{\"metadata\":{\"labels\":{\"app.kubernetes.io/managed-by\":\"Helm\"},\"annotations\":{\"meta.helm.sh/release-name\":\"team-deck\"}}}' ;;\n  *' get secrets '*) echo '{\"items\":[{}]}' ;;\n  *' auth can-i '*) echo yes ;;\n  *) exit 2 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
        let helm = dir.path().join("helm");
        let helm_says = |chart: &str| {
            let script = format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n  'get metadata') echo '{{\"chart\":\"{chart}\"}}' ;;\n  'get manifest') printf 'kind: StatefulSet\\nmetadata:\\n  name: dot-agent-deck-k7m2q4xa\\n  labels:\\n    deck.devopstoolkit.ai/id: \"k7m2q4xa\"\\n' ;;\n  *) exit 2 ;;\nesac\n"
            );
            std::fs::write(&helm, script).unwrap();
            std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        helm_says("dot-agent-deck");
        let programs = manage::Programs {
            kubectl: kubectl.into(),
            helm: helm.clone().into(),
        };
        let current = dir.path().join("current-config");
        std::fs::write(&current, "current-context: kind-dev\n").unwrap();
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var("KUBECONFIG", &current) };
        let decks = [ClusterDeckEntry {
            kubeconfig: Some("/home/dev/prod-config".into()),
            context: "prod-east".into(),
            ..deck("team-deck", "k7m2q4xa")
        }];
        dot_agent_deck::cluster_link::registry::add(&remotes, decks[0].clone()).unwrap();
        let remove = |agent: fn() -> bool,
                      answer: Option<Result<DeckRemoval, manage::AskFailed>>| {
            let mut lines = Vec::new();
            let done = manage_now(
                ManageRequest::Remove {
                    selection: pin(&decks[0]),
                },
                &decks,
                agent,
                &programs,
                &remotes,
                &mut |_| answer.clone().expect("the deck is not asked"),
                &mut |line| lines.push(line),
            )
            .unwrap();
            assert!(!done.ok && !done.forgotten, "{done:?}");
            (lines, done.lines.join("\n"))
        };
        let (lines, refused) = remove(|| true, None);
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(
            refused,
            dot_agent_deck::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT
        );
        let (lines, not_sent) = remove(
            || false,
            Some(Err(manage::AskFailed::NotSent("no link".into()))),
        );
        assert!(lines[0].starts_with("✓ Check your access"), "{lines:?}");
        assert!(lines[1].starts_with("✗ Delete the agents"), "{lines:?}");
        assert!(
            not_sent.starts_with("Nothing was removed: no link"),
            "{not_sent}"
        );
        assert!(not_sent.contains("helm uninstall team-deck"), "{not_sent}");
        let (_, lost) = remove(
            || false,
            Some(Err(manage::AskFailed::Unknown("it went away".into()))),
        );
        assert!(
            lost.contains("its answer was lost (it went away)"),
            "{lost}"
        );
        assert!(lost.contains("Nothing was uninstalled"), "{lost}");
        let left = DeckRemoval {
            atespace: "dot-agent-deck-k7m2q4xa".into(),
            deleted: 0,
            left: vec![Left {
                what: "the sandbox a-1".into(),
                why: "refused".into(),
                command: Some("kubectl ate delete actor a-1 -a dot-agent-deck-k7m2q4xa".into()),
            }],
            kept: Vec::new(),
        };
        // The release the deck's workload names is another chart's.
        helm_says("shop");
        let (lines, other) = remove(|| false, None);
        assert!(lines[0].starts_with("✗ Check your access"), "{lines:?}");
        assert!(
            other.contains("is of the chart shop, not dot-agent-deck")
                && !other.contains("helm uninstall")
                && other.contains("--context prod-east"),
            "{other}"
        );
        helm_says("dot-agent-deck");
        let (_, incomplete) = remove(|| false, Some(Ok(left)));
        assert!(
            incomplete.contains("kubectl ate --kubeconfig /home/dev/prod-config --context prod-east delete actor a-1 -a dot-agent-deck-k7m2q4xa"),
            "{incomplete}"
        );
        assert!(!incomplete.contains("kind-dev"), "{incomplete}");
    }
}
