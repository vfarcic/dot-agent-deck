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

use std::sync::atomic::{AtomicBool, Ordering};

use dot_agent_deck::cluster_deck_cli::Report;
use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, default_path};
use dot_agent_deck::cluster_setup::form::{self, Contexts, Field, Refusal, SetupForm};
use dot_agent_deck::cluster_setup::install::{
    self, InstallButton, InstallRequest, Outcome, Progress, ShownCommand,
};
use dot_agent_deck::cluster_setup::readiness::{self, Readiness};
use dot_agent_deck::cluster_setup::tools::{Tool, ToolState};
use dot_agent_deck::cluster_setup::{self as setup, FoundDeck};
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::deck_list::shown_field;
use dot_agent_deck::substrate::check::PieceState;
use dot_agent_deck::substrate::repository::holds_credential;
use dot_agent_deck::untrusted_text::escape_control_and_bidi;
use serde::Serialize;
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
}

impl From<ShownCommand> for ShownDto {
    /// Escaped for display: a context or a path the registry accepted may
    /// still hold a direction mark.
    fn from(shown: ShownCommand) -> Self {
        Self {
            helm: escape_control_and_bidi(&shown.helm),
            values_file: escape_control_and_bidi(&shown.values_file.display().to_string()),
            values: shown
                .values
                .lines()
                .map(escape_control_and_bidi)
                .collect::<Vec<_>>()
                .join("\n"),
            add: escape_control_and_bidi(&shown.add),
            owner: escape_control_and_bidi(&shown.owner),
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

/// The registered deck `selection` names ([`AddedDeck`]).
fn registered(selection: &str) -> Result<ClusterDeckEntry, String> {
    let decks = ClusterDecksFile::load(&default_path())
        .map_err(|e| format!("the list of decks in clusters could not be read: {e}"))?
        .decks;
    selected(decks, selection).ok_or_else(|| "That deck is not on this computer.".to_string())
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
    let found = blocking(move || setup::found_decks(form.kubeconfig_path(), form.context.trim()))
        .await?
        .map_err(|e| escape_control_and_bidi(&e))?;
    Ok(FoundList {
        decks: found.decks.iter().map(FoundDto::from).collect(),
        unread: found.unread.as_deref().map(escape_control_and_bidi),
    })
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
    dot_agent_deck::blanket_approval::in_start(command, &[])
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
        Ok(Ok(GatedQuery::Answered(report))) => readiness::readiness(&report),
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
        let dto = readiness_dto(&readiness::readiness(&report), Some(&entry));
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
}
