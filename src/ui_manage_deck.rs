//! PRD #2662 M9e: **Remove deck**, **Upgrade** and changing the credentials
//! list of a deck in a cluster, in the TUI. Each asks once, then runs on this
//! computer through `kubectl`, `helm` and the deck's own link
//! ([`crate::cluster_setup::manage`]), one line per step, and ends with what
//! a person reads: what is left, what an owner runs, or the reason it
//! stopped.

use crate::deck_list::shown_field;
use std::sync::mpsc;

use super::*;
use crate::cluster_link::registry::ClusterDeckEntry;
use crate::cluster_setup::manage::{self, Change, ChangeRequest, RemoveOutcome};
use crate::substrate::credential_list::CredentialList;
use crate::untrusted_text::escape_control_and_bidi;

/// The widest the overlay grows.
const POPUP_MAX_WIDTH: u16 = 100;

/// A press in the overlay, from a key or a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Go on: confirm, run, edit the selected credential's Secret, keep an edit.
    Enter,
    /// Cancel an edit, or close.
    Back,
    Up,
    Down,
    /// Add a credential.
    New,
    /// Edit what the selected credential is for.
    Purpose,
    /// Remove the selected credential from the list.
    Delete,
    /// **Apply** the credentials list.
    Apply,
    /// Scroll the text one line up or down, or a page.
    ScrollUp,
    ScrollDown,
    PageUp,
    PageDown,
}

/// Which part of a credential an edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Purpose,
    Secret,
}

/// What the overlay does.
#[derive(Debug, Clone)]
pub(super) enum Kind {
    Remove {
        entry: ClusterDeckEntry,
        agents: Option<usize>,
    },
    Upgrade {
        entries: Vec<ClusterDeckEntry>,
    },
    Credentials {
        entry: ClusterDeckEntry,
        /// What each credential is for, and its Secret.
        rows: Vec<(String, String)>,
        row: usize,
        editing: Option<(Part, String)>,
        refusal: Option<String>,
    },
}

/// Where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stage {
    /// Editing the credentials list.
    Choose,
    /// Asking once.
    Confirm,
    /// Running; each line is shown as it comes.
    Running,
    /// Finished: `forgotten` when the deck is gone from this computer.
    Done { ok: bool, forgotten: bool },
}

/// What the work sends back.
enum Message {
    Agents(Option<usize>),
    Line(String),
    Finished {
        text: String,
        ok: bool,
        forgotten: bool,
    },
}

/// The overlay's state.
pub(super) struct ManageDeck {
    pub(super) kind: Kind,
    pub(super) stage: Stage,
    pub(super) lines: Vec<String>,
    pub(super) result: Option<String>,
    rx: Option<mpsc::Receiver<Message>>,
    /// The first line of the scrolled text in view, once the person
    /// scrolled; `None` follows the newest line, or the selected row.
    scroll: Option<usize>,
    /// How many lines of scrolled text the last frame showed, and how many
    /// there were: what a page is, and how far down it goes.
    viewed: std::cell::Cell<(usize, usize)>,
    /// Whether the last frame showed the whole of what is being confirmed:
    /// nothing is confirmed before one did.
    confirmable: std::cell::Cell<bool>,
    /// Whether this TUI runs in an agent's pane, asked before anything runs
    /// ([`manage::caller_is_agent`], or a test's answer). It can take
    /// seconds, so it is asked off the UI thread.
    caller_is_agent: fn() -> bool,
}

impl ManageDeck {
    fn new(kind: Kind, stage: Stage) -> Self {
        Self {
            kind,
            stage,
            lines: Vec::new(),
            result: None,
            rx: None,
            scroll: None,
            viewed: std::cell::Cell::new((0, 0)),
            confirmable: std::cell::Cell::new(false),
            caller_is_agent: manage::caller_is_agent,
        }
    }

    /// Scroll by `by` lines, down when positive, within the text.
    fn scroll_by(&mut self, by: isize) {
        let (height, total) = self.viewed.get();
        let most = total.saturating_sub(height);
        let from = self.scroll.unwrap_or(self.followed()).min(most);
        let to = from.saturating_add_signed(by).min(most);
        // Back at the bottom of a run, it follows the newest line again.
        self.scroll = match self.stage {
            Stage::Running | Stage::Done { .. } if to == most => None,
            _ => Some(to),
        };
    }

    /// Where the text is when nobody scrolled: at its newest line while it
    /// runs and once it is done, at its start otherwise.
    fn followed(&self) -> usize {
        let (height, total) = self.viewed.get();
        match self.stage {
            Stage::Running | Stage::Done { .. } => total.saturating_sub(height),
            _ => 0,
        }
    }

    fn spawn(&mut self, work: impl FnOnce(mpsc::Sender<Message>) + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || work(tx));
    }

    /// [`Self::spawn`] for what changes the deck: refused, as the CLI's
    /// commands are, when an agent in a deck pane asks for it.
    fn spawn_for_person(&mut self, work: impl FnOnce(mpsc::Sender<Message>) + Send + 'static) {
        let caller_is_agent = self.caller_is_agent;
        self.spawn(move |tx| {
            if caller_is_agent() {
                let _ = tx.send(Message::Finished {
                    text: crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT.to_string(),
                    ok: false,
                    forgotten: false,
                });
                return;
            }
            work(tx);
        });
    }
}

/// The deck this TUI is attached to, when it is a deck in a cluster on this
/// computer's list.
fn attached() -> Option<ClusterDeckEntry> {
    crate::cluster_link::connection::attached()
}

/// `D`: ask before removing the attached deck.
pub(super) fn open_remove(ui: &mut UiState) {
    let Some(entry) = attached() else {
        return;
    };
    let mut deck = ManageDeck::new(
        Kind::Remove {
            entry: entry.clone(),
            agents: None,
        },
        Stage::Confirm,
    );
    deck.spawn(move |tx| {
        let _ = tx.send(Message::Agents(manage::agent_count(&entry)));
    });
    ui.manage_deck = Some(deck);
    ui.mode = UiMode::ManageDeck;
}

/// `u` on a deck in a cluster: ask before upgrading it; `U`: every deck in
/// a cluster on this computer's list, with the warning once.
pub(super) fn open_upgrade(ui: &mut UiState, all: bool) -> bool {
    let Some(entry) = attached() else {
        return false;
    };
    let entries = if all {
        let path =
            crate::cluster_link::registry::path_beside(&crate::remote::default_remotes_path());
        crate::cluster_link::registry::ClusterDecksFile::load(&path)
            .map(|file| file.decks)
            .unwrap_or_else(|_| vec![entry])
    } else {
        vec![entry]
    };
    ui.manage_deck = Some(ManageDeck::new(Kind::Upgrade { entries }, Stage::Confirm));
    ui.mode = UiMode::ManageDeck;
    true
}

/// `c` in **Change install settings**: the credentials list, `rows` as the
/// deck holds it, to change and apply.
pub(super) fn open_credentials(ui: &mut UiState, rows: Vec<(String, String)>) {
    let Some(entry) = attached() else {
        return;
    };
    ui.manage_deck = Some(ManageDeck::new(
        Kind::Credentials {
            entry,
            rows,
            row: 0,
            editing: None,
            refusal: None,
        },
        Stage::Choose,
    ));
    ui.mode = UiMode::ManageDeck;
}

/// Take what the work sent.
pub(super) fn drain(ui: &mut UiState) {
    let Some(deck) = ui.manage_deck.as_mut() else {
        return;
    };
    let Some(rx) = deck.rx.as_ref() else {
        return;
    };
    let mut finished = false;
    while let Ok(message) = rx.try_recv() {
        match message {
            Message::Agents(count) => {
                if let Kind::Remove { agents, .. } = &mut deck.kind {
                    *agents = count;
                }
            }
            Message::Line(line) => deck.lines.push(escape_control_and_bidi(&line)),
            Message::Finished {
                text,
                ok,
                forgotten,
            } => {
                // Escaped line by line: the result's line breaks are its
                // own, and an escaped one would show as `\n`.
                deck.result = Some(
                    text.lines()
                        .map(escape_control_and_bidi)
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                deck.stage = Stage::Done { ok, forgotten };
                finished = true;
            }
        }
    }
    if finished {
        deck.rx = None;
    }
}

/// A key, while the overlay is open.
pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    let Some(deck) = ui.manage_deck.as_mut() else {
        return Action::Continue;
    };
    if let Kind::Credentials {
        editing: Some((_, buffer)),
        ..
    } = &mut deck.kind
    {
        return match key.code {
            KeyCode::Enter => Action::ManageDeck(Press::Enter),
            KeyCode::Esc => Action::ManageDeck(Press::Back),
            KeyCode::Backspace => {
                buffer.pop();
                Action::Continue
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                buffer.clear();
                Action::Continue
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                buffer.push(c);
                Action::Continue
            }
            _ => Action::Continue,
        };
    }
    let choosing = deck.stage == Stage::Choose;
    let press = match key.code {
        KeyCode::Enter => Press::Enter,
        KeyCode::Esc => Press::Back,
        KeyCode::Up if choosing => Press::Up,
        KeyCode::Down if choosing => Press::Down,
        KeyCode::Up => Press::ScrollUp,
        KeyCode::Down => Press::ScrollDown,
        KeyCode::PageUp => Press::PageUp,
        KeyCode::PageDown => Press::PageDown,
        KeyCode::Char('n') if choosing => Press::New,
        KeyCode::Char('p') if choosing => Press::Purpose,
        KeyCode::Char('d') if choosing => Press::Delete,
        KeyCode::Char('a') if choosing => Press::Apply,
        _ => return Action::Continue,
    };
    Action::ManageDeck(press)
}

/// Text pasted while a credential is edited.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    if let Some(ManageDeck {
        kind: Kind::Credentials {
            editing: Some((_, buffer)),
            ..
        },
        ..
    }) = ui.manage_deck.as_mut()
    {
        buffer.extend(text.chars().filter(|c| !c.is_control()));
    }
}

/// Act on `press`.
pub(super) fn press(ui: &mut UiState, press: Press) -> Option<Action> {
    let deck = ui.manage_deck.as_mut()?;
    let page = deck.viewed.get().0.saturating_sub(1).max(1) as isize;
    match press {
        Press::ScrollUp => deck.scroll_by(-1),
        Press::ScrollDown => deck.scroll_by(1),
        Press::PageUp => deck.scroll_by(-page),
        Press::PageDown => deck.scroll_by(page),
        _ => {}
    }
    if matches!(
        press,
        Press::ScrollUp | Press::ScrollDown | Press::PageUp | Press::PageDown
    ) {
        return None;
    }
    match (&deck.stage, press) {
        (Stage::Running, _) => None,
        (
            Stage::Done {
                forgotten: true, ..
            },
            Press::Enter | Press::Back,
        ) => {
            close(ui);
            Some(Action::DetachAndQuit)
        }
        (Stage::Done { .. }, Press::Enter | Press::Back) => {
            close(ui);
            None
        }
        (Stage::Confirm, Press::Back) => {
            if matches!(deck.kind, Kind::Credentials { .. }) {
                deck.scroll = None;
                deck.stage = Stage::Choose;
            } else {
                close(ui);
            }
            None
        }
        (Stage::Confirm, Press::Enter) if !deck.confirmable.get() => None,
        (Stage::Confirm, Press::Enter) => {
            deck.scroll = None;
            run(deck);
            None
        }
        (Stage::Choose, press) => {
            // Moving the selection brings it back into view.
            deck.scroll = None;
            choose(deck, press);
            if deck.stage == Stage::Choose && press == Press::Back {
                close(ui);
            }
            None
        }
        _ => None,
    }
}

fn close(ui: &mut UiState) {
    ui.manage_deck = None;
    ui.mode = UiMode::Normal;
}

/// A press while the credentials list is edited.
fn choose(deck: &mut ManageDeck, press: Press) {
    let Kind::Credentials {
        rows,
        row,
        editing,
        refusal,
        ..
    } = &mut deck.kind
    else {
        return;
    };
    if let Some((part, value)) = editing.take() {
        if press == Press::Enter
            && let Some((purpose, secret)) = rows.get_mut(*row)
        {
            match part {
                Part::Purpose => *purpose = value.trim().to_string(),
                Part::Secret => *secret = value.trim().to_string(),
            }
        }
        if press == Press::Back
            && rows
                .get(*row)
                .is_some_and(|(p, s)| p.is_empty() && s.is_empty())
        {
            rows.remove(*row);
            *row = row.saturating_sub(1);
        }
        return;
    }
    *refusal = None;
    match press {
        Press::Up => *row = row.saturating_sub(1),
        Press::Down => *row = (*row + 1).min(rows.len().saturating_sub(1)),
        Press::New => {
            rows.push((String::new(), String::new()));
            *row = rows.len() - 1;
            *editing = Some((Part::Purpose, String::new()));
        }
        Press::Purpose if !rows.is_empty() => {
            *editing = Some((Part::Purpose, rows[*row].0.clone()));
        }
        Press::Enter if !rows.is_empty() => {
            *editing = Some((Part::Secret, rows[*row].1.clone()));
        }
        Press::Delete if !rows.is_empty() => {
            rows.remove(*row);
            *row = row.saturating_sub(1);
        }
        Press::Apply => match list_of(rows) {
            Ok(_) => {
                deck.stage = Stage::Confirm;
                deck.confirmable.set(false);
            }
            Err(why) => *refusal = Some(why),
        },
        _ => {}
    }
}

/// The list `rows` make, or why it is refused.
fn list_of(rows: &[(String, String)]) -> Result<CredentialList, String> {
    let flags: Vec<String> = rows.iter().map(|(p, s)| format!("{p}={s}")).collect();
    CredentialList::from_flags(&flags)
}

/// Run what was confirmed, off the UI thread.
fn run(deck: &mut ManageDeck) {
    deck.stage = Stage::Running;
    deck.lines.clear();
    match deck.kind.clone() {
        Kind::Remove { entry, .. } => deck.spawn_for_person(move |tx| {
            let remotes = crate::remote::default_remotes_path();
            let line = tx.clone();
            let outcome = manage::remove(
                &manage::Programs::this_computer(),
                &entry,
                &remotes,
                // An agent was refused before this.
                &mut |entry| manage::ask_deck(entry, false),
                &mut |p| {
                    let text = match &p.done {
                        Ok(what) => format!("✓ {}: {what}", p.step.label()),
                        Err(why) => format!("✗ {}: {why}", p.step.label()),
                    };
                    let _ = line.send(Message::Line(text));
                },
            );
            let _ = tx.send(match outcome {
                Ok(outcome) => Message::Finished {
                    text: outcome.render(),
                    ok: matches!(
                        outcome,
                        RemoveOutcome::Removed { .. } | RemoveOutcome::NotInCluster { .. }
                    ),
                    forgotten: outcome.forgotten(),
                },
                Err(why) => Message::Finished {
                    text: why,
                    ok: false,
                    forgotten: false,
                },
            });
        }),
        Kind::Upgrade { entries } => deck.spawn_for_person(move |tx| {
            let mut text = Vec::new();
            let mut ok = true;
            for entry in entries {
                let request = ChangeRequest {
                    entry: entry.clone(),
                    change: Change::Upgrade,
                    chart: None,
                };
                let line = tx.clone();
                let name = shown_field(&entry.name);
                match manage::change(&manage::Programs::this_computer(), &request, &mut |note| {
                    let _ = line.send(Message::Line(format!("{name}: {note}")));
                }) {
                    Ok(done) => text.push(done),
                    Err(why) => {
                        ok &= why.contains("already runs");
                        text.push(format!("{}: {why}", shown_field(&entry.name)));
                    }
                }
            }
            let _ = tx.send(Message::Finished {
                text: text.join("\n"),
                ok,
                forgotten: false,
            });
        }),
        Kind::Credentials { entry, rows, .. } => {
            let Ok(list) = list_of(&rows) else {
                deck.stage = Stage::Choose;
                return;
            };
            deck.spawn_for_person(move |tx| {
                let request = ChangeRequest {
                    entry,
                    change: Change::Credentials(list),
                    chart: None,
                };
                let line = tx.clone();
                let done =
                    manage::change(&manage::Programs::this_computer(), &request, &mut |note| {
                        let _ = line.send(Message::Line(note));
                    });
                let _ = tx.send(match done {
                    Ok(text) => Message::Finished {
                        text,
                        ok: true,
                        forgotten: false,
                    },
                    Err(text) => Message::Finished {
                        text,
                        ok: false,
                        forgotten: false,
                    },
                });
            });
        }
    }
}

/// A value shown in the list: never one that looks like a credential.
fn shown(value: &str) -> String {
    if crate::substrate::repository::holds_credential(value) {
        crate::deck_list::HIDDEN_CREDENTIAL.to_string()
    } else {
        escape_control_and_bidi(value)
    }
}

fn title(deck: &ManageDeck) -> String {
    let words = match &deck.kind {
        Kind::Remove { entry, .. } => {
            format!("{} {}", manage::REMOVE_DECK, shown_field(&entry.name))
        }
        Kind::Upgrade { entries } if entries.len() == 1 => {
            format!("{} {}", manage::UPGRADE, shown_field(&entries[0].name))
        }
        Kind::Upgrade { .. } => "Upgrade decks in a cluster".to_string(),
        Kind::Credentials { entry, .. } => format!("Credentials of {}", shown_field(&entry.name)),
    };
    format!(" {words} ")
}

/// `s` wrapped to `width`, each line in `style`; an empty `s` is one blank
/// line.
fn add(lines: &mut Vec<Line<'static>>, width: usize, s: &str, style: Style) {
    if s.is_empty() {
        lines.push(Line::from(""));
        return;
    }
    for line in substrate_view::wrapped("", "", s, width) {
        lines.push(Line::styled(line, style));
    }
}

/// What the overlay shows: lines that stay in view at its top, such as a
/// warning; the lines below them, which scroll; and the line of the
/// selected row, which is kept in view.
struct Body {
    pinned: Vec<Line<'static>>,
    lines: Vec<Line<'static>>,
    selected: Option<usize>,
}

fn body(deck: &ManageDeck, width: usize) -> Body {
    let warning = Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD);
    let mut pinned: Vec<Line<'static>> = Vec::new();
    let mut selected = None;
    match (&deck.kind, &deck.stage) {
        (Kind::Remove { entry, agents }, Stage::Confirm) => add(
            &mut pinned,
            width,
            &manage::remove_confirmation(&entry.name, *agents),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        (Kind::Upgrade { .. }, Stage::Confirm) => {
            add(&mut pinned, width, manage::UPGRADE_WARNING, warning)
        }
        (Kind::Credentials { .. }, Stage::Confirm) => {
            add(&mut pinned, width, manage::CHANGE_WARNING, warning)
        }
        _ => {}
    }
    if !pinned.is_empty() {
        add(&mut pinned, width, "", Style::default());
    }
    let lines = body_lines(deck, width, &mut selected);
    Body {
        pinned,
        lines,
        selected,
    }
}

fn body_lines(deck: &ManageDeck, width: usize, selected: &mut Option<usize>) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    match (&deck.kind, &deck.stage) {
        (Kind::Remove { .. }, Stage::Confirm) => {
            add(&mut lines, width, manage::NOT_DELETED, text_dim());
        }
        (Kind::Upgrade { entries }, Stage::Confirm) => {
            let names: Vec<String> = entries.iter().map(|e| shown_field(&e.name)).collect();
            add(
                &mut lines,
                width,
                &format!(
                    "This runs helm upgrade to this client's version, {}, keeping each deck's values, for: {}.",
                    manage::client_version(),
                    names.join(", ")
                ),
                Style::default(),
            );
        }
        (
            Kind::Credentials {
                rows,
                row,
                editing,
                refusal,
                ..
            },
            Stage::Choose,
        ) => {
            add(
                &mut lines,
                width,
                "The deck gives its agents these credentials. Each row names a Kubernetes Secret, never a value. Apply replaces the deck's pod; running agents keep the credentials they started with until they are restarted.",
                text_dim(),
            );
            add(&mut lines, width, "", Style::default());
            if rows.is_empty() {
                add(
                    &mut lines,
                    width,
                    "  No credentials. Press n to add one.",
                    text_dim(),
                );
            }
            for (i, (purpose, secret)) in rows.iter().enumerate() {
                let (purpose, secret) = match editing {
                    Some((Part::Purpose, value)) if i == *row => {
                        (format!("{}▏", shown(value)), shown(secret))
                    }
                    Some((Part::Secret, value)) if i == *row => {
                        (shown(purpose), format!("{}▏", shown(value)))
                    }
                    _ => (shown(purpose), shown(secret)),
                };
                let marker = if i == *row { "› " } else { "  " };
                if i == *row {
                    *selected = Some(lines.len());
                }
                let style = if i == *row {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let purpose = if purpose.is_empty() {
                    "for: such as anthropic".to_string()
                } else {
                    purpose
                };
                let secret = if secret.is_empty() {
                    "such as deck-secrets/anthropic/api-key".to_string()
                } else {
                    secret
                };
                // A row is one line, its columns kept: cut, never wrapped.
                lines.push(Line::styled(
                    substrate_view::cut(&format!("{marker}{purpose:<24}{secret}"), width),
                    style,
                ));
            }
            if let Some(why) = refusal {
                add(&mut lines, width, "", Style::default());
                add(
                    &mut lines,
                    width,
                    &format!("✗ {}", escape_control_and_bidi(why)),
                    Style::default().fg(Color::Red),
                );
            }
        }
        (Kind::Credentials { entry, rows, .. }, Stage::Confirm) => {
            let listed: Vec<String> = rows
                .iter()
                .map(|(p, s)| format!("{} from {}", shown(p), shown(s)))
                .collect();
            add(
                &mut lines,
                width,
                &format!(
                    "This replaces {}'s credentials list with {}. Its pod is replaced; running agents keep the credentials they started with until they are restarted.",
                    shown_field(&entry.name),
                    if listed.is_empty() {
                        "nothing".to_string()
                    } else {
                        listed.join("; ")
                    }
                ),
                Style::default(),
            );
        }
        (_, Stage::Running | Stage::Done { .. }) => {
            for line in &deck.lines {
                add(&mut lines, width, line, Style::default());
            }
            if deck.stage == Stage::Running {
                add(&mut lines, width, "…", text_dim());
            }
            if let (Some(result), Stage::Done { ok, .. }) = (&deck.result, &deck.stage) {
                add(&mut lines, width, "", Style::default());
                for line in result.lines() {
                    let style = if *ok {
                        Style::default()
                    } else {
                        Style::default().fg(Color::Yellow)
                    };
                    add(&mut lines, width, line, style);
                }
            }
        }
        _ => {}
    }
    lines
}

/// What the overlay says at its top when the window is too small for the
/// whole of a warning: nothing can be confirmed then.
const TOO_SMALL: &str = "Make this window bigger: it cannot show the whole warning.";

fn footer(deck: &ManageDeck) -> (&'static str, Vec<Button>) {
    let confirmable = deck.confirmable.get();
    let b = |label: &str, key: &str, press: Press, enabled: bool| {
        Button::new(label, key, Action::ManageDeck(press), enabled)
    };
    match (&deck.kind, &deck.stage) {
        (
            Kind::Credentials {
                editing: Some(_), ..
            },
            _,
        ) => (
            "  Enter keep · Ctrl+u clear · Esc cancel the edit",
            vec![
                b("Keep", "Enter", Press::Enter, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Credentials { rows, .. }, Stage::Choose) => (
            "  ↑/↓ choose · Enter Secret · p for · n new · d delete · a apply · Esc cancel",
            vec![
                b("Edit", "Enter", Press::Enter, !rows.is_empty()),
                b("New", "n", Press::New, true),
                b(manage::APPLY, "a", Press::Apply, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Remove { .. }, Stage::Confirm) => (
            "  Enter remove · Esc cancel",
            vec![
                b(manage::REMOVE_DECK, "Enter", Press::Enter, confirmable),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Upgrade { .. }, Stage::Confirm) => (
            "  Enter upgrade · Esc cancel",
            vec![
                b(manage::UPGRADE, "Enter", Press::Enter, confirmable),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Credentials { .. }, Stage::Confirm) => (
            "  Enter apply · Esc back to the list",
            vec![
                b(manage::APPLY, "Enter", Press::Enter, confirmable),
                b("Back", "Esc", Press::Back, true),
            ],
        ),
        (_, Stage::Running) => ("  Running; each step is shown as it runs", Vec::new()),
        (
            _,
            Stage::Done {
                forgotten: true, ..
            },
        ) => (
            "  Enter leaves this TUI: the deck is gone",
            vec![b("Leave", "Enter", Press::Enter, true)],
        ),
        (_, _) => ("  Esc close", vec![b("Close", "Esc", Press::Back, true)]),
    }
}

/// Draw the overlay over `area`; returns its buttons' click targets.
pub(super) fn render(frame: &mut Frame, area: Rect, deck: &ManageDeck) -> Vec<(Action, Rect)> {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(2));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let text_width = inner_width.saturating_sub(1);
    let Body {
        mut pinned,
        mut lines,
        selected,
    } = body(deck, text_width);
    let wanted = pinned.len() + lines.len().saturating_add(3 + 2);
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
    // A warning stays in view above what scrolls, leaving at least a line
    // for it. One that does not fit whole is not confirmed: it scrolls, and
    // what stays in view says to make the window bigger.
    if deck.stage == Stage::Confirm {
        let fits = pinned.len() < usize::from(body_height);
        deck.confirmable.set(fits);
        if !fits {
            let mut warning = std::mem::take(&mut pinned);
            add(
                &mut pinned,
                text_width,
                TOO_SMALL,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            );
            warning.append(&mut lines);
            lines = warning;
        }
    }
    let pinned_height = u16::try_from(pinned.len())
        .unwrap_or(u16::MAX)
        .min(body_height.saturating_sub(1));
    frame.render_widget(
        Paragraph::new(pinned),
        Rect::new(inner.x, inner.y, inner.width, pinned_height),
    );
    let scrolled_height = usize::from(body_height - pinned_height);
    let most = lines.len().saturating_sub(scrolled_height);
    deck.viewed.set((scrolled_height, lines.len()));
    let top = match (deck.scroll, selected) {
        (Some(top), _) => top.min(most),
        // The selected row stays in view.
        (None, Some(row)) => row
            .saturating_sub(scrolled_height.saturating_sub(1))
            .min(most),
        (None, None) => deck.followed().min(most),
    };
    let overflows = most > 0;
    frame.render_widget(
        Paragraph::new(lines).scroll((u16::try_from(top).unwrap_or(u16::MAX), 0)),
        Rect::new(
            inner.x,
            inner.y + pinned_height,
            inner.width,
            body_height - pinned_height,
        ),
    );
    let footer_area = Rect::new(inner.x, inner.y + body_height, inner.width, footer_height);
    let (hint, buttons) = footer(deck);
    let hint = if overflows && deck.stage != Stage::Choose {
        let more = match (top > 0, top < most) {
            (true, true) => "more above and below",
            (true, false) => "more above",
            _ => "more below",
        };
        format!("{hint} · ↑/↓ PgUp/PgDn scroll ({more})")
    } else {
        hint.to_string()
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(""),
            Line::styled(
                substrate_view::cut(&hint, usize::from(inner.width)),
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
    use ratatui::{Terminal, backend::TestBackend};
    use spec::spec;

    fn entry() -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        }
    }

    fn opened(kind: Kind, stage: Stage) -> UiState {
        UiState {
            manage_deck: Some(ManageDeck::new(kind, stage)),
            mode: UiMode::ManageDeck,
            ..UiState::default()
        }
    }

    fn drawn(ui: &UiState, width: u16, height: u16) -> (String, Vec<(Action, Rect)>) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut targets = Vec::new();
        terminal
            .draw(|frame| {
                targets = render(frame, frame.area(), ui.manage_deck.as_ref().unwrap());
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        (text, targets)
    }

    /// The drawn text as one line of words, without the frame's borders.
    fn flattened(text: &str) -> String {
        text.replace(['│', '┌', '┐', '└', '┘', '─'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn key(ui: &mut UiState, code: KeyCode) -> Option<Action> {
        match handle_key(KeyEvent::new(code, KeyModifiers::NONE), ui) {
            Action::ManageDeck(p) => press(ui, p),
            _ => None,
        }
    }

    /// Scenario: Press `D` on a deck in a cluster. The confirmation names the
    /// deck and its 4 agents, says that nothing is saved first and what is
    /// not deleted, and offers Remove deck or Cancel; Esc closes it and
    /// removes nothing.
    #[spec("cluster/setup/082")]
    #[test]
    fn setup_082_remove_deck_asks_once_naming_the_deck_and_its_agents() {
        let mut ui = opened(
            Kind::Remove {
                entry: entry(),
                agents: Some(4),
            },
            Stage::Confirm,
        );
        let (text, targets) = drawn(&ui, 100, 24);
        insta::assert_snapshot!("manage_deck_remove_confirm", text);
        assert!(
            text.contains("This deletes team-deck and its 4 agents. Every agent's sandbox and")
                && text.contains("Nothing is saved first.")
                && text.contains("Not deleted: your credential Secrets"),
            "{text}"
        );
        assert!(
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::ManageDeck(Press::Enter)))
        );
        let (narrow, _) = drawn(&ui, 80, 24);
        insta::assert_snapshot!("manage_deck_remove_confirm_80x24", narrow);
        assert!(key(&mut ui, KeyCode::Esc).is_none());
        assert!(ui.manage_deck.is_none() && ui.mode == UiMode::Normal);
    }

    /// Scenario: Press `u` on a deck in a cluster. Before anything runs, the
    /// screen says that helm upgrades it to this client's version keeping its
    /// values, and warns that a deck managed through GitOps with Argo CD or
    /// Flux is upgraded there instead.
    #[spec("cluster/setup/083")]
    #[test]
    fn setup_083_upgrade_warns_about_gitops_before_anything_runs() {
        let ui = opened(
            Kind::Upgrade {
                entries: vec![entry()],
            },
            Stage::Confirm,
        );
        let (text, _) = drawn(&ui, 100, 24);
        let flat = flattened(&text);
        assert!(
            flat.contains(
                "If this deck is managed another way, for example through GitOps with Argo CD or Flux, do not proceed: upgrade it through that tool instead."
            ),
            "{text}"
        );
        assert!(
            flat.contains("keeping each deck's values, for: team-deck."),
            "{text}"
        );
        let mut all = entry();
        all.name = "review".into();
        let ui = opened(
            Kind::Upgrade {
                entries: vec![entry(), all],
            },
            Stage::Confirm,
        );
        let (text, _) = drawn(&ui, 80, 24);
        let flat = flattened(&text);
        assert!(
            flat.contains("Upgrade decks in a cluster") && flat.contains("team-deck, review."),
            "{text}"
        );
        assert_eq!(
            flat.matches("do not proceed").count(),
            1,
            "the warning is shown once"
        );
    }

    /// Scenario: Open the credentials list from Change install settings.
    /// Add a row with `n`, type what it is for and its Secret, delete
    /// another with `d`, and press `a`: the confirmation lists the new rows
    /// and warns about GitOps. A row whose purpose is refused stays on the
    /// list with the reason, and nothing is applied.
    #[spec("cluster/setup/084")]
    #[test]
    fn setup_084_the_credentials_list_is_edited_then_applied_behind_a_warning() {
        let mut ui = opened(
            Kind::Credentials {
                entry: entry(),
                rows: vec![
                    ("anthropic".into(), "agent-secrets/anthropic/api-key".into()),
                    ("openai".into(), "agent-secrets/openai/api-key".into()),
                ],
                row: 0,
                editing: None,
                refusal: None,
            },
            Stage::Choose,
        );
        let (text, _) = drawn(&ui, 100, 24);
        insta::assert_snapshot!("manage_deck_credentials", text);
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Char('d'));
        key(&mut ui, KeyCode::Char('n'));
        for c in "git:gitlab.example.com".chars() {
            key(&mut ui, KeyCode::Char(c));
        }
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Enter);
        for c in "team-a/gitlab".chars() {
            key(&mut ui, KeyCode::Char(c));
        }
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char('a'));
        let deck = ui.manage_deck.as_ref().unwrap();
        assert_eq!(deck.stage, Stage::Confirm, "{:?}", deck.kind);
        let (text, _) = drawn(&ui, 100, 24);
        let flat = flattened(&text);
        assert!(
            flat.contains("anthropic from agent-secrets/anthropic/api-key; git:gitlab.example.com from team-a/gitlab")
                && !flat.contains("openai")
                && flat.contains("change it through that tool instead"),
            "{text}"
        );
        key(&mut ui, KeyCode::Esc);
        key(&mut ui, KeyCode::Up);
        key(&mut ui, KeyCode::Char('p'));
        for _ in 0.."anthropic".len() {
            key(&mut ui, KeyCode::Backspace);
        }
        for c in "nobody".chars() {
            key(&mut ui, KeyCode::Char(c));
        }
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char('a'));
        let deck = ui.manage_deck.as_ref().unwrap();
        assert_eq!(deck.stage, Stage::Choose);
        let Kind::Credentials { refusal, .. } = &deck.kind else {
            unreachable!()
        };
        assert!(refusal.is_some(), "a refused purpose stays with its reason");
    }

    /// Scenario: A removal that finished shows its steps and what a Substrate
    /// owner runs; Enter then leaves the TUI, since the deck is gone. One
    /// that is incomplete shows what is left, and Esc only closes it.
    #[spec("cluster/setup/085")]
    #[test]
    fn setup_085_a_finished_removal_leaves_the_tui_and_an_incomplete_one_stays() {
        let mut ui = opened(
            Kind::Remove {
                entry: entry(),
                agents: Some(1),
            },
            Stage::Done {
                ok: true,
                forgotten: true,
            },
        );
        let deck = ui.manage_deck.as_mut().unwrap();
        deck.lines = vec![
            "✓ Check your access: installed by Helm".into(),
            "✓ Delete the agents: The deck deleted its agents and templates (2 in all); nothing it made is left in its atespace.".into(),
            "✓ Uninstall the deck: release team-deck uninstalled".into(),
            "✓ Delete its keys and this entry: deleted its keys and this entry".into(),
        ];
        deck.result = Some(format!(
            "{}\n\n# Undo the Substrate owner's step",
            manage::NOT_DELETED
        ));
        let (text, _) = drawn(&ui, 100, 24);
        insta::assert_snapshot!("manage_deck_removed", text);
        assert!(matches!(
            key(&mut ui, KeyCode::Enter),
            Some(Action::DetachAndQuit)
        ));
        let mut ui = opened(
            Kind::Remove {
                entry: entry(),
                agents: Some(1),
            },
            Stage::Done {
                ok: false,
                forgotten: false,
            },
        );
        ui.manage_deck.as_mut().unwrap().result =
            Some("Removal is incomplete: 1 thing is left. Remove again to carry on.".into());
        let (text, _) = drawn(&ui, 80, 24);
        assert!(text.contains("Removal is incomplete"), "{text}");
        assert!(key(&mut ui, KeyCode::Esc).is_none());
        assert!(ui.manage_deck.is_none());
    }

    /// Scenario: At 80x24, open Upgrade for 60 decks in a cluster, a
    /// credentials list of 30 rows and a result of 60 lines. The GitOps
    /// warning stays at the top while the deck names scroll, the selected
    /// row stays in view as Down moves to the last one, and PgUp and PgDn
    /// reach the whole result.
    #[spec("cluster/setup/089")]
    #[test]
    fn setup_089_long_text_scrolls_and_keeps_the_warning_and_selection_in_view() {
        let warning_start = &manage::UPGRADE_WARNING[..30];
        let entries: Vec<ClusterDeckEntry> = (0..60)
            .map(|i| ClusterDeckEntry {
                name: format!("deck-number-{i:02}"),
                ..entry()
            })
            .collect();
        let mut ui = opened(Kind::Upgrade { entries }, Stage::Confirm);
        let (text, _) = drawn(&ui, 80, 24);
        assert!(flattened(&text).contains(warning_start), "{text}");
        assert!(text.contains("more below"), "{text}");
        assert!(!text.contains("deck-number-59"), "{text}");
        for _ in 0..10 {
            key(&mut ui, KeyCode::PageDown);
        }
        let (text, _) = drawn(&ui, 80, 24);
        assert!(
            flattened(&text).contains(warning_start),
            "the warning stays: {text}"
        );
        assert!(text.contains("deck-number-59"), "{text}");
        assert!(text.contains("more above"), "{text}");

        let rows: Vec<(String, String)> = (0..30)
            .map(|i| {
                (
                    format!("git:host-{i:02}.example.com"),
                    format!("team-a/git-{i:02}"),
                )
            })
            .collect();
        let mut ui = opened(
            Kind::Credentials {
                entry: entry(),
                rows,
                row: 0,
                editing: None,
                refusal: None,
            },
            Stage::Choose,
        );
        drawn(&ui, 80, 24);
        for _ in 0..29 {
            key(&mut ui, KeyCode::Down);
            let (text, _) = drawn(&ui, 80, 24);
            let row = match &ui.manage_deck.as_ref().unwrap().kind {
                Kind::Credentials { row, .. } => *row,
                _ => unreachable!(),
            };
            assert!(
                text.contains(&format!("› git:host-{row:02}.example.com")),
                "row {row} in view: {text}"
            );
        }

        let mut ui = opened(
            Kind::Remove {
                entry: entry(),
                agents: Some(1),
            },
            Stage::Done {
                ok: false,
                forgotten: false,
            },
        );
        let deck = ui.manage_deck.as_mut().unwrap();
        deck.result = Some(
            (0..60)
                .map(|i| format!("result line {i:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let (text, _) = drawn(&ui, 80, 24);
        assert!(
            text.contains("result line 59"),
            "the end is in view: {text}"
        );
        assert!(!text.contains("result line 00"), "{text}");
        for _ in 0..10 {
            key(&mut ui, KeyCode::PageUp);
        }
        let (text, _) = drawn(&ui, 80, 24);
        assert!(
            text.contains("result line 00"),
            "the start is reachable: {text}"
        );
        // The result opens with a blank line: two lines down, line 00 is
        // out of view.
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Down);
        let (text, _) = drawn(&ui, 80, 24);
        assert!(
            text.contains("result line 01") && !text.contains("result line 00"),
            "{text}"
        );
        assert!(ui.manage_deck.is_some(), "scrolling closes nothing");
    }

    /// Scenario: The TUI runs inside an agent's pane. Confirm Remove deck,
    /// Upgrade and a changed credentials list: each ends with the same
    /// refusal the commands give an agent, and no step runs.
    #[spec("cluster/setup/095")]
    #[test]
    fn setup_095_in_an_agent_s_pane_nothing_is_removed_upgraded_or_changed() {
        // Names no cluster, should a refusal be missing.
        let entry = ClusterDeckEntry {
            kubeconfig: Some("/nonexistent/kubeconfig".into()),
            ..entry()
        };
        for kind in [
            Kind::Remove {
                entry: entry.clone(),
                agents: Some(1),
            },
            Kind::Upgrade {
                entries: vec![entry.clone()],
            },
            Kind::Credentials {
                entry: entry.clone(),
                rows: vec![("anthropic".into(), "team-a/anthropic/api-key".into())],
                row: 0,
                editing: None,
                refusal: None,
            },
        ] {
            let mut ui = opened(kind, Stage::Confirm);
            ui.manage_deck.as_mut().unwrap().caller_is_agent = || true;
            drawn(&ui, 100, 24);
            key(&mut ui, KeyCode::Enter);
            let started = std::time::Instant::now();
            while ui.manage_deck.as_ref().unwrap().stage == Stage::Running
                && started.elapsed() < std::time::Duration::from_secs(30)
            {
                drain(&mut ui);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let deck = ui.manage_deck.as_ref().unwrap();
            assert_eq!(
                deck.result.as_deref(),
                Some(crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT),
                "{:?}",
                deck.kind
            );
            assert_eq!(
                deck.stage,
                Stage::Done {
                    ok: false,
                    forgotten: false
                }
            );
            assert!(deck.lines.is_empty(), "no step ran: {:?}", deck.lines);
        }
    }

    /// Scenario: In a 40x10 terminal, open Remove deck, Upgrade and Apply.
    /// The warning does not fit, so the popup says to make the window
    /// bigger, its button is off and Enter does nothing. At 80x24 the same
    /// popup shows the whole warning and its button works.
    #[spec("cluster/setup/096")]
    #[test]
    fn setup_096_a_warning_the_window_cuts_off_cannot_be_confirmed() {
        let confirm = |targets: &[(Action, Rect)]| {
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::ManageDeck(Press::Enter)))
        };
        for (kind, end) in [
            (
                Kind::Remove {
                    entry: entry(),
                    agents: Some(4),
                },
                "Nothing is saved first.",
            ),
            (
                Kind::Upgrade {
                    entries: vec![entry()],
                },
                "upgrade it through that tool instead.",
            ),
            (
                Kind::Credentials {
                    entry: entry(),
                    rows: Vec::new(),
                    row: 0,
                    editing: None,
                    refusal: None,
                },
                "change it through that tool instead.",
            ),
        ] {
            let mut ui = opened(kind, Stage::Confirm);
            // Before any frame showed it, too.
            key(&mut ui, KeyCode::Enter);
            assert_eq!(ui.manage_deck.as_ref().unwrap().stage, Stage::Confirm);
            let (text, targets) = drawn(&ui, 40, 10);
            assert!(
                flattened(&text).contains("Make this window bigger"),
                "{text}"
            );
            assert!(!confirm(&targets), "{text}");
            key(&mut ui, KeyCode::Enter);
            assert_eq!(ui.manage_deck.as_ref().unwrap().stage, Stage::Confirm);
            let (text, targets) = drawn(&ui, 80, 24);
            assert!(flattened(&text).contains(end), "{text}");
            assert!(!text.contains("Make this window bigger"), "{text}");
            assert!(confirm(&targets), "{text}");
            assert!(ui.manage_deck.as_ref().unwrap().confirmable.get());
        }
    }

    /// A removal space that lists `actors` and deletes through the deck's
    /// real control API client.
    #[cfg(unix)]
    struct Listed {
        actors: Vec<String>,
        space: crate::substrate::control::RemovalSpace,
    }

    #[cfg(unix)]
    impl crate::substrate::removal::Atespace for Listed {
        async fn actors(&mut self) -> Result<Vec<String>, crate::substrate::removal::Listing> {
            Ok(self.actors.clone())
        }
        async fn delete_actor(
            &mut self,
            name: &str,
        ) -> Result<(), crate::substrate::removal::DeleteError> {
            let deleted = self.space.delete_actor(name).await;
            if deleted.is_ok() {
                self.actors.retain(|a| a != name);
            }
            deleted
        }
        async fn templates(&mut self) -> Result<Vec<String>, crate::substrate::removal::Listing> {
            Ok(Vec::new())
        }
        async fn delete_template(
            &mut self,
            _: &str,
        ) -> Result<(), crate::substrate::removal::DeleteError> {
            Ok(())
        }
    }

    /// Scenario: Substrate's control API refuses the deck's delete of a
    /// sandbox. The TUI's removal result says the removal is incomplete and
    /// the deck stays, shows Substrate's reason and the command a Substrate
    /// owner runs, and never shows the deck's token.
    #[cfg(unix)]
    #[spec("cluster/setup/093")]
    #[test]
    fn setup_093_a_refused_delete_is_shown_with_its_reason_and_the_owner_s_command() {
        const TOKEN: &str =
            "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJkZWNrLWRlY2sifQ.c2lnbmF0dXJlLXNpZ25hdHVyZQ";
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let removal = runtime.block_on(async {
            let control = crate::substrate::control::refusing_control(
                tonic::Code::FailedPrecondition,
                "the deck may not delete actors here",
                TOKEN,
            )
            .await;
            let mut listed = Listed {
                actors: vec!["a-1".into()],
                space: crate::substrate::control::RemovalSpace {
                    control,
                    atespace: "dot-agent-deck-k7m2q4xa".into(),
                },
            };
            crate::substrate::removal::sweep(&mut listed, "dot-agent-deck-k7m2q4xa", &[]).await
        });
        assert!(!removal.complete(), "{removal:?}");
        let outcome = RemoveOutcome::Incomplete(removal);
        let mut ui = opened(
            Kind::Remove {
                entry: entry(),
                agents: Some(1),
            },
            Stage::Running,
        );
        let (tx, rx) = mpsc::channel();
        ui.manage_deck.as_mut().unwrap().rx = Some(rx);
        tx.send(Message::Finished {
            text: outcome.render(),
            ok: false,
            forgotten: outcome.forgotten(),
        })
        .unwrap();
        drain(&mut ui);
        let (text, _) = drawn(&ui, 100, 24);
        let words = flattened(&text);
        assert!(words.contains("Removal is incomplete"), "{text}");
        assert!(words.contains("The deck stays installed"), "{text}");
        assert!(words.contains("may not delete actors here"), "{text}");
        assert!(
            words.contains("kubectl ate delete actor a-1 -a dot-agent-deck-k7m2q4xa"),
            "{text}"
        );
        assert!(!words.contains("eyJhbGci"), "{text}");
    }
}
