//! PRD #2662 M9d: the TUI's **Add a deck** overlay.
//!
//! - **Open** with the `add_deck` key (default `A`) on the dashboard.
//! - **Where should the new deck run?** `↑`/`↓` choose another machine (SSH)
//!   or a Kubernetes cluster, `◀`/`▶` choose the agent (the last choice,
//!   **Other**, takes the command typed after `Enter`), `Enter` starts it in a
//!   new card on this deck, and, for a cluster, `m` opens the settings screen
//!   instead (**Set it up by hand**). The agent needs this computer's ssh
//!   keys or kubeconfig, so a TUI attached to a deck elsewhere (one in a
//!   cluster, or one reached over ssh) shows the command to run on this
//!   computer instead of starting it.
//! - **The settings screen**: `↑`/`↓` choose a row, `Enter` edits it (and
//!   saves the edit), `◀`/`▶` change the cluster or a credential's purpose,
//!   `c` runs the check, `i` installs (or **Install anyway**), `Tab` moves to
//!   the decks already in the cluster and `a` adds the selected one,
//!   `Shift+Tab` comes back, `Esc` cancels. Without `helm`, `i` is **Prepare
//!   and show the command**, which first says what it writes in the cluster
//!   and on this computer, and writes nothing until `Enter`.
//! - **After an install or an Add**, the deck's readiness lines, checked
//!   again every few seconds until it is ready, and `o` (**Open it now**),
//!   which leaves this TUI and opens the new deck in its place, since the TUI
//!   shows one deck at a time.
//!
//! Every word, field, check and step is [`crate::cluster_setup`]'s, which the
//! desktop app draws too. Whatever runs `kubectl` or `helm` runs on a thread
//! of its own; its answers come back on a channel that [`drain`] empties once
//! per frame, and an answer for an earlier opening is dropped.

use crate::deck_list::shown_field;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::*;
use crate::cluster_deck_cli::Report;
use crate::cluster_link::registry::ClusterDeckEntry;
use crate::cluster_setup::form::{CREDENTIAL_PURPOSES, CredentialInput, Field, Refusal, SetupForm};
use crate::cluster_setup::install::{
    InstallButton, InstallRequest, Outcome, Progress, Route, ShownCommand, StepUpdate,
};
use crate::cluster_setup::readiness::{self, Readiness};
use crate::cluster_setup::tools::{Tool, ToolState};
use crate::cluster_setup::{self as setup, Found, Where};
use crate::daemon_client::GatedQuery;
use crate::new_agent_options::NewAgentOptions;
use crate::untrusted_text::escape_control_and_bidi;

/// The overlay's widest.
const POPUP_MAX_WIDTH: u16 = 100;
/// How often an added deck's readiness is asked again until it is ready.
const READINESS_POLL: Duration = Duration::from_secs(15);
/// The label column's width on the settings screen.
const LABEL_WIDTH: usize = 16;

/// What a key or a click asks of the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    Left,
    Right,
    /// Start the agent, edit a row, or save an edit.
    Enter,
    /// **Set it up by hand**.
    ByHand,
    Check,
    Install,
    /// To the list of decks already in the cluster.
    NextPane,
    /// Back to the fields.
    PrevPane,
    /// **Add** the selected deck from the list.
    AddFound,
    /// Edit the selected credential row's purpose.
    EditPurpose,
    /// Remove the selected credential row.
    RemoveCredential,
    /// **Open it now**.
    OpenNow,
    PageUp,
    PageDown,
    /// Cancel an edit, step back, or close.
    Back,
}

/// Which screen is up.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Screen {
    Where,
    Settings,
    /// What **Prepare and show the command** writes, before it writes it.
    /// `form` is the snapshot the list was made from, and what Enter
    /// installs.
    Confirm {
        button: InstallButton,
        writes: Vec<String>,
        form: Box<SetupForm>,
    },
    Installing,
    Shown(ShownCommand),
    Added(ClusterDeckEntry),
}

/// One row of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Field(Field),
    Advanced,
    Credential(usize),
    AddCredential,
}

/// What an edit in progress changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Field(Field),
    Secret(usize),
    Purpose(usize),
    /// The command **Other** starts, on the first step.
    Command,
}

/// An answer from a thread or the daemon.
enum Answer {
    Options(Result<NewAgentOptions, String>),
    Tools(ToolState, ToolState),
    Contexts(Result<setup::form::Contexts, String>),
    Checked {
        round: u64,
        result: Result<Report, String>,
    },
    Found {
        round: u64,
        result: Result<Found, String>,
    },
    Progress(Progress),
    Installed(Result<Outcome, String>),
    Added(Result<ClusterDeckEntry, String>),
    Ready(Readiness),
}

/// The overlay's state, kept on `UiState` while the TUI runs.
pub(super) struct AddDeck {
    generation: u64,
    tx: mpsc::Sender<(u64, Answer)>,
    rx: mpsc::Receiver<(u64, Answer)>,
    screen: Screen,
    choice: Where,
    /// The agents the picker offers, as (label, command); `None` until the
    /// deck answers.
    agents: Option<Result<Vec<(String, String)>, String>>,
    /// The picker's choice: one of `agents`, or, one past the last, **Other**.
    agent: usize,
    /// The command typed for **Other**.
    custom: String,
    /// Whether this TUI is attached to this computer's own deck, where the
    /// setup agent can run.
    here: bool,
    /// Whether this TUI runs on the user's computer at all (not on a host
    /// reached over ssh), where the settings screen can run kubectl.
    on_this_computer: bool,
    form: SetupForm,
    row: usize,
    editing: Option<(Edit, String)>,
    advanced: bool,
    contexts: Option<Result<Vec<String>, String>>,
    kubectl: Option<ToolState>,
    helm: Option<ToolState>,
    check_round: u64,
    checking: bool,
    report: Option<Report>,
    check_failed: Option<String>,
    refusals: Vec<Refusal>,
    found_round: u64,
    finding: bool,
    found: Option<Result<Found, String>>,
    in_found: bool,
    found_index: usize,
    progress: Vec<Progress>,
    installing: bool,
    install_failed: Option<String>,
    readiness: Option<Readiness>,
    next_poll: Option<Instant>,
    polling: bool,
    /// A line of what just happened, or why something was not done.
    message: Option<String>,
    scroll: usize,
    overflow: std::cell::Cell<usize>,
}

impl Default for AddDeck {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            generation: 0,
            tx,
            rx,
            screen: Screen::Where,
            choice: Where::Cluster,
            agents: None,
            agent: 0,
            custom: String::new(),
            here: true,
            on_this_computer: true,
            form: SetupForm::default(),
            row: 0,
            editing: None,
            advanced: false,
            contexts: None,
            kubectl: None,
            helm: None,
            check_round: 0,
            checking: false,
            report: None,
            check_failed: None,
            refusals: Vec::new(),
            found_round: 0,
            finding: false,
            found: None,
            in_found: false,
            found_index: 0,
            progress: Vec::new(),
            installing: false,
            install_failed: None,
            readiness: None,
            next_poll: None,
            polling: false,
            message: None,
            scroll: 0,
            overflow: std::cell::Cell::new(0),
        }
    }
}

impl AddDeck {
    /// The settings screen's rows, as the form stands.
    fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = Field::ALL
            .into_iter()
            .filter(|f| !f.advanced())
            .map(Row::Field)
            .collect();
        rows.push(Row::Advanced);
        if self.advanced {
            rows.push(Row::Field(Field::StorageClass));
            rows.extend((0..self.form.credentials.len()).map(Row::Credential));
            rows.push(Row::AddCredential);
        }
        rows
    }

    fn selected_row(&self) -> Row {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    /// Run `work` on a thread of its own, its answer tagged with this opening.
    fn spawn(&self, work: impl FnOnce() -> Answer + Send + 'static) {
        let tx = self.tx.clone();
        let generation = self.generation;
        std::thread::spawn(move || {
            let _ = tx.send((generation, work()));
        });
    }

    /// The button the settings screen shows now.
    fn button(&self) -> InstallButton {
        let helm = self.helm.clone().unwrap_or(ToolState::Missing);
        crate::cluster_setup::install::install_button(self.report.as_ref(), &helm)
    }

    fn kubectl_missing(&self) -> bool {
        matches!(self.kubectl, Some(ToolState::Missing))
    }

    /// Ask for the cluster's decks again, for the cluster now chosen.
    fn refresh_found(&mut self) {
        self.found_round += 1;
        self.found = None;
        self.found_index = 0;
        let context = self.form.context.trim().to_string();
        if context.is_empty() || self.kubectl_missing() {
            self.finding = false;
            return;
        }
        let kubeconfig = self.form.kubeconfig_path();
        // A kubeconfig or a context holding a key never reaches kubectl.
        if let Err(why) = setup::form::refuse_target(kubeconfig.as_deref(), Some(&context)) {
            self.finding = false;
            self.found = Some(Err(why));
            return;
        }
        self.finding = true;
        let round = self.found_round;
        self.spawn(move || Answer::Found {
            round,
            result: setup::found_decks(kubeconfig, &context),
        });
    }

    /// What the check said no longer holds once a field changes.
    fn forget_check(&mut self) {
        self.check_round += 1;
        self.checking = false;
        self.report = None;
        self.check_failed = None;
    }
}

/// Whether this TUI runs on a host reached by `dot-agent-deck connect` over
/// ssh, rather than on the user's own computer: `connect` starts the remote
/// TUI with `DOT_AGENT_DECK_VIA_DAEMON=1` in an ssh session.
fn reached_over_ssh() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        && std::env::var(crate::agent_pty::DOT_AGENT_DECK_VIA_DAEMON).as_deref() == Ok("1")
}

/// The agents the picker offers: the configured default command first, then
/// each installed agent that has a command, each once.
fn agents_of(options: &NewAgentOptions) -> Vec<(String, String)> {
    let mut agents: Vec<(String, String)> = Vec::new();
    let label_of = |command: &str| {
        use crate::event::AgentType;
        let kind = AgentType::from_command(Some(command));
        options
            .agents
            .iter()
            .find(|a| {
                a.default_command.as_deref() == Some(command)
                    || (kind.is_some()
                        && AgentType::from_command(a.default_command.as_deref()) == kind)
            })
            .map(|a| a.display_name.clone())
            .unwrap_or_else(|| command.to_string())
    };
    if let Some(command) = options
        .default_command
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        agents.push((label_of(command), command.to_string()));
    }
    for id in &options.installed_agents {
        if let Some(agent) = options.agents.iter().find(|a| &a.id == id)
            && let Some(command) = agent.default_command.as_deref()
            && !agents.iter().any(|(_, c)| c == command)
        {
            agents.push((agent.display_name.clone(), command.to_string()));
        }
    }
    agents
}

/// Open the overlay on its first step.
pub(super) fn open(ui: &mut UiState) {
    let here = ui.deck_in_cluster != Some(true) && !reached_over_ssh();
    let on_this_computer = !reached_over_ssh();
    let generation = ui.add_deck.generation + 1;
    let (tx, rx) = mpsc::channel();
    ui.add_deck = AddDeck {
        generation,
        tx,
        rx,
        here,
        on_this_computer,
        ..AddDeck::default()
    };
    ui.mode = UiMode::AddDeck;
    let deck = &ui.add_deck;
    if let Some(link) = ui.substrate.link.clone()
        && here
    {
        let tx = deck.tx.clone();
        link.runtime.spawn(async move {
            let answer = match tokio::time::timeout(
                Duration::from_secs(10),
                link.client.new_agent_options(),
            )
            .await
            {
                Ok(Ok(GatedQuery::Answered(options))) => Ok(options),
                Ok(Ok(GatedQuery::Unsupported)) => {
                    Err("this deck is too old to start the agent that adds a deck".into())
                }
                Ok(Err(e)) => Err(escape_control_and_bidi(&e.to_string())),
                Err(_) => Err("the deck did not say which agents it can start".into()),
            };
            let _ = tx.send((generation, Answer::Options(answer)));
        });
    } else if here {
        ui.add_deck.agents = Some(Err("this TUI is not attached to a deck".into()));
    }
}

/// Open the settings screen, asking for the tools and the contexts.
fn open_settings(deck: &mut AddDeck) {
    deck.screen = Screen::Settings;
    deck.message = None;
    deck.scroll = 0;
    deck.spawn(|| Answer::Tools(Tool::Kubectl.state(), Tool::Helm.state()));
    let kubeconfig = deck.form.kubeconfig_path();
    deck.spawn(move || Answer::Contexts(setup::form::contexts(kubeconfig.as_deref())));
}

/// Apply every answer that arrived since the last frame, and ask an added
/// deck's readiness again when it is due.
pub(super) fn drain(ui: &mut UiState) {
    let deck = &mut ui.add_deck;
    while let Ok((generation, answer)) = deck.rx.try_recv() {
        if generation != deck.generation {
            continue;
        }
        match answer {
            Answer::Options(result) => deck.agents = Some(result.map(|o| agents_of(&o))),
            Answer::Tools(kubectl, helm) => {
                deck.kubectl = Some(kubectl);
                deck.helm = Some(helm);
                if deck.found.is_none() && !deck.finding {
                    deck.refresh_found();
                }
            }
            Answer::Contexts(Ok(contexts)) => {
                if deck.form.context.trim().is_empty()
                    && let Some(current) = contexts.current.clone()
                {
                    deck.form.context = current;
                    deck.refresh_found();
                }
                deck.contexts = Some(Ok(contexts.names));
            }
            Answer::Contexts(Err(why)) => deck.contexts = Some(Err(why)),
            Answer::Checked { round, .. } if round != deck.check_round => {}
            Answer::Checked { result, .. } => {
                deck.checking = false;
                match result {
                    Ok(report) => {
                        deck.report = Some(report);
                        deck.check_failed = None;
                    }
                    Err(why) => deck.check_failed = Some(why),
                }
            }
            Answer::Found { round, .. } if round != deck.found_round => {}
            Answer::Found { result, .. } => {
                deck.finding = false;
                deck.found = Some(result);
            }
            Answer::Progress(progress) => note_progress(&mut deck.progress, progress),
            Answer::Installed(result) => {
                deck.installing = false;
                match result {
                    Ok(Outcome::Added(entry)) => added(deck, entry),
                    Ok(Outcome::ShowCommand(shown)) => deck.screen = Screen::Shown(shown),
                    Err(why) => deck.install_failed = Some(why),
                }
            }
            Answer::Added(Ok(entry)) => added(deck, entry),
            Answer::Added(Err(why)) => {
                deck.message = Some(format!("Not added: {}", escape_control_and_bidi(&why)));
            }
            Answer::Ready(readiness) => {
                deck.polling = false;
                if !readiness.is_ready() {
                    deck.next_poll = Some(Instant::now() + READINESS_POLL);
                }
                deck.readiness = Some(readiness);
            }
        }
    }
    // A value that changed while the list is up makes it about another deck.
    if let Screen::Confirm { form, .. } = &deck.screen
        && **form != deck.form
    {
        deck.screen = Screen::Settings;
        deck.message =
            Some("The values changed, so press it again to see what it writes for them.".into());
    }
    if let Screen::Added(entry) = &deck.screen
        && !deck.polling
        && deck.next_poll.is_some_and(|due| Instant::now() >= due)
    {
        poll_readiness(deck, entry.clone());
    }
}

/// The deck was installed or added: show its readiness.
fn added(deck: &mut AddDeck, entry: ClusterDeckEntry) {
    deck.message = None;
    deck.readiness = None;
    poll_readiness(deck, entry.clone());
    deck.screen = Screen::Added(entry);
}

fn poll_readiness(deck: &mut AddDeck, entry: ClusterDeckEntry) {
    deck.polling = true;
    deck.next_poll = None;
    deck.spawn(move || {
        let readiness = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| runtime.block_on(readiness::check(&entry)))
            .unwrap_or_else(|e| Readiness::Unchecked { why: e.to_string() });
        Answer::Ready(readiness)
    });
}

/// The keys while the overlay is open. Typing goes to the edit in progress.
pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if key.code == KeyCode::Char('c') && ctrl {
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    if let Some((_, buffer)) = ui.add_deck.editing.as_mut() {
        return match key.code {
            KeyCode::Esc => Action::AddDeck(Press::Back),
            KeyCode::Enter => Action::AddDeck(Press::Enter),
            KeyCode::Char('u') if ctrl => {
                buffer.clear();
                Action::Continue
            }
            KeyCode::Backspace => {
                buffer.pop();
                Action::Continue
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                buffer.push(c);
                Action::Continue
            }
            _ => Action::Continue,
        };
    }
    let settings = ui.add_deck.screen == Screen::Settings;
    let press = match key.code {
        KeyCode::Esc => Press::Back,
        KeyCode::Up | KeyCode::Char('k') => Press::Up,
        KeyCode::Down | KeyCode::Char('j') => Press::Down,
        KeyCode::Left | KeyCode::Char('h') => Press::Left,
        KeyCode::Right | KeyCode::Char('l') => Press::Right,
        KeyCode::Enter => Press::Enter,
        KeyCode::PageUp => Press::PageUp,
        KeyCode::PageDown => Press::PageDown,
        KeyCode::Char('m') if ui.add_deck.screen == Screen::Where => Press::ByHand,
        KeyCode::Char('c') if settings => Press::Check,
        KeyCode::Char('i') if settings => Press::Install,
        KeyCode::Tab if settings => Press::NextPane,
        KeyCode::BackTab if settings => Press::PrevPane,
        KeyCode::Char('a') if settings => Press::AddFound,
        KeyCode::Char('p') if settings => Press::EditPurpose,
        KeyCode::Char('d') | KeyCode::Delete if settings => Press::RemoveCredential,
        KeyCode::Char('o') if matches!(ui.add_deck.screen, Screen::Added(_)) => Press::OpenNow,
        _ => return Action::Continue,
    };
    Action::AddDeck(press)
}

/// A paste while the overlay is open: into the edit in progress, its first
/// line only.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    if let Some((_, buffer)) = ui.add_deck.editing.as_mut() {
        buffer.push_str(text.lines().next().unwrap_or_default());
    }
}

/// Do what `press` asks. Starting the agent becomes a new card, through the
/// dashboard's own start path.
pub(super) fn press(ui: &mut UiState, press: Press) -> Option<Action> {
    let deck = &mut ui.add_deck;
    if let Some((edit, buffer)) = deck.editing.clone() {
        match press {
            Press::Enter if edit == Edit::Command => {
                deck.custom = buffer.trim().to_string();
                deck.editing = None;
                return start_agent(ui);
            }
            Press::Enter => finish_edit(deck),
            Press::Back => deck.editing = None,
            _ => {}
        }
        return None;
    }
    match (&deck.screen, press) {
        (_, Press::PageUp) => deck.scroll = deck.scroll.saturating_sub(5),
        (_, Press::PageDown) => {
            deck.scroll = (deck.scroll + 5).min(deck.overflow.get());
        }
        (Screen::Where, Press::Up | Press::Down) => {
            deck.choice = match deck.choice {
                Where::Ssh => Where::Cluster,
                Where::Cluster => Where::Ssh,
            };
            deck.message = None;
        }
        (Screen::Where, Press::Left | Press::Right) => {
            if let Some(Ok(agents)) = &deck.agents {
                // The agents, then Other.
                let n = agents.len() + 1;
                deck.agent = if press == Press::Left {
                    (deck.agent + n - 1) % n
                } else {
                    (deck.agent + 1) % n
                };
            }
        }
        (Screen::Where, Press::Enter) => return start_agent(ui),
        (Screen::Where, Press::ByHand) => {
            if deck.choice.by_hand() {
                if deck.on_this_computer {
                    open_settings(deck);
                } else {
                    deck.message = Some(setup::elsewhere_words());
                }
            }
        }
        (Screen::Where, Press::Back) => close(ui),
        (Screen::Where, _) => {}
        (Screen::Settings, _) => settings_press(ui, press),
        (Screen::Confirm { button, form, .. }, Press::Enter) => {
            let (button, form) = (*button, (**form).clone());
            begin_install(deck, button, form);
        }
        (Screen::Confirm { .. }, Press::Back) => deck.screen = Screen::Settings,
        (Screen::Confirm { .. }, _) => {}
        (Screen::Installing, Press::Back) if !deck.installing => {
            deck.screen = Screen::Settings;
        }
        (Screen::Installing, _) => {}
        (Screen::Shown(_), Press::Back) => deck.screen = Screen::Settings,
        (Screen::Shown(_), _) => {}
        (Screen::Added(entry), Press::OpenNow) => {
            set_open_after_exit(entry.name.clone());
            ui.mode = UiMode::Normal;
            return Some(Action::DetachAndQuit);
        }
        (Screen::Added(_), Press::Back) => close(ui),
        (Screen::Added(_), _) => {}
    }
    None
}

fn close(ui: &mut UiState) {
    ui.add_deck.generation += 1;
    ui.mode = UiMode::Normal;
}

/// **Enter** on the first step: start the chosen agent in a new card here.
fn start_agent(ui: &mut UiState) -> Option<Action> {
    let deck = &mut ui.add_deck;
    if !deck.here {
        deck.message = Some(match deck.choice {
            Where::Cluster => setup::elsewhere_words(),
            Where::Ssh => setup::words::SSH_ELSEWHERE.to_string(),
        });
        return None;
    }
    let command = match &deck.agents {
        Some(Ok(agents)) => match agents.get(deck.agent) {
            Some((_, command)) => command.clone(),
            // Other: the command typed for it, asked for first.
            None if deck.custom.trim().is_empty() => {
                deck.editing = Some((Edit::Command, deck.custom.clone()));
                return None;
            }
            None => deck.custom.trim().to_string(),
        },
        Some(Err(why)) => {
            deck.message = Some(format!("No agent can be started: {why}"));
            return None;
        }
        None => return None,
    };
    let kind = deck.choice.kind();
    ui.add_deck.generation += 1;
    ui.mode = UiMode::Normal;
    Some(Action::SpawnPane(Box::new(NewPaneRequest {
        dir: crate::platform::paths::home_dir(),
        name: crate::remote_setup::DISPLAY_NAME.to_string(),
        command,
        orchestration_config: None,
        seed_prompt: None,
        // Not a kind the TUI seeds: the daemon composes this agent's brief.
        authoring_kind: Some(kind),
        repository: None,
        size: None,
    })))
}

/// Keys on the settings screen.
fn settings_press(ui: &mut UiState, press: Press) {
    let deck = &mut ui.add_deck;
    if deck.in_found {
        let count = match &deck.found {
            Some(Ok(found)) => found.decks.len(),
            _ => 0,
        };
        match press {
            Press::Up => deck.found_index = deck.found_index.saturating_sub(1),
            Press::Down => {
                deck.found_index = (deck.found_index + 1).min(count.saturating_sub(1));
            }
            Press::PrevPane | Press::Back => deck.in_found = false,
            Press::AddFound | Press::Enter => add_found(deck),
            Press::Check => check(deck),
            Press::Install => install(deck),
            _ => {}
        }
        return;
    }
    let rows = deck.rows();
    match press {
        Press::Up => deck.row = deck.row.saturating_sub(1),
        Press::Down => deck.row = (deck.row + 1).min(rows.len() - 1),
        Press::Left | Press::Right => {
            let forward = press == Press::Right;
            match deck.selected_row() {
                Row::Field(Field::Cluster) => {
                    if let Some(Ok(names)) = &deck.contexts
                        && !names.is_empty()
                    {
                        let at = names.iter().position(|n| *n == deck.form.context);
                        let n = names.len();
                        let next = match (at, forward) {
                            (Some(i), true) => (i + 1) % n,
                            (Some(i), false) => (i + n - 1) % n,
                            (None, _) => 0,
                        };
                        deck.form.context = names[next].clone();
                        deck.forget_check();
                        deck.refresh_found();
                    }
                }
                Row::Credential(i) => {
                    let purpose = &mut deck.form.credentials[i].purpose;
                    let at = CREDENTIAL_PURPOSES.iter().position(|p| p == purpose);
                    let n = CREDENTIAL_PURPOSES.len();
                    let next = match (at, forward) {
                        (Some(i), true) => (i + 1) % n,
                        (Some(i), false) => (i + n - 1) % n,
                        (None, _) => 0,
                    };
                    *purpose = CREDENTIAL_PURPOSES[next].to_string();
                    deck.forget_check();
                }
                _ => {}
            }
        }
        Press::Enter => match deck.selected_row() {
            Row::Field(field) => {
                let value = field_value(&deck.form, field).to_string();
                deck.editing = Some((Edit::Field(field), value));
            }
            Row::Advanced => deck.advanced = !deck.advanced,
            Row::Credential(i) => {
                let value = deck.form.credentials[i].secret.clone();
                deck.editing = Some((Edit::Secret(i), value));
            }
            Row::AddCredential => {
                deck.form.credentials.push(CredentialInput {
                    purpose: CREDENTIAL_PURPOSES[0].to_string(),
                    secret: String::new(),
                });
                let i = deck.form.credentials.len() - 1;
                deck.row = deck
                    .rows()
                    .iter()
                    .position(|r| *r == Row::Credential(i))
                    .unwrap_or(deck.row);
                deck.editing = Some((Edit::Secret(i), String::new()));
                deck.forget_check();
            }
        },
        Press::EditPurpose => {
            if let Row::Credential(i) = deck.selected_row() {
                let value = deck.form.credentials[i].purpose.clone();
                deck.editing = Some((Edit::Purpose(i), value));
            }
        }
        Press::RemoveCredential => {
            if let Row::Credential(i) = deck.selected_row() {
                deck.form.credentials.remove(i);
                deck.row = deck.row.min(deck.rows().len() - 1);
                deck.forget_check();
            }
        }
        Press::Check => check(deck),
        Press::Install => install(deck),
        Press::NextPane => {
            if matches!(&deck.found, Some(Ok(found)) if !found.decks.is_empty()) {
                deck.in_found = true;
            }
        }
        Press::AddFound => {}
        Press::Back => close(ui),
        _ => {}
    }
}

/// The form's text for `field`.
fn field_value(form: &SetupForm, field: Field) -> &str {
    match field {
        Field::Kubeconfig => &form.kubeconfig,
        Field::Cluster => &form.context,
        Field::Namespace => &form.namespace,
        Field::Name => &form.name,
        Field::Cpu => &form.cpu,
        Field::Memory => &form.memory,
        Field::StorageClass => &form.storage_class,
        Field::Credentials => "",
    }
}

/// Put the edit in progress into the form. The field keeps what was typed;
/// whether it is usable is the check's and Install's to say.
fn finish_edit(deck: &mut AddDeck) {
    let Some((edit, value)) = deck.editing.take() else {
        return;
    };
    let form = &mut deck.form;
    let cluster_changed = matches!(edit, Edit::Field(Field::Kubeconfig | Field::Cluster));
    match edit {
        Edit::Field(Field::Kubeconfig) => form.kubeconfig = value,
        Edit::Field(Field::Cluster) => form.context = value,
        Edit::Field(Field::Namespace) => form.namespace = value,
        Edit::Field(Field::Name) => form.name = value,
        Edit::Field(Field::Cpu) => form.cpu = value,
        Edit::Field(Field::Memory) => form.memory = value,
        Edit::Field(Field::StorageClass) => form.storage_class = value,
        Edit::Field(Field::Credentials) => {}
        Edit::Secret(i) => form.credentials[i].secret = value,
        Edit::Purpose(i) => form.credentials[i].purpose = value,
        Edit::Command => deck.custom = value,
    }
    deck.refusals.clear();
    deck.forget_check();
    if cluster_changed {
        if matches!(edit, Edit::Field(Field::Kubeconfig)) {
            let kubeconfig = deck.form.kubeconfig_path();
            // A kubeconfig holding a key never reaches kubectl's arguments:
            // its contexts are not read, and the screen says why.
            match setup::form::refuse_target(kubeconfig.as_deref(), None) {
                Err(why) => deck.contexts = Some(Err(why)),
                Ok(()) => deck
                    .spawn(move || Answer::Contexts(setup::form::contexts(kubeconfig.as_deref()))),
            }
        }
        deck.refresh_found();
    }
}

/// **Check**: run the check, unless a field stops it.
fn check(deck: &mut AddDeck) {
    if deck.checking || deck.installing {
        return;
    }
    if let Some(problem) = deck.kubectl.as_ref().and_then(|s| Tool::Kubectl.problem(s)) {
        deck.message = Some(problem);
        return;
    }
    let options = match deck.form.check_options(false) {
        Ok(options) => options,
        Err(refusals) => {
            deck.refusals = refusals;
            return;
        }
    };
    deck.refusals.clear();
    deck.message = None;
    deck.forget_check();
    deck.checking = true;
    let round = deck.check_round;
    deck.spawn(move || Answer::Checked {
        round,
        result: crate::cluster_deck_cli::check::run(&options),
    });
}

/// **Install** or **Install anyway**; or **Prepare and show the command**,
/// which first says what it writes, and where.
fn install(deck: &mut AddDeck) {
    if deck.checking || deck.installing {
        return;
    }
    if let Some(problem) = deck.kubectl.as_ref().and_then(|s| Tool::Kubectl.problem(s)) {
        deck.message = Some(problem);
        return;
    }
    let refusals = deck.form.install_refusals();
    if !refusals.is_empty() {
        deck.refusals = refusals;
        return;
    }
    deck.refusals.clear();
    deck.message = None;
    let button = deck.button();
    if button.route() == Route::ShowCommand {
        let values_file =
            setup::install::values_file_for(&crate::remote::default_remotes_path(), &deck.form);
        deck.scroll = 0;
        deck.screen = Screen::Confirm {
            button,
            writes: setup::install::show_command_writes(&deck.form, &values_file),
            form: Box::new(deck.form.clone()),
        };
        return;
    }
    let form = deck.form.clone();
    begin_install(deck, button, form);
}

/// Add `progress` to `list`: what a step ended with takes the place of its
/// line saying that it runs. The desktop's is `withProgress`.
fn note_progress(list: &mut Vec<Progress>, progress: Progress) {
    if matches!(progress.update, StepUpdate::Done(_) | StepUpdate::Failed(_)) {
        list.retain(|line| line.step != progress.step || line.update != StepUpdate::Running);
    }
    list.push(progress);
}

/// Run the install `button` asks for, on a thread of its own.
fn begin_install(deck: &mut AddDeck, button: InstallButton, form: SetupForm) {
    deck.progress.clear();
    deck.install_failed = None;
    deck.installing = true;
    deck.screen = Screen::Installing;
    deck.scroll = 0;
    let request = InstallRequest::new(form, button);
    let tx = deck.tx.clone();
    let generation = deck.generation;
    deck.spawn(move || {
        let outcome = crate::cluster_setup::install::install(&request, &mut |progress| {
            let _ = tx.send((generation, Answer::Progress(progress)));
        });
        Answer::Installed(outcome)
    });
}

/// **Add** the selected deck from the list.
fn add_found(deck: &mut AddDeck) {
    let Some(Ok(found)) = &deck.found else {
        return;
    };
    let Some(row) = found.decks.get(deck.found_index) else {
        return;
    };
    if let Some(name) = &row.here {
        deck.message = Some(setup::words::fill(
            setup::words::ALREADY_HERE,
            "name",
            &shown_field(name),
        ));
        return;
    }
    let Some(entry) = row.entry.clone() else {
        deck.message = Some(setup::words::NOT_A_DECK.into());
        return;
    };
    deck.message = Some(format!("Adding {}…", shown_field(&entry.name)));
    deck.spawn(move || Answer::Added(setup::add_found(entry)));
}

/// The name **Open it now** asks the process to open once this TUI has left.
static OPEN_AFTER_EXIT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_open_after_exit(name: String) {
    if let Ok(mut slot) = OPEN_AFTER_EXIT.lock() {
        *slot = Some(name);
    }
}

/// The deck **Open it now** chose, taken once, for the caller that ran the
/// TUI to open with `connect` after it left.
pub fn take_open_after_exit() -> Option<String> {
    OPEN_AFTER_EXIT.lock().ok().and_then(|mut slot| slot.take())
}

/// How often the attached deck in a cluster is asked whether it is ready,
/// until it is.
const ATTACHED_POLL: Duration = Duration::from_secs(60);

/// The readiness of the deck in a cluster this TUI is attached to, for the
/// footer, asked again every [`ATTACHED_POLL`] until it is ready.
pub(super) struct AttachedReadiness {
    pub(super) readiness: Option<Readiness>,
    next: Option<Instant>,
    asking: bool,
    tx: mpsc::Sender<Readiness>,
    rx: mpsc::Receiver<Readiness>,
}

impl Default for AttachedReadiness {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            readiness: None,
            next: None,
            asking: false,
            tx,
            rx,
        }
    }
}

/// Take the attached deck's last answer, and ask again when it is due. Only
/// a TUI attached to a deck in a cluster asks; a ready deck is not asked
/// again.
pub(super) fn poll_attached(ui: &mut UiState) {
    let attached = &mut ui.attached_readiness;
    while let Ok(readiness) = attached.rx.try_recv() {
        attached.asking = false;
        attached.next = (!readiness.is_ready()).then(|| Instant::now() + ATTACHED_POLL);
        attached.readiness = Some(readiness);
    }
    if ui.deck_in_cluster != Some(true)
        || attached.asking
        || attached.readiness.as_ref().is_some_and(Readiness::is_ready)
        || attached.next.is_some_and(|due| Instant::now() < due)
    {
        return;
    }
    let Some(link) = ui.substrate.link.clone() else {
        return;
    };
    attached.asking = true;
    let tx = attached.tx.clone();
    link.runtime.spawn(async move {
        let timeout = crate::substrate::TEST_TIMEOUT;
        let readiness =
            match tokio::time::timeout(timeout, link.client.test_substrate_connection()).await {
                Ok(Ok(GatedQuery::Answered(report))) => readiness::readiness(
                    &report,
                    crate::cluster_link::connection::attached().as_ref(),
                ),
                // Not a deck that can say: nothing for the footer.
                _ => Readiness::Ready,
            };
        let _ = tx.send(readiness);
    });
}

/// The footer line for the attached deck's readiness, when it is a deck in a
/// cluster that is not ready yet.
pub(super) fn readiness_footer(readiness: Option<&Readiness>) -> Option<String> {
    match readiness? {
        Readiness::Ready => None,
        Readiness::Unchecked { .. } => None,
        waiting @ Readiness::Waiting { lines, .. } => {
            let first = lines
                .first()
                .map(|l| format!(": {} — {}", l.title, l.message.trim_end_matches('.')))
                .unwrap_or_default();
            Some(format!(
                "{}{first}. Press , for the whole check.",
                waiting.headline()
            ))
        }
    }
}

/// The overlay's title for its screen.
fn title(deck: &AddDeck) -> String {
    match deck.screen {
        Screen::Where => " Add a deck ".to_string(),
        _ => format!(" {} ", setup::SETTINGS_TITLE),
    }
}

/// The body lines for the screen that is up, at `width` columns.
fn body_lines(deck: &AddDeck, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let dim = text_dim();
    let red = Style::default().fg(Color::Red);
    let green = Style::default().fg(Color::Green);
    let bold = text_primary().add_modifier(Modifier::BOLD);
    let wrap =
        |lines: &mut Vec<Line<'static>>, first: &str, rest: &str, text: &str, style: Style| {
            for line in substrate_view::wrapped(first, rest, text, width) {
                lines.push(Line::styled(line, style));
            }
        };
    match &deck.screen {
        Screen::Where => {
            lines.push(Line::styled(format!("  {}", setup::WHERE_TITLE), bold));
            lines.push(Line::from(""));
            for choice in Where::ALL {
                let mark = if choice == deck.choice {
                    "(•)"
                } else {
                    "( )"
                };
                let style = if choice == deck.choice {
                    text_primary().add_modifier(Modifier::BOLD)
                } else {
                    text_primary()
                };
                lines.push(Line::styled(format!("  {mark} {}", choice.label()), style));
            }
            lines.push(Line::from(""));
            let agent = match &deck.agents {
                _ if !deck.here => "an agent on your own computer".to_string(),
                None => "… (asking the deck)".to_string(),
                Some(Err(_)) => "no agent".to_string(),
                Some(Ok(agents)) => {
                    let label = match agents.get(deck.agent) {
                        Some((label, _)) => label.clone(),
                        None if deck.custom.trim().is_empty() => {
                            "Other (Enter types the command)".to_string()
                        }
                        None => format!("Other: {}", shown_value(deck.custom.trim())),
                    };
                    if agents.is_empty() {
                        label
                    } else {
                        format!("◀ {label} ▶")
                    }
                }
            };
            let by_hand = if deck.choice.by_hand() {
                format!("   or  m {}", setup::BY_HAND.to_lowercase())
            } else {
                String::new()
            };
            lines.push(Line::from(format!("  Install with {agent}{by_hand}")));
            if let Some((Edit::Command, buffer)) = &deck.editing {
                lines.push(Line::styled(
                    substrate_view::cut(&format!("  Command: {}▏", shown_value(buffer)), width),
                    text_primary().add_modifier(Modifier::REVERSED),
                ));
            }
            if matches!(&deck.agents, Some(Ok(agents)) if agents.is_empty()) && deck.here {
                wrap(
                    &mut lines,
                    "  ",
                    "  ",
                    setup::words::NO_AGENT_INSTALLED,
                    dim,
                );
            }
            wrap(
                &mut lines,
                "  ",
                "  ",
                if deck.choice == Where::Cluster {
                    setup::words::CLUSTER_AGENT_EXPLAINS
                } else {
                    setup::words::SSH_AGENT_EXPLAINS
                },
                dim,
            );
        }
        Screen::Settings => {
            let rows = deck.rows();
            for (i, row) in rows.iter().enumerate() {
                let selected = !deck.in_found && i == deck.row.min(rows.len() - 1);
                let marker = if selected { "› " } else { "  " };
                let style = if selected {
                    text_primary().add_modifier(Modifier::REVERSED)
                } else {
                    text_primary()
                };
                let editing = |edit: Edit| match &deck.editing {
                    Some((e, buffer)) if *e == edit => Some(format!("{}▏", shown_value(buffer))),
                    _ => None,
                };
                let text = match row {
                    Row::Field(field) => {
                        let value = field_value(&deck.form, *field);
                        let shown = editing(Edit::Field(*field)).unwrap_or_else(|| {
                            if value.is_empty() {
                                field.placeholder().to_string()
                            } else if *field == Field::Cluster {
                                format!("◀ {} ▶", shown_value(value))
                            } else {
                                shown_value(value)
                            }
                        });
                        let indent = if field.advanced() { "  " } else { "" };
                        format!(
                            "{marker}{indent}{:<w$}{shown}",
                            field.label(),
                            w = LABEL_WIDTH - indent.len()
                        )
                    }
                    Row::Advanced => {
                        format!(
                            "{marker}{} {}",
                            if deck.advanced { "▾" } else { "▸" },
                            setup::words::ADVANCED
                        )
                    }
                    Row::Credential(i) => {
                        let row = &deck.form.credentials[*i];
                        let purpose = editing(Edit::Purpose(*i))
                            .unwrap_or_else(|| format!("◀ {} ▶", shown_value(&row.purpose)));
                        let secret = editing(Edit::Secret(*i)).unwrap_or_else(|| {
                            if row.secret.is_empty() {
                                "namespace/secret/key".into()
                            } else {
                                shown_value(&row.secret)
                            }
                        });
                        format!("{marker}    {purpose}  {secret}")
                    }
                    Row::AddCredential => format!("{marker}    + add a credential"),
                };
                let value_dim = matches!(row, Row::Field(f) if field_value(&deck.form, *f).is_empty())
                    && !selected;
                lines.push(Line::styled(
                    substrate_view::cut(&text, width),
                    if value_dim { dim } else { style },
                ));
                if let Row::Field(field) = row {
                    for refusal in deck.refusals.iter().filter(|r| r.field == *field) {
                        wrap(&mut lines, "      ✗ ", "        ", &refusal.message, red);
                    }
                }
                if let Row::Credential(i) = row {
                    for refusal in deck
                        .refusals
                        .iter()
                        .filter(|r| r.field == Field::Credentials && r.row == Some(*i))
                    {
                        wrap(&mut lines, "      ✗ ", "        ", &refusal.message, red);
                    }
                }
            }
            for refusal in deck.refusals.iter().filter(|r| {
                (r.field == Field::Credentials && r.row.is_none())
                    || (!deck.advanced && r.field.advanced())
            }) {
                wrap(
                    &mut lines,
                    "  ✗ ",
                    "    ",
                    &format!("{}: {}", refusal.field.label(), refusal.message),
                    red,
                );
            }
            lines.push(Line::from(""));
            for (tool, state) in [(Tool::Kubectl, &deck.kubectl), (Tool::Helm, &deck.helm)] {
                match state {
                    None => lines.push(Line::styled("  … looking for kubectl and helm", dim)),
                    Some(state) => {
                        if let Some(problem) = tool.problem(state) {
                            wrap(&mut lines, "  ✗ ", "    ", &problem, red);
                        } else if let Some(found) = tool.found_line(state) {
                            wrap(&mut lines, "  ✓ ", "    ", &found, green);
                        }
                    }
                }
                if state.is_none() {
                    break;
                }
            }
            if let Some(Err(why)) = &deck.contexts {
                wrap(
                    &mut lines,
                    "  ✗ ",
                    "    ",
                    &format!(
                        "The kubeconfig's contexts could not be read: {}",
                        escape_control_and_bidi(why)
                    ),
                    red,
                );
            }
            if deck.checking {
                lines.push(Line::styled("  Checking the cluster…", dim));
            } else if let Some(why) = &deck.check_failed {
                wrap(
                    &mut lines,
                    "  ✗ ",
                    "    ",
                    &escape_control_and_bidi(why),
                    red,
                );
            } else if let Some(report) = &deck.report {
                lines.push(Line::styled("  Check", bold));
                for line in &report.lines {
                    let mark = crate::substrate::piece_mark(line.state);
                    let style = piece_style(line.state);
                    wrap(
                        &mut lines,
                        &format!("  [{mark}] {}: ", line.title),
                        "         ",
                        &escape_control_and_bidi(&line.message),
                        style,
                    );
                    if let Some(remedy) = &line.remedy {
                        wrap(
                            &mut lines,
                            "         → ",
                            "           ",
                            &escape_control_and_bidi(remedy),
                            text_primary(),
                        );
                    }
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::styled(format!("  {}:", setup::FOUND_TITLE), bold));
            match &deck.found {
                None if deck.finding => lines.push(Line::styled(
                    format!("    {}", setup::words::FOUND_SEARCHING),
                    dim,
                )),
                None => lines.push(Line::styled(
                    format!("    {}", setup::words::FOUND_CHOOSE),
                    dim,
                )),
                Some(Err(why)) => wrap(
                    &mut lines,
                    "    ",
                    "    ",
                    &escape_control_and_bidi(why),
                    red,
                ),
                Some(Ok(found)) if found.decks.is_empty() => {
                    lines.push(Line::styled(
                        format!("    {}", setup::words::FOUND_NONE),
                        dim,
                    ));
                }
                Some(Ok(found)) => {
                    for (i, row) in found.decks.iter().enumerate() {
                        let selected = deck.in_found && i == deck.found_index;
                        let state = if row.running {
                            "running"
                        } else {
                            "not running"
                        };
                        let action = match (&row.here, &row.entry) {
                            (Some(name), _) => {
                                format!("on this computer as {}", shown_field(name))
                            }
                            (None, Some(_)) => format!("[a {}]", setup::ADD.to_lowercase()),
                            (None, None) => "cannot be added".to_string(),
                        };
                        let text = format!(
                            "{} · namespace {}, {state} · {action}",
                            shown_field(&row.name),
                            shown_field(&row.namespace)
                        );
                        wrap(
                            &mut lines,
                            if selected { "  › " } else { "    " },
                            "      ",
                            &text,
                            if selected {
                                text_primary().add_modifier(Modifier::REVERSED)
                            } else {
                                text_primary()
                            },
                        );
                    }
                }
            }
            // With no deck found too, as the desktop shows it: one may be in
            // the namespace that could not be searched.
            if let Some(Ok(Found {
                unread: Some(unread),
                ..
            })) = &deck.found
            {
                wrap(&mut lines, "    ", "    ", unread, dim);
            }
        }
        Screen::Confirm { writes, .. } => {
            wrap(
                &mut lines,
                "  ",
                "  ",
                setup::words::SHOW_COMMAND_LEAD,
                bold,
            );
            lines.push(Line::from(""));
            for write in writes {
                wrap(&mut lines, "  • ", "    ", write, text_primary());
            }
            lines.push(Line::from(""));
            wrap(&mut lines, "  ", "  ", setup::words::SHOW_COMMAND_TAIL, dim);
        }
        Screen::Installing => {
            for progress in &deck.progress {
                let (mark, text, style) = match &progress.update {
                    StepUpdate::Running => ("…", progress.step.label().to_string(), text_primary()),
                    StepUpdate::Note(note) => ("·", note.clone(), dim),
                    StepUpdate::Done(done) => {
                        ("✓", format!("{}: {done}", progress.step.label()), green)
                    }
                    StepUpdate::Failed(why) => {
                        ("✗", format!("{}: {why}", progress.step.label()), red)
                    }
                };
                wrap(
                    &mut lines,
                    &format!("  {mark} "),
                    "    ",
                    &escape_control_and_bidi(&text),
                    style,
                );
            }
            if deck.installing {
                lines.push(Line::styled(format!("  {}", setup::words::INSTALLING), dim));
            } else if deck.install_failed.is_some() {
                lines.push(Line::from(""));
                lines.push(Line::styled(
                    "  Nothing after the failed step ran. Esc goes back to the settings to change them and try again.",
                    dim,
                ));
            }
        }
        Screen::Shown(shown) => {
            wrap(
                &mut lines,
                "  ",
                "  ",
                setup::words::SHOWN_LEAD,
                text_primary(),
            );
            lines.push(Line::from(""));
            wrap(
                &mut lines,
                "    ",
                "      ",
                &escape_control_and_bidi(&shown.helm),
                bold,
            );
            lines.push(Line::from(""));
            wrap(
                &mut lines,
                "  ",
                "  ",
                &setup::words::fill(
                    setup::words::SHOWN_VALUES_FILE,
                    "path",
                    &crate::cluster_deck_cli::shown_value(&shown.values_file.to_string_lossy()),
                ),
                text_primary(),
            );
            for line in shown.values.lines().take(12) {
                lines.push(Line::styled(
                    substrate_view::cut(&format!("    {}", escape_control_and_bidi(line)), width),
                    dim,
                ));
            }
            lines.push(Line::from(""));
            wrap(
                &mut lines,
                "  ",
                "  ",
                setup::words::SHOWN_ADD,
                text_primary(),
            );
            wrap(
                &mut lines,
                "    ",
                "      ",
                &escape_control_and_bidi(&shown.add),
                bold,
            );
            wrap(
                &mut lines,
                "  ",
                "  ",
                setup::words::SHOWN_OWNER,
                text_primary(),
            );
            wrap(
                &mut lines,
                "    ",
                "      ",
                &escape_control_and_bidi(&shown.owner),
                bold,
            );
            if let Some(note) = &shown.hidden {
                lines.push(Line::from(""));
                wrap(&mut lines, "  ", "  ", note, text_primary());
            }
        }
        Screen::Added(entry) => {
            wrap(
                &mut lines,
                "  ",
                "  ",
                &setup::words::fill(setup::words::ADDED, "name", &shown_field(&entry.name)),
                green,
            );
            lines.push(Line::from(""));
            match &deck.readiness {
                None => lines.push(Line::styled(
                    format!("  {}", setup::words::CHECKING_READINESS),
                    dim,
                )),
                Some(readiness) => {
                    let style = if readiness.is_ready() {
                        green
                    } else {
                        text_primary()
                    };
                    lines.push(Line::styled(
                        format!("  {}", readiness.headline()),
                        style.add_modifier(Modifier::BOLD),
                    ));
                    if let Readiness::Waiting {
                        owner_step,
                        lines: waiting,
                    } = readiness
                    {
                        for line in waiting {
                            let mark = crate::substrate::piece_mark(line.state);
                            wrap(
                                &mut lines,
                                &format!("  [{mark}] {}: ", line.title),
                                "         ",
                                &line.message,
                                piece_style(line.state),
                            );
                        }
                        if *owner_step {
                            lines.push(Line::from(""));
                            wrap(
                                &mut lines,
                                "  ",
                                "  ",
                                &readiness::owner_step_words(entry),
                                text_primary(),
                            );
                        }
                        lines.push(Line::styled(
                            format!(
                                "  {}",
                                setup::words::fill(
                                    setup::words::CHECKED_AGAIN,
                                    "seconds",
                                    &READINESS_POLL.as_secs().to_string()
                                )
                            ),
                            dim,
                        ));
                    }
                }
            }
        }
    }
    if let Some(message) = &deck.message {
        lines.push(Line::from(""));
        wrap(
            &mut lines,
            "  ",
            "  ",
            message,
            Style::default().fg(Color::Yellow),
        );
    }
    lines
}

/// What a field shows of `value`: a value that looks like a credential is
/// not drawn, so a key pasted into the wrong field does not stay on screen.
fn shown_value(value: &str) -> String {
    if crate::deck_list::hides(value) {
        setup::words::NOT_SHOWN_CREDENTIAL.to_string()
    } else {
        escape_control_and_bidi(value)
    }
}

fn piece_style(state: crate::substrate::check::PieceState) -> Style {
    use crate::substrate::check::PieceState;
    match state {
        PieceState::Pass => Style::default().fg(Color::Green),
        PieceState::Fail => Style::default().fg(Color::Red),
        PieceState::Skipped => text_dim(),
        PieceState::Info | PieceState::Unknown => Style::default().fg(Color::Yellow),
        PieceState::Warn => Style::default().fg(Color::Magenta),
    }
}

/// The hint line and the buttons for the screen that is up.
fn footer(deck: &AddDeck) -> (&'static str, Vec<Button>) {
    let b = |label: &str, key: &str, press: Press, enabled: bool| {
        Button::new(label, key, Action::AddDeck(press), enabled)
    };
    if matches!(deck.editing, Some((Edit::Command, _))) {
        return (
            "  Enter start the agent · Ctrl+u clear · Esc cancel",
            vec![
                b("Start the agent", "Enter", Press::Enter, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        );
    }
    if deck.editing.is_some() {
        return (
            "  Enter keep · Ctrl+u clear · Esc cancel the edit",
            vec![
                b("Keep", "Enter", Press::Enter, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        );
    }
    match &deck.screen {
        Screen::Where => (
            if deck.choice.by_hand() {
                "  ↑/↓ choose · ◀/▶ agent · Enter start · m by hand · Esc cancel"
            } else {
                "  ↑/↓ choose · ◀/▶ agent · Enter start · Esc cancel"
            },
            {
                let mut buttons = vec![b("Start the agent", "Enter", Press::Enter, true)];
                if deck.choice.by_hand() {
                    buttons.push(b(setup::BY_HAND, "m", Press::ByHand, true));
                }
                buttons.push(b("Cancel", "Esc", Press::Back, true));
                buttons
            },
        ),
        Screen::Settings if deck.in_found => (
            "  ↑/↓ choose · a add · Shift+Tab back to the fields · Esc back",
            vec![
                b(setup::ADD, "a", Press::AddFound, true),
                b("Back", "Shift+Tab", Press::PrevPane, true),
            ],
        ),
        Screen::Settings => {
            let busy = deck.checking || deck.installing;
            let usable = !deck.kubectl_missing();
            (
                "  ↑/↓ choose · Enter edit · ◀/▶ change · Tab found decks · Esc cancel",
                vec![
                    b(setup::CHECK, "c", Press::Check, usable && !busy),
                    b(deck.button().label(), "i", Press::Install, usable && !busy),
                    b("Cancel", "Esc", Press::Back, true),
                ],
            )
        }
        Screen::Confirm { .. } => (
            "  Enter writes them and shows the command · Esc back to the settings",
            vec![
                b(setup::words::CONFIRM_WRITE, "Enter", Press::Enter, true),
                b("Back", "Esc", Press::Back, true),
            ],
        ),
        Screen::Installing => (
            if deck.installing {
                "  Installing; each step is shown as it runs"
            } else {
                "  Esc back to the settings"
            },
            vec![b("Back", "Esc", Press::Back, !deck.installing)],
        ),
        Screen::Shown(_) => (
            "  PgUp/PgDn scroll · Esc back to the settings",
            vec![b("Back", "Esc", Press::Back, true)],
        ),
        Screen::Added(_) => (
            "  o open it now · Esc back to the dashboard",
            vec![
                b(setup::OPEN_NOW, "o", Press::OpenNow, true),
                b("Close", "Esc", Press::Back, true),
            ],
        ),
    }
}

/// Draw the overlay over `area`; returns its buttons' click targets.
pub(super) fn render(frame: &mut Frame, area: Rect, deck: &AddDeck) -> Vec<(Action, Rect)> {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(2));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let lines = body_lines(deck, inner_width.saturating_sub(1));
    let wanted = lines.len().saturating_add(3 + 2);
    let popup_height = wanted.min(usize::from(area.height.saturating_sub(2))) as u16;
    let x = area.x + (area.width.saturating_sub(popup_width)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);
    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title(deck))
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);
    let footer_height: u16 = 3.min(inner.height);
    let body_height = inner.height.saturating_sub(footer_height);
    let overflow = lines.len().saturating_sub(usize::from(body_height));
    deck.overflow.set(overflow);
    // Keep the selected row in view on a short terminal.
    // The found decks are last, so in their list the body scrolls to its end.
    let wanted_line = match deck.screen {
        Screen::Settings if deck.in_found => lines.len(),
        Screen::Settings => deck.row,
        _ => 0,
    };
    let scroll = deck
        .scroll
        .max(wanted_line.saturating_sub(usize::from(body_height).saturating_sub(1)))
        .min(overflow);
    frame.render_widget(
        Paragraph::new(lines).scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
        Rect::new(inner.x, inner.y, inner.width, body_height),
    );
    let footer_area = Rect::new(inner.x, inner.y + body_height, inner.width, footer_height);
    let (hint, buttons) = footer(deck);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(""),
            Line::styled(
                substrate_view::cut(hint, usize::from(inner.width)),
                text_dim(),
            ),
        ]),
        footer_area,
    );
    let row = Rect {
        x: footer_area.x,
        y: footer_area.y + footer_area.height.saturating_sub(2).min(1),
        width: footer_area.width,
        height: 1,
    };
    render_modal_button_row(frame, &buttons, row, 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_deck_cli::Line as CheckLine;
    use crate::cluster_setup::FoundDeck;
    use crate::cluster_setup::install::Step;
    use crate::cluster_setup::readiness::ReadinessLine;
    use crate::substrate::check::PieceState;
    use spec::spec;

    /// Two made-up credentials, of shapes the token check knows.
    const TOKENS: [&str; 2] = [
        "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q",
        "sk-ant-api03-Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q4w",
    ];

    fn agents() -> Vec<(String, String)> {
        vec![
            ("Claude Code".into(), "claude".into()),
            ("OpenCode".into(), "opencode".into()),
        ]
    }

    /// The overlay opened on this computer's deck, the deck's agents known.
    fn opened() -> UiState {
        let mut ui = UiState {
            mode: UiMode::AddDeck,
            ..UiState::default()
        };
        ui.add_deck.agents = Some(Ok(agents()));
        ui
    }

    /// The settings screen with both tools found and a cluster chosen.
    fn settings() -> UiState {
        let mut ui = opened();
        let deck = &mut ui.add_deck;
        deck.screen = Screen::Settings;
        deck.kubectl = Some(ToolState::Found {
            version: "v1.31.2".into(),
        });
        deck.helm = Some(ToolState::Found {
            version: "v3.16.2".into(),
        });
        deck.contexts = Some(Ok(vec!["kind-dot".into(), "prod-eu".into()]));
        deck.form.context = "kind-dot".into();
        deck.form.name = "team-deck".into();
        ui
    }

    fn found() -> Found {
        Found {
            decks: vec![
                FoundDeck {
                    name: "team-deck".into(),
                    namespace: "dot-agent-deck".into(),
                    id: "k7m2q4xa".into(),
                    running: true,
                    here: Some("team-deck".into()),
                    entry: None,
                },
                FoundDeck {
                    name: "review".into(),
                    namespace: "team-b".into(),
                    id: "p3n5r7ta".into(),
                    running: false,
                    here: None,
                    entry: Some(entry("review")),
                },
            ],
            unread: None,
        }
    }

    fn entry(name: &str) -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: name.into(),
            id: "p3n5r7ta".into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-b".into(),
        }
    }

    fn drawn(ui: &UiState, width: u16, height: u16) -> (String, Vec<(Action, Rect)>) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut targets = Vec::new();
        terminal
            .draw(|frame| targets = render(frame, frame.area(), &ui.add_deck))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        (text, targets)
    }

    fn key(ui: &mut UiState, code: KeyCode) -> Option<Action> {
        match handle_key(KeyEvent::new(code, KeyModifiers::NONE), ui) {
            Action::AddDeck(p) => press(ui, p),
            _ => None,
        }
    }

    /// A namespace named like a token, which the user may list but not
    /// search, is hidden on the screen, with nothing of the name left; the
    /// note that it was not searched is there with a deck found elsewhere and
    /// with none.
    #[cfg(unix)]
    #[test]
    fn a_namespace_that_could_not_be_searched_is_drawn_hidden() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let kubectl = dir.path().join("kubectl");
        // SAFETY: nextest runs each test in a process of its own.
        unsafe {
            std::env::set_var(crate::cluster_link::kubectl::KUBECTL_ENV, &kubectl);
            std::env::set_var(
                "DOT_AGENT_DECK_CLUSTER_DECKS",
                dir.path().join("cluster-decks.toml"),
            );
        }
        for (in_team_a, row) in [
            (r"team-a\tweb\tk7m2q4xa\t1\n", "web · namespace team-a"),
            ("", setup::words::FOUND_NONE),
        ] {
            crate::test_isolation::write_script(
                &kubectl,
                format!(
                    "#!/bin/sh\ncase \"$*\" in\n\
                     *' get namespaces '*) printf 'team-a\\nglpat-aaaaaaaaaaaaaaaaaaaa\\n' ;;\n\
                     *--namespace=team-a*) printf '{in_team_a}' ;;\n\
                     *) echo 'statefulsets.apps is forbidden' >&2; exit 1 ;;\nesac\n"
                ),
            )
            .unwrap();
            std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut ui = settings();
            ui.add_deck.found = Some(setup::found_decks(None, "kind-dev"));
            let (text, _) = drawn(&ui, 160, 50);
            let words = text
                .replace('│', " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let list = words
                .split_once(&format!("{}: ", setup::FOUND_TITLE))
                .unwrap_or_else(|| panic!("{text}"))
                .1;
            assert!(list.starts_with(row), "{text}");
            assert!(
                words.contains(
                    "Not searched, since they could not be listed: \
                     namespace (hidden: it looks like a credential)"
                ),
                "{text}"
            );
            assert!(!text.contains("glpat") && !text.contains("aaaa"), "{text}");
        }
    }

    /// Scenario: Press A on the dashboard. Add a deck asks where the new deck should run, with the cluster chosen, the agent that will install it, and Set it up by hand; at 80×24 every word still fits.
    #[spec("cluster/setup/072")]
    #[test]
    fn setup_072_add_a_deck_asks_where_and_offers_the_agent_and_by_hand() {
        let kb = crate::keybindings::KeybindingConfig::default();
        assert!(kb.matches(
            crate::keybindings::Action::AddDeck,
            &KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT)
        ));
        let mut ui = opened();
        let (text, targets) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_where", text);
        assert!(
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::AddDeck(Press::ByHand)))
        );
        let (text, _) = drawn(&ui, 80, 24);
        insta::assert_snapshot!("add_deck_where_80x24", text);
        // Another machine has no by-hand path here: `remote add` is it.
        key(&mut ui, KeyCode::Down);
        let (text, targets) = drawn(&ui, 100, 30);
        assert!(text.contains("(•) Another machine (SSH)"), "{text}");
        assert!(!text.contains("set it up by hand"), "{text}");
        assert!(
            !targets
                .iter()
                .any(|(a, _)| matches!(a, Action::AddDeck(Press::ByHand)))
        );
    }

    /// Scenario: On the first step choose the second agent with Right and press Enter. A new card starts that agent in the home directory as the agent that adds a deck in a cluster, its brief composed by the deck; Down, then Enter, starts the one that adds a deck on another machine.
    #[spec("cluster/setup/073")]
    #[test]
    fn setup_073_enter_starts_the_chosen_agent_with_the_kind_the_deck_briefs() {
        let mut ui = opened();
        key(&mut ui, KeyCode::Right);
        let Some(Action::SpawnPane(request)) = key(&mut ui, KeyCode::Enter) else {
            panic!("Enter starts the agent");
        };
        assert_eq!(request.command, "opencode");
        assert_eq!(
            request.authoring_kind,
            Some(crate::authoring_seeds::AuthoringKind::AddClusterDeck)
        );
        assert!(request.seed_prompt.is_none(), "the deck composes the brief");
        assert_eq!(request.dir, crate::platform::paths::home_dir());
        assert_eq!(request.name, crate::remote_setup::DISPLAY_NAME);
        assert_eq!(ui.mode, UiMode::Normal);

        let mut ui = opened();
        key(&mut ui, KeyCode::Down);
        let Some(Action::SpawnPane(request)) = key(&mut ui, KeyCode::Enter) else {
            panic!("Enter starts the agent");
        };
        assert_eq!(request.command, "claude");
        assert_eq!(
            request.authoring_kind,
            Some(crate::authoring_seeds::AuthoringKind::AddDeck)
        );

        // No agent installed: the overlay says so, and Enter asks for the
        // command Other starts instead of starting anything.
        let mut ui = opened();
        ui.add_deck.agents = Some(Ok(vec![]));
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("No supported agent"), "{text}");
        assert!(key(&mut ui, KeyCode::Enter).is_none());
        assert_eq!(ui.mode, UiMode::AddDeck);
        assert!(matches!(ui.add_deck.editing, Some((Edit::Command, _))));
    }

    /// Scenario: Open Add a deck in a TUI attached to a deck in a cluster and press Enter, then m. Nothing starts: the overlay shows the command to run on your own computer, where the kubeconfig is, for both.
    #[spec("cluster/setup/074")]
    #[test]
    fn setup_074_a_tui_attached_elsewhere_shows_the_command_to_run_here() {
        let mut ui = opened();
        ui.add_deck.here = false;
        ui.add_deck.on_this_computer = false;
        assert!(key(&mut ui, KeyCode::Enter).is_none());
        assert_eq!(ui.mode, UiMode::AddDeck);
        assert_eq!(
            ui.add_deck.message.as_deref(),
            Some(setup::elsewhere_words().as_str())
        );
        assert!(setup::elsewhere_words().contains(setup::SETUP_COMMAND));
        ui.add_deck.message = None;
        key(&mut ui, KeyCode::Char('m'));
        assert_eq!(ui.add_deck.screen, Screen::Where);
        assert_eq!(
            ui.add_deck.message.as_deref(),
            Some(setup::elsewhere_words().as_str())
        );
        let (text, _) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_elsewhere", text);
        // A TUI on a cluster deck that runs on this computer can still set it
        // up by hand: kubectl is here.
        let mut ui = opened();
        ui.add_deck.here = false;
        key(&mut ui, KeyCode::Char('m'));
        assert_eq!(ui.add_deck.screen, Screen::Settings);
    }

    /// Scenario: On Set it up by hand, with kubectl and helm found, a check run and two decks found in the cluster, the screen shows each field, both tools, the check's lines and the decks with Add; at 80×24 the selected row stays in view.
    #[spec("cluster/setup/075")]
    #[test]
    fn setup_075_the_settings_screen_shows_fields_tools_check_and_found_decks() {
        let mut ui = settings();
        let (text, _) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_settings", text);
        ui.add_deck.report = Some(Report {
            lines: vec![
                CheckLine {
                    state: PieceState::Pass,
                    title: "Cluster",
                    message: "context kind-dot answers, running Kubernetes v1.31.0".into(),
                    remedy: None,
                },
                CheckLine {
                    state: PieceState::Warn,
                    title: "Substrate",
                    message: "its version could not be read".into(),
                    remedy: Some("Install anyway installs the deck regardless.".into()),
                },
            ],
        });
        ui.add_deck.found = Some(Ok(found()));
        let (text, _) = drawn(&ui, 100, 40);
        insta::assert_snapshot!("add_deck_settings_checked", text);
        assert!(text.contains("Install anyway"), "{text}");
        ui.add_deck.row = 7;
        let (text, _) = drawn(&ui, 80, 24);
        insta::assert_snapshot!("add_deck_settings_80x24", text);
        assert!(
            text.contains("› ▸ Advanced") || text.contains("› ▾ Advanced"),
            "{text}"
        );
    }

    /// A custom credential typed with its prefix last keeps the prefix's
    /// space in what the install is given.
    #[test]
    fn a_typed_prefix_keeps_its_space_in_the_install() {
        let mut ui = settings();
        ui.add_deck.advanced = true;
        ui.add_deck.form.credentials.push(CredentialInput {
            purpose: "custom:models.example.com".into(),
            secret: String::new(),
        });
        let rows = ui.add_deck.rows();
        ui.add_deck.row = rows
            .iter()
            .position(|row| *row == Row::Credential(0))
            .unwrap();
        key(&mut ui, KeyCode::Enter);
        for c in "a/b/c,env=MODELS_KEY,prefix=Key ".chars() {
            key(&mut ui, KeyCode::Char(c));
        }
        key(&mut ui, KeyCode::Enter);
        assert_eq!(
            ui.add_deck.form.credential_flags(),
            ["custom:models.example.com=a/b/c,env=MODELS_KEY,prefix=Key "]
        );
    }

    /// Scenario: Edit each field of Set it up by hand, typing a made-up key into it, and press i. Install is refused for that field, and neither the field nor the refusal shows the key, for each of two key shapes.
    #[spec("cluster/setup/076")]
    #[test]
    fn setup_076_a_key_typed_into_any_field_is_refused_and_never_drawn() {
        for token in TOKENS {
            let mut ui = settings();
            ui.add_deck.advanced = true;
            ui.add_deck.form.credentials.push(CredentialInput {
                purpose: "anthropic".into(),
                secret: String::new(),
            });
            let rows = ui.add_deck.rows();
            for (i, row) in rows.iter().enumerate() {
                if matches!(row, Row::Advanced | Row::AddCredential) {
                    continue;
                }
                ui.add_deck.row = i;
                key(&mut ui, KeyCode::Enter);
                handle_key(
                    KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                    &mut ui,
                );
                paste(&mut ui, token);
                let (text, _) = drawn(&ui, 100, 40);
                assert!(!text.contains(token), "the edit shows no key:\n{text}");
                key(&mut ui, KeyCode::Enter);
            }
            key(&mut ui, KeyCode::Char('i'));
            assert_eq!(
                ui.add_deck.screen,
                Screen::Settings,
                "nothing was installed"
            );
            let refused: Vec<Field> = ui.add_deck.refusals.iter().map(|r| r.field).collect();
            for field in [
                Field::Kubeconfig,
                Field::Cluster,
                Field::Namespace,
                Field::Name,
                Field::Cpu,
                Field::Memory,
                Field::StorageClass,
                Field::Credentials,
            ] {
                assert!(
                    refused.contains(&field),
                    "{field:?} is refused: {refused:?}"
                );
            }
            let (text, _) = drawn(&ui, 100, 60);
            assert!(!text.contains(token), "the screen shows no key:\n{text}");
            for refusal in &ui.add_deck.refusals {
                assert!(!refusal.message.contains(token), "{refusal:?}");
            }
        }
    }

    /// Scenario: Press i on Set it up by hand with a size typed. The installing screen lists each step as it reports, then a failure stops it and Esc goes back; a made-up key in a step's words is not drawn. Prepare and show the command's last screen lists the helm command, the values file and what to run after it.
    #[spec("cluster/setup/077")]
    #[test]
    fn setup_077_install_shows_each_step_and_show_the_command_lists_what_to_run() {
        let mut ui = settings();
        ui.add_deck.screen = Screen::Installing;
        ui.add_deck.installing = true;
        for progress in [
            Progress {
                step: Step::Check,
                update: StepUpdate::Done("no check failed".into()),
            },
            Progress {
                step: Step::Prepare,
                update: StepUpdate::Note("created namespace dot-agent-deck".into()),
            },
            Progress {
                step: Step::Helm,
                update: StepUpdate::Running,
            },
        ] {
            note_progress(&mut ui.add_deck.progress, progress);
        }
        let (text, targets) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_installing", text);
        assert!(
            targets
                .iter()
                .all(|(a, _)| !matches!(a, Action::AddDeck(Press::Back))),
            "Back is disabled while it runs"
        );
        assert!(key(&mut ui, KeyCode::Esc).is_none());
        assert_eq!(ui.add_deck.screen, Screen::Installing);
        ui.add_deck.installing = false;
        ui.add_deck.install_failed = Some("helm failed".into());
        let failed = Progress {
            step: Step::Helm,
            update: StepUpdate::Failed(format!("Error: bad value {}", TOKENS[0])),
        };
        note_progress(&mut ui.add_deck.progress, failed);
        let (text, _) = drawn(&ui, 100, 30);
        assert_eq!(text.matches(Step::Helm.label()).count(), 1, "{text}");
        assert!(!text.contains('…'), "no step still runs: {text}");
        assert!(text.contains("Nothing after the failed step ran"), "{text}");
        key(&mut ui, KeyCode::Esc);
        assert_eq!(ui.add_deck.screen, Screen::Settings);

        ui.add_deck.screen = Screen::Shown(ShownCommand {
            helm: "helm install team-deck oci://ghcr.io/vfarcic/charts/dot-agent-deck --version 0.1.0 --kube-context kind-dot --namespace dot-agent-deck --values /home/dev/.config/dot-agent-deck/cluster-values/dot-agent-deck.team-deck.kind-dot.yaml".into(),
            values_file: "/home/dev/.config/dot-agent-deck/cluster-values/dot-agent-deck.team-deck.kind-dot.yaml".into(),
            values: "deck:\n  id: k7m2q4xa\nsize:\n  cpu: \"2\"\n  memory: 4Gi\n".into(),
            add: "dot-agent-deck remote add team-deck --kubernetes --context kind-dot --namespace dot-agent-deck".into(),
            owner: "dot-agent-deck cluster-deck owner-commands --context kind-dot --namespace dot-agent-deck --name team-deck".into(),
            hidden: None,
        });
        let (text, _) = drawn(&ui, 100, 40);
        insta::assert_snapshot!("add_deck_shown", text);
    }

    /// Scenario: The installing step adds the deck. The overlay shows it added, its readiness lines and the Substrate owner's step while it waits, and o leaves this TUI to open it.
    #[spec("cluster/setup/078")]
    #[test]
    fn setup_078_an_added_deck_shows_its_readiness_and_open_it_now() {
        let mut ui = settings();
        let deck = entry("team-deck");
        ui.add_deck.screen = Screen::Added(deck.clone());
        ui.add_deck.readiness = Some(Readiness::Waiting {
            owner_step: true,
            lines: vec![ReadinessLine {
                title: "Router".into(),
                state: PieceState::Fail,
                message: "the deck may not reach the Substrate router yet".into(),
                remedy: None,
            }],
        });
        let (text, targets) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_added", text);
        assert!(
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::AddDeck(Press::OpenNow)))
        );
        let (text, _) = drawn(&ui, 80, 24);
        insta::assert_snapshot!("add_deck_added_80x24", text);
        let _ = take_open_after_exit();
        assert!(matches!(
            key(&mut ui, KeyCode::Char('o')),
            Some(Action::DetachAndQuit)
        ));
        assert_eq!(take_open_after_exit().as_deref(), Some("team-deck"));
        assert_eq!(take_open_after_exit(), None, "taken once");
    }

    /// Scenario: On Set it up by hand press Tab, Down and a. The second found deck is the selected one, and Add starts registering it; a deck already here says its name instead.
    #[spec("cluster/setup/079")]
    #[test]
    fn setup_079_tab_moves_to_the_found_decks_and_a_adds_the_selected_one() {
        let mut ui = settings();
        ui.add_deck.found = Some(Ok(found()));
        key(&mut ui, KeyCode::Tab);
        assert!(ui.add_deck.in_found);
        key(&mut ui, KeyCode::Char('a'));
        assert_eq!(
            ui.add_deck.message.as_deref(),
            Some("It is already on this computer as team-deck.")
        );
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Char('a'));
        assert_eq!(ui.add_deck.message.as_deref(), Some("Adding review…"));
        key(&mut ui, KeyCode::BackTab);
        assert!(!ui.add_deck.in_found);
        // An answer for an earlier opening is dropped.
        let stale = ui.add_deck.generation.wrapping_sub(1);
        ui.add_deck
            .tx
            .send((stale, Answer::Added(Ok(entry("review")))))
            .unwrap();
        drain(&mut ui);
        assert_eq!(ui.add_deck.screen, Screen::Settings);
    }

    /// Scenario: Without helm, press i on Set it up by hand. Nothing is written yet: the screen says what Prepare and show the command writes in which cluster and namespace and on this computer, and Esc goes back; with an unread Substrate version the button says anyway and carries the acknowledgement. A shown command's text is drawn escaped.
    #[spec("cluster/setup/090")]
    #[test]
    fn setup_090_prepare_and_show_the_command_says_what_it_writes_before_it_writes() {
        let mut ui = settings();
        ui.add_deck.helm = Some(ToolState::Missing);
        ui.add_deck.form.namespace = "team-a".into();
        ui.add_deck.form.cpu = "2".into();
        ui.add_deck.form.memory = "8Gi".into();
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("Prepare and show the command"), "{text}");
        key(&mut ui, KeyCode::Char('i'));
        let Screen::Confirm {
            button,
            writes,
            form,
        } = ui.add_deck.screen.clone()
        else {
            panic!("i asks first: {:?}", ui.add_deck.screen);
        };
        assert_eq!(button, InstallButton::ShowCommand);
        assert!(!ui.add_deck.installing, "nothing runs before Enter");
        assert!(ui.add_deck.progress.is_empty());
        assert_eq!(writes.len(), 3, "{writes:?}");
        assert!(writes[2].contains("cluster-values"), "{writes:?}");
        // The values file's path is this computer's; draw a fixed one.
        ui.add_deck.screen = Screen::Confirm {
            button,
            form,
            writes: setup::install::show_command_writes(
                &ui.add_deck.form,
                std::path::Path::new(
                    "/home/dev/.config/dot-agent-deck/cluster-values/team-a.team-deck.0123456789abcdef.yaml",
                ),
            ),
        };
        let (text, targets) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("add_deck_confirm_show_command", text);
        assert!(text.contains(setup::words::SHOW_COMMAND_LEAD), "{text}");
        assert!(text.contains("context kind-dot"), "{text}");
        assert!(text.contains("namespace team-a"), "{text}");
        assert!(text.contains(setup::words::CONFIRM_WRITE), "{text}");
        assert!(
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::AddDeck(Press::Enter)))
        );
        key(&mut ui, KeyCode::Esc);
        assert_eq!(ui.add_deck.screen, Screen::Settings);
        assert!(!ui.add_deck.installing);

        // A value that changes while the list is up (an answer that fills in
        // the context, say) makes it about another deck: back to the
        // settings, and Enter installs nothing.
        key(&mut ui, KeyCode::Char('i'));
        assert!(matches!(ui.add_deck.screen, Screen::Confirm { .. }));
        ui.add_deck.form.context = "prod-eu".into();
        drain(&mut ui);
        assert_eq!(ui.add_deck.screen, Screen::Settings);
        key(&mut ui, KeyCode::Enter);
        assert!(
            !ui.add_deck.installing,
            "nothing installs for a list of other values"
        );
        ui.add_deck.form.context = "kind-dot".into();
        ui.add_deck.editing = None;

        // An unread Substrate version, still without helm: the button says
        // anyway, and what it asks for accepts the version.
        ui.add_deck.report = Some(Report {
            lines: vec![CheckLine {
                state: PieceState::Warn,
                title: "Substrate",
                message: "its version could not be read".into(),
                remedy: None,
            }],
        });
        let (text, _) = drawn(&ui, 100, 40);
        assert!(
            text.contains("Prepare and show the command anyway"),
            "{text}"
        );
        key(&mut ui, KeyCode::Char('i'));
        let Screen::Confirm { button, .. } = ui.add_deck.screen.clone() else {
            panic!("i asks first");
        };
        assert!(button.accepts_unread_substrate());
        assert_eq!(button.route(), Route::ShowCommand);

        ui.add_deck.screen = Screen::Shown(ShownCommand {
            helm: "helm install team-deck x --kube-context kind\u{202e}dot".into(),
            values_file: "/home/dev/v.yaml".into(),
            values: "deck:\n  name: \u{1b}[2Jteam\n".into(),
            add: "dot-agent-deck remote add team-deck --context kind\u{202e}dot".into(),
            owner: "dot-agent-deck cluster-deck owner-commands --context kind\u{202e}dot".into(),
            hidden: None,
        });
        let (text, _) = drawn(&ui, 100, 40);
        assert!(!text.contains(['\u{202e}', '\u{1b}']), "{text:?}");
    }

    /// Scenario: On the first step choose Other with Right, press Enter, type a command and press Enter. The agent that adds a deck in a cluster starts with that command, as the desktop app's Other does.
    #[spec("cluster/setup/091")]
    #[test]
    fn setup_091_other_starts_the_setup_agent_with_a_typed_command() {
        let mut ui = opened();
        key(&mut ui, KeyCode::Right);
        key(&mut ui, KeyCode::Right);
        let (text, _) = drawn(&ui, 100, 30);
        assert!(
            text.contains("◀ Other (Enter types the command) ▶"),
            "{text}"
        );
        assert!(key(&mut ui, KeyCode::Enter).is_none());
        assert!(matches!(ui.add_deck.editing, Some((Edit::Command, _))));
        paste(&mut ui, "devbox run claude");
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("Command: devbox run claude"), "{text}");
        let Some(Action::SpawnPane(request)) = key(&mut ui, KeyCode::Enter) else {
            panic!("Enter starts the agent with the command");
        };
        assert_eq!(request.command, "devbox run claude");
        assert_eq!(
            request.authoring_kind,
            Some(crate::authoring_seeds::AuthoringKind::AddClusterDeck)
        );
        // Right past Other comes back to the first agent.
        let mut ui = opened();
        for _ in 0..3 {
            key(&mut ui, KeyCode::Right);
        }
        assert_eq!(ui.add_deck.agent, 0);
        // A key typed as the command is not drawn.
        let mut ui = opened();
        ui.add_deck.agent = 2;
        key(&mut ui, KeyCode::Enter);
        paste(&mut ui, TOKENS[0]);
        let (text, _) = drawn(&ui, 100, 30);
        assert!(!text.contains(TOKENS[0]), "{text}");
    }

    /// Scenario: Type a made-up key into Kubeconfig on Set it up by hand and press Enter. Its contexts and the cluster's decks are not looked up with it: the screen says the Kubeconfig field is refused, without the key.
    #[spec("cluster/setup/092")]
    #[test]
    fn setup_092_a_key_in_the_kubeconfig_never_reaches_kubectl() {
        let mut ui = settings();
        ui.add_deck.row = 0;
        key(&mut ui, KeyCode::Enter);
        paste(&mut ui, &format!("/home/dev/{}", TOKENS[0]));
        key(&mut ui, KeyCode::Enter);
        let Some(Err(why)) = &ui.add_deck.contexts else {
            panic!("the contexts are not read: {:?}", ui.add_deck.contexts);
        };
        assert!(why.starts_with("Kubeconfig: "), "{why}");
        assert!(!why.contains(TOKENS[0]), "{why}");
        assert!(!ui.add_deck.finding, "the cluster is not searched");
        assert!(matches!(&ui.add_deck.found, Some(Err(why)) if why.starts_with("Kubeconfig: ")));
        let (text, _) = drawn(&ui, 100, 40);
        assert!(!text.contains(TOKENS[0]), "{text}");
    }

    #[test]
    fn the_readiness_footer_names_the_first_line_only_while_waiting() {
        assert_eq!(readiness_footer(None), None);
        assert_eq!(readiness_footer(Some(&Readiness::Ready)), None);
        let waiting = Readiness::Waiting {
            owner_step: true,
            lines: vec![ReadinessLine {
                title: "Router".into(),
                state: PieceState::Fail,
                message: "not reachable".into(),
                remedy: None,
            }],
        };
        let footer = readiness_footer(Some(&waiting)).unwrap();
        assert!(footer.starts_with(&waiting.headline()), "{footer}");
        assert!(
            footer.ends_with(": Router — not reachable. Press , for the whole check."),
            "{footer}"
        );
    }

    /// Scenario: The attached deck's first failing check is a whole sentence, as the check's lines are. The footer ends it with one full stop before it says which key shows the rest.
    #[test]
    fn the_readiness_footer_ends_a_sentence_with_one_full_stop() {
        let waiting = Readiness::Waiting {
            owner_step: true,
            lines: vec![ReadinessLine {
                title: "Credentials".into(),
                state: PieceState::Fail,
                message: "The credentials kept there are not given to its agents.".into(),
                remedy: None,
            }],
        };
        let footer = readiness_footer(Some(&waiting)).unwrap();
        assert!(
            footer.ends_with("not given to its agents. Press , for the whole check."),
            "{footer}"
        );
    }
}
