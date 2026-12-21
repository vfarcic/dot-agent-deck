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
}

impl ManageDeck {
    fn new(kind: Kind, stage: Stage) -> Self {
        Self {
            kind,
            stage,
            lines: Vec::new(),
            result: None,
            rx: None,
        }
    }

    fn spawn(&mut self, work: impl FnOnce(mpsc::Sender<Message>) + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || work(tx));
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
                deck.result = Some(escape_control_and_bidi(&text));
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
                deck.stage = Stage::Choose;
            } else {
                close(ui);
            }
            None
        }
        (Stage::Confirm, Press::Enter) => {
            run(deck);
            None
        }
        (Stage::Choose, press) => {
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
            Ok(_) => deck.stage = Stage::Confirm,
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
        Kind::Remove { entry, .. } => deck.spawn(move |tx| {
            let remotes = crate::remote::default_remotes_path();
            let line = tx.clone();
            let outcome = manage::remove(
                &manage::Programs::this_computer(),
                &entry,
                &remotes,
                &mut manage::ask_deck,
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
        Kind::Upgrade { entries } => deck.spawn(move |tx| {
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
            deck.spawn(move |tx| {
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

fn body_lines(deck: &ManageDeck, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    match (&deck.kind, &deck.stage) {
        (Kind::Remove { entry, agents }, Stage::Confirm) => {
            add(
                &mut lines,
                width,
                &manage::remove_confirmation(&entry.name, *agents),
                Style::default().add_modifier(Modifier::BOLD),
            );
            add(&mut lines, width, "", Style::default());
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
            add(&mut lines, width, "", Style::default());
            add(
                &mut lines,
                width,
                manage::UPGRADE_WARNING,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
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
            let listed: Vec<String> = rows.iter().map(|(p, s)| format!("{p} from {s}")).collect();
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
            add(&mut lines, width, "", Style::default());
            add(
                &mut lines,
                width,
                manage::CHANGE_WARNING,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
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

fn footer(deck: &ManageDeck) -> (&'static str, Vec<Button>) {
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
                b(manage::REMOVE_DECK, "Enter", Press::Enter, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Upgrade { .. }, Stage::Confirm) => (
            "  Enter upgrade · Esc cancel",
            vec![
                b(manage::UPGRADE, "Enter", Press::Enter, true),
                b("Cancel", "Esc", Press::Back, true),
            ],
        ),
        (Kind::Credentials { .. }, Stage::Confirm) => (
            "  Enter apply · Esc back to the list",
            vec![
                b(manage::APPLY, "Enter", Press::Enter, true),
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
    // The newest lines stay in view while it runs and once it is done.
    let scroll = match deck.stage {
        Stage::Running | Stage::Done { .. } => lines.len().saturating_sub(usize::from(body_height)),
        _ => 0,
    };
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
            "✓ Delete the agents: The deck deleted its agents and templates (2 in all); its atespace is empty.".into(),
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
}
